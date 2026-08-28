//! Optional GitLab user directory for OIDC deployments.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use reqwest::StatusCode;
use serde::Deserialize;

use crate::auth::{OidcConfig, TokenEntry, TokenStore};

/// A user as presented to the space manager's user views.
#[derive(Debug, Clone)]
pub struct DirectoryUser {
    pub username: String,
    pub full_name: Option<String>,
    pub email: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UserRecord {
    username: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    state: String,
}

#[derive(Deserialize)]
struct TokenDiscovery {
    issuer: String,
    token_endpoint: String,
    #[serde(default)]
    token_endpoint_auth_methods_supported: Vec<String>,
}

#[derive(Deserialize)]
struct RefreshResponse {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
}

enum DirectorySelection {
    Pat {
        base_url: String,
        token: String,
    },
    Session {
        base_url: String,
        config: OidcConfig,
    },
}

enum DirectoryMode {
    Pat {
        token: String,
    },
    Session {
        config: OidcConfig,
        discovery: tokio::sync::OnceCell<TokenDiscovery>,
    },
}

#[derive(Debug)]
pub enum DirectoryError {
    ReauthenticationRequired,
    Forbidden,
    Request(String),
}

enum FetchError {
    Unauthorized,
    Forbidden,
    Request(String),
}

/// Fetches and briefly caches the GitLab user list.
pub struct OidcDirectory {
    base_url: String,
    mode: DirectoryMode,
    http: reqwest::Client,
    cache: Mutex<Option<(Instant, Vec<DirectoryUser>)>>,
}

const CACHE_TTL: Duration = Duration::from_secs(60);
const PAGE_SIZE: u32 = 100;
const REFRESH_EARLY_SECS: u64 = 120;

impl OidcDirectory {
    pub fn from_env() -> Option<Self> {
        let selection = select_mode(
            std::env::var("SB_OIDC_DIRECTORY_URL").ok(),
            std::env::var("SB_OIDC_DIRECTORY_TOKEN").ok(),
            OidcConfig::from_env(),
        )?;
        Self::from_selection(selection)
    }

    fn from_selection(selection: DirectorySelection) -> Option<Self> {
        let (base_url, mode) = match selection {
            DirectorySelection::Pat { base_url, token } => (base_url, DirectoryMode::Pat { token }),
            DirectorySelection::Session { base_url, config } => (
                base_url,
                DirectoryMode::Session {
                    config,
                    discovery: tokio::sync::OnceCell::new(),
                },
            ),
        };
        Some(Self {
            base_url,
            mode,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .ok()?,
            cache: Mutex::new(None),
        })
    }

    pub fn enabled() -> bool {
        Self::from_env().is_some()
    }

    pub fn uses_session_token(&self) -> bool {
        matches!(self.mode, DirectoryMode::Session { .. })
    }

    /// Active users, ordered by username. Cached for `CACHE_TTL`.
    pub async fn list_users(
        &self,
        username: Option<&str>,
        token_store: &TokenStore,
    ) -> Result<Vec<DirectoryUser>, DirectoryError> {
        match &self.mode {
            DirectoryMode::Pat { token } => self.list_with_pat(token).await,
            DirectoryMode::Session { .. } => {
                let username = username.ok_or(DirectoryError::ReauthenticationRequired)?;
                self.list_with_session(username, token_store).await
            }
        }
    }

    async fn list_with_pat(&self, token: &str) -> Result<Vec<DirectoryUser>, DirectoryError> {
        if let Some(users) = self.cached_users() {
            return Ok(users);
        }
        let users = self.fetch_all(token).await.map_err(|error| match error {
            FetchError::Forbidden => DirectoryError::Request(
                "directory request failed with status 403 Forbidden".to_string(),
            ),
            FetchError::Unauthorized => {
                DirectoryError::Request("directory request was unauthorized".to_string())
            }
            FetchError::Request(error) => DirectoryError::Request(error),
        })?;
        self.cache_users(&users);
        Ok(users)
    }

    async fn list_with_session(
        &self,
        username: &str,
        token_store: &TokenStore,
    ) -> Result<Vec<DirectoryUser>, DirectoryError> {
        if token_store.get(username).is_none() {
            return Err(DirectoryError::ReauthenticationRequired);
        }

        let _refresh_guard = token_store.lock_refresh().await;
        let mut entry = token_store
            .get(username)
            .ok_or(DirectoryError::ReauthenticationRequired)?;
        if refresh_before_expiry(entry.expires_at, now_secs()) {
            entry = self
                .refresh_or_reauthenticate(username, token_store, &entry)
                .await?;
        }
        if let Some(users) = self.cached_users() {
            return Ok(users);
        }

        let mut retried_after_unauthorized = false;
        loop {
            match self.fetch_all(&entry.access_token).await {
                Ok(users) => {
                    self.cache_users(&users);
                    return Ok(users);
                }
                Err(FetchError::Unauthorized) if !retried_after_unauthorized => {
                    entry = self
                        .refresh_or_reauthenticate(username, token_store, &entry)
                        .await?;
                    retried_after_unauthorized = true;
                }
                Err(FetchError::Unauthorized) => {
                    token_store.remove(username);
                    return Err(DirectoryError::ReauthenticationRequired);
                }
                Err(FetchError::Forbidden) => return Err(DirectoryError::Forbidden),
                Err(FetchError::Request(error)) => return Err(DirectoryError::Request(error)),
            }
        }
    }

    async fn refresh_or_reauthenticate(
        &self,
        username: &str,
        token_store: &TokenStore,
        entry: &TokenEntry,
    ) -> Result<TokenEntry, DirectoryError> {
        match self.refresh(entry).await {
            Ok(replacement) => token_store
                .replace_if_current(username, entry, replacement)
                .ok_or(DirectoryError::ReauthenticationRequired),
            Err(()) => {
                token_store.remove(username);
                Err(DirectoryError::ReauthenticationRequired)
            }
        }
    }

    async fn refresh(&self, entry: &TokenEntry) -> Result<TokenEntry, ()> {
        let DirectoryMode::Session { config, discovery } = &self.mode else {
            return Err(());
        };
        let refresh_token = entry.refresh_token.as_deref().ok_or(())?;
        let discovery = discovery
            .get_or_try_init(|| self.discover_token_endpoint(config))
            .await
            .map_err(|_| ())?;
        let mut form = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
        ];
        let use_secret_post = !config.client_secret.is_empty()
            && discovery
                .token_endpoint_auth_methods_supported
                .iter()
                .any(|method| method == "client_secret_post")
            && !discovery
                .token_endpoint_auth_methods_supported
                .iter()
                .any(|method| method == "client_secret_basic");

        let mut request = self.http.post(&discovery.token_endpoint);
        if config.client_secret.is_empty() {
            form.push(("client_id", config.client_id.as_str()));
        } else if use_secret_post {
            form.push(("client_id", config.client_id.as_str()));
            form.push(("client_secret", config.client_secret.as_str()));
        } else {
            request = request.basic_auth(&config.client_id, Some(&config.client_secret));
        }

        let response = request.form(&form).send().await.map_err(|_| ())?;
        if !response.status().is_success() {
            return Err(());
        }
        let token = response.json::<RefreshResponse>().await.map_err(|_| ())?;
        if token.access_token.is_empty() {
            return Err(());
        }
        Ok(TokenEntry {
            access_token: token.access_token,
            refresh_token: token.refresh_token.or_else(|| entry.refresh_token.clone()),
            expires_at: token
                .expires_in
                .map(|expires_in| now_secs().saturating_add(expires_in)),
        })
    }

    async fn discover_token_endpoint(&self, config: &OidcConfig) -> Result<TokenDiscovery, String> {
        let url = format!(
            "{}/.well-known/openid-configuration",
            config.issuer.trim_end_matches('/')
        );
        let mut discovery = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|_| "OIDC discovery request failed".to_string())?
            .error_for_status()
            .map_err(|_| "OIDC discovery request failed".to_string())?
            .json::<TokenDiscovery>()
            .await
            .map_err(|_| "OIDC discovery response was invalid".to_string())?;
        if crate::auth::oidc::canonical_issuer(&discovery.issuer)
            != crate::auth::oidc::canonical_issuer(&config.issuer)
        {
            return Err("OIDC discovery issuer did not match".to_string());
        }
        crate::auth::oidc::validate_endpoint("token_endpoint", &discovery.token_endpoint)
            .map_err(|_| "OIDC discovery token endpoint was invalid".to_string())?;
        discovery.token_endpoint =
            crate::auth::oidc::rewrite_endpoint(config, &discovery.token_endpoint);
        Ok(discovery)
    }

    fn cached_users(&self) -> Option<Vec<DirectoryUser>> {
        self.cache
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .filter(|(fetched_at, _)| fetched_at.elapsed() < CACHE_TTL)
            .map(|(_, users)| users.clone())
    }

    fn cache_users(&self, users: &[DirectoryUser]) {
        *self.cache.lock().unwrap_or_else(|error| error.into_inner()) =
            Some((Instant::now(), users.to_vec()));
    }

    async fn fetch_all(&self, token: &str) -> Result<Vec<DirectoryUser>, FetchError> {
        let mut users = Vec::new();
        let mut page: u32 = 1;
        loop {
            let url = format!(
                "{}/api/v4/users?per_page={}&page={}&active=true&blocked=false",
                self.base_url, PAGE_SIZE, page
            );
            let response = self
                .http
                .get(&url)
                .bearer_auth(token)
                .send()
                .await
                .map_err(|error| {
                    FetchError::Request(format!("directory request failed: {error}"))
                })?;
            match response.status() {
                StatusCode::UNAUTHORIZED => return Err(FetchError::Unauthorized),
                StatusCode::FORBIDDEN => return Err(FetchError::Forbidden),
                status if !status.is_success() => {
                    return Err(FetchError::Request(format!(
                        "directory request failed with status {status}"
                    )))
                }
                _ => {}
            }
            let records: Vec<UserRecord> = response.json().await.map_err(|error| {
                FetchError::Request(format!("directory response was not JSON: {error}"))
            })?;
            let record_count = records.len();
            users.extend(
                records
                    .into_iter()
                    .filter(|record| record.state == "active")
                    .map(|record| DirectoryUser {
                        username: record.username,
                        full_name: record.name,
                        email: record.email,
                    }),
            );
            if record_count < PAGE_SIZE as usize {
                break;
            }
            page += 1;
        }
        users.sort_by(|a, b| a.username.cmp(&b.username));
        Ok(users)
    }
}

fn select_mode(
    directory_url: Option<String>,
    directory_token: Option<String>,
    oidc_config: Option<OidcConfig>,
) -> Option<DirectorySelection> {
    if let Some(token) = directory_token.filter(|token| !token.is_empty()) {
        let base_url = directory_url?.trim_end_matches('/').to_string();
        if base_url.is_empty() {
            return None;
        }
        return Some(DirectorySelection::Pat { base_url, token });
    }

    let config = oidc_config?;
    let base_url = directory_url
        .map(|url| url.trim().trim_end_matches('/').to_string())
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| config.issuer.trim_end_matches('/').to_string());
    let base_url = crate::auth::oidc::rewrite_endpoint(&config, &base_url)
        .trim_end_matches('/')
        .to_string();
    Some(DirectorySelection::Session { base_url, config })
}

fn refresh_before_expiry(expires_at: Option<u64>, now: u64) -> bool {
    expires_at.is_some_and(|expires_at| expires_at.saturating_sub(now) <= REFRESH_EARLY_SECS)
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::Form;
    use axum::http::HeaderMap;
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn config() -> OidcConfig {
        OidcConfig {
            issuer: "https://gitlab.example/".to_string(),
            client_id: "silverbullet".to_string(),
            client_secret: "secret".to_string(),
            redirect_uri: "https://wiki.example/.auth/oidc/callback".to_string(),
            force_http: false,
            force_host: None,
            disable_pkce: false,
        }
    }

    #[test]
    fn refresh_decision_is_two_minutes_before_expiry() {
        assert!(!refresh_before_expiry(None, 1_000));
        assert!(!refresh_before_expiry(Some(1_121), 1_000));
        assert!(refresh_before_expiry(Some(1_120), 1_000));
        assert!(refresh_before_expiry(Some(999), 1_000));
    }

    #[test]
    fn directory_mode_prefers_pat_then_session_then_none() {
        assert!(matches!(
            select_mode(
                Some("https://directory.example/".to_string()),
                Some("pat".to_string()),
                Some(config()),
            ),
            Some(DirectorySelection::Pat { base_url, .. })
                if base_url == "https://directory.example"
        ));
        assert!(select_mode(None, Some("pat".to_string()), Some(config())).is_none());
        assert!(matches!(
            select_mode(None, None, Some(config())),
            Some(DirectorySelection::Session { base_url, .. })
                if base_url == "https://gitlab.example"
        ));
        assert!(select_mode(None, None, None).is_none());

        let mut rewritten = config();
        rewritten.force_http = true;
        rewritten.force_host = Some("gitlab.internal:8080".to_string());
        assert!(matches!(
            select_mode(
                Some("https://directory.example/".to_string()),
                None,
                Some(rewritten),
            ),
            Some(DirectorySelection::Session { base_url, .. })
                if base_url == "http://gitlab.internal:8080"
        ));
    }

    #[tokio::test]
    async fn concurrent_directory_requests_refresh_single_use_token_once() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let discovery_issuer = base_url.clone();
        let discovery_token_endpoint = format!("{base_url}/oauth/token");
        let refreshes = Arc::new(AtomicUsize::new(0));
        let refreshes_for_route = refreshes.clone();
        let user_requests = Arc::new(AtomicUsize::new(0));
        let user_requests_for_route = user_requests.clone();

        let provider = Router::new()
            .route(
                "/.well-known/openid-configuration",
                get(move || {
                    let issuer = discovery_issuer.clone();
                    let token_endpoint = discovery_token_endpoint.clone();
                    async move {
                        Json(json!({
                            "issuer": issuer,
                            "token_endpoint": token_endpoint,
                            "token_endpoint_auth_methods_supported": ["client_secret_post"],
                        }))
                    }
                }),
            )
            .route(
                "/oauth/token",
                post(move |Form(form): Form<HashMap<String, String>>| {
                    let refreshes = refreshes_for_route.clone();
                    async move {
                        let attempt = refreshes.fetch_add(1, Ordering::SeqCst);
                        if attempt == 0
                            && form.get("grant_type").map(String::as_str) == Some("refresh_token")
                            && form.get("refresh_token").map(String::as_str) == Some("refresh-one")
                            && form.get("client_id").map(String::as_str) == Some("silverbullet")
                            && form.get("client_secret").map(String::as_str) == Some("secret")
                        {
                            Json(json!({
                                "access_token": "access-two",
                                "refresh_token": "refresh-two",
                                "expires_in": 3600,
                            }))
                            .into_response()
                        } else {
                            StatusCode::BAD_REQUEST.into_response()
                        }
                    }
                }),
            )
            .route(
                "/api/v4/users",
                get(move |headers: HeaderMap| {
                    let user_requests = user_requests_for_route.clone();
                    async move {
                        user_requests.fetch_add(1, Ordering::SeqCst);
                        if headers
                            .get("authorization")
                            .and_then(|value| value.to_str().ok())
                            != Some("Bearer access-two")
                        {
                            return StatusCode::UNAUTHORIZED.into_response();
                        }
                        Json(json!([{
                            "username": "alice",
                            "name": "Alice",
                            "email": "alice@example.com",
                            "state": "active",
                        }]))
                        .into_response()
                    }
                }),
            );
        let provider_task = tokio::spawn(async move {
            axum::serve(listener, provider).await.unwrap();
        });

        let mut oidc = config();
        oidc.issuer = base_url.clone();
        let directory = Arc::new(
            OidcDirectory::from_selection(DirectorySelection::Session {
                base_url,
                config: oidc,
            })
            .unwrap(),
        );
        let store = Arc::new(TokenStore::default());
        store.put_for_test(
            "admin",
            TokenEntry {
                access_token: "access-one".to_string(),
                refresh_token: Some("refresh-one".to_string()),
                expires_at: None,
            },
        );

        let first = directory.list_users(Some("admin"), &store);
        let second = directory.list_users(Some("admin"), &store);
        let (first, second) = tokio::join!(first, second);

        assert_eq!(first.unwrap().len(), 1);
        assert_eq!(second.unwrap().len(), 1);
        assert_eq!(refreshes.load(Ordering::SeqCst), 1);
        // The old access token receives one 401, then the rotated access token
        // succeeds. The second caller consumes the cache, not either token.
        assert_eq!(user_requests.load(Ordering::SeqCst), 2);
        assert!(store.get("admin").is_some_and(|entry| {
            entry.access_token == "access-two"
                && entry.refresh_token.as_deref() == Some("refresh-two")
        }));
        provider_task.abort();
    }
}
