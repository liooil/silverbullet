import { useCallback, useState } from "preact/hooks";
import { X } from "preact-feather";
import * as editor from "../../../../plug-api/syscalls/editor.ts";
import { useCfg } from "../cfg_context.tsx";
import { EditorsContext } from "../editors_context.tsx";
import { useConfigEditor } from "../use_config_editor.ts";
import { useShortcutEditor } from "../use_shortcut_editor.ts";
import { useLibrariesEditor } from "../use_libraries_editor.ts";
import { useSave } from "../use_save.ts";
import { useGlobalEscape } from "../use_global_escape.ts";
import { ConfigurationTab } from "./configuration_tab.tsx";
import { ShortcutsTab } from "./shortcuts_tab.tsx";
import { LibrariesTab } from "./libraries_tab.tsx";
import { Alert, Button, Tabs } from "@silverbulletmd/silverbullet/ui";
import type { TabId } from "../types.ts";
import { t } from "../../../../client/i18n.ts";

const TABS: { id: TabId; label: string }[] = [
  { id: "configuration", label: "Configuration" },
  { id: "shortcuts", label: "Keyboard Shortcuts" },
  { id: "libraries", label: "Libraries" },
];

async function close() {
  await editor.hidePanel("modal");
  await editor.focus();
}

async function openConfigPage() {
  await editor.navigate("CONFIG");
  await editor.hidePanel("modal");
  await editor.focus();
}

function Header({ tab, setTab }: { tab: TabId; setTab: (t: TabId) => void }) {
  return (
    <div id="cfg-header">
      <h1>{t("Configuration")}</h1>
      <button id="cfg-close" title={t("Close")} onClick={close}>
        <X size={18} />
      </button>
      <Tabs
        items={TABS.map((tabSpec) => ({
          label: t(tabSpec.label),
          active: tab === tabSpec.id,
          onSelect: () => setTab(tabSpec.id),
        }))}
      />
    </div>
  );
}

function SaveFooter({
  saving,
  save,
  error,
  dismissError,
}: {
  saving: boolean;
  save: () => void;
  error?: string;
  dismissError: () => void;
}) {
  return (
    <>
      {error && (
        <Alert variant="error" class="cfg-banner">
          <span>{error}</span>
          <Button variant="icon" title={t("Dismiss")} onClick={dismissError}>
            <X size={14} />
          </Button>
        </Alert>
      )}
      <div id="cfg-footer">
        <a
          href="#"
          id="cfg-edit-config"
          onClick={(e) => {
            e.preventDefault();
            void openConfigPage();
          }}
        >
          {t("Changes will be reflected in CONFIG.md")}
        </a>
        <Button
          id="cfg-cancel"
          disabled={saving}
          onClick={close}
          shortcut="esc"
        >
          {t("Cancel")}
        </Button>
        <Button
          variant="primary"
          id="cfg-save"
          disabled={saving}
          onClick={save}
        >
          {saving ? (
            <>
              <span class="cfg-spinner"></span>
              {t("Saving…")}
            </>
          ) : (
            t("Save & Apply")
          )}
        </Button>
      </div>
    </>
  );
}

function LibrariesFooter() {
  return (
    <div id="cfg-footer">
      <span id="cfg-edit-config" class="lib-footer-note">
        {t("Library changes are applied immediately.")}
      </span>
      <Button onClick={close} shortcut="esc">
        {t("Close")}
      </Button>
    </div>
  );
}

export function App() {
  const { cfg } = useCfg();
  const config = useConfigEditor();
  const shortcuts = useShortcutEditor();
  const libraries = useLibrariesEditor(cfg.libraries);
  const {
    save,
    saving,
    error: saveError,
    dismissError,
  } = useSave(config, shortcuts);
  const [tab, setTab] = useState<TabId>(cfg.initialTab);

  useGlobalEscape(useCallback(() => close(), []));

  return (
    <EditorsContext.Provider value={{ config, shortcuts, libraries }}>
      <Header tab={tab} setTab={setTab} />
      <div id="cfg-content">
        {tab === "configuration" ? (
          <ConfigurationTab />
        ) : tab === "shortcuts" ? (
          <ShortcutsTab />
        ) : (
          <LibrariesTab />
        )}
      </div>
      {tab === "libraries" ? (
        <LibrariesFooter />
      ) : (
        <SaveFooter
          saving={saving}
          save={save}
          error={saveError}
          dismissError={dismissError}
        />
      )}
    </EditorsContext.Provider>
  );
}
