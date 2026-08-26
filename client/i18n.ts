import { zh } from "./i18n/zh.ts";

type LanguageSetting = "auto" | "en" | "zh";

type ClientConfigHost = {
  client?: {
    config?: {
      get<T>(path: string, defaultValue: T): T;
    };
  };
  parent?: ClientConfigHost;
};

/**
 * 配置面板运行在同源 iframe 中，因此先读当前窗口，再尝试读父窗口。
 * `.spaces`、首次设置和登录页没有 Client 实例，会自然回落到自动语言。
 */
function languageSetting(): LanguageSetting {
  const scope = globalThis as typeof globalThis & ClientConfigHost;
  const localConfig = scope.client?.config;
  if (localConfig) return localConfig.get("ui.language", "auto");

  try {
    const parentConfig = scope.parent?.client?.config;
    if (parentConfig) {
      return parentConfig.get("ui.language", "auto");
    }
  } catch {
    // 跨源 iframe 无权读取父窗口；按浏览器语言处理即可。
  }

  return "auto";
}

function currentLanguage(): "en" | "zh" {
  const configured = languageSetting();
  if (configured === "en" || configured === "zh") return configured;
  return typeof navigator !== "undefined" &&
    navigator.language.toLowerCase().startsWith("zh")
    ? "zh"
    : "en";
}

/** 使用英文原文作为键；缺少翻译时原样返回，保证英文界面兼容。 */
export function t(key: string): string {
  return currentLanguage() === "zh" ? (zh[key] ?? key) : key;
}
