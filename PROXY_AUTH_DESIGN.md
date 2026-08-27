# SilverBullet: Trusted-Proxy Auth + POSIX File Permissions

Custom fork feature: **SilverBullet trusts a reverse-proxy-provided identity header
(authenticated by Authentik/Traefik in front) and enforces POSIX-style file
permission bits per request identity.**

## Architecture (current upstream)

- Server: Rust + axum. `RequestAuthorizer` trait: `authorize(&AuthContext{method,path,query,headers}) -> Option<AuthOutcome{username}>`.
- `require_authorization` middleware: if `state.authorizer` is Some, every protected
  route (`/.fs/*`, `/.config`, `/.profile`, ...) calls `authorize()`; `Some(outcome)`
  → injects `Extension<Actor{username,full_name,email}>`; `None` → 401 + Location `/.auth`.
- authorizer is built in `server/src/multi/instance.rs`:
  `InstanceAuth::Single(None)` → `(None, None)` (open server — our current state);
  `InstanceAuth::Single(Some(AuthConfig))` → JWT authorizer from `SB_USER`.
- fs handlers (`server/src/handlers/fs.rs`) already take `Extension(actor): Extension<Actor>`.
- `SpacePrimitives` methods do NOT carry actor; the check must live in the fs handlers.

## Design

### 1. New: `server/src/auth/header_authorizer.rs`

```rust
pub struct HeaderAuthorizer { header_name: String }
impl HeaderAuthorizer { pub fn from_env() -> Self { /* SB_TRUSTED_PROXY_HEADER, default "X-Authentik-Username" */ } }
impl RequestAuthorizer for HeaderAuthorizer {
    fn authorize(&self, ctx: &AuthContext) -> Option<AuthOutcome> {
        let username = ctx.headers.get(&self.header_name)
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        Some(AuthOutcome { username })  // anonymous => username None (allowed, checked as "other" by perm layer)
    }
}
```

Always returns Some: the proxy already authenticated; SB trusts the header.
Anonymous (no header) = username None = "other" in POSIX terms.

### 2. New: `server/src/perm.rs` — PermissionChecker

```rust
pub struct PermissionChecker { uid_map: HashMap<String, u32> }  // from SB_TRUSTED_PROXY_UID_MAP="name:uid,name2:uid2"
pub fn proxy_auth_enabled() -> bool;  // SB_TRUSTED_PROXY_AUTH == "1"

impl PermissionChecker {
    pub fn from_env() -> Option<Arc<Self>>;
    /// POSIX-style check. actor.username -> uid via uid_map; None/unknown -> "other".
    /// Reads metadata via std::fs::metadata(folder.join(path)).
    pub fn check_read(&self, actor: &Actor, folder: &Path, path: &str) -> Result<(), Forbidden>;
    pub fn check_write(&self, actor: &Actor, folder: &Path, path: &str) -> Result<(), Forbidden>;
}
```

Semantics (simplified POSIX):
- resolve uid: `actor.username` in `uid_map` → uid; else None.
- `stat(path)`; if missing → allow (404 handled downstream).
- mode bits: owner (`uid == meta.uid()`), else other (`mode & 0o007`).
  (Group check skipped in v1 — single-user homelab; document as TODO.)
- check_read: read bit (4). check_write: write bit (2).
- Traverse ancestors: each ancestor dir needs execute bit for the resolved identity
  (owner x bit if uid matches, else other x bit). Use `meta.permissions().mode()`.
- Errors map to 403 Forbidden.

### 3. Wire into ServerState (`server/src/state.rs`, `server/src/lib.rs`)

Add `pub perm: Option<Arc<PermissionChecker>>` to `ServerState`, default `None`
(test_state) and set from `PermissionChecker::from_env()` in the real construction path.

### 4. Wire authorizer (`server/src/multi/instance.rs`)

In the `match &deps.auth` block:

```rust
InstanceAuth::Single(None) => {
    if crate::perm::proxy_auth_enabled() {
        (Some(Arc::new(crate::auth::HeaderAuthorizer::from_env())), None)
    } else {
        (None, None)
    }
}
```

No LoginManager (no JWT login flow needed behind the proxy).
Export `pub mod header_authorizer` from `server/src/auth/mod.rs`.

### 5. Enforce in fs handlers (`server/src/handlers/fs.rs`)

At the top of `handle_fs_get`, `handle_fs_put`, `handle_fs_delete`
(and `handle_fs_list` for directory read):

```rust
if let Some(perm) = &state.perm {
    let folder = &state.space_folder_path; // confirm field name
    if let Err(_) = perm.check_read(actor, folder, &path) { return /* 403 */; }
}
```

- GET / list → check_read; PUT / DELETE → check_write.
- 403 body plain text "Forbidden".
- `handle_fs_reconcile` → check_write (reconciles state).

### 6. Config env vars (documented in README section or docs)

| var | default | meaning |
|---|---|---|
| `SB_TRUSTED_PROXY_AUTH` | unset | `1` enables proxy-header auth |
| `SB_TRUSTED_PROXY_HEADER` | `X-Authentik-Username` | identity header name |
| `SB_TRUSTED_PROXY_UID_MAP` | empty | `liooil:1000` comma-separated name→uid map |

## Files touched

- ADD `server/src/auth/header_authorizer.rs`
- ADD `server/src/perm.rs`
- EDIT `server/src/auth/mod.rs` (export header_authorizer)
- EDIT `server/src/state.rs` (ServerState.perm field)
- EDIT `server/src/lib.rs` (test_state default; real construction)
- EDIT `server/src/multi/instance.rs` (authorizer branch)
- EDIT `server/src/handlers/fs.rs` (4 checks)

Estimated ~200-300 lines. Tests: add unit tests for perm checker (mode matrix)
and header authorizer. Keep changes additive — no behavior change when
SB_TRUSTED_PROXY_AUTH is unset.

## Deployment after code lands

- `make build` (npm build + cargo build --release)
- Custom Docker image (alpine + static binary), tag `silverbullet-proxy-auth`
- compose: image swap, add env vars + keep Traefik labels as-is
- Verify matrix: anonymous read public page / private 403 / liooil rw / anonymous write 403
