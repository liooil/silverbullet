//! In-memory OIDC tokens used by the administrator GitLab directory.

use std::collections::HashMap;
use std::sync::Mutex;

/// OAuth tokens captured for one administrator session.
#[derive(Clone, PartialEq, Eq)]
pub struct TokenEntry {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: Option<u64>,
}

/// Process-local token storage. Tokens are never serialized or written to disk.
pub struct TokenStore {
    entries: Mutex<HashMap<String, TokenEntry>>,
    refresh_lock: tokio::sync::Mutex<()>,
}

impl Default for TokenStore {
    fn default() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            refresh_lock: tokio::sync::Mutex::new(()),
        }
    }
}

impl TokenStore {
    pub fn put(&self, username: &str, entry: TokenEntry) {
        self.put_if(username, entry, crate::auth::proxy_is_admin(username));
    }

    fn put_if(&self, username: &str, entry: TokenEntry, is_admin: bool) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if is_admin {
            entries.insert(username.to_string(), entry);
        } else {
            entries.remove(username);
        }
    }

    #[cfg(test)]
    pub(crate) fn put_for_test(&self, username: &str, entry: TokenEntry) {
        self.put_if(username, entry, true);
    }

    pub fn get(&self, username: &str) -> Option<TokenEntry> {
        self.entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(username)
            .cloned()
    }

    pub fn remove(&self, username: &str) {
        self.entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(username);
    }

    /// Replace only the entry that was used to start a refresh. A concurrent
    /// logout stays removed, and a newer login is not overwritten.
    pub(crate) fn replace_if_current(
        &self,
        username: &str,
        current: &TokenEntry,
        replacement: TokenEntry,
    ) -> Option<TokenEntry> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if entries.get(username) == Some(current) {
            entries.insert(username.to_string(), replacement.clone());
            Some(replacement)
        } else {
            entries.get(username).cloned()
        }
    }

    pub(crate) async fn lock_refresh(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.refresh_lock.lock().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn entry(value: &str) -> TokenEntry {
        TokenEntry {
            access_token: value.to_string(),
            refresh_token: Some(format!("refresh-{value}")),
            expires_at: Some(123),
        }
    }

    #[test]
    fn put_get_remove_and_admin_filter() {
        let store = TokenStore::default();
        store.put_if("admin", entry("one"), true);
        assert!(store
            .get("admin")
            .is_some_and(|value| value == entry("one")));

        store.put_if("member", entry("two"), false);
        assert!(store.get("member").is_none());

        store.put_if("admin", entry("replacement"), false);
        assert!(store.get("admin").is_none());

        store.put_if("admin", entry("three"), true);
        store.remove("admin");
        assert!(store.get("admin").is_none());
    }

    #[tokio::test]
    async fn concurrent_refreshes_do_not_consume_a_rotating_token_twice() {
        let store = Arc::new(TokenStore::default());
        store.put_if("admin", entry("single-use"), true);
        let ready = Arc::new(tokio::sync::Barrier::new(3));
        let consumed = Arc::new(AtomicUsize::new(0));
        let mut tasks = Vec::new();

        for _ in 0..2 {
            let store = store.clone();
            let ready = ready.clone();
            let consumed = consumed.clone();
            tasks.push(tokio::spawn(async move {
                ready.wait().await;
                let _guard = store.lock_refresh().await;
                let current = store.get("admin").unwrap();
                if current.access_token == "single-use" {
                    consumed.fetch_add(1, Ordering::SeqCst);
                    tokio::task::yield_now().await;
                    store.replace_if_current("admin", &current, entry("rotated"));
                }
            }));
        }
        ready.wait().await;
        for task in tasks {
            task.await.unwrap();
        }

        assert_eq!(consumed.load(Ordering::SeqCst), 1);
        assert!(store
            .get("admin")
            .is_some_and(|value| value == entry("rotated")));
    }
}
