import { afterEach, expect, test, vi } from "vitest";
import { t } from "./i18n.ts";

afterEach(() => vi.unstubAllGlobals());

function setLanguage(language: string) {
  vi.stubGlobal("client", {
    config: { get: () => language },
  });
}

test("uses the configured Chinese dictionary with English fallback", () => {
  setLanguage("zh");
  expect(t("Save")).toBe("保存");
  expect(t("Untranslated string")).toBe("Untranslated string");
});

test("keeps English when configured explicitly", () => {
  setLanguage("en");
  expect(t("Save")).toBe("Save");
});

test("auto-detects Chinese from the browser language", () => {
  setLanguage("auto");
  vi.stubGlobal("navigator", { language: "zh-CN" });
  expect(t("Save")).toBe("保存");
});

test("reads the parent client config inside a panel iframe", () => {
  vi.stubGlobal("client", undefined);
  vi.stubGlobal("parent", {
    client: { config: { get: () => "zh" } },
  });
  expect(t("Save")).toBe("保存");
});
