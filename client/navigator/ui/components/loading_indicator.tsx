import { t } from "../../../i18n.ts";

export function LoadingIndicator() {
  return (
    <span className="sb-nav-spinner" role="status" aria-label={t("Loading")} />
  );
}
