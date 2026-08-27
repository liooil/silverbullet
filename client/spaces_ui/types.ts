export type RevisionsMode = "managed" | "unmanaged" | "disabled";

export type Binding =
  | { prefix: string; host?: never }
  | { host: string; prefix?: never };

export type FieldError = {
  field: string;
  message: string;
};

export type Principal = {
  provider: string;
  subject: string;
  username?: string;
};

export type SpaceInfo = {
  name: string;
  owner?: Principal | null;
  folder: string;
  binding: Binding;
  // Access control: `public` spaces need no login at all; `members` lists
  // non-admin usernames granted access (admins always have access and are
  // never listed here).
  public: boolean;
  members: Record<string, object>;
  readOnly: boolean;
  shell: { enabled: boolean; whitelist: string[] };
  runtimeApi: boolean;
  revisions?: RevisionsMode;
  indexPage: string;
  status: { state: "running" | "errored"; reason?: string };
};

/** GET /api/users entry: `{ "<username>": UserInfo }`. */
export interface UserInfo {
  admin: boolean;
  fullName: string | null;
  email: string | null;
  tokens: Record<string, { createdAt: string }>;
}

/** GET/PUT `api/profile`: the caller's own account. */
export interface ProfileInfo {
  username: string;
  admin: boolean;
  fullName: string | null;
  email: string | null;
}

/**
 * What `GET api/spaces` returns to an ordinary account — an allowlist, not a
 * trimmed SpaceInfo. Admin screens use `SpaceInfo` from the admin API instead.
 */
export type VisibleSpace = {
  id: string;
  name: string;
  owner?: Principal | null;
  binding: Binding;
  state: "running" | "errored";
};

/** Where the Space Manager is in its session lifecycle. */
export type AuthState =
  | { phase: "loading" }
  | { phase: "login" }
  | {
      phase: "authed";
      username: string;
      /** Stable OIDC subject; null for legacy and non-OIDC sessions. */
      sub: string | null;
      admin: boolean;
      /** Identities come from an external IdP (OIDC), not local accounts. */
      oidc: boolean;
    }
  | {
      /** No session, but the space list is still readable (public spaces). */
      phase: "anonymous";
    }
  | { phase: "error"; message: string };
