//! Optional Authentik user-directory client for OIDC deployments.
//!
//! In OIDC mode SilverBullet has no account store of its own — identities live
//! in Authentik. The space manager's member picker and Users tab are backed by
//! `GET /api/users`, which is empty unless this client is configured. When
//! `SB_OIDC_DIRECTORY_URL` and `SB_OIDC_DIRECTORY_TOKEN` are both set, the
//! server pulls the (active) user list from Authentik's REST API and serves it
//! through the same endpoint, so an administrator can grant space membership
//! to any Authentik user by username — the same `preferred_username` the OIDC
//! login records. Authorization stays entirely in SilverBullet; Authentik is
//! only the directory of record.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;

/// A user as presented to the space manager's user views.
#[derive(Debug, Clone)]
pub struct DirectoryUser {
    pub username: String,
    pub full_name: Option<String>,
    pub email: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UsersPage {
    pagination: Pagination,
    results: Vec<UserRecord>,
}

#[derive(Debug, Deserialize)]
struct Pagination {
    /// Next page number, or `null` on the last page.
    next: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct UserRecord {
    username: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    is_active: bool,
    /// `internal` / `external` are real people; the `*_service_account`
    /// variants are Authentik machinery (outposts, client-credentials apps)
    /// that can never complete an interactive login.
    #[serde(default)]
    r#type: String,
}

/// Fetches and briefly caches the Authentik user list. Constructed only when
/// both `SB_OIDC_DIRECTORY_URL` and `SB_OIDC_DIRECTORY_TOKEN` are set; absent
/// otherwise, keeping the admin API on its existing account-store behavior.
pub struct OidcDirectory {
    base_url: String,
    token: String,
    http: reqwest::Client,
    cache: Mutex<Option<(Instant, Vec<DirectoryUser>)>>,
}

/// How long a directory listing is reused before Authentik is asked again.
const CACHE_TTL: Duration = Duration::from_secs(60);
const PAGE_SIZE: u32 = 200;

impl OidcDirectory {
    pub fn from_env() -> Option<Self> {
        let base_url = std::env::var("SB_OIDC_DIRECTORY_URL").ok()?;
        let token = std::env::var("SB_OIDC_DIRECTORY_TOKEN").ok()?;
        let base_url = base_url.trim_end_matches('/').to_string();
        if base_url.is_empty() || token.is_empty() {
            return None;
        }
        Some(Self {
            base_url,
            token,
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

    /// Active users, ordered by username. Cached for `CACHE_TTL`.
    pub async fn list_users(&self) -> Result<Vec<DirectoryUser>, String> {
        if let Some((fetched_at, users)) = self.cache.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        {
            if fetched_at.elapsed() < CACHE_TTL {
                return Ok(users.clone());
            }
        }
        let users = self.fetch_all().await?;
        *self.cache.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), users.clone()));
        Ok(users)
    }

    async fn fetch_all(&self) -> Result<Vec<DirectoryUser>, String> {
        let mut users = Vec::new();
        let mut page: Option<u32> = Some(1);
        while let Some(page_number) = page {
            let url = format!(
                "{}/api/v3/core/users/?page_size={}&ordering=username&page={}",
                self.base_url, PAGE_SIZE, page_number
            );
            let response = self
                .http
                .get(&url)
                .bearer_auth(&self.token)
                .send()
                .await
                .map_err(|e| format!("directory request failed: {e}"))?
                .error_for_status()
                .map_err(|e| format!("directory request failed: {e}"))?;
            let body: UsersPage = response
                .json()
                .await
                .map_err(|e| format!("directory response was not JSON: {e}"))?;
            users.extend(
                body.results
                    .into_iter()
                    .filter(|record| {
                        record.is_active
                            && record.r#type != "service_account"
                            && record.r#type != "internal_service_account"
                    })
                    .map(|record| DirectoryUser {
                        username: record.username,
                        full_name: record.name,
                        email: record.email,
                    }),
            );
            // Authentik's PageNumberPagination reports the next page *number*,
            // with `0` (not `null`) marking the last page.
            page = body.pagination.next.filter(|next| *next > 0);
        }
        Ok(users)
    }
}
