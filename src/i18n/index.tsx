/// <reference types="vite/client" />
import React, {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { listenHostEvent, remoteApi } from "../api/remote";
import type enBundle from "./locales/en.json";
import {
  AVAILABLE_LOCALES,
  ROOT_FALLBACK_LANGUAGE,
  detectHostSystemLocale,
  normalizeLocaleCode,
  type LocaleMeta,
} from "./localeUtils";

export {
  AVAILABLE_LOCALES,
  CANONICAL_LOCALE_CODES,
  ROOT_FALLBACK_LANGUAGE,
  detectHostSystemLocale,
  matchSupportedLocale,
  normalizeLocaleCode,
  resolveBrowserLocale,
  type LocaleMeta,
  type TextDirection,
} from "./localeUtils";

export type TranslationBundle = typeof enBundle;
export type TranslationVars = Record<string, string | number | null | undefined>;

type DotJoin<K, P> = K extends string | number
  ? P extends string | number
    ? `${K}.${P}`
    : never
  : never;

type NestedLeafKeys<T> = {
  [K in Exclude<keyof T, "_meta"> & (string | number)]: T[K] extends Record<string, unknown>
    ? DotJoin<K, NestedLeafKeys<T[K]>>
    : `${K}`;
}[Exclude<keyof T, "_meta"> & (string | number)];

export type TranslationKey = NestedLeafKeys<TranslationBundle>;

const STORAGE_LANG_KEY = "kuku_remote_ui_language";
const LEGACY_STORAGE_LANG_KEY = "kuku_remote_lang";

// Lazily load every locale including `en.json` as individual per-locale chunks so non-English
// users never block Frame 0 parsing two full locale catalogs.
const localeLoaders = import.meta.glob<Record<string, unknown>>("./locales/*.json", {
  import: "default",
});

const LOADED_LOCALES: Record<string, Record<string, unknown>> = {};

const INFLIGHT_LOADS = new Map<string, Promise<void>>();

function readQueryLanguageOverride(): string | null {
  if (typeof window === "undefined") return null;
  try {
    const q = new URLSearchParams(window.location.search).get("lang");
    return q && q.trim() ? q.trim() : null;
  } catch {
    return null;
  }
}

function readStoredLanguage(): string | null {
  try {
    return localStorage.getItem(STORAGE_LANG_KEY) || localStorage.getItem(LEGACY_STORAGE_LANG_KEY);
  } catch {
    return null;
  }
}

function resolveInitialLanguage(): string {
  const queryLang = readQueryLanguageOverride();
  if (queryLang) {
    return normalizeLocaleCode(queryLang);
  }
  const stored = readStoredLanguage();
  if (stored && stored.trim()) {
    return normalizeLocaleCode(stored);
  }
  return detectHostSystemLocale();
}

/**
 * Ensures the async chunk for the given locale is loaded into memory.
 * Deduplicates concurrent requests and never throws on chunk failure
 * (leaving synchronous `"en"` fallback active).
 */
export function ensureLocaleLoaded(code: string): Promise<void> {
  const norm = normalizeLocaleCode(code);
  if (LOADED_LOCALES[norm]) {
    return Promise.resolve();
  }
  const existing = INFLIGHT_LOADS.get(norm);
  if (existing) {
    return existing;
  }
  const loaderKey = `./locales/${norm}.json`;
  const loader = localeLoaders[loaderKey];
  if (!loader) {
    return Promise.resolve();
  }
  const promise = loader()
    .then((mod) => {
      if (mod && typeof mod === "object") {
        LOADED_LOCALES[norm] = mod;
      }
    })
    .catch((err) => {
      console.warn(`[i18n] failed to load locale "${norm}", falling back to "${ROOT_FALLBACK_LANGUAGE}":`, err);
    })
    .finally(() => {
      INFLIGHT_LOADS.delete(norm);
    });
  INFLIGHT_LOADS.set(norm, promise);
  return promise;
}

/**
 * Preloads the resolved startup locale chunk before React renders frame 0.
 * Non-English startups kick off `en.json` asynchronously in the background as a fallback.
 */
export async function preloadInitialLocale(): Promise<string> {
  const code = resolveInitialLanguage();
  await ensureLocaleLoaded(code);
  if (code !== ROOT_FALLBACK_LANGUAGE) {
    void ensureLocaleLoaded(ROOT_FALLBACK_LANGUAGE);
  }
  return code;
}

function lookupNested(obj: Record<string, unknown> | undefined, key: string): string | undefined {
  if (!obj) return undefined;
  let cur: unknown = obj;
  for (const part of key.split(".")) {
    if (!cur || typeof cur !== "object") return undefined;
    cur = (cur as Record<string, unknown>)[part];
  }
  return typeof cur === "string" ? cur : undefined;
}

function interpolate(template: string, vars?: TranslationVars): string {
  if (!vars) return template;
  return template.replace(/\{([A-Za-z0-9_]+)\}/g, (_, k: string) => {
    const val = vars[k];
    return val === undefined || val === null ? "" : String(val);
  });
}

export function translateDirect(
  language: string,
  key: TranslationKey | (string & {}),
  vars?: TranslationVars
): string {
  const norm = normalizeLocaleCode(language);
  const raw =
    lookupNested(LOADED_LOCALES[norm], key) ??
    (norm === "zh-TW" ? lookupNested(LOADED_LOCALES["zh-CN"], key) : undefined) ??
    lookupNested(LOADED_LOCALES[ROOT_FALLBACK_LANGUAGE], key) ??
    key;
  return interpolate(raw, vars);
}

interface I18nContextValue {
  language: string;
  setLanguage: (nextLang: string) => void;
  t: (key: TranslationKey | (string & {}), vars?: TranslationVars) => string;
  locales: LocaleMeta[];
}

const I18nContext = createContext<I18nContextValue>({
  language: ROOT_FALLBACK_LANGUAGE,
  setLanguage: () => {},
  t: (key, vars) => translateDirect(ROOT_FALLBACK_LANGUAGE, key, vars),
  locales: AVAILABLE_LOCALES,
});

export function I18nProvider({ children }: { children: React.ReactNode }) {
  const [language, setLanguageState] = useState<string>(() => resolveInitialLanguage());
  const [catalogTick, setCatalogTick] = useState(0);
  const switchSeqRef = useRef(0);

  useEffect(() => {
    const meta = AVAILABLE_LOCALES.find((l) => l.code === language);
    if (typeof document !== "undefined") {
      document.documentElement.lang = language;
      document.documentElement.dir = meta?.dir ?? "ltr";
    }
  }, [language]);

  // Ensure the active locale chunk (and async `en` fallback) are loaded if startup preload missed them.
  useEffect(() => {
    const needActive = !LOADED_LOCALES[language];
    const needFallback = language !== ROOT_FALLBACK_LANGUAGE && !LOADED_LOCALES[ROOT_FALLBACK_LANGUAGE];
    if (!needActive && !needFallback) return;
    let active = true;
    const seq = switchSeqRef.current;
    const pending: Promise<void>[] = [];
    if (needActive) pending.push(ensureLocaleLoaded(language));
    if (needFallback) pending.push(ensureLocaleLoaded(ROOT_FALLBACK_LANGUAGE));
    void Promise.all(pending).then(() => {
      if (!active || seq !== switchSeqRef.current) return;
      if (LOADED_LOCALES[language] || LOADED_LOCALES[ROOT_FALLBACK_LANGUAGE]) {
        setCatalogTick((v) => v + 1);
      }
    });
    return () => {
      active = false;
    };
  }, [language]);

  const applyLanguageAsync = useCallback(
    async (rawLang: string, options?: { persistLocal?: boolean; syncHost?: boolean }) => {
      const code = normalizeLocaleCode(rawLang);
      const seq = ++switchSeqRef.current;
      if (options?.persistLocal) {
        try {
          localStorage.setItem(STORAGE_LANG_KEY, code);
        } catch {
          // ignore
        }
      }
      if (options?.syncHost) {
        void remoteApi.syncUiPreferences(code, null).catch(() => {});
      }
      await ensureLocaleLoaded(code);
      if (seq !== switchSeqRef.current) return;
      setLanguageState(code);
      setCatalogTick((v) => v + 1);
    },
    []
  );

  // Inherit persisted host app language across isolated WebView2 profiles (`--crash-dialog`)
  // and migrate existing localStorage language to `<data_dir>/ui_preferences.json`.
  useEffect(() => {
    let active = true;
    const queryLang = readQueryLanguageOverride();
    void remoteApi
      .getUiPreferences()
      .then((prefs) => {
        if (!active) return;
        if (prefs?.language && prefs.language.trim()) {
          const code = normalizeLocaleCode(prefs.language);
          if (!queryLang) {
            void applyLanguageAsync(code, { persistLocal: true });
          } else {
            try {
              localStorage.setItem(STORAGE_LANG_KEY, code);
            } catch {
              // ignore
            }
          }
        } else if (!queryLang) {
          // Persist the main app's resolved language so `--crash-dialog` always inherits it.
          const initCode = resolveInitialLanguage();
          void remoteApi.syncUiPreferences(initCode, null).catch(() => {});
        }
      })
      .catch(() => {});

    let unlisten: (() => void) | undefined;
    void listenHostEvent<{ language?: string | null }>("kuku-ui-preferences-updated", (ev) => {
      if (ev.payload?.language) {
        void applyLanguageAsync(ev.payload.language, { persistLocal: true });
      }
    })
      .then((fn) => {
        if (!active) fn();
        else unlisten = fn;
      })
      .catch(() => {});

    return () => {
      active = false;
      unlisten?.();
    };
  }, [applyLanguageAsync]);

  useEffect(() => {
    if (typeof window === "undefined") return;
    const onStorage = (ev: StorageEvent) => {
      if (
        (ev.key === STORAGE_LANG_KEY || ev.key === LEGACY_STORAGE_LANG_KEY) &&
        ev.newValue
      ) {
        void applyLanguageAsync(ev.newValue);
      }
    };
    window.addEventListener("storage", onStorage);
    return () => window.removeEventListener("storage", onStorage);
  }, [applyLanguageAsync]);

  const setLanguage = useCallback(
    (nextLang: string) => {
      void applyLanguageAsync(nextLang, { persistLocal: true, syncHost: true });
    },
    [applyLanguageAsync]
  );

  const t = useCallback(
    (key: TranslationKey | (string & {}), vars?: TranslationVars) =>
      translateDirect(language, key, vars),
    [language, catalogTick]
  );

  const value = useMemo(
    () => ({ language, setLanguage, t, locales: AVAILABLE_LOCALES }),
    [language, setLanguage, t]
  );

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

export function useI18n() {
  return useContext(I18nContext);
}
