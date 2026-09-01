//! Self-contained OpenID Connect authorization-code flow for account-managed
//! servers. The browser round trip is stateless: the return path, PKCE
//! verifier, and nonce live in a short-lived HS256-signed `state` value.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::{Query, State};
use axum::http::{header, uri::Authority, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use jsonwebtoken::jwk::{AlgorithmParameters, Jwk, JwkSet, KeyOperations, PublicKeyUse};
use jsonwebtoken::{
    decode, decode_header, encode, Algorithm, DecodingKey, EncodingKey, Header, Validation,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::auth::authenticator::Authenticator;
use crate::auth::cookie::{
    auth_cookie_name, cookie_value, is_secure_request, request_host, set_cookie_value,
    CookieOptions,
};
use crate::auth::login::SESSION_EXPIRY_SECS;
use crate::state::ServerState;

const STATE_TTL_SECS: u64 = 60 * 60;
const STATE_KEY_CONTEXT: &[u8] = b"oidc-state-v1";
const ID_TOKEN_LEEWAY_SECS: u64 = 10 * 60;
const MAX_TOKEN_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_TOKEN_ERROR_BYTES: usize = 4 * 1024;

/// Environment-backed OIDC relying-party configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OidcConfig {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: String,
    pub redirect_uri: String,
    /// Rewrite every discovered provider endpoint to `http` (for HTTP-only
    /// providers — e.g. an internal GitLab whose discovery document
    /// advertises `https` endpoints that are not actually reachable).
    pub force_http: bool,
    /// Override the authority (host[:port]) of every discovered provider
    /// endpoint. Lets the *browser* reach the provider via a stable IP even
    /// while DNS is being migrated (e.g. gitlab.bxplc.cn resolving to the new
    /// server for the browser while the OAuth app only exists on the old one).
    pub force_host: Option<String>,
    /// Disable PKCE (RFC 7636) for providers whose token endpoint rejects the
    /// code verifier even when the challenge round-tripped (seen with some
    /// GitLab/Doorkeeper versions). Only for confidential clients.
    pub disable_pkce: bool,
    /// Additional browser authorities allowed when deriving a redirect URI
    /// from the request host. The authority in `redirect_uri` is always
    /// allowed; this list is required for alternate entry points such as an
    /// IP address or a second domain.
    pub redirect_hosts: Vec<String>,
}

impl OidcConfig {
    /// OIDC mode activates only when both issuer and client id are non-empty.
    /// The remaining values are checked when a login is attempted so this
    /// method can retain the documented two-variable activation rule.
    pub fn from_env() -> Option<Self> {
        let issuer = nonempty_env("SB_OIDC_ISSUER")?;
        let client_id = nonempty_env("SB_OIDC_CLIENT_ID")?;
        Some(Self {
            issuer,
            client_id,
            client_secret: std::env::var("SB_OIDC_CLIENT_SECRET").unwrap_or_default(),
            redirect_uri: std::env::var("SB_OIDC_REDIRECT_URI")
                .unwrap_or_default()
                .trim()
                .to_string(),
            force_http: matches!(
                std::env::var("SB_OIDC_FORCE_HTTP")
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase()
                    .as_str(),
                "1" | "true" | "yes" | "on"
            ),
            force_host: nonempty_env("SB_OIDC_FORCE_HOST"),
            disable_pkce: matches!(
                std::env::var("SB_OIDC_DISABLE_PKCE")
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase()
                    .as_str(),
                "1" | "true" | "yes" | "on"
            ),
            redirect_hosts: std::env::var("SB_OIDC_REDIRECT_HOSTS")
                .unwrap_or_default()
                .split(|character: char| character == ',' || character.is_ascii_whitespace())
                .map(str::trim)
                .filter(|host| !host.is_empty())
                .map(str::to_string)
                .collect(),
        })
    }
}

fn nonempty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// The browser-facing authority (host[:port]) of the current request,
/// preferring `X-Forwarded-Host` (set by the FRP vhost proxy) over the `Host`
/// header. Both access entry points — the IP and the domain — keep their own
/// login plane: endpoints and the redirect URI are rewritten to the host the
/// user actually started from.
fn browser_host(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-forwarded-host")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|host| !host.is_empty())
        .map(str::to_string)
        .or_else(|| {
            let host = request_host(headers);
            (!host.is_empty()).then_some(host)
        })
}

/// Whether the two OIDC activation variables are configured.
pub fn oidc_enabled() -> bool {
    nonempty_env("SB_OIDC_ISSUER").is_some() && nonempty_env("SB_OIDC_CLIENT_ID").is_some()
}

#[derive(Debug, thiserror::Error)]
pub enum OidcError {
    #[error("invalid OIDC configuration: {0}")]
    InvalidConfiguration(String),
    #[error("OIDC provider request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("OIDC provider token exchange failed ({status}): {body}")]
    TokenExchange { status: u16, body: String },
    #[error("OIDC JWT validation failed: {0}")]
    Jwt(#[from] jsonwebtoken::errors::Error),
    #[error("invalid OIDC state: {0}")]
    InvalidState(&'static str),
    #[error("invalid OIDC response: {0}")]
    InvalidResponse(&'static str),
    #[error("could not obtain secure random bytes")]
    Random,
}

#[derive(Clone, Debug, Deserialize)]
struct DiscoveryDocument {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    #[serde(default)]
    userinfo_endpoint: Option<String>,
    #[serde(default)]
    token_endpoint_auth_methods_supported: Vec<String>,
    #[serde(default)]
    end_session_endpoint: Option<String>,
}

/// OIDC client plus the existing SilverBullet session issuer. Discovery is
/// fetched lazily and cached for the lifetime of this server state.
pub struct OidcClient {
    config: OidcConfig,
    authenticator: Arc<Authenticator>,
    state_key: Vec<u8>,
    http: reqwest::Client,
    discovery: tokio::sync::OnceCell<DiscoveryDocument>,
}

impl OidcClient {
    pub fn new(config: OidcConfig, authenticator: Arc<Authenticator>) -> Self {
        let state_key = authenticator.derive_key(STATE_KEY_CONTEXT);
        Self {
            config,
            authenticator,
            state_key,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            discovery: tokio::sync::OnceCell::new(),
        }
    }

    async fn discovery(&self) -> Result<&DiscoveryDocument, OidcError> {
        self.discovery
            .get_or_try_init(|| async {
                let issuer = self.config.issuer.trim_end_matches('/');
                let url = format!("{issuer}/.well-known/openid-configuration");
                let mut document = self
                    .http
                    .get(&url)
                    .send()
                    .await?
                    .error_for_status()?
                    .json::<DiscoveryDocument>()
                    .await?;
                if canonical_issuer(&document.issuer) != canonical_issuer(&self.config.issuer) {
                    return Err(OidcError::InvalidConfiguration(format!(
                        "discovery issuer {} does not match SB_OIDC_ISSUER {}",
                        document.issuer, self.config.issuer
                    )));
                }
                validate_endpoint("authorization_endpoint", &document.authorization_endpoint)?;
                validate_endpoint("token_endpoint", &document.token_endpoint)?;
                validate_endpoint("jwks_uri", &document.jwks_uri)?;
                if let Some(endpoint) = document.userinfo_endpoint.as_deref() {
                    validate_endpoint("userinfo_endpoint", endpoint)?;
                }
                if let Some(endpoint) = document.end_session_endpoint.as_deref() {
                    validate_endpoint("end_session_endpoint", endpoint)?;
                }
                if self.config.force_http {
                    document.authorization_endpoint = force_http(&document.authorization_endpoint);
                    document.token_endpoint = force_http(&document.token_endpoint);
                    document.jwks_uri = force_http(&document.jwks_uri);
                    if let Some(endpoint) = document.userinfo_endpoint.as_deref() {
                        document.userinfo_endpoint = Some(force_http(endpoint));
                    }
                    if let Some(endpoint) = document.end_session_endpoint.as_deref() {
                        document.end_session_endpoint = Some(force_http(endpoint));
                    }
                }
                if let Some(host) = self.config.force_host.as_deref() {
                    document.authorization_endpoint =
                        force_host(&document.authorization_endpoint, host);
                    document.token_endpoint = force_host(&document.token_endpoint, host);
                    document.jwks_uri = force_host(&document.jwks_uri, host);
                    if let Some(endpoint) = document.userinfo_endpoint.as_deref() {
                        document.userinfo_endpoint = Some(force_host(endpoint, host));
                    }
                    if let Some(endpoint) = document.end_session_endpoint.as_deref() {
                        document.end_session_endpoint = Some(force_host(endpoint, host));
                    }
                }
                Ok(document)
            })
            .await
    }

    /// Build the provider authorization URL after cached discovery. `host` is
    /// only used for the browser-facing callback URI; provider endpoints stay
    /// anchored to the configured issuer (and optional force-host override).
    pub async fn authorize_url(
        &self,
        return_to: &str,
        host: Option<&str>,
    ) -> Result<String, OidcError> {
        self.validate_login_config()?;
        let discovery = self.discovery().await?;
        let verifier = if self.config.disable_pkce {
            String::new()
        } else {
            random_urlsafe(32)?
        };
        let nonce = random_urlsafe(24)?;
        let challenge = if verifier.is_empty() {
            String::new()
        } else {
            pkce_challenge(&verifier)
        };
        let redirect_uri = self.redirect_uri_for(host);
        let state = self.sign_state(
            &safe_return_to(return_to),
            &verifier,
            &nonce,
            now_secs().saturating_add(STATE_TTL_SECS),
            &redirect_uri,
        )?;
        self.build_authorize_url(
            &discovery.authorization_endpoint,
            &state,
            &challenge,
            &nonce,
            &redirect_uri,
        )
    }

    fn validate_login_config(&self) -> Result<(), OidcError> {
        if self.config.redirect_uri.is_empty() {
            return Err(OidcError::InvalidConfiguration(
                "SB_OIDC_REDIRECT_URI is required".to_string(),
            ));
        }
        validate_endpoint("SB_OIDC_REDIRECT_URI", &self.config.redirect_uri)?;
        if self.config.disable_pkce && self.config.client_secret.is_empty() {
            return Err(OidcError::InvalidConfiguration(
                "SB_OIDC_DISABLE_PKCE requires SB_OIDC_CLIENT_SECRET".to_string(),
            ));
        }
        if self
            .config
            .redirect_hosts
            .iter()
            .any(|host| normalize_authority(host).is_none())
        {
            return Err(OidcError::InvalidConfiguration(
                "SB_OIDC_REDIRECT_HOSTS must contain valid host[:port] authorities".to_string(),
            ));
        }
        if let Some(host) = self.config.force_host.as_deref() {
            if normalize_authority(host).is_none() {
                return Err(OidcError::InvalidConfiguration(
                    "SB_OIDC_FORCE_HOST must be a valid host[:port] authority".to_string(),
                ));
            }
        }
        Ok(())
    }

    fn build_authorize_url(
        &self,
        authorization_endpoint: &str,
        state: &str,
        challenge: &str,
        nonce: &str,
        redirect_uri: &str,
    ) -> Result<String, OidcError> {
        let mut url = reqwest::Url::parse(authorization_endpoint).map_err(|error| {
            OidcError::InvalidConfiguration(format!("invalid authorization_endpoint: {error}"))
        })?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &self.config.client_id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", "openid profile")
            .append_pair("state", state)
            .append_pair("nonce", nonce);
        if !challenge.is_empty() {
            url.query_pairs_mut()
                .append_pair("code_challenge", challenge)
                .append_pair("code_challenge_method", "S256");
        }
        Ok(url.into())
    }

    fn sign_state(
        &self,
        return_to: &str,
        code_verifier: &str,
        nonce: &str,
        exp: u64,
        redirect_uri: &str,
    ) -> Result<String, OidcError> {
        let claims = StateClaims {
            return_to: safe_return_to(return_to),
            code_verifier: code_verifier.to_string(),
            nonce: nonce.to_string(),
            redirect_uri: redirect_uri.to_string(),
            exp: exp as usize,
        };
        Ok(encode(
            &Header::new(Algorithm::HS256),
            &claims,
            &EncodingKey::from_secret(&self.state_key),
        )?)
    }

    fn verify_state(
        &self,
        state: &str,
        expected_redirect_uri: &str,
    ) -> Result<StateClaims, OidcError> {
        let result = decode::<StateClaims>(
            state,
            &DecodingKey::from_secret(&self.state_key),
            &Validation::new(Algorithm::HS256),
        );
        let claims = match result {
            Ok(decoded) => decoded.claims,
            Err(error) => {
                let mut no_exp = Validation::new(Algorithm::HS256);
                no_exp.validate_exp = false;
                let exp = decode::<StateClaims>(
                    state,
                    &DecodingKey::from_secret(&self.state_key),
                    &no_exp,
                )
                .ok()
                .map(|decoded| decoded.claims.exp);
                tracing::warn!(
                    "OIDC state rejected: {error} (exp={exp:?}, now={}, ttl_secs={STATE_TTL_SECS})",
                    now_secs()
                );
                return Err(error.into());
            }
        };
        if safe_return_to(&claims.return_to) != claims.return_to {
            return Err(OidcError::InvalidState("invalid return path"));
        }
        if claims.code_verifier.is_empty() {
            if !self.config.disable_pkce {
                return Err(OidcError::InvalidState("invalid PKCE verifier"));
            }
        } else if !valid_pkce_verifier(&claims.code_verifier) {
            return Err(OidcError::InvalidState("invalid PKCE verifier"));
        }
        if claims.nonce.is_empty() || claims.nonce.len() > 256 {
            return Err(OidcError::InvalidState("invalid nonce"));
        }
        if !claims.redirect_uri.is_empty() && claims.redirect_uri != expected_redirect_uri {
            return Err(OidcError::InvalidState(
                "redirect_uri changed since the login was started (configuration was modified mid-flow)",
            ));
        }
        Ok(claims)
    }

    /// Verify state, exchange the authorization code, and validate the signed
    /// ID token against the provider's JWKS. `host` pins the redirect URI to
    /// the browser entry point (see `browser_host`).
    pub async fn handle_callback(
        &self,
        code: &str,
        state: &str,
        host: Option<&str>,
    ) -> Result<OidcCallback, OidcError> {
        self.validate_login_config()?;
        if code.is_empty() {
            return Err(OidcError::InvalidResponse("authorization code is empty"));
        }
        let redirect_uri = self.redirect_uri_for(host);
        let state = self.verify_state(state, &redirect_uri)?;
        let discovery = self.discovery().await?;
        let (id_token, access_token) = self
            .exchange_code(code, &state.code_verifier, discovery, &redirect_uri)
            .await?;
        let claims = self
            .verify_id_token(&id_token, &state.nonce, discovery)
            .await?;
        let username = self
            .resolve_username(&claims, discovery, &access_token)
            .await?;
        Ok(OidcCallback {
            username,
            return_to: state.return_to,
            id_token,
        })
    }

    async fn exchange_code(
        &self,
        code: &str,
        verifier: &str,
        discovery: &DiscoveryDocument,
        redirect_uri: &str,
    ) -> Result<(String, String), OidcError> {
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
        ];
        if !verifier.is_empty() {
            form.push(("code_verifier", verifier));
        }

        let use_secret_post = !self.config.client_secret.is_empty()
            && discovery
                .token_endpoint_auth_methods_supported
                .iter()
                .any(|method| method == "client_secret_post")
            && !discovery
                .token_endpoint_auth_methods_supported
                .iter()
                .any(|method| method == "client_secret_basic");

        let mut request = self.http.post(&discovery.token_endpoint);
        if self.config.client_secret.is_empty() {
            form.push(("client_id", self.config.client_id.as_str()));
        } else if use_secret_post {
            form.push(("client_id", self.config.client_id.as_str()));
            form.push(("client_secret", self.config.client_secret.as_str()));
        } else {
            request = request.basic_auth(&self.config.client_id, Some(&self.config.client_secret));
        }

        let response = request.form(&form).send().await?;
        let status = response.status();
        let body_text = read_response_text(
            response,
            if status.is_success() {
                MAX_TOKEN_RESPONSE_BYTES
            } else {
                MAX_TOKEN_ERROR_BYTES
            },
        )
        .await;
        if !status.is_success() {
            return Err(OidcError::TokenExchange {
                status: status.as_u16(),
                body: body_text,
            });
        }
        let token: TokenResponse = serde_json::from_str(&body_text)
            .map_err(|_| OidcError::InvalidResponse("token response was not valid JSON"))?;
        if token.id_token.is_empty() {
            return Err(OidcError::InvalidResponse(
                "token response did not contain an ID token",
            ));
        }
        Ok((token.id_token, token.access_token))
    }

    async fn verify_id_token(
        &self,
        id_token: &str,
        expected_nonce: &str,
        discovery: &DiscoveryDocument,
    ) -> Result<IdTokenClaims, OidcError> {
        let header = decode_header(id_token)?;
        if !supported_signature_algorithm(header.alg) {
            return Err(OidcError::InvalidResponse(
                "unsupported ID-token signing algorithm",
            ));
        }

        let jwks = self
            .http
            .get(&discovery.jwks_uri)
            .send()
            .await?
            .error_for_status()?
            .json::<JwkSet>()
            .await?;
        let jwk = select_jwk(&jwks, header.kid.as_deref(), header.alg)?;
        let key = DecodingKey::from_jwk(jwk)?;
        let claims = decode_id_token(
            id_token,
            &key,
            header.alg,
            &self.config.client_id,
            &discovery.issuer,
        )?;

        let Some(nonce) = claims.nonce.as_deref() else {
            return Err(OidcError::InvalidResponse("ID token omitted nonce"));
        };
        if !crate::auth::config::constant_time_eq(nonce.as_bytes(), expected_nonce.as_bytes()) {
            return Err(OidcError::InvalidResponse("ID-token nonce mismatch"));
        }
        if (claims.aud.len() > 1 || claims.azp.is_some())
            && claims.azp.as_deref() != Some(self.config.client_id.as_str())
        {
            return Err(OidcError::InvalidResponse(
                "ID-token authorized party mismatch",
            ));
        }
        username_from_claims(&claims).inspect(|username| {
            tracing::info!(
                "OIDC ID token accepted: username={username}, sub={}, preferred_username={:?}, nickname={:?}, name={:?}",
                claims.sub,
                claims.preferred_username,
                claims.nickname,
                claims.name
            );
        })?;
        Ok(claims)
    }

    /// Upgrade the username from the (often sparse) ID token claims using the
    /// provider's userinfo endpoint, when advertised and an access token was
    /// returned. Falls back to the ID-token username on any failure; the
    /// userinfo `sub` must match the ID token's `sub`.
    async fn resolve_username(
        &self,
        claims: &IdTokenClaims,
        discovery: &DiscoveryDocument,
        access_token: &str,
    ) -> Result<String, OidcError> {
        let from_id_token = username_from_claims(claims)?;
        let Some(endpoint) = discovery.userinfo_endpoint.as_deref() else {
            return Ok(from_id_token);
        };
        if access_token.is_empty() {
            return Ok(from_id_token);
        }
        let userinfo = match self
            .http
            .get(endpoint)
            .bearer_auth(access_token)
            .send()
            .await
        {
            Ok(response) => match response.error_for_status() {
                Ok(response) => response.json::<UserInfoClaims>().await.ok(),
                Err(error) => {
                    tracing::warn!("OIDC userinfo request failed: {error}");
                    None
                }
            },
            Err(error) => {
                tracing::warn!("OIDC userinfo request failed: {error}");
                None
            }
        };
        let Some(userinfo) = userinfo else {
            tracing::warn!("OIDC userinfo unavailable; using ID token username {from_id_token}");
            return Ok(from_id_token);
        };
        if userinfo.sub != claims.sub {
            tracing::warn!(
                "OIDC userinfo sub mismatch ({} vs {}); using ID token username {from_id_token}",
                userinfo.sub,
                claims.sub
            );
            return Ok(from_id_token);
        }
        let candidate = userinfo
            .preferred_username
            .as_deref()
            .map(str::trim)
            .filter(|username| !username.is_empty())
            .or_else(|| {
                userinfo
                    .nickname
                    .as_deref()
                    .map(str::trim)
                    .filter(|u| !u.is_empty())
            })
            .or_else(|| {
                userinfo
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|u| !u.is_empty())
            })
            .unwrap_or(from_id_token.as_str());
        if candidate.len() > 256 || candidate.chars().any(char::is_control) {
            return Ok(from_id_token);
        }
        tracing::info!("OIDC userinfo resolved username: {candidate} (was {from_id_token})");
        Ok(candidate.to_string())
    }

    /// Mint the ordinary host-wide SilverBullet session used by
    /// `JwtAuthorizer` after OIDC authentication succeeds. The provider's raw
    /// ID token rides along in the session claims so a later RP-initiated
    /// logout can present it as `id_token_hint`.
    pub fn issue_session(
        &self,
        username: &str,
        id_token: &str,
    ) -> Result<(String, u64), OidcError> {
        let jwt =
            self.authenticator
                .issue_jwt_with_id_token(username, id_token, SESSION_EXPIRY_SECS)?;
        Ok((jwt, SESSION_EXPIRY_SECS))
    }

    /// The URL the browser should be sent to after this server clears its own
    /// session cookie. When the provider advertises an `end_session_endpoint`
    /// and a stored ID token exists, this is a full RP-initiated logout: the
    /// endpoint plus `id_token_hint` and a registered
    /// `post_logout_redirect_uri` back to this server's origin. Without an
    /// end-session endpoint (e.g. GitLab) it degrades to `/` — the SB session
    /// is cleared and the user simply lands back on the wiki root.
    async fn logout_url(&self, id_token: Option<&str>, host: Option<&str>) -> String {
        let endpoint = match self.discovery().await {
            Ok(discovery) => discovery.end_session_endpoint.clone(),
            Err(_) => None,
        };
        let Some(endpoint) = endpoint else {
            return "/".to_string();
        };
        let Some(id_token) = id_token.filter(|token| !token.is_empty()) else {
            return endpoint;
        };
        let mut url = match reqwest::Url::parse(&endpoint) {
            Ok(url) => url,
            Err(_) => return "/".to_string(),
        };
        url.query_pairs_mut()
            .append_pair(
                "post_logout_redirect_uri",
                &self.post_logout_redirect_uri(host),
            )
            .append_pair("id_token_hint", id_token);
        url.to_string()
    }

    /// Where the provider should send the browser after ending its session:
    /// the origin of the redirect URI for this request's browser host (its
    /// callback path stripped).
    fn post_logout_redirect_uri(&self, host: Option<&str>) -> String {
        reqwest::Url::parse(&self.redirect_uri_for(host))
            .map(|mut url| {
                url.set_path("");
                url.set_query(None);
                url.set_fragment(None);
                url.to_string()
            })
            .unwrap_or_else(|_| "/".to_string())
    }

    /// The callback URL for a specific browser entry host: `SB_OIDC_REDIRECT_URI`
    /// keeps its path while the authority is replaced by the request host, so
    /// IP and domain entries each complete the flow on the host they started
    /// on. Falls back to the configured URI when no host is known.
    fn redirect_uri_for(&self, host: Option<&str>) -> String {
        let configured = self.config.redirect_uri.trim();
        let configured_host = url_authority(configured);
        let request_host = host.and_then(normalize_authority);
        let allowed = request_host.as_deref().is_some_and(|request_host| {
            configured_host.as_deref() == Some(request_host)
                || self
                    .config
                    .redirect_hosts
                    .iter()
                    .filter_map(|host| normalize_authority(host))
                    .any(|host| host == request_host)
        });
        if allowed {
            force_host(configured, request_host.as_deref().unwrap_or_default())
        } else {
            configured.to_string()
        }
    }
}

pub struct OidcCallback {
    pub username: String,
    pub return_to: String,
    /// The raw provider ID token, kept so logout can present it as
    /// `id_token_hint` at the provider's end-session endpoint.
    pub id_token: String,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct StateClaims {
    return_to: String,
    code_verifier: String,
    nonce: String,
    /// redirect_uri at authorize time; used to detect config changes between
    /// authorize and callback (which make GitLab reject the exchange with an
    /// opaque `invalid_grant`).
    #[serde(default)]
    redirect_uri: String,
    exp: usize,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    id_token: String,
    #[serde(default)]
    access_token: String,
}

#[derive(Debug, Deserialize)]
struct IdTokenClaims {
    sub: String,
    #[serde(default)]
    preferred_username: Option<String>,
    #[serde(default)]
    nickname: Option<String>,
    #[serde(default)]
    name: Option<String>,
    aud: IdTokenAudience,
    #[serde(default)]
    azp: Option<String>,
    #[serde(default)]
    nonce: Option<String>,
}

#[derive(Debug, Deserialize)]
struct IdTokenTimestamps {
    #[serde(default)]
    iat: Option<u64>,
    #[serde(default)]
    exp: Option<u64>,
    #[serde(default)]
    nbf: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct UserInfoClaims {
    #[serde(default)]
    sub: String,
    #[serde(default)]
    preferred_username: Option<String>,
    #[serde(default)]
    nickname: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum IdTokenAudience {
    One(String),
    Many(Vec<String>),
}

impl IdTokenAudience {
    fn len(&self) -> usize {
        match self {
            Self::One(value) => usize::from(!value.is_empty()),
            Self::Many(values) => values.len(),
        }
    }
}

fn username_from_claims(claims: &IdTokenClaims) -> Result<String, OidcError> {
    let candidate = claims
        .preferred_username
        .as_deref()
        .map(str::trim)
        .filter(|username| !username.is_empty())
        .or_else(|| {
            claims
                .nickname
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
        })
        .or_else(|| {
            claims
                .name
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
        })
        .unwrap_or_else(|| claims.sub.trim());
    if candidate.is_empty() || candidate.len() > 256 || candidate.chars().any(char::is_control) {
        return Err(OidcError::InvalidResponse(
            "ID token did not contain a usable username",
        ));
    }
    Ok(candidate.to_string())
}

fn id_token_validation(algorithm: Algorithm, audience: &str, issuer: &str) -> Validation {
    let mut validation = Validation::new(algorithm);
    validation.leeway = ID_TOKEN_LEEWAY_SECS;
    validation.set_audience(&[audience]);
    validation.set_issuer(&[issuer]);
    validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    validation
}

fn decode_id_token(
    id_token: &str,
    key: &DecodingKey,
    algorithm: Algorithm,
    audience: &str,
    issuer: &str,
) -> Result<IdTokenClaims, jsonwebtoken::errors::Error> {
    let validation = id_token_validation(algorithm, audience, issuer);
    match decode::<IdTokenClaims>(id_token, key, &validation) {
        Ok(decoded) => Ok(decoded.claims),
        Err(error) => {
            let mut no_exp = validation;
            no_exp.validate_exp = false;
            let timestamps = decode::<IdTokenTimestamps>(id_token, key, &no_exp)
                .ok()
                .map(|decoded| decoded.claims);
            let (iat, exp, nbf) = timestamps
                .map(|claims| (claims.iat, claims.exp, claims.nbf))
                .unwrap_or((None, None, None));
            tracing::warn!(
                "OIDC ID token rejected: {error} (iat={iat:?}, exp={exp:?}, nbf={nbf:?}, now={}, leeway_secs={ID_TOKEN_LEEWAY_SECS})",
                now_secs()
            );
            Err(error)
        }
    }
}

fn canonical_issuer(issuer: &str) -> &str {
    issuer.trim().trim_end_matches('/')
}

/// Rewrite a provider endpoint to plain `http`, keeping host, port, and path.
/// Used for HTTP-only providers whose discovery document advertises `https`
/// endpoints that are not actually reachable (e.g. internal GitLab behind a
/// plain-HTTP reverse proxy).
fn force_http(value: &str) -> String {
    match reqwest::Url::parse(value) {
        Ok(mut url) => {
            if url.scheme() == "https" {
                let _ = url.set_scheme("http");
            }
            url.to_string()
        }
        Err(_) => value.to_string(),
    }
}

/// Rewrite the authority (host[:port]) of a provider endpoint. Used to pin
/// the browser's authorize flow to a specific server while DNS is split
/// between an old and a new instance of the provider.
fn force_host(value: &str, host: &str) -> String {
    let Ok(mut url) = reqwest::Url::parse(value) else {
        return value.to_string();
    };
    let Some(authority) = normalize_authority(host) else {
        return value.to_string();
    };
    let Ok(replacement) = reqwest::Url::parse(&format!("http://{authority}")) else {
        return value.to_string();
    };
    if url.set_host(replacement.host_str()).is_err() {
        return value.to_string();
    }
    if let Some(port) = replacement.port() {
        let _ = url.set_port(Some(port));
    }
    url.to_string()
}

fn normalize_authority(value: &str) -> Option<String> {
    let authority = value.trim().parse::<Authority>().ok()?;
    let host = authority.host().to_ascii_lowercase();
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host
    };
    Some(match authority.port_u16() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    })
}

fn url_authority(value: &str) -> Option<String> {
    let url = reqwest::Url::parse(value).ok()?;
    let host = url.host_str()?;
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_ascii_lowercase()
    };
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    })
}

async fn read_response_text(response: reqwest::Response, max_bytes: usize) -> String {
    let mut response = response;
    let mut bytes = Vec::with_capacity(max_bytes);
    let mut truncated = response
        .content_length()
        .is_some_and(|length| length > max_bytes as u64);
    while bytes.len() < max_bytes {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let remaining = max_bytes - bytes.len();
                if chunk.len() > remaining {
                    bytes.extend_from_slice(&chunk[..remaining]);
                    truncated = true;
                    break;
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(None) | Err(_) => break,
        }
    }
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if truncated {
        text.push_str("...");
    }
    text.chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
}

fn validate_endpoint(name: &str, value: &str) -> Result<(), OidcError> {
    let url = reqwest::Url::parse(value)
        .map_err(|error| OidcError::InvalidConfiguration(format!("invalid {name}: {error}")))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(OidcError::InvalidConfiguration(format!(
            "{name} must be an absolute HTTP(S) URL"
        )));
    }
    Ok(())
}

fn random_urlsafe(bytes: usize) -> Result<String, OidcError> {
    let mut value = vec![0u8; bytes];
    getrandom::getrandom(&mut value).map_err(|_| OidcError::Random)?;
    Ok(URL_SAFE_NO_PAD.encode(value))
}

fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn valid_pkce_verifier(verifier: &str) -> bool {
    (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~'))
}

fn safe_return_to(value: &str) -> String {
    let safe = value.len() <= 4096
        && value.starts_with('/')
        && !value.starts_with("//")
        && !value.starts_with("/\\")
        && !value.contains('\\')
        && !value.chars().any(char::is_control)
        && value.parse::<axum::http::Uri>().is_ok_and(|uri| {
            uri.scheme().is_none() && uri.authority().is_none() && uri.path().starts_with('/')
        });
    if safe {
        value.to_string()
    } else {
        "/".to_string()
    }
}

fn supported_signature_algorithm(algorithm: Algorithm) -> bool {
    matches!(
        algorithm,
        Algorithm::RS256
            | Algorithm::RS384
            | Algorithm::RS512
            | Algorithm::PS256
            | Algorithm::PS384
            | Algorithm::PS512
            | Algorithm::ES256
            | Algorithm::ES384
    )
}

fn select_jwk<'a>(
    set: &'a JwkSet,
    kid: Option<&str>,
    algorithm: Algorithm,
) -> Result<&'a Jwk, OidcError> {
    if let Some(kid) = kid {
        return set
            .keys
            .iter()
            .find(|key| key.common.key_id.as_deref() == Some(kid) && jwk_usable(key, algorithm))
            .ok_or(OidcError::InvalidResponse(
                "no matching ID-token verification key",
            ));
    }

    let mut candidates = set.keys.iter().filter(|key| jwk_usable(key, algorithm));
    let Some(key) = candidates.next() else {
        return Err(OidcError::InvalidResponse(
            "no usable ID-token verification key",
        ));
    };
    if candidates.next().is_some() {
        return Err(OidcError::InvalidResponse(
            "ID token omitted key id with multiple usable keys",
        ));
    }
    Ok(key)
}

fn jwk_usable(key: &Jwk, algorithm: Algorithm) -> bool {
    if key.common.public_key_use == Some(PublicKeyUse::Encryption) {
        return false;
    }
    if key
        .common
        .key_operations
        .as_ref()
        .is_some_and(|ops| !ops.contains(&KeyOperations::Verify))
    {
        return false;
    }
    if key
        .common
        .key_algorithm
        .is_some_and(|key_alg| key_alg.to_string() != format!("{algorithm:?}"))
    {
        return false;
    }
    matches!(
        (&key.algorithm, algorithm),
        (
            AlgorithmParameters::RSA(_),
            Algorithm::RS256
                | Algorithm::RS384
                | Algorithm::RS512
                | Algorithm::PS256
                | Algorithm::PS384
                | Algorithm::PS512
        ) | (
            AlgorithmParameters::EllipticCurve(_),
            Algorithm::ES256 | Algorithm::ES384
        )
    )
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Relative login URL used by the authorization middleware's 401 response.
pub(crate) fn login_location(host_prefix: &str, return_to: &str) -> String {
    let return_to = safe_return_to(return_to);
    let encoded =
        percent_encoding::utf8_percent_encode(&return_to, percent_encoding::NON_ALPHANUMERIC);
    format!("{host_prefix}/.auth/oidc/login?return_to={encoded}")
}

#[derive(Default, Deserialize)]
pub struct LoginQuery {
    #[serde(default)]
    return_to: String,
}

#[derive(Default, Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// `GET /.auth/oidc/login` — discover the provider and begin code+PKCE.
/// The request host (IP or domain) pins the authorize endpoint and the
/// redirect URI so each access entry point keeps its own login plane.
pub async fn handle_login(
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    Query(query): Query<LoginQuery>,
) -> Response {
    let Some(oidc) = state.oidc.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let host = browser_host(&headers);
    match oidc.authorize_url(&query.return_to, host.as_deref()).await {
        Ok(location) => redirect_response(location),
        Err(error) => {
            tracing::error!("could not start OIDC login: {error}");
            (StatusCode::BAD_GATEWAY, "OIDC provider unavailable").into_response()
        }
    }
}

/// `GET /.auth/oidc/callback` — exchange and verify, then mint an SB cookie.
pub async fn handle_callback(
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    Query(query): Query<CallbackQuery>,
) -> Response {
    let Some(oidc) = state.oidc.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if query.error.is_some() {
        return (StatusCode::UNAUTHORIZED, "OIDC authorization was denied").into_response();
    }
    let (Some(code), Some(signed_state)) = (query.code.as_deref(), query.state.as_deref()) else {
        return (StatusCode::BAD_REQUEST, "Missing OIDC callback parameters").into_response();
    };

    let host = browser_host(&headers);
    let callback = match oidc
        .handle_callback(code, signed_state, host.as_deref())
        .await
    {
        Ok(callback) => callback,
        Err(error) => {
            tracing::warn!("OIDC callback rejected: {error}");
            return (StatusCode::UNAUTHORIZED, "OIDC callback rejected").into_response();
        }
    };
    let (jwt, max_age) = match oidc.issue_session(&callback.username, &callback.id_token) {
        Ok(session) => session,
        Err(error) => {
            tracing::error!("failed to mint OIDC session: {error}");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };

    let options = CookieOptions {
        path: "/".to_string(),
        max_age_secs: Some(max_age as i64),
        http_only: true,
        secure: is_secure_request(&headers),
        same_site: "Lax",
    };
    let mut response = redirect_response(callback.return_to);
    append_session_cookie(&mut response, &headers, &jwt, &options);
    response
}

/// `GET /.auth/oidc/logout` — clear the host-wide SB session, then send the
/// browser through the provider's RP-initiated logout endpoint when present.
pub async fn handle_logout(State(state): State<Arc<ServerState>>, headers: HeaderMap) -> Response {
    let Some(oidc) = state.oidc.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Pull the provider's ID token out of the session we are about to clear so
    // the provider can be asked to end its own session too (id_token_hint).
    let name = auth_cookie_name(&request_host(&headers));
    let id_token = cookie_value(&headers, &name)
        .and_then(|token| oidc.authenticator.verify_jwt(&token).ok())
        .and_then(|claims| claims.id_token);
    let options = CookieOptions {
        path: "/".to_string(),
        max_age_secs: Some(0),
        http_only: true,
        secure: is_secure_request(&headers),
        same_site: "Lax",
    };
    let mut response = redirect_response(
        oidc.logout_url(id_token.as_deref(), browser_host(&headers).as_deref())
            .await,
    );
    append_session_cookie(&mut response, &headers, "", &options);
    response
}

fn redirect_response(location: String) -> Response {
    let Ok(location) = HeaderValue::from_str(&location) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let mut response = StatusCode::FOUND.into_response();
    response.headers_mut().insert(header::LOCATION, location);
    response
}

fn append_session_cookie(
    response: &mut Response,
    headers: &HeaderMap,
    value: &str,
    options: &CookieOptions,
) {
    let name = auth_cookie_name(&request_host(headers));
    let cookie = set_cookie_value(&name, value, options);
    if let Ok(cookie) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Serialize)]
    struct TestIdTokenClaims<'a> {
        iss: &'a str,
        sub: &'a str,
        aud: &'a str,
        nonce: &'a str,
        iat: u64,
        exp: u64,
    }

    fn test_client(secret: u8) -> OidcClient {
        OidcClient::new(
            OidcConfig {
                issuer: "https://id.example/application/o/wiki/".to_string(),
                client_id: "silverbullet".to_string(),
                client_secret: "secret".to_string(),
                redirect_uri: "https://wiki.example/.auth/oidc/callback".to_string(),
                force_http: false,
                force_host: None,
                disable_pkce: false,
                redirect_hosts: vec![],
            },
            Arc::new(Authenticator::from_secret_bytes(
                vec![secret; 32],
                "test".to_string(),
            )),
        )
    }

    #[test]
    fn signed_state_round_trips_and_rejects_wrong_secret() {
        let client = test_client(1);
        let verifier = URL_SAFE_NO_PAD.encode([7u8; 32]);
        let state = client
            .sign_state(
                "/notes/today?mode=edit",
                &verifier,
                "nonce-1",
                now_secs() + 300,
                "https://wiki.example/.auth/oidc/callback",
            )
            .unwrap();
        let claims = client
            .verify_state(&state, "https://wiki.example/.auth/oidc/callback")
            .unwrap();
        assert_eq!(claims.return_to, "/notes/today?mode=edit");
        assert_eq!(claims.code_verifier, verifier);
        assert_eq!(claims.nonce, "nonce-1");
        assert_eq!(
            claims.redirect_uri,
            "https://wiki.example/.auth/oidc/callback"
        );
        assert!(client
            .verify_state(&state, "https://other.example/.auth/oidc/callback")
            .is_err());
        assert!(test_client(2)
            .verify_state(&state, "https://wiki.example/.auth/oidc/callback")
            .is_err());
    }

    #[test]
    fn signed_state_rejects_expiry_and_external_return_paths() {
        let client = test_client(1);
        let verifier = URL_SAFE_NO_PAD.encode([8u8; 32]);
        let expired = client
            .sign_state(
                "/",
                &verifier,
                "nonce",
                1,
                "https://wiki.example/.auth/oidc/callback",
            )
            .unwrap();
        assert!(client
            .verify_state(&expired, "https://wiki.example/.auth/oidc/callback")
            .is_err());
        assert_eq!(safe_return_to("https://evil.example/"), "/");
        assert_eq!(safe_return_to("//evil.example/"), "/");
        assert_eq!(safe_return_to("/safe/path?q=1"), "/safe/path?q=1");
    }

    #[test]
    fn authorization_url_contains_code_pkce_and_oidc_parameters() {
        let client = test_client(1);
        let url = client
            .build_authorize_url(
                "https://id.example/authorize",
                "signed-state",
                "pkce-challenge",
                "nonce-1",
                "https://wiki.example/.auth/oidc/callback",
            )
            .unwrap();
        let url = reqwest::Url::parse(&url).unwrap();
        let query: std::collections::BTreeMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(
            url.as_str().split('?').next(),
            Some("https://id.example/authorize")
        );
        assert_eq!(query.get("response_type").map(String::as_str), Some("code"));
        assert_eq!(
            query.get("client_id").map(String::as_str),
            Some("silverbullet")
        );
        assert_eq!(
            query.get("redirect_uri").map(String::as_str),
            Some("https://wiki.example/.auth/oidc/callback")
        );
        assert_eq!(
            query.get("scope").map(String::as_str),
            Some("openid profile")
        );
        assert_eq!(query.get("state").map(String::as_str), Some("signed-state"));
        assert_eq!(
            query.get("code_challenge").map(String::as_str),
            Some("pkce-challenge")
        );
        assert_eq!(
            query.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
        assert_eq!(query.get("nonce").map(String::as_str), Some("nonce-1"));
    }

    #[test]
    fn disabled_pkce_omits_challenge_and_accepts_empty_verifier() {
        let mut client = test_client(1);
        client.config.disable_pkce = true;
        let state = client
            .sign_state(
                "/",
                "",
                "nonce-1",
                now_secs() + 300,
                "https://wiki.example/.auth/oidc/callback",
            )
            .unwrap();
        assert!(client
            .verify_state(&state, "https://wiki.example/.auth/oidc/callback")
            .is_ok());

        let url = client
            .build_authorize_url(
                "https://id.example/authorize",
                "signed-state",
                "",
                "nonce-1",
                "https://wiki.example/.auth/oidc/callback",
            )
            .unwrap();
        let url = reqwest::Url::parse(&url).unwrap();
        assert!(!url.query_pairs().any(|(key, _)| key == "code_challenge"));
        assert!(!url
            .query_pairs()
            .any(|(key, _)| key == "code_challenge_method"));
    }

    #[test]
    fn disabled_pkce_requires_a_client_secret() {
        let mut client = test_client(1);
        client.config.disable_pkce = true;
        client.config.client_secret.clear();
        let error = client.validate_login_config().unwrap_err();
        assert!(matches!(
            error,
            OidcError::InvalidConfiguration(message) if message.contains("CLIENT_SECRET")
        ));
    }

    #[test]
    fn pkce_uses_s256() {
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn id_token_accepts_expiry_within_clock_skew_leeway() {
        let now = now_secs();
        let claims = TestIdTokenClaims {
            iss: "https://id.example/application/o/wiki/",
            sub: "subject-1",
            aud: "silverbullet",
            nonce: "nonce-1",
            iat: now.saturating_sub(570),
            exp: now.saturating_sub(120),
        };
        let secret = [42u8; 32];
        let token = encode(
            &Header::new(Algorithm::HS256),
            &claims,
            &EncodingKey::from_secret(&secret),
        )
        .unwrap();
        let key = DecodingKey::from_secret(&secret);

        let mut default_leeway = id_token_validation(
            Algorithm::HS256,
            "silverbullet",
            "https://id.example/application/o/wiki/",
        );
        default_leeway.leeway = 60;
        let error = decode::<IdTokenClaims>(&token, &key, &default_leeway).unwrap_err();
        assert!(matches!(
            error.kind(),
            jsonwebtoken::errors::ErrorKind::ExpiredSignature
        ));

        let claims = decode_id_token(
            &token,
            &key,
            Algorithm::HS256,
            "silverbullet",
            "https://id.example/application/o/wiki/",
        )
        .unwrap();
        assert_eq!(claims.sub, "subject-1");
    }

    #[test]
    fn id_token_rejects_expiry_beyond_clock_skew_leeway() {
        let now = now_secs();
        let claims = TestIdTokenClaims {
            iss: "https://id.example/application/o/wiki/",
            sub: "subject-1",
            aud: "silverbullet",
            nonce: "nonce-1",
            iat: now.saturating_sub(ID_TOKEN_LEEWAY_SECS + 360),
            exp: now.saturating_sub(ID_TOKEN_LEEWAY_SECS + 60),
        };
        let secret = [43u8; 32];
        let token = encode(
            &Header::new(Algorithm::HS256),
            &claims,
            &EncodingKey::from_secret(&secret),
        )
        .unwrap();
        let error = decode_id_token(
            &token,
            &DecodingKey::from_secret(&secret),
            Algorithm::HS256,
            "silverbullet",
            "https://id.example/application/o/wiki/",
        )
        .unwrap_err();
        assert!(matches!(
            error.kind(),
            jsonwebtoken::errors::ErrorKind::ExpiredSignature
        ));
    }

    #[test]
    fn preferred_username_falls_back_to_subject() {
        let claims = |preferred_username: Option<&str>, sub: &str| IdTokenClaims {
            sub: sub.to_string(),
            preferred_username: preferred_username.map(|s| s.to_string()),
            nickname: None,
            name: None,
            aud: IdTokenAudience::One("silverbullet".to_string()),
            azp: None,
            nonce: Some("nonce".to_string()),
        };
        assert_eq!(
            username_from_claims(&claims(Some(" alice "), "subject-1")).unwrap(),
            "alice"
        );
        assert_eq!(
            username_from_claims(&claims(Some(" "), "subject-1")).unwrap(),
            "subject-1"
        );
        assert!(username_from_claims(&claims(None, "")).is_err());
    }

    #[test]
    fn browser_host_prefers_forwarded_over_host_header() {
        let mut headers = HeaderMap::new();
        assert_eq!(browser_host(&headers), None);
        headers.insert("host", HeaderValue::from_static("10.25.7.126"));
        assert_eq!(browser_host(&headers).as_deref(), Some("10.25.7.126"));
        headers.insert("x-forwarded-host", HeaderValue::from_static("es.bxplc.cn"));
        assert_eq!(browser_host(&headers).as_deref(), Some("es.bxplc.cn"));
        headers.insert("x-forwarded-host", HeaderValue::from_static(" "));
        assert_eq!(browser_host(&headers).as_deref(), Some("10.25.7.126"));
    }

    #[test]
    fn redirect_uri_is_pinned_to_the_browser_host() {
        let mut client = test_client(1);
        client.config.redirect_hosts = vec!["10.25.7.126".into(), "es.bxplc.cn".into()];
        assert_eq!(
            client.redirect_uri_for(Some("10.25.7.126")),
            "https://10.25.7.126/.auth/oidc/callback"
        );
        assert_eq!(
            client.redirect_uri_for(Some("es.bxplc.cn")),
            "https://es.bxplc.cn/.auth/oidc/callback"
        );
        assert_eq!(
            client.redirect_uri_for(None),
            "https://wiki.example/.auth/oidc/callback"
        );
        assert_eq!(
            client.redirect_uri_for(Some("attacker.example")),
            "https://wiki.example/.auth/oidc/callback"
        );
    }

    #[test]
    fn login_location_keeps_return_path_local() {
        assert_eq!(
            login_location("", "/work/.config?x=1"),
            "/.auth/oidc/login?return_to=%2Fwork%2F%2Econfig%3Fx%3D1"
        );
        assert_eq!(
            login_location("/work", "https://evil.example"),
            "/work/.auth/oidc/login?return_to=%2F"
        );
    }
}
