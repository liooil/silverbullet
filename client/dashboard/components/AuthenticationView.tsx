import { Alert, Button } from "@silverbulletmd/silverbullet/ui";
import { useEffect, useState } from "preact/hooks";
import { t } from "../../i18n.ts";
import { adminApi, formatApiError } from "../api.ts";
import { SaveConfirmation, useNotification } from "../notifications.tsx";
import { dashboardUrl } from "../routes.ts";
import { OidcWizard, type ProviderStatus } from "./OidcWizard.tsx";

export function AuthenticationView({
  onUnauthorized,
}: {
  onUnauthorized: () => void;
}) {
  const notify = useNotification("authentication");
  const [status, setStatus] = useState<ProviderStatus>();
  const [editing, setEditing] = useState(false);
  const [confirmDisable, setConfirmDisable] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  async function reload() {
    try {
      setStatus(await adminApi("GET", "authentication"));
      setError("");
    } catch (error: any) {
      if (error.unauthorized) onUnauthorized();
      else setError(formatApiError(error));
    }
  }

  useEffect(() => {
    if (globalThis.isSecureContext !== false) void reload();
  }, []);

  async function disable() {
    setBusy(true);
    notify("");
    try {
      await adminApi("POST", "authentication/disable");
      notify(t("SSO disabled."));
      setConfirmDisable(false);
      await reload();
    } catch (error: any) {
      if (error.unauthorized) onUnauthorized();
      else setError(formatApiError(error));
    } finally {
      setBusy(false);
    }
  }

  if (globalThis.isSecureContext === false) {
    return (
      <Alert variant="info">
        {t(
          "SSO requires HTTPS or localhost. Sign in with a local username and password when using HTTP.",
        )}
      </Alert>
    );
  }

  return (
    <div>
      <SaveConfirmation scope="authentication" />
      {error && <Alert variant="error">{error}</Alert>}
      {!status && !error && <p>{t("Loading…")}</p>}
      {status &&
        (editing ? (
          <OidcWizard
            status={status}
            onUnauthorized={onUnauthorized}
            onCancel={() => {
              setEditing(false);
              void reload();
            }}
            onDone={() => {
              notify(t("SSO enabled."));
              setEditing(false);
              void reload();
            }}
          />
        ) : (
          <>
            <p>
              <b>
                {status.enabled ? t("SSO is enabled.") : t("SSO is disabled.")}
              </b>
            </p>
            <p>
              {t(
                "Local accounts can always sign in with a username and password.",
              )}
            </p>
            {status.active && (
              <dl>
                <dt>{t("Provider")}</dt>
                <dd>{status.active.buttonLabel}</dd>
                <dt>{t("Issuer")}</dt>
                <dd>{status.active.issuer}</dd>
                <dt>{t("Central login")}</dt>
                <dd>{status.active.centralOrigin}</dd>
              </dl>
            )}
            {status.draft && (
              <p>
                {t("A saved provider configuration is {state}.").replace(
                  "{state}",
                  status.tested
                    ? t("ready for review")
                    : t("awaiting a successful sign-in test"),
                )}
              </p>
            )}
            <div class="row">
              <Button variant="primary" onClick={() => setEditing(true)}>
                {status.active
                  ? t("Edit")
                  : status.draft
                    ? t("Continue setup")
                    : t("Set up SSO")}
              </Button>
              {status.enabled && (
                <>
                  <a class="sb-button" href={dashboardUrl("/users/new")}>
                    {t("Add SSO user")}
                  </a>
                  <Button
                    variant="danger"
                    onClick={() => setConfirmDisable(true)}
                  >
                    {t("Disable SSO")}
                  </Button>
                </>
              )}
            </div>
            {confirmDisable && (
              <div>
                <p>
                  {t(
                    "Disable SSO and revoke its browser sessions? Local accounts remain available.",
                  )}
                </p>
                <div class="row">
                  <Button
                    variant="danger"
                    disabled={busy}
                    onClick={() => {
                      void disable();
                    }}
                  >
                    {t("Confirm disable")}
                  </Button>
                  <Button
                    disabled={busy}
                    onClick={() => setConfirmDisable(false)}
                  >
                    {t("Cancel")}
                  </Button>
                </div>
              </div>
            )}
          </>
        ))}
    </div>
  );
}
