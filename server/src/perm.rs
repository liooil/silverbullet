//! POSIX-style permission enforcement for proxy-authenticated requests.
//!
//! The Traefik/Authentik layer in front authenticates the request and forwards
//! the verified username in an identity header (default
//! `X-Authentik-Username`). The server trusts that header (see
//! [`crate::auth::header_authorizer::HeaderAuthorizer`]) and, when enabled via
//! `SB_TRUSTED_PROXY_AUTH=1`, enforces classic POSIX permission bits on the
//! underlying files: the request identity resolves to a Linux uid through
//! `SB_TRUSTED_PROXY_UID_MAP`, and the file's owner/other bits decide whether
//! the operation is allowed. Anonymous requests (no header) are treated as the
//! POSIX "other" identity.
//!
//! Additive by design: when `SB_TRUSTED_PROXY_AUTH` is unset this module is
//! inert and the server behaves exactly like upstream.

use std::collections::HashMap;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::auth::Actor;

/// Whether proxy-header auth + permission enforcement is enabled.
pub fn proxy_auth_enabled() -> bool {
    std::env::var("SB_TRUSTED_PROXY_AUTH").as_deref() == Ok("1")
}

/// Resolves request identities to Linux uids and checks POSIX bits.
pub struct PermissionChecker {
    /// username -> uid mapping from `SB_TRUSTED_PROXY_UID_MAP="name:uid,..."`.
    uid_map: HashMap<String, u32>,
    /// Absolute space folder path; file paths are joined against it.
    folder: PathBuf,
}

impl PermissionChecker {
    /// Build from the environment; returns `None` when proxy auth is disabled.
    pub fn from_env(folder: &str) -> Option<Arc<Self>> {
        if !proxy_auth_enabled() {
            return None;
        }
        let mut uid_map = HashMap::new();
        if let Ok(map) = std::env::var("SB_TRUSTED_PROXY_UID_MAP") {
            for pair in map.split(',') {
                if let Some((name, uid)) = pair.split_once(':') {
                    if let Ok(uid) = uid.trim().parse::<u32>() {
                        uid_map.insert(name.trim().to_string(), uid);
                    }
                }
            }
        }
        Some(Arc::new(Self {
            uid_map,
            folder: PathBuf::from(folder),
        }))
    }

    /// The resolved uid for a request identity; `None` = anonymous / "other".
    fn identity_uid(&self, actor: &Actor) -> Option<u32> {
        actor
            .username
            .as_deref()
            .and_then(|name| self.uid_map.get(name).copied())
    }

    /// Read permission for `path` (relative to the space folder).
    pub fn check_read(&self, actor: &Actor, path: &str) -> Result<(), ()> {
        self.check(actor, path, /*read=*/ true)
    }

    /// Write permission for `path`.
    pub fn check_write(&self, actor: &Actor, path: &str) -> Result<(), ()> {
        self.check(actor, path, /*read=*/ false)
    }

    /// POSIX check for a path: every ancestor directory needs execute bit for
    /// the resolved identity; the target itself needs read (4) or write (2).
    /// Missing targets are allowed through so the caller produces the usual
    /// 404 (a forbidden check on a nonexistent file is indistinguishable).
    fn check(&self, actor: &Actor, path: &str, read: bool) -> Result<(), ()> {
        let uid = self.identity_uid(actor);
        let full = self.folder.join(path);

        // Ancestor directories must be traversable (execute bit).
        let rel_parent = full
            .parent()
            .unwrap_or(&full)
            .strip_prefix(&self.folder)
            .unwrap_or(Path::new(""));
        let mut cur = self.folder.clone();
        for comp in rel_parent.components() {
            cur.push(comp.as_os_str());
            match std::fs::metadata(&cur) {
                Ok(m) if m.is_dir() => {
                    if !perm_allows(&m, uid, 0o001) {
                        return Err(());
                    }
                }
                // A missing ancestor means the target can't exist; let the
                // caller produce a 404 rather than guessing a 403.
                _ => return Ok(()),
            }
        }

        match std::fs::metadata(&full) {
            Ok(m) => {
                let mask = if read { 0o004 } else { 0o002 };
                if perm_allows(&m, uid, mask) {
                    Ok(())
                } else {
                    Err(())
                }
            }
            Err(_) => Ok(()),
        }
    }
}

/// POSIX bit check: owner bits when `uid` matches the file owner (group check
/// intentionally skipped in v1 — single-user homelab), otherwise "other" bits.
fn perm_allows(meta: &std::fs::Metadata, uid: Option<u32>, mask: u32) -> bool {
    let mode = meta.permissions().mode();
    let bits = match uid {
        Some(u) if u == meta.uid() => (mode & 0o700) >> 6,
        _ => mode & 0o007,
    };
    bits & mask != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Actor;
    use std::os::unix::fs::PermissionsExt;

    fn actor(name: Option<&str>) -> Actor {
        Actor {
            username: name.map(str::to_string),
            full_name: None,
            email: None,
        }
    }

    fn checker(dir: &std::path::Path) -> PermissionChecker {
        let mut map = HashMap::new();
        map.insert("liooil".to_string(), 1000);
        PermissionChecker {
            uid_map: map,
            folder: dir.to_path_buf(),
        }
    }

    #[test]
    fn owner_bits_apply_to_matching_uid() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pub.md");
        std::fs::write(&file, b"x").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let c = checker(dir.path());
        assert!(c.check_read(&actor(Some("liooil")), "pub.md").is_ok());
        assert!(c.check_write(&actor(Some("liooil")), "pub.md").is_ok());
    }

    #[test]
    fn other_bits_apply_to_anonymous_and_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pub.md");
        std::fs::write(&file, b"x").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let c = checker(dir.path());
        // anonymous = other: readable, not writable
        assert!(c.check_read(&actor(None), "pub.md").is_ok());
        assert!(c.check_write(&actor(None), "pub.md").is_err());
        // unknown user also falls back to other
        assert!(c.check_read(&actor(Some("alice")), "pub.md").is_ok());
        assert!(c.check_write(&actor(Some("alice")), "pub.md").is_err());
    }

    #[test]
    fn private_file_denies_anonymous_but_allows_owner() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("liooil");
        std::fs::create_dir(&sub).unwrap();
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o700)).unwrap();
        let file = sub.join("homelab.md");
        std::fs::write(&file, b"secret").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let c = checker(dir.path());
        // owner (uid 1000) can read/write
        assert!(c.check_read(&actor(Some("liooil")), "liooil/homelab.md").is_ok());
        assert!(c.check_write(&actor(Some("liooil")), "liooil/homelab.md").is_ok());
        // anonymous blocked by the directory's execute bit
        assert!(c.check_read(&actor(None), "liooil/homelab.md").is_err());
        // unknown user blocked too
        assert!(c.check_read(&actor(Some("alice")), "liooil/homelab.md").is_err());
    }

    #[test]
    fn missing_file_is_allowed_for_downstream_404() {
        let dir = tempfile::tempdir().unwrap();
        let c = checker(dir.path());
        assert!(c.check_read(&actor(None), "nope.md").is_ok());
    }
}
