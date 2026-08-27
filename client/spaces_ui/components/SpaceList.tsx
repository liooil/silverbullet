import { useEffect, useState } from "preact/hooks";
import { Alert, Badge } from "@silverbulletmd/silverbullet/ui";
import { t } from "../../i18n.ts";
import { api, formatApiError } from "../api.ts";
import { bindingLabel, spaceUrl } from "../bindings.ts";
import { spacesUrl } from "../routes.ts";
import type { VisibleSpace } from "../types.ts";

/**
 * The landing screen for *every* authenticated account, so it reads the
 * account-scoped `api/spaces` rather than the admin listing: an ordinary
 * member sees the spaces it may open, an admin additionally gets an Edit
 * control per row and the create button. Anonymous callers (OIDC mode) get a
 * read-only list of public spaces.
 */
export function SpaceList({
  admin,
  username,
  currentSub,
  readonly = false,
  onUnauthorized,
}: {
  admin: boolean;
  /** Current username; used by the legacy ownerless-space fallback. */
  username?: string;
  /** Stable OIDC subject; absent for anonymous and legacy sessions. */
  currentSub?: string | null;
  /** Anonymous view: no edit or create affordances at all. */
  readonly?: boolean;
  onUnauthorized: () => void;
}) {
  const [spaces, setSpaces] = useState<VisibleSpace[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    api("GET", "api/spaces")
      .then((spaces: VisibleSpace[]) => {
        setSpaces(spaces);
        setLoaded(true);
      })
      .catch((error: any) => {
        if (error.unauthorized) onUnauthorized();
        else {
          setError(formatApiError(error));
          setLoaded(true);
        }
      });
  }, []);

  return (
    <div>
      {/* Admins reach this screen through the tab bar, which already names it;
          a heading repeating "Spaces" directly under the active tab is pure
          duplication. Non-admins have a tab bar too (Profile), but no tab of
          theirs says "Spaces" -- so the heading is still what labels this
          screen for them. */}
      {!admin && <h1>{t("Spaces")}</h1>}
      {error && <Alert variant="error">{error}</Alert>}
      {!loaded && <p>{t("Loading…")}</p>}
      {loaded && spaces.length === 0 && (
        <p>
          {admin
            ? t("No spaces yet — create your first space.")
            : t("You don't have access to any spaces yet.")}
        </p>
      )}
      <ul class="sb-space-list">
        {spaces.map((space) => (
          <li key={space.id}>
            <a class="sb-space-link" href={spaceUrl(space.binding)}>
              {space.name}
            </a>
            <a href={spaceUrl(space.binding)} target="_blank" rel="noopener">
              {bindingLabel(space.binding)}
            </a>
            <Badge class={space.state}>{t(space.state)}</Badge>
            {(admin ||
              (!readonly &&
                (space.owner && currentSub != null
                  ? space.owner.subject === currentSub
                  : username === space.name))) && (
              <a
                class="sb-button sb-space-edit"
                href={spacesUrl(`/${encodeURIComponent(space.id)}`)}
              >
                {t("Edit")}
              </a>
            )}
          </li>
        ))}
      </ul>
      {loaded && admin && !readonly && (
        <div class="row">
          <a class="sb-button sb-button-primary" href={spacesUrl("/new")}>
            {t("Create space")}
          </a>
        </div>
      )}
      {loaded && readonly && (
        <p class="sb-help-text">
          {t("You're browsing anonymously —")}{" "}
          <a href="/.auth/oidc/login?return_to=/.spaces/">{t("sign in")}</a>{" "}
          {t("to manage spaces.")}
        </p>
      )}
    </div>
  );
}
