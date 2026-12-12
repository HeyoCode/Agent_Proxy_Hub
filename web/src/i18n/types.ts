export type LanguagePreference = "system" | "zh-CN" | "en" | "ru";
export type Locale = "zh-CN" | "en" | "ru";

export interface PluralForms {
  readonly one: string;
  readonly few?: string;
  readonly many?: string;
  readonly other: string;
}

export type TranslationParams = Record<string, string | number | undefined>;

/**
 * 强类型词典约束：
 * - 普通叶子节点必须为 string
 * - 复数节点（带 one/other）必须为 PluralForms
 * - 嵌套对象必须 100% 匹配基准语言 (zh-CN) 的键结构
 */
export type DeepSchema<T> = {
  [K in keyof T]: T[K] extends { readonly one: string; readonly other: string }
    ? PluralForms
    : T[K] extends string
      ? string
      : T[K] extends Record<string, unknown>
        ? DeepSchema<T[K]>
        : never;
};

/** 递归提取所有普通字符串叶子的点分路径 */
export type StringLeafPaths<T, Prefix extends string = ""> = {
  [K in keyof T & string]: T[K] extends { readonly one: string; readonly other: string }
    ? never
    : T[K] extends string
      ? Prefix extends ""
        ? K
        : `${Prefix}.${K}`
      : T[K] extends Record<string, unknown>
        ? StringLeafPaths<T[K], Prefix extends "" ? K : `${Prefix}.${K}`>
        : never;
}[keyof T & string];

/** 递归提取所有复数形态叶子的点分路径 */
export type PluralLeafPaths<T, Prefix extends string = ""> = {
  [K in keyof T & string]: T[K] extends { readonly one: string; readonly other: string }
    ? Prefix extends ""
      ? K
      : `${Prefix}.${K}`
    : T[K] extends string
      ? never
      : T[K] extends Record<string, unknown>
        ? PluralLeafPaths<T[K], Prefix extends "" ? K : `${Prefix}.${K}`>
        : never;
}[keyof T & string];

export const SUPPORTED_LOCALES: readonly Locale[] = ["zh-CN", "en", "ru"] as const;

export const LANGUAGE_LABELS: Record<Locale, string> = {
  "zh-CN": "简体中文",
  en: "English",
  ru: "Русский",
};

export const LANGUAGE_SHORT_CODES: Record<Locale, string> = {
  "zh-CN": "中",
  en: "EN",
  ru: "RU",
};

export function normalizeLanguagePreference(raw?: string | null): LanguagePreference {
  const val = (raw ?? "").trim();
  if (!val) return "system";
  const lower = val.toLowerCase();
  if (lower === "system" || lower === "auto") return "system";
  if (lower === "zh" || lower === "zh-cn" || lower === "zh_cn" || lower.startsWith("zh-hans")) {
    return "zh-CN";
  }
  if (lower === "ru" || lower.startsWith("ru-") || lower.startsWith("ru_")) {
    return "ru";
  }
  if (lower === "en" || lower.startsWith("en-") || lower.startsWith("en_")) {
    return "en";
  }
  return "system";
}

export function detectBrowserLocale(): Locale {
  if (typeof navigator === "undefined") return "en";
  const list =
    Array.isArray(navigator.languages) && navigator.languages.length > 0
      ? navigator.languages
      : [navigator.language || "en"];
  for (const tag of list) {
    const low = String(tag || "").toLowerCase();
    if (low.startsWith("ru")) return "ru";
    if (low.startsWith("zh")) return "zh-CN";
    if (low.startsWith("en")) return "en";
  }
  return "en";
}

export function resolveLocale(pref: LanguagePreference): Locale {
  if (pref === "system") return detectBrowserLocale();
  return pref;
}
