import React, { createContext, useCallback, useContext, useEffect, useMemo, useState } from 'react';
import { api, setActiveApiLocale } from '../api';
import { isDesktopShell, sendWindowCommand } from '../windowBridge';
import {
  translateBackendText,
  translateCaptureMode,
  translateNodeDefaultName,
  translatePurityGradeLabel,
  translatePurityRiskBadge,
  translateSeatSubtitle,
  translateTakeoverMode,
} from './backendTranslator';
import { en } from './locales/en';
import { ru } from './locales/ru';
import { zhCN, type ZhCNMessages } from './locales/zh-CN';
import {
  LANGUAGE_LABELS,
  LANGUAGE_SHORT_CODES,
  SUPPORTED_LOCALES,
  detectBrowserLocale,
  normalizeLanguagePreference,
  resolveLocale,
  type DeepSchema,
  type LanguagePreference,
  type Locale,
  type PluralForms,
  type PluralLeafPaths,
  type StringLeafPaths,
  type TranslationParams,
} from './types';

export {
  LANGUAGE_LABELS,
  LANGUAGE_SHORT_CODES,
  SUPPORTED_LOCALES,
  detectBrowserLocale,
  normalizeLanguagePreference,
  resolveLocale,
  translateBackendText,
  translateCaptureMode,
  translateNodeDefaultName,
  translatePurityGradeLabel,
  translatePurityRiskBadge,
  translateSeatSubtitle,
  translateTakeoverMode,
};
export type { LanguagePreference, Locale, PluralForms, TranslationParams };

export type TranslationSchema = DeepSchema<ZhCNMessages>;
export type TranslationKey = StringLeafPaths<ZhCNMessages>;
export type PluralTranslationKey = PluralLeafPaths<ZhCNMessages>;

export const I18N_STORAGE_KEY = 'aph.language.pref';

const CATALOGS: Record<Locale, TranslationSchema> = {
  'zh-CN': zhCN,
  en,
  ru,
};

const pluralRulesCache: Partial<Record<Locale, Intl.PluralRules>> = {};

function getPluralRules(locale: Locale): Intl.PluralRules {
  let cached = pluralRulesCache[locale];
  if (!cached) {
    cached = new Intl.PluralRules(locale);
    pluralRulesCache[locale] = cached;
  }
  return cached;
}

function getNestedValue(obj: unknown, path: string): unknown {
  let cur: unknown = obj;
  for (const part of path.split('.')) {
    if (cur && typeof cur === 'object' && part in (cur as Record<string, unknown>)) {
      cur = (cur as Record<string, unknown>)[part];
    } else {
      return undefined;
    }
  }
  return cur;
}

function interpolate(template: string, params?: TranslationParams): string {
  if (!params) return template;
  return template.replace(/\{(\w+)\}/g, (whole, key: string) => {
    const val = params[key];
    return val === undefined ? whole : String(val);
  });
}

export function loadStoredLanguagePreference(): LanguagePreference {
  try {
    const raw = window.localStorage.getItem(I18N_STORAGE_KEY);
    if (!raw) return 'system';
    return normalizeLanguagePreference(raw);
  } catch {
    return 'system';
  }
}

export function saveStoredLanguagePreference(pref: LanguagePreference): void {
  try {
    window.localStorage.setItem(I18N_STORAGE_KEY, pref);
  } catch {
    // ignore storage quota errors
  }
}

export function translateKey(
  locale: Locale,
  key: TranslationKey,
  params?: TranslationParams
): string {
  const val = getNestedValue(CATALOGS[locale], key);
  if (typeof val === 'string') {
    return interpolate(val, params);
  }
  const fallback = getNestedValue(CATALOGS['zh-CN'], key);
  if (typeof fallback === 'string') {
    return interpolate(fallback, params);
  }
  return key;
}

export function translatePlural(
  locale: Locale,
  key: PluralTranslationKey,
  count: number,
  params?: TranslationParams
): string {
  const forms =
    (getNestedValue(CATALOGS[locale], key) as PluralForms | undefined) ??
    (getNestedValue(CATALOGS['zh-CN'], key) as PluralForms | undefined);
  if (!forms || typeof forms !== 'object') {
    return String(count);
  }
  const category = getPluralRules(locale).select(Math.abs(count));
  const template =
    (category === 'one' && forms.one) ||
    (category === 'few' && forms.few) ||
    (category === 'many' && forms.many) ||
    forms.other;
  return interpolate(template, { count, ...params });
}

export function formatRelativeSyncLabel(
  iso: string | null | undefined,
  nowMs: number,
  locale: Locale
): string | null {
  if (!iso) return null;
  const ts = Date.parse(iso);
  if (!Number.isFinite(ts)) return null;
  const diffSec = Math.max(0, Math.floor((nowMs - ts) / 1000));
  if (diffSec < 60) return translateKey(locale, 'common.quotaTime.justNowSynced');
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return translateKey(locale, 'common.quotaTime.minsAgoSynced', { mins });
  const hours = Math.floor(mins / 60);
  if (hours < 24) return translateKey(locale, 'common.quotaTime.hoursAgoSynced', { hours });
  return translateKey(locale, 'common.quotaTime.daysAgoSynced', { days: Math.floor(hours / 24) });
}

export interface I18nContextValue {
  preference: LanguagePreference;
  locale: Locale;
  setLanguage: (pref: LanguagePreference, options?: { persistRemote?: boolean }) => Promise<void>;
  t: (key: TranslationKey, params?: TranslationParams) => string;
  tp: (key: PluralTranslationKey, count: number, params?: TranslationParams) => string;
  formatDate: (input: string | number | Date) => string;
  formatTime: (input: string | number | Date) => string;
  formatDateTime: (input: string | number | Date) => string;
  formatShortDateTime: (input: string | number | Date) => string;
  formatRelativeSync: (iso: string | null | undefined, nowMs: number) => string | null;
  translateBackend: (raw?: string | null) => string;
  translateSeatSubtitle: (seatId: string, raw: string) => string;
  translateCaptureMode: (raw: string) => string;
  translateNodeName: (raw: string) => string;
  translatePurityGrade: (grade?: string | null) => string;
  translatePurityBadge: (raw?: string | null) => string;
  translateTakeoverMode: (raw?: string | null) => string;
}

const I18nContext = createContext<I18nContextValue | null>(null);

export const I18nProvider: React.FC<{ children: React.ReactNode }> = ({ children }) => {
  const [preference, setPreference] = useState<LanguagePreference>(() => loadStoredLanguagePreference());
  const [locale, setLocale] = useState<Locale>(() => resolveLocale(loadStoredLanguagePreference()));

  const applyPrefLocally = useCallback((nextPref: LanguagePreference) => {
    const normalized = normalizeLanguagePreference(nextPref);
    const resolved = resolveLocale(normalized);
    setPreference(normalized);
    setLocale(resolved);
    saveStoredLanguagePreference(normalized);
    if (typeof document !== 'undefined') {
      document.documentElement.lang = resolved;
    }
    setActiveApiLocale(resolved);
  }, []);

  // 启动即同步 document.lang 与 api.ts 语言，并从后端偏好做一次权威对齐
  useEffect(() => {
    const resolved = resolveLocale(preference);
    if (typeof document !== 'undefined') {
      document.documentElement.lang = resolved;
    }
    setActiveApiLocale(resolved);
  }, [preference]);

  useEffect(() => {
    let alive = true;
    void api
      .getPreferences()
      .then(p => {
        if (!alive || !p?.language) return;
        const remotePref = normalizeLanguagePreference(p.language);
        applyPrefLocally(remotePref);
      })
      .catch(() => {
        // 离线或测试兜底时维持本地偏好
      });
    return () => {
      alive = false;
    };
  }, [applyPrefLocally]);

  // 监听跨窗口（主窗 / 托盘快捷面板 / 悬浮监控窗）语言偏好变更事件
  useEffect(() => {
    const onStorage = (ev: StorageEvent) => {
      if (ev.key === I18N_STORAGE_KEY && ev.newValue) {
        const nextPref = normalizeLanguagePreference(ev.newValue);
        const resolved = resolveLocale(nextPref);
        setPreference(nextPref);
        setLocale(resolved);
        if (typeof document !== 'undefined') {
          document.documentElement.lang = resolved;
        }
        setActiveApiLocale(resolved);
      }
    };
    const onLanguageChange = () => {
      if (preference === 'system') {
        const resolved = detectBrowserLocale();
        setLocale(resolved);
        if (typeof document !== 'undefined') {
          document.documentElement.lang = resolved;
        }
        setActiveApiLocale(resolved);
      }
    };
    window.addEventListener('storage', onStorage);
    window.addEventListener('languagechange', onLanguageChange);
    return () => {
      window.removeEventListener('storage', onStorage);
      window.removeEventListener('languagechange', onLanguageChange);
    };
  }, [preference]);

  const setLanguage = useCallback(
    async (nextPref: LanguagePreference, options?: { persistRemote?: boolean }) => {
      const normalized = normalizeLanguagePreference(nextPref);
      applyPrefLocally(normalized);
      if (options?.persistRemote !== false) {
        try {
          await api.updatePreferences({ language: normalized });
          if (isDesktopShell()) {
            sendWindowCommand({ type: 'window:preferencesSync' });
          }
        } catch {
          // 保留本地已生效语言，避免 UI 卡住
        }
      }
    },
    [applyPrefLocally]
  );

  const value = useMemo<I18nContextValue>(() => {
    const toDate = (input: string | number | Date): Date | null => {
      const d = input instanceof Date ? input : new Date(input);
      return Number.isFinite(d.getTime()) ? d : null;
    };
    return {
      preference,
      locale,
      setLanguage,
      t: (key, params) => translateKey(locale, key, params),
      tp: (key, count, params) => translatePlural(locale, key, count, params),
      formatDate: input => {
        const d = toDate(input);
        return d ? d.toLocaleDateString(locale) : '—';
      },
      formatTime: input => {
        const d = toDate(input);
        return d ? d.toLocaleTimeString(locale, { hour12: false }) : '—';
      },
      formatDateTime: input => {
        const d = toDate(input);
        return d ? d.toLocaleString(locale, { hour12: false }) : '—';
      },
      formatShortDateTime: input => {
        const d = toDate(input);
        return d
          ? d.toLocaleString(locale, {
              month: '2-digit',
              day: '2-digit',
              hour: '2-digit',
              minute: '2-digit',
              hour12: false,
            })
          : '—';
      },
      formatRelativeSync: (iso, nowMs) => formatRelativeSyncLabel(iso, nowMs, locale),
      translateBackend: raw => translateBackendText(raw, locale),
      translateSeatSubtitle: (seatId, raw) => translateSeatSubtitle(seatId, raw, locale),
      translateCaptureMode: raw => translateCaptureMode(raw, locale),
      translateNodeName: raw => translateNodeDefaultName(raw, locale),
      translatePurityGrade: grade => translatePurityGradeLabel(grade, locale),
      translatePurityBadge: raw => translatePurityRiskBadge(raw, locale),
      translateTakeoverMode: raw => translateTakeoverMode(raw, locale),
    };
  }, [preference, locale, setLanguage]);

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
};

export function useI18n(): I18nContextValue {
  const ctx = useContext(I18nContext);
  if (!ctx) {
    throw new Error('useI18n must be used within I18nProvider');
  }
  return ctx;
}
