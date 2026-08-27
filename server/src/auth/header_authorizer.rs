//! Trusted-reverse-proxy authorizer.
//!
//! The Traefik/Authentik layer in front of this server authenticates the
//! request (anonymous requests never reach the protected routes on the proxy
//! side, and if they do they carry no identity header). This authorizer trusts
//! the identity header and turns it into the request's verified identity.
//!
//! Anonymous requests (no header) yield `AuthOutcome { username: None }` —
//! still authorized, but with no identity for downstream authorization layers.

use crate::auth::authorizer::{AuthContext, AuthOutcome, RequestAuthorizer};

/// Header used by default; override with `SB_TRUSTED_PROXY_HEADER`.
const DEFAULT_HEADER: &str = "X-Authentik-Username";

/// Whether proxy-header auth is enabled (`SB_TRUSTED_PROXY_AUTH=1`).
pub fn proxy_auth_enabled() -> bool {
    std::env::var("SB_TRUSTED_PROXY_AUTH").ok().as_deref() == Some("1")
}

/// Authorizes requests based on an identity header injected by a trusted
/// reverse proxy.
pub struct HeaderAuthorizer {
    header_name: String,
}

impl HeaderAuthorizer {
    /// Build from the environment (`SB_TRUSTED_PROXY_HEADER`).
    pub fn from_env() -> Self {
        let header_name = std::env::var("SB_TRUSTED_PROXY_HEADER")
            .unwrap_or_else(|_| DEFAULT_HEADER.to_string());
        Self { header_name }
    }
}

impl RequestAuthorizer for HeaderAuthorizer {
    fn authorize(&self, ctx: &AuthContext) -> Option<AuthOutcome> {
        let username = ctx
            .headers
            .get(&self.header_name)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Some(AuthOutcome { username })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{Method, Request};

    #[test]
    fn reads_username_header() {
        let a = HeaderAuthorizer {
            header_name: "X-Authentik-Username".into(),
        };
        let req = Request::builder()
            .method(Method::GET)
            .uri("/index.md")
            .header("X-Authentik-Username", "liooil")
            .body(())
            .unwrap();
        let ctx = AuthContext {
            method: req.method(),
            path: req.uri().path(),
            query: req.uri().query(),
            headers: req.headers(),
        };
        let out = a.authorize(&ctx).unwrap();
        assert_eq!(out.username.as_deref(), Some("liooil"));
    }

    #[test]
    fn anonymous_without_header() {
        let a = HeaderAuthorizer {
            header_name: "X-Authentik-Username".into(),
        };
        let req = Request::builder().method(Method::GET).uri("/x").body(()).unwrap();
        let ctx = AuthContext {
            method: req.method(),
            path: req.uri().path(),
            query: req.uri().query(),
            headers: req.headers(),
        };
        let out = a.authorize(&ctx).unwrap();
        assert_eq!(out.username, None);
    }
}
