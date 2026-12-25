import fs from "node:fs";
import path from "node:path";
import type { Plugin } from "vite";

const MIME_BY_EXT: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".htm": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".webp": "image/webp",
  ".wasm": "application/wasm",
};

const ALWAYS_BUNDLED_EXTRACTED_PLUGINS = ["kuku.screen-wall"] as const;

function isSafeRelSegment(rel: string): boolean {
  if (!rel || rel.includes("\0") || rel.includes("\\")) return false;
  const parts = rel.split("/");
  return parts.every((p) => p !== ".." && p !== "." && p.length > 0);
}

function resolvePluginSourceRoot(rootDir: string): string | null {
  const candidates = [
    path.resolve(rootDir, "..", "kuku-plugins", "plugins"),
    path.join(rootDir, ".kuku-plugins-cache", "staged"),
    path.join(rootDir, ".kuku-plugins-cache", "repo", "plugins"),
    path.join(rootDir, "public", "bundled-plugins"),
  ];
  for (const cand of candidates) {
    if (fs.existsSync(cand)) return cand;
  }
  return null;
}

function readProfileBundledPluginIds(rootDir: string, profile: string, srcRoot: string): string[] {
  const effectiveProfile =
    profile === "store" || profile === "offline-full" ? profile : "minimal";
  const profileCandidates = [
    path.resolve(rootDir, "..", "kuku-plugins", "profiles", `${effectiveProfile}.json`),
    path.join(rootDir, ".kuku-plugins-cache", "repo", "profiles", `${effectiveProfile}.json`),
  ];
  for (const profilePath of profileCandidates) {
    if (!fs.existsSync(profilePath)) continue;
    try {
      const parsed = JSON.parse(fs.readFileSync(profilePath, "utf8")) as { bundled?: unknown };
      if (Array.isArray(parsed.bundled)) {
        return parsed.bundled.filter(
          (id): id is string => typeof id === "string" && id.startsWith("kuku.")
        );
      }
    } catch {
      // Try next candidate.
    }
  }
  const generatedMetaPath = path.join(rootDir, "src", "plugins", ".generated-bundled-plugins.json");
  if (fs.existsSync(generatedMetaPath)) {
    try {
      const meta = JSON.parse(fs.readFileSync(generatedMetaPath, "utf8")) as {
        profile?: string;
        bundledIds?: unknown;
      };
      if (meta.profile === effectiveProfile && Array.isArray(meta.bundledIds)) {
        return meta.bundledIds.filter(
          (id): id is string => typeof id === "string" && id.startsWith("kuku.")
        );
      }
    } catch {
      // Fallback below.
    }
  }
  if (effectiveProfile === "minimal") {
    return [];
  }
  if (fs.existsSync(srcRoot)) {
    return fs
      .readdirSync(srcRoot, { withFileTypes: true })
      .filter((e) => e.isDirectory() && e.name.startsWith("kuku."))
      .map((e) => e.name)
      .sort();
  }
  return [...ALWAYS_BUNDLED_EXTRACTED_PLUGINS];
}

function listFilesForEmit(pluginDir: string, relBase = ""): Array<{ rel: string; abs: string }> {
  const out: Array<{ rel: string; abs: string }> = [];
  if (!fs.existsSync(pluginDir)) return out;
  for (const entry of fs.readdirSync(pluginDir, { withFileTypes: true })) {
    const abs = path.join(pluginDir, entry.name);
    const rel = relBase ? `${relBase}/${entry.name}` : entry.name;
    if (entry.isDirectory()) {
      if (rel === "tests" || entry.name.startsWith(".")) continue;
      if (rel === "ui" || rel === "locales" || rel.startsWith("ui/") || rel.startsWith("locales/")) {
        out.push(...listFilesForEmit(abs, rel));
      }
    } else if (entry.isFile()) {
      if (
        rel === "manifest.json" ||
        rel.startsWith("ui/") ||
        rel.startsWith("locales/")
      ) {
        out.push({ rel, abs });
      }
    }
  }
  return out;
}

export function kukuBundledOfficialPluginsPlugin(opts: {
  rootDir: string;
  profile: string;
}): Plugin {
  const { rootDir, profile } = opts;

  return {
    name: "kuku-bundled-official-plugins",
    configureServer(server) {
      server.middlewares.use("/bundled-plugins/", (req, res, next) => {
        const rawUrl = (req.url ?? "").split("?")[0] ?? "";
        const rel = decodeURIComponent(rawUrl).replace(/^\/+/, "");
        const slashIdx = rel.indexOf("/");
        if (slashIdx <= 0) {
          next();
          return;
        }
        const pluginId = rel.slice(0, slashIdx);
        const assetRel = rel.slice(slashIdx + 1);
        if (!pluginId.startsWith("kuku.") || !isSafeRelSegment(assetRel)) {
          res.statusCode = 403;
          res.end("forbidden");
          return;
        }
        const srcRoot = resolvePluginSourceRoot(rootDir);
        if (!srcRoot) {
          next();
          return;
        }
        const fullPath = path.join(srcRoot, pluginId, assetRel);
        if (!fullPath.startsWith(path.join(srcRoot, pluginId) + path.sep)) {
          res.statusCode = 403;
          res.end("forbidden");
          return;
        }
        if (!fs.existsSync(fullPath) || !fs.statSync(fullPath).isFile()) {
          next();
          return;
        }
        const ext = path.extname(fullPath).toLowerCase();
        res.setHeader("Content-Type", MIME_BY_EXT[ext] ?? "application/octet-stream");
        res.setHeader("Cache-Control", "no-store");
        fs.createReadStream(fullPath).pipe(res);
      });
    },
    generateBundle() {
      const srcRoot = resolvePluginSourceRoot(rootDir);
      if (!srcRoot) return;
      const pluginIds = readProfileBundledPluginIds(rootDir, profile, srcRoot);
      for (const pluginId of pluginIds) {
        const pluginDir = path.join(srcRoot, pluginId);
        if (!fs.existsSync(path.join(pluginDir, "manifest.json"))) continue;
        if (!fs.existsSync(path.join(pluginDir, "ui", "index.html"))) continue;
        const files = listFilesForEmit(pluginDir);
        for (const f of files) {
          this.emitFile({
            type: "asset",
            fileName: `bundled-plugins/${pluginId}/${f.rel}`,
            source: fs.readFileSync(f.abs),
          });
        }
      }
    },
  };
}
