# OIDC Integration — SilverBullet self-contained authentication

## Goal

SilverBullet handles its own authentication against a configured OIDC provider,
so a reverse proxy no longer needs ForwardAuth on every request. SB initiates
login, exchanges the code, verifies the ID token via JWKS, mints its own session
cookie (existing `Authenticator`), and authorizes per space via `members`
(`spaces.json`). Anonymous browsing of public spaces stays open; private spaces
require a session.

## Context (fork state)

- Branch `feat/authentik-members`, working tree has the proxy-auth changes:
  - `server/src/auth/header_authorizer.rs`: `ProxyMembersAuthorizer` (trusts
    `X-Authentik-Username`), `proxy_auth_enabled()`, `proxy_is_admin()`,
    `AnyProxyIdentityAuthorizer`, `proxy_identity(ctx)`.
  - `server/src/multi/instance.rs` Accounts branch: public -> (None, None);
    non-public -> `ProxyMembersAuthorizer` + login=None (no SB login page).
  - `server/src/multi/admin_api.rs` + `space_index.rs`: proxy-auth branches.
- Existing infra to reuse:
  - `Authenticator` (self-signed JWT + cookie helpers) in
    `server/src/auth/authenticator.rs`; cookie helpers in `auth/cookie.rs`
    (`auth_cookie_name`, `cookie_value`, `request_host`, ...).
  - `RequestAuthorizer` trait (`authorize(method, path, headers) ->
    Option<AuthOutcome>`), `AuthContext`, `Actor` extension —
    `server/src/auth/authorizer.rs`.
  - `JwtAuthorizer` (`auth/jwt_authorizer.rs`) with `with_filter(authenticator,
    audience, issuer, filter: Fn(&Claims) -> bool)`.
  - `require_authorization` middleware wiring in `server/src/router.rs`.
  - `/.profile` handler returns the Actor; front-end reads it.
  - Front-end 401 handling in `client/spaces/http_space_primitives.ts`:
    follows a `location` response header (redirects to it), reloads when a
    401/403 has no header.

## New env vars

- `SB_OIDC_ISSUER` — issuer base URL, e.g. `https://auth.xiteng.site/application/o/wiki/`
  (discovery document at `<issuer>/.well-known/openid-configuration`).
- `SB_OIDC_CLIENT_ID`, `SB_OIDC_CLIENT_SECRET`.
- `SB_OIDC_REDIRECT_URI` — e.g. `https://wiki.xiteng.site/.auth/oidc/callback`.
  In multi-space mode, the documented host-root callback is bridged to a
  running prefix-bound space when necessary.
- `SB_OIDC_REDIRECT_HOSTS` — optional comma- or whitespace-separated list of
  additional `host[:port]` authorities allowed for host-aware redirect URIs.
  The authority in `SB_OIDC_REDIRECT_URI` is always allowed; unlisted request
  hosts fall back to that configured URI.
- `SB_OIDC_FORCE_HTTP` — rewrite discovered provider endpoints to `http` for
  deployments where the provider is only reachable over plain HTTP.
- `SB_OIDC_FORCE_HOST` — rewrite the authority of discovered provider endpoints
  to a configured `host[:port]`.
- `SB_OIDC_DISABLE_PKCE` — omit PKCE for a provider that requires a confidential
  client without a verifier. This is rejected unless `SB_OIDC_CLIENT_SECRET`
  is set.
- `SB_OIDC_DIRECTORY_URL`, `SB_OIDC_DIRECTORY_TOKEN` — optional GitLab base URL
  and personal access token (`read_user` scope) used to populate the read-only
  user directory in the space manager.
- OIDC mode activates when `SB_OIDC_ISSUER` and `SB_OIDC_CLIENT_ID` are set.
  It wins over the header-proxy mode when both are configured. Header mode
  (`SB_TRUSTED_PROXY_AUTH=1`) stays supported and unchanged.

## Implementation outline

1. **New `server/src/auth/oidc.rs`**:
   - `OidcConfig::from_env() -> Option<OidcConfig>` (None unless configured).
   - Discovery fetch (reqwest; cache the document) for authorize_endpoint,
     token_endpoint, jwks_uri, issuer, and optional userinfo/logout endpoints.
   - `authorize_url(return_to, host) -> String`: response_type=code, client_id,
     the allowlisted host-aware redirect URI, scope=openid+profile, state
     (HMAC-signed return path with a server secret — stateless), and PKCE
     code_challenge (S256) with code_verifier kept in the signed state.
   - `handle_callback(code, state, host) -> Result<username, OidcError>`: verify
     state signature, PKCE verifier, redirect URI and expiry, POST token
     exchange, verify ID token signature via JWKS, check issuer/aud/exp, and
     extract `preferred_username` (falling back to `sub`). When userinfo is
     used, its `sub` must match the ID token subject.
   - Mint an SB session JWT using the existing `Authenticator`
     (`issue`/session API) and set the auth cookie — mirror what
     `LoginManager` does for username+password, minus the verifier.
2. **Routes** (in `server/src/router.rs`, alongside `/.auth`):
   - `GET /.auth/oidc/login?return_to=...` -> 302 to the provider authorize URL.
   - `GET /.auth/oidc/callback?code=...&state=...` -> exchange, mint cookie,
     302 back to the original page (from state).
   - `GET /.auth/oidc/logout` -> clear cookie, redirect to
     the provider's advertised logout endpoint or `/`.
   - In multi-space mode, root OIDC routes dispatch to a matching host/root
     space or redirect to a deterministic prefix-bound callback route.
3. **Space authorization** (`server/src/multi/instance.rs`, Accounts branch):
   - OIDC mode: authorizer = `JwtAuthorizer::with_filter(authenticator, "", "",
     filter)` where filter allows `members.contains(username)` (admins via
     `SB_PROXY_ADMINS`). Identity comes from the SB session JWT (already
     signed by our Authenticator). login stays None (no SB login page).
   - Public spaces keep (None, None) -> anonymous open.
   - Ensure the 401 path from `require_authorization` carries a
     `location: /.auth/oidc/login` header (or the front-end gets a
     redirect header) so the client bounces to the configured provider. Check
     `server/src/router.rs` / `server/src/handlers/auth.rs` for where 401s
     are built; the front-end (`http_space_primitives.ts`) already follows a
     `location` header on 401/403.
4. **spaces_ui** (`server/src/multi/space_index.rs`): `current_username` and
   `handle_list` currently branch on `proxy_auth_enabled()`. OIDC mode has
   real SB sessions again: verify the JWT cookie via `state.authenticator`
   (like the original code before the proxy branch), admin flag from
   `SB_PROXY_ADMINS`. Make these two modes compose cleanly.
5. `server/src/multi/admin_api.rs`: OIDC mode can use the same
   JWT-based admin gate as upstream (session cookie), admin flag from
   `SB_PROXY_ADMINS` — or keep the proxy branch and extend it to accept
   session JWTs. Pick the cleanest composition.

## Tests

- Unit tests for state signing/verification, authorize URL construction,
  ID-token claim extraction (no network).
- `cargo check` clean; `cargo test -p silverbullet-server` green.

## Constraints

- Keep local deployment artifacts out of this feature change: do not touch
  `bin/`, `compose.yml`, Dockerfiles, the front-end build, or deployment files.
- Additive: unset OIDC envs -> behavior identical to current proxy-auth mode.
- `members` policy stays in spaces.json; no users.json.
- Use `reqwest` (already a dependency). For JWKS verification prefer
  `jsonwebtoken` if already present, else a minimal manual verify via
  `ring`/`openssl` already in the tree — check Cargo.toml before adding deps.
