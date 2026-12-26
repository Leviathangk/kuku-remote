export const CANONICAL_PLUGIN_LOCALES = [
  "en",
  "zh-CN",
  "zh-TW",
  "ja",
  "es",
  "de",
  "pt-BR",
  "ru",
  "ko",
  "fr",
] as const;

export const PLUGIN_ICON_WHITELIST: ReadonlySet<string> = new Set([
  "puzzle",
  "sparkles",
  "bot",
  "folder-sync",
  "folder",
  "terminal",
  "network",
  "globe",
  "palette",
  "keyboard",
  "gamepad",
  "monitor",
  "mic",
  "power",
  "shield",
  "bell",
  "activity",
  "sliders",
  "wrench",
  "eye",
  "camera",
  "scissors",
  "clipboard",
  "clock",
  "compass",
  "cpu",
  "database",
  "download",
  "upload",
  "file-text",
  "flame",
  "heart",
  "layers",
  "lock",
  "search",
  "star",
  "zap",
]);

/**
 * Strips HTML angle brackets and control/newline chars from plugin-supplied UI labels,
 * then enforces a strict Unicode character ceiling so long translations cannot break layout.
 */
function stripControlChars(input: string, replacement: string, keepWhitespace: boolean): string {
  let out = "";
  for (let i = 0; i < input.length; i += 1) {
    const code = input.charCodeAt(i);
    const isControl = code <= 0x1f || code === 0x7f;
    if (isControl && !(keepWhitespace && (code === 0x09 || code === 0x0a || code === 0x0d))) {
      out += replacement;
    } else {
      out += input[i];
    }
  }
  return out;
}

export function sanitizeSlotPlainText(raw: unknown, maxChars: number): string {
  if (typeof raw !== "string") return "";
  const cleaned = stripControlChars(
    raw.replace(/<[^>]*>/g, "").replace(/[<>]/g, ""),
    " ",
    false
  )
    .replace(/\s+/g, " ")
    .trim();
  if (!cleaned) return "";
  const chars = Array.from(cleaned);
  return chars.length > maxChars ? chars.slice(0, maxChars).join("") : cleaned;
}

/**
 * Sanitizes a localized dictionary from a plugin manifest or RPC payload.
 */
export function sanitizeLocalizedTextMap(
  raw: unknown,
  maxChars: number
): Record<string, string> | undefined {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return undefined;
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(raw as Record<string, unknown>)) {
    const cleanKey = k.trim();
    if (!cleanKey) continue;
    const cleanVal = sanitizeSlotPlainText(v, maxChars);
    if (cleanVal) out[cleanKey] = cleanVal;
  }
  return Object.keys(out).length > 0 ? out : undefined;
}

/**
 * Strips HTML angle brackets and control chars while preserving newlines for multi-line guides.
 */
export function sanitizeMultilinePlainText(raw: unknown, maxChars: number): string {
  if (typeof raw !== "string") return "";
  const cleaned = stripControlChars(
    raw.replace(/<[^>]*>/g, "").replace(/[<>]/g, ""),
    "",
    true
  )
    .replace(/\r\n/g, "\n")
    .trim();
  if (!cleaned) return "";
  const chars = Array.from(cleaned);
  return chars.length > maxChars ? chars.slice(0, maxChars).join("") : cleaned;
}

/**
 * Deterministic 5-tier localization resolver for multi-line plugin guide bodies.
 */
export function resolvePluginLocalizedMultilineText(
  text: Record<string, string> | string | undefined | null,
  locale: string | undefined | null,
  fallback = "",
  maxChars = 2000
): string {
  if (typeof text === "string") {
    return sanitizeMultilinePlainText(text, maxChars) || sanitizeMultilinePlainText(fallback, maxChars);
  }
  if (!text || typeof text !== "object") {
    return sanitizeMultilinePlainText(fallback, maxChars);
  }
  const normalized = new Map<string, string>();
  for (const [k, v] of Object.entries(text)) {
    const cleaned = sanitizeMultilinePlainText(v, maxChars);
    if (!cleaned) continue;
    normalized.set(k.trim().replace(/_/g, "-").toLowerCase(), cleaned);
  }
  if (normalized.size === 0) {
    return sanitizeMultilinePlainText(fallback, maxChars);
  }
  const rawLoc = (locale ?? "").trim().replace(/_/g, "-").toLowerCase();
  if (rawLoc) {
    const exact = normalized.get(rawLoc);
    if (exact) return exact;
    const base = rawLoc.split("-")[0];
    if (base === "zh") {
      if (rawLoc === "zh-hk" || rawLoc === "zh-mo" || rawLoc === "zh-hant") {
        const trad = normalized.get("zh-tw");
        if (trad) return trad;
      }
      const simp = normalized.get("zh-cn");
      if (simp) return simp;
    }
    if (base === "pt") {
      const br = normalized.get("pt-br");
      if (br) return br;
    }
    if (base === "en") {
      const en = normalized.get("en");
      if (en) return en;
    }
    for (const [k, v] of normalized.entries()) {
      if (k === base || k.startsWith(`${base}-`)) return v;
    }
  }
  return (
    normalized.get("en") ??
    normalized.get("zh-cn") ??
    normalized.values().next().value ??
    sanitizeMultilinePlainText(fallback, maxChars)
  );
}

/**
 * Deterministic 5-tier localization resolver shared across all plugin UI slots:
 * 1. Exact canonical match (`zh-TW`, `pt-BR`, `ja`, etc.)
 * 2. Case/underscore normalized match (`zh_CN`, `en-US`, `pt_BR`)
 * 3. Language-family fallback (`zh-HK`/`zh-MO`/`zh-Hant` -> `zh-TW`/`zh-CN`, `pt-*` -> `pt-BR`, `en-*` -> `en`)
 * 4. Root fallbacks (`en` -> `zh-CN`)
 * 5. First non-empty entry -> `fallback`
 */
export function resolvePluginLocalizedText(
  text: Record<string, string> | string | undefined | null,
  locale: string | undefined | null,
  fallback = "",
  maxChars = 80
): string {
  if (typeof text === "string") {
    return sanitizeSlotPlainText(text, maxChars) || sanitizeSlotPlainText(fallback, maxChars);
  }
  if (!text || typeof text !== "object") {
    return sanitizeSlotPlainText(fallback, maxChars);
  }

  const normalized = new Map<string, string>();
  for (const [k, v] of Object.entries(text)) {
    const cleaned = sanitizeSlotPlainText(v, maxChars);
    if (!cleaned) continue;
    normalized.set(k.trim().replace(/_/g, "-").toLowerCase(), cleaned);
  }
  if (normalized.size === 0) {
    return sanitizeSlotPlainText(fallback, maxChars);
  }

  const rawLoc = (locale ?? "").trim().replace(/_/g, "-").toLowerCase();
  if (rawLoc) {
    const exact = normalized.get(rawLoc);
    if (exact) return exact;

    const base = rawLoc.split("-")[0];
    if (base === "zh") {
      if (rawLoc === "zh-hk" || rawLoc === "zh-mo" || rawLoc === "zh-hant") {
        const trad = normalized.get("zh-tw");
        if (trad) return trad;
      }
      const simp = normalized.get("zh-cn");
      if (simp) return simp;
    }
    if (base === "pt") {
      const br = normalized.get("pt-br");
      if (br) return br;
    }
    if (base === "en") {
      const en = normalized.get("en");
      if (en) return en;
    }
    for (const [k, v] of normalized.entries()) {
      if (k === base || k.startsWith(`${base}-`)) {
        return v;
      }
    }
  }

  return (
    normalized.get("en") ??
    normalized.get("zh-cn") ??
    normalized.values().next().value ??
    sanitizeSlotPlainText(fallback, maxChars)
  );
}
