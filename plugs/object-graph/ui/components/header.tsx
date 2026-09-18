import { editor } from "@silverbulletmd/silverbullet/syscalls";
import { t } from "../../../../client/i18n.ts";
import { Button, Checkbox } from "@silverbulletmd/silverbullet/ui";

type Props = {
  ghostCount: number;
  onExpandAll: () => void;
  onCollapseAll: () => void;
  hideEdgeLabels: boolean;
  onToggleHideEdgeLabels: (v: boolean) => void;
  hideOrphans: boolean;
  onToggleHideOrphans: (v: boolean) => void;
};

export function Header({
  ghostCount,
  onExpandAll,
  onCollapseAll,
  hideEdgeLabels,
  onToggleHideEdgeLabels,
  hideOrphans,
  onToggleHideOrphans,
}: Props) {
  return (
    <header class="gv-header">
      <h1 class="gv-header-title">{t("Object Graph")}</h1>
      <div class="gv-header-actions">
        <label
          class="gv-header-toggle"
          title={t("Suppress edge labels on the canvas")}
        >
          <Checkbox
            checked={hideEdgeLabels}
            onChange={(e) =>
              onToggleHideEdgeLabels(
                (e.currentTarget as HTMLInputElement).checked,
              )
            }
          />
          {t("Hide labels")}
        </label>
        <label
          class="gv-header-toggle"
          title={t("Hide nodes with no visible incoming or outgoing relation")}
        >
          <Checkbox
            checked={hideOrphans}
            onChange={(e) =>
              onToggleHideOrphans((e.currentTarget as HTMLInputElement).checked)
            }
          />
          {t("Hide orphans")}
        </label>
        <Button
          title={t(
            "Follow every enabled relation outward until no ghosts remain",
          )}
          disabled={ghostCount === 0}
          onClick={onExpandAll}
        >
          {t("Expand all")}
        </Button>
        <Button
          title={t(
            "Reset view to the selected object and its direct relations",
          )}
          onClick={onCollapseAll}
        >
          {t("Focus")}
        </Button>
        <Button
          variant="icon"
          class="gv-close-button"
          title={t("Close (Esc)")}
          onClick={() => editor.hidePanel("modal")}
        >
          ×
        </Button>
      </div>
    </header>
  );
}
