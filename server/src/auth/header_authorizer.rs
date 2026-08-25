//! Trusted-reverse-proxy authorizer for account-managed (multi-space) mode.
//!
//! The Traefik/Authentik layer in front authenticates every request and
//! injects the verified username in an identity header (default
//! `X-Authentik-Username`). This authorizer trusts that header and applies
//! the space's member policy: only the configured admins
//! (`SB_PROXY_ADMINS=name1,name2`) or the space's `members` may access a
//! non-public space. Anonymous requests (no header) are rejected.
//!
//! `users.json` is not used: Authentik is the identity source of record.

use std::collections::BTreeSet;

use crate::auth::authorizer::{AuthContext, AuthOutcome, RequestAuthorizer};

/// Header carrying the verified username; override with `SB_TRUSTED_PROXY_HEADER`.
const DEFAULT_HEADER: &str = "X-Authentik-Username";

/// Whether proxy-header auth is enabled (`SB_TRUSTED_PROXY_AUTH=1`).
pub fn proxy_auth_enabled() -> bool {
    std::env::var("SB_TRUSTED_PROXY_AUTH").as_deref() == Ok("1")
}

fn identity_header() -> String {
    std::env::var("SB_TRUSTED_PROXY_HEADER")
        .unwrap_or_else(|_| DEFAULT_HEADER.to_string())
}

fn admins_from_env() -> BTreeSet<String> {
    std::env::var("SB_PROXY_ADMINS")
        .map(|v| {
            v.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Is this username an administrator per `SB_PROXY_ADMINS`?
pub fn proxy_is_admin(username: &str) -> bool {
    admins_from_env().contains(username)
}

/// Extract the verified identity from the trusted proxy header.
pub fn proxy_identity(ctx: &AuthContext) -> Option<String> {
    let header = identity_header();
    ctx.headers
        .get(header.as_str())
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Authorizes a single space's requests: the identity header must be present
/// and the username must be an admin or a member of this space.
pub struct ProxyMembersAuthorizer {
    header_name: String,
    members: BTreeSet<String>,
    admins: BTreeSet<String>,
}

impl ProxyMembersAuthorizer {
    /// Build from the environment; `members` comes from the space's
    /// `spaces.json` configuration, admins from `SB_PROXY_ADMINS`.
    pub fn new(members: BTreeSet<String>) -> Self {
        Self {
            header_name: identity_header(),
            members,
            admins: admins_from_env(),
        }
    }
}

impl RequestAuthorizer for ProxyMembersAuthorizer {
    fn authorize(&self, ctx: &AuthContext) -> Option<AuthOutcome> {
        let username = proxy_identity(ctx)?;
        if self.admins.contains(&username) || self.members.contains(&username) {
            Some(AuthOutcome {
                username: Some(username),
            })
        } else {
            None
        }
    }
}

/// Accepts any request carrying the trusted proxy identity (i.e. authenticated
/// by the proxy), without member filtering. Used to distinguish 401 (no
/// identity at all) from 403 (signed in but not permitted).
pub struct AnyProxyIdentityAuthorizer;

impl RequestAuthorizer for AnyProxyIdentityAuthorizer {
    fn authorize(&self, ctx: &AuthContext) -> Option<AuthOutcome> {
        proxy_identity(ctx).map(|username| AuthOutcome {
            username: Some(username),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{Method, Request};

    fn authz(members: &[&str]) -> ProxyMembersAuthorizer {
        ProxyMembersAuthorizer {
            header_name: "X-Authentik-Username".into(),
            members: members.iter().map(|s| s.to_string()).collect(),
            admins: BTreeSet::new(),
        }
    }

    fn ctx_from(req: &axum::http::Request<()>) -> AuthContext<'_> {
        AuthContext {
            method: req.method(),
            path: req.uri().path(),
            query: req.uri().query(),
            headers: req.headers(),
        }
    }

    fn req(headers: Vec<(&str, &str)>) -> axum::http::Request<()> {
        let mut builder = Request::builder().method(Method::GET).uri("/x");
        for (k, v) in headers {
            builder = builder.header(k, v);
        }
        builder.body(()).unwrap()
    }

    #[test]
    fn member_is_authorized() {
        let a = authz(&["liooil"]);
        let r = req(vec![("X-Authentik-Username", "liooil")]);
        let out = a.authorize(&ctx_from(&r)).unwrap();
        assert_eq!(out.username.as_deref(), Some("liooil"));
    }

    #[test]
    fn anonymous_is_rejected() {
        let a = authz(&["liooil"]);
        let r = req(vec![]);
        assert!(a.authorize(&ctx_from(&r)).is_none());
    }

    #[test]
    fn non_member_is_rejected() {
        let a = authz(&["liooil"]);
        let r = req(vec![("X-Authentik-Username", "alice")]);
        assert!(a.authorize(&ctx_from(&r)).is_none());
    }

    #[test]
    fn proxy_auth_enabled_flag() {
        std::env::set_var("SB_TRUSTED_PROXY_AUTH", "1");
        assert!(proxy_auth_enabled());
        std::env::set_var("SB_TRUSTED_PROXY_AUTH", "0");
        assert!(!proxy_auth_enabled());
        std::env::remove_var("SB_TRUSTED_PROXY_AUTH");
    }
}
