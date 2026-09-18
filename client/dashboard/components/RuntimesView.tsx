import { Alert, Button, CheckboxField } from "@silverbulletmd/silverbullet/ui";
import { useEffect, useRef, useState } from "preact/hooks";
import { t } from "../../i18n.ts";
import { adminApi, formatApiError, getServerInfo } from "../api.ts";
import { SaveConfirmation, useNotification } from "../notifications.tsx";
import { runtimeApiUnavailableReason } from "../runtime_availability.ts";

type RuntimeInfo = {
  id: string;
  spaceId: string;
  spaceName: string;
  username: string | null;
  status: string;
  cpuPercent: number | null;
  memoryBytes: number | null;
  diskBytes: number | null;
};

function bytes(value: number | null): string {
  if (value === null) return t("Unavailable");
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit++;
  }
  return `${Number(value.toFixed(1))} ${units[unit]}`;
}

export function RuntimesView({
  onUnauthorized,
}: {
  onUnauthorized: () => void;
}) {
  const [rows, setRows] = useState<RuntimeInfo[] | null>(null);
  const [runtimeApi, setRuntimeApi] = useState<boolean | null>(null);
  const [runtimeReason, setRuntimeReason] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const [loadError, setLoadError] = useState("");
  const [pending, setPending] = useState("");
  const notify = useNotification("runtimes");
  const manage = useRef<(id: string, action: "stop" | "reset") => void>(
    () => {},
  );
  useEffect(() => {
    void getServerInfo()
      .then((info) =>
        setRuntimeReason(runtimeApiUnavailableReason(info.runtimeApi)),
      )
      .catch((error) => {
        if (error.unauthorized) onUnauthorized();
        else setError(formatApiError(error));
      });
    void adminApi("GET", "server-config")
      .then((config) => setRuntimeApi(config.runtimeApi))
      .catch((error) => {
        if (error.unauthorized) onUnauthorized();
        else setError(formatApiError(error));
      });
  }, []);

  async function saveRuntimeApi() {
    if (runtimeApi === null) return;
    setSaving(true);
    setError("");
    notify("");
    try {
      const config = await adminApi("PUT", "server-config", { runtimeApi });
      setRuntimeApi(config.runtimeApi);
      notify(t("Runtime API setting saved."));
    } catch (error: any) {
      if (error.unauthorized) onUnauthorized();
      else setError(formatApiError(error));
    } finally {
      setSaving(false);
    }
  }

  useEffect(() => {
    let disposed = false;
    let fetching = false;
    let acting = false;
    let queued = false;
    let generation = 0;
    const reportError = (error: any, loading = false) => {
      if (disposed) return;
      if (error.unauthorized) onUnauthorized();
      else (loading ? setLoadError : setError)(formatApiError(error));
    };
    const refresh = async (force = false) => {
      if (disposed || document.hidden || acting) return;
      if (fetching) {
        queued ||= force;
        return;
      }
      fetching = true;
      const current = generation;
      try {
        const result: RuntimeInfo[] = await adminApi("GET", "runtimes");
        if (!disposed && current === generation) {
          setRows(result);
          setLoadError("");
        }
      } catch (error) {
        if (current === generation) reportError(error, true);
      } finally {
        fetching = false;
        if (queued) {
          queued = false;
          void refresh();
        }
      }
    };
    manage.current = async (id, action) => {
      if (acting || disposed) return;
      acting = true;
      generation++;
      setPending(id);
      setError("");
      try {
        await adminApi("POST", `runtimes/${encodeURIComponent(id)}/${action}`);
      } catch (error) {
        reportError(error);
      } finally {
        acting = false;
        if (!disposed) {
          setPending("");
          void refresh(true);
        }
      }
    };
    const visible = () => {
      if (!document.hidden) void refresh(true);
    };
    void refresh();
    const interval = setInterval(() => void refresh(), 3000);
    document.addEventListener("visibilitychange", visible);
    return () => {
      disposed = true;
      clearInterval(interval);
      document.removeEventListener("visibilitychange", visible);
    };
  }, []);
  return (
    <div>
      {error && <Alert variant="error">{error}</Alert>}
      {runtimeApi === null && !error && <p>{t("Loading settings…")}</p>}
      {runtimeApi !== null && (
        <form
          onSubmit={(event) => {
            event.preventDefault();
            void saveRuntimeApi();
          }}
        >
          <SaveConfirmation scope="runtimes" />
          <CheckboxField
            label={t("Enable runtime API")}
            checked={runtimeApi}
            disabled={runtimeReason !== null}
            onChange={(event) => setRuntimeApi(event.currentTarget.checked)}
          />
          {runtimeReason && <p class="sb-help-text">{runtimeReason}</p>}
          <Button
            type="submit"
            variant="primary"
            disabled={saving || runtimeReason !== null}
          >
            {t("Save")}
          </Button>
        </form>
      )}
      <p class="sb-help-text">
        {t("This page lists currently active Runtime API users.")}
      </p>

      {loadError && <Alert variant="error">{loadError}</Alert>}
      {rows === null && !loadError && <p>{t("Loading…")}</p>}
      {rows?.length === 0 && <p>{t("No runtimes have been started.")}</p>}
      {rows && rows.length > 0 && (
        <div style={{ overflowX: "auto" }}>
          <table class="sb-user-table">
            <thead>
              <tr>
                <th>{t("Space")}</th>
                <th>{t("User")}</th>
                <th>{t("Status")}</th>
                <th>{t("CPU")}</th>
                <th>{t("Memory")}</th>
                <th>{t("Index size")}</th>
                <th>{t("Actions")}</th>
              </tr>
            </thead>
            <tbody>
              {rows.map((row) => (
                <tr key={row.id}>
                  <td>{row.spaceName}</td>
                  <td>{row.username ?? t("Accountless")}</td>
                  <td>
                    {row.status === "stop_failed"
                      ? t("Stop failed")
                      : row.status}
                  </td>
                  <td>
                    {row.cpuPercent === null
                      ? t("Unavailable")
                      : `${row.cpuPercent.toFixed(1)}%`}
                  </td>
                  <td>{bytes(row.memoryBytes)}</td>
                  <td>{bytes(row.diskBytes)}</td>
                  <td>
                    <Button
                      disabled={
                        !!pending ||
                        !["starting", "running", "stop_failed"].includes(
                          row.status,
                        )
                      }
                      onClick={() => manage.current(row.id, "stop")}
                    >
                      {t("Stop")}
                    </Button>{" "}
                    <Button
                      disabled={!!pending || row.status === "stopping"}
                      onClick={() => manage.current(row.id, "reset")}
                    >
                      {t("Reset")}
                    </Button>
                    {pending === row.id && <span> {t("Working…")}</span>}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          <p class="sb-help-text">
            {t(
              'Memory usage is an estimate. "Stop" stops the client, "Reset" stops and deletes the index. The next Runtime API request can start a new runtime.',
            )}
          </p>
        </div>
      )}
    </div>
  );
}
