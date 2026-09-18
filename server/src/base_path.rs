//! Deployment base path for SilverBullet's service-level surfaces.
//!
//! Multi-space mode serves the Dashboard (`/.dashboard`) and the central login
//! (`/.auth/central/*`) from the origin root. Operators who publish the whole
//! service under a sub-path (for example `https://host/wiki`) set
//! `SB_SERVICE_BASE_PATH=/wiki`; the server then
//!
//! * generates base-prefixed URLs (OIDC redirect URIs, links in the served
//!   HTML), and
//! * strips the prefix from incoming service requests before routing, so the
//!   route table itself stays at the origin root.
//!
//! Space bindings are *not* affected: `spaces.json` prefixes are used verbatim,
//! so a space bound to `/wiki/home` keeps living at `/wiki/home`.
//!
//! Unset or empty keeps the upstream default (`""`).

/// Environment variable holding the deployment base path.
pub const SERVICE_BASE_PATH_ENV: &str = "SB_SERVICE_BASE_PATH";

/// Normalize a configured base path: ensure a single leading `/`, drop any
/// trailing slashes, and treat `/` and the empty string as "no base path".
pub fn normalize_base_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with('/') {
        trimmed.to_string()
    } else {
        format!("/{trimmed}")
    }
}

/// The configured base path, e.g. `"/wiki"`, or `""` when served from the root.
///
/// Read on every call: the value is deployment configuration and lookups are
/// cheap compared to the URL generation and request handling around them.
pub fn service_base() -> String {
    normalize_base_path(&std::env::var(SERVICE_BASE_PATH_ENV).unwrap_or_default())
}

/// Prefix a root-absolute service path (`/.dashboard`, `/.auth/central/...`)
/// with the configured base path.
pub fn service_path(path: &str) -> String {
    format!("{}{}", service_base(), path)
}

/// Whether an origin-root path belongs to a service-level surface that lives
/// under the base path (as opposed to a space binding, which keeps its own
/// configured prefix).
pub fn is_service_path(path: &str) -> bool {
    const SERVICE_ROOTS: [&str; 4] = ["/.dashboard", "/.auth", "/.setup", "/.instance"];
    SERVICE_ROOTS
        .iter()
        .any(|root| path == *root || path.starts_with(&format!("{root}/")))
}

/// Rewrite the `href` of the first `<base href="…">` tag in an HTML document.
///
/// The HTML shells are static client-bundle assets whose `<base>` points at the
/// origin-root service prefix; relative asset URLs resolve against it, so it
/// must carry the deployment base path.
pub fn rewrite_base_href(html: &str, new_href: &str) -> String {
    const OPEN: &str = "<base href=\"";
    let Some(start) = html.find(OPEN) else {
        return html.to_string();
    };
    let value_start = start + OPEN.len();
    let Some(end_rel) = html[value_start..].find('"') else {
        return html.to_string();
    };
    let value_end = value_start + end_rel;
    format!(
        "{}{}{}",
        &html[..value_start],
        new_href,
        &html[value_end..]
    )
}

/// Inject `__SB_SERVICE_BASE__` into an HTML shell so the client can build
/// service-level URLs itself. Used for shells whose `<base href>` already
/// points at a space prefix and must not be rewritten.
///
/// A no-op when no base path is configured, so an unconfigured deployment is
/// byte-identical to upstream.
pub fn inject_service_base(html: Vec<u8>) -> Vec<u8> {
    let base = service_base();
    if base.is_empty() {
        return html;
    }
    let text = String::from_utf8_lossy(&html);
    let script = format!(
        "<script>globalThis.__SB_SERVICE_BASE__={:?};</script>",
        base.as_str()
    );
    let text = match text.find("<head>") {
        Some(index) => {
            let insert_at = index + "<head>".len();
            format!("{}{}{}", &text[..insert_at], script, &text[insert_at..])
        }
        None => format!("{script}{text}"),
    };
    text.into_bytes()
}

/// Inject the service base path into an HTML shell: fix the `<base href>` for
/// `service_prefix` (e.g. `/.dashboard/`) and expose `__SB_SERVICE_BASE__` to
/// the client so it can build service URLs itself. A no-op when no base path is
/// configured.
pub fn decorate_shell(html: Vec<u8>, service_prefix: &str) -> Vec<u8> {
    let base = service_base();
    if base.is_empty() {
        return html;
    }
    let text = String::from_utf8_lossy(&html);
    let text = rewrite_base_href(&text, &format!("{base}{service_prefix}"));
    inject_service_base(text.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_configured_base_paths() {
        assert_eq!(normalize_base_path(""), "");
        assert_eq!(normalize_base_path("/"), "");
        assert_eq!(normalize_base_path("   "), "");
        assert_eq!(normalize_base_path("/wiki"), "/wiki");
        assert_eq!(normalize_base_path("/wiki/"), "/wiki");
        assert_eq!(normalize_base_path("wiki"), "/wiki");
        assert_eq!(normalize_base_path("  /wiki/  "), "/wiki");
    }

    #[test]
    fn recognizes_service_paths() {
        assert!(is_service_path("/.dashboard"));
        assert!(is_service_path("/.dashboard/users"));
        assert!(is_service_path("/.auth/central/login"));
        assert!(!is_service_path("/wiki/.dashboard"));
        assert!(!is_service_path("/wiki/home/"));
    }

    #[test]
    fn rewrites_the_first_base_href() {
        let html = "<head><base href=\"/.dashboard/\" /><link href=\"assets/a.css\"></head>";
        assert_eq!(
            rewrite_base_href(html, "/wiki/.dashboard/"),
            "<head><base href=\"/wiki/.dashboard/\" /><link href=\"assets/a.css\"></head>"
        );
        assert_eq!(rewrite_base_href("<p>no base here</p>", "/x"), "<p>no base here</p>");
    }

    #[test]
    fn decorates_a_shell_without_a_base_path_unchanged() {
        // `service_base()` reads the environment; in tests it is normally unset,
        // and an unconfigured deployment must stay byte-identical to upstream.
        if !service_base().is_empty() {
            return;
        }
        let html = b"<html><head><base href=\"/.dashboard/\" /></head><body></body></html>".to_vec();
        let out = decorate_shell(html.clone(), "/.dashboard/");
        assert_eq!(out, html);
        assert_eq!(inject_service_base(html.clone()), html);
        assert!(!String::from_utf8_lossy(&out).contains("__SB_SERVICE_BASE__"));
    }
}
