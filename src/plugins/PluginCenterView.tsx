import {
  AlertCircle,
  ArrowLeft,
  BookOpen,
  CheckCircle2,
  ChevronRight,
  Download,
  ExternalLink,
  Flag,
  History,
  Layers,
  Loader2,
  MessageSquare,
  PackagePlus,
  Play,
  Puzzle,
  RefreshCw,
  RotateCcw,
  Search,
  Settings2,
  ShieldAlert,
  ShieldCheck,
  Sparkles,
  Star,
  Trash2,
} from "lucide-react";
import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type MutableRefObject,
} from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { getOfficialPluginDescriptor, isOfficialPluginId } from "./officialCatalog";
import { PluginIframeSandbox, type PluginIframeSandboxHostContext } from "./PluginIframeSandbox";
import { resolvePluginLocalizedMultilineText, resolvePluginLocalizedText } from "./pluginI18n";
import { openPluginFloatingPanel } from "./pluginRuntimeBus";
import {
  detectLegacyPluginMigrations,
  isRetiredOfficialPluginId,
  pluginRegistry,
  usePluginsSnapshot,
} from "./pluginRegistry";
import { PluginSettingsSchemaForm } from "./PluginSettingsSchemaForm";
import { PluginSlotErrorBoundary } from "./PluginSlotHost";
import type {
  LegacyMigrationSignals,
  OfficialPluginDescriptor,
  OfficialPluginId,
  PluginCategory,
  PluginChangelogEntryData,
  PluginGuideData,
  PluginI18nMeta,
} from "./pluginTypes";

/** Pinned offline Ed25519 root key matching `kuku_proto::OFFICIAL_OTA_AUTHORITY_PUBKEY_HEX`. */
const OFFICIAL_OTA_AUTHORITY_PUBKEY_HEX =
  "3560eafd1fe5ec6ae60d4a55062cad37da7a46d1b6b16f9f20e5270c939a022a";

type OfficialPluginDocsMap = Record<
  string,
  { i18n?: PluginI18nMeta; guide?: PluginGuideData; changelog?: PluginChangelogEntryData[] }
>;

let officialPluginDocsCache: OfficialPluginDocsMap | null = null;
let officialPluginDocsPromise: Promise<OfficialPluginDocsMap> | null = null;

function loadOfficialPluginDocs(): Promise<OfficialPluginDocsMap> {
  if (officialPluginDocsCache) return Promise.resolve(officialPluginDocsCache);
  if (!officialPluginDocsPromise) {
    officialPluginDocsPromise = import("./officialPluginDocs.json")
      .then((mod) => {
        const map = (mod.default ?? mod) as OfficialPluginDocsMap;
        officialPluginDocsCache = map;
        return map;
      })
      .catch(() => {
        officialPluginDocsPromise = null;
        return {};
      });
  }
  return officialPluginDocsPromise;
}
import type { ConnectedHostView } from "../types/remote";

function compareSemver3(a: string | undefined, b: string | undefined): number {
  const parse = (raw?: string): [number, number, number] | null => {
    if (!raw) return null;
    const m = raw.trim().match(/^(\d+)\.(\d+)\.(\d+)/);
    if (!m) return null;
    return [Number(m[1]), Number(m[2]), Number(m[3])];
  };
  const pa = parse(a);
  const pb = parse(b);
  if (!pa || !pb) return 0;
  for (let i = 0; i < 3; i += 1) {
    if (pa[i] !== pb[i]) return pa[i] > pb[i] ? 1 : -1;
  }
  return 0;
}

const PLUGIN_DEV_MODE_STORAGE_KEY = "kuku_plugins_dev_mode_v1";
const DEV_MODE_TAP_TARGET = 7;
const DEV_MODE_TAP_WINDOW_MS = 2500;

export interface PluginCenterViewProps {
  t: (key: string, params?: Record<string, string | number>) => string;
  isWebRuntime: boolean;
  isNativeMobilePlatform: boolean;
  isMobile?: boolean;
  currentLocale?: string;
  onBack?: () => void;
  onBackMobile?: () => void;
  backHandlerRef?: MutableRefObject<(() => boolean) | null>;
  migrationSignals?: LegacyMigrationSignals;
  initialFocusPluginId?: OfficialPluginId | null;
  cloudApiBase?: string;
  isSignedIn?: boolean;
  killSwitchPubkeyHex?: string;
  authToken?: string;
  onShowToast?: (msg: string) => void;
  onOpenSettingsSection?: (section: "general" | "display" | "security" | "account" | "extensions") => void;
  onOpenPluginWorkspace?: (pluginId: OfficialPluginId) => void;
  richPanelContext?: Record<string, unknown>;
  sandboxHostContext?: PluginIframeSandboxHostContext;
}

const CATEGORY_ORDER: readonly ("all" | PluginCategory)[] = [
  "all",
  "ops",
  "display",
  "input",
  "security",
];

function getCategoryLabelKey(cat: "all" | PluginCategory): string {
  switch (cat) {
    case "ops":
      return "plugins.catOps";
    case "display":
      return "plugins.catDisplay";
    case "input":
      return "plugins.catInput";
    case "security":
      return "plugins.catSecurity";
    case "all":
    default:
      return "plugins.catAll";
  }
}

export function PluginCenterView({
  t,
  isWebRuntime,
  isNativeMobilePlatform,
  isMobile = false,
  currentLocale,
  onBack,
  onBackMobile,
  backHandlerRef,
  migrationSignals,
  initialFocusPluginId,
  cloudApiBase,
  isSignedIn = false,
  killSwitchPubkeyHex,
  authToken,
  onShowToast,
  onOpenSettingsSection,
  onOpenPluginWorkspace,
  richPanelContext,
  sandboxHostContext,
}: PluginCenterViewProps) {
  const snapshot = usePluginsSnapshot();
  const isStore = typeof __KUKU_STORE_CHANNEL__ !== "undefined" && Boolean(__KUKU_STORE_CHANNEL__);
  const [officialDocsMap, setOfficialDocsMap] = useState<OfficialPluginDocsMap>(
    () => officialPluginDocsCache ?? {}
  );
  useEffect(() => {
    let alive = true;
    void loadOfficialPluginDocs().then((map) => {
      if (alive && map) setOfficialDocsMap(map);
    });
    return () => {
      alive = false;
    };
  }, []);
  const platformCtx = useMemo(
    () => ({
      isWebRuntime,
      isNativeMobilePlatform,
      isStoreChannel: isStore,
    }),
    [isWebRuntime, isNativeMobilePlatform, isStore]
  );

  const visibleCatalog = useMemo(
    () => pluginRegistry.getVisibleCatalog(platformCtx),
    [platformCtx, snapshot]
  );

  const detectedMigrations = useMemo(
    () =>
      migrationSignals
        ? detectLegacyPluginMigrations(migrationSignals, snapshot, platformCtx)
        : [],
    [migrationSignals, snapshot, platformCtx]
  );

  const [selectedCategory, setSelectedCategory] = useState<"all" | PluginCategory>("all");
  const [searchQuery, setSearchQuery] = useState("");
  const [activeTab, setActiveTab] = useState<"installed" | "market" | "updates">(() => {
    if (isStore || !initialFocusPluginId) return "installed";
    const st = snapshot.plugins[initialFocusPluginId];
    const installed = pluginRegistry.isPluginBundled(initialFocusPluginId) || Boolean(st?.installed);
    return installed ? "installed" : "market";
  });
  const [marketFilter, setMarketFilter] = useState<"available" | "all">("available");
  const [configResetSeq, setConfigResetSeq] = useState(0);
  const [configPluginId, setConfigPluginId] = useState<OfficialPluginId | null>(() => {
    if (!initialFocusPluginId) return null;
    const st = snapshot.plugins[initialFocusPluginId];
    const installed = pluginRegistry.isPluginBundled(initialFocusPluginId) || Boolean(st?.installed);
    return installed ? initialFocusPluginId : null;
  });
  const [uninstallTarget, setUninstallTarget] = useState<{
    id: string;
    name: string;
  } | null>(null);
  const [purgeOnUninstall, setPurgeOnUninstall] = useState(false);
  const [cloudVerifiedPubkeyHex, setCloudVerifiedPubkeyHex] = useState("");
  const [cloudKillSwitchPubkeyHex, setCloudKillSwitchPubkeyHex] = useState("");
  const [installDialogOpen, setInstallDialogOpen] = useState(false);
  const [installFileName, setInstallFileName] = useState("");
  const [installBase64, setInstallBase64] = useState("");
  const [installPubkeyHex, setInstallPubkeyHex] = useState("");
  const [installAutoEnable, setInstallAutoEnable] = useState(true);
  const [installBusy, setInstallBusy] = useState(false);
  const [installFeedback, setInstallFeedback] = useState<{
    ok: boolean;
    message: string;
  } | null>(null);
  const [syncBusy, setSyncBusy] = useState(false);
  const [cloudCatalogCount, setCloudCatalogCount] = useState<number | null>(null);
  const [cloudCatalogItems, setCloudCatalogItems] = useState<Array<Record<string, unknown>>>([]);
  const [reportPluginId, setReportPluginId] = useState<string | null>(null);
  const [reportReason, setReportReason] = useState("security");
  const [reportDetail, setReportDetail] = useState("");
  const [reportBusy, setReportBusy] = useState(false);
  const [installingCloudId, setInstallingCloudId] = useState<string | null>(null);
  const [updatingAllBusy, setUpdatingAllBusy] = useState(false);
  const [pendingInstallConfirm, setPendingInstallConfirm] = useState<{
    pluginId: string;
    name: string;
    fromVersion: string;
    toVersion: string;
    release: import("../api/remote").CloudPluginReleaseInfo;
    pubkey: string;
    addedPermissions: string[];
    addedDomains: string[];
  } | null>(null);
  const [feedbackTarget, setFeedbackTarget] = useState<{
    pluginId: string;
    name: string;
    publisher: string;
    version: string;
    repoUrl?: string;
  } | null>(null);
  const [feedbackCategory, setFeedbackCategory] = useState("bug");
  const [feedbackTitle, setFeedbackTitle] = useState("");
  const [feedbackContent, setFeedbackContent] = useState("");
  const [feedbackBusy, setFeedbackBusy] = useState(false);
  const [myFeedbackOpen, setMyFeedbackOpen] = useState(false);
  const [myFeedbackLoading, setMyFeedbackLoading] = useState(false);
  const [myFeedbackError, setMyFeedbackError] = useState<string | null>(null);
  const myFeedbackReqSeqRef = useRef(0);
  const [myFeedbackItems, setMyFeedbackItems] = useState<
    Array<{
      id: string;
      pluginId: string;
      category: string;
      title: string;
      content: string;
      status: string;
      authorReply?: string | null;
      authorRepliedBy?: string | null;
      createdAtMs: number;
    }>
  >([]);
  const [reviewsTarget, setReviewsTarget] = useState<{
    pluginId: string;
    name: string;
    version: string;
  } | null>(null);
  const [reviewsLoading, setReviewsLoading] = useState(false);
  const [reviewsError, setReviewsError] = useState<string | null>(null);
  const reviewsReqSeqRef = useRef(0);
  const [reviewsPage, setReviewsPage] = useState<{
    pluginId: string;
    totalDownloads: number;
    uniqueDownloaders: number;
    ratingAvgX100: number;
    ratingCount: number;
    verifiedRatingCount: number;
    ratingDistribution: number[];
    myReview?: {
      id: string;
      rating: number;
      comment: string;
      verifiedDownload: boolean;
    } | null;
    reviews: Array<{
      id: string;
      pluginVersion?: string;
      userLabel: string;
      rating: number;
      comment: string;
      verifiedDownload: boolean;
      authorReply?: string | null;
      authorRepliedBy?: string | null;
      updatedAtMs: number;
    }>;
  } | null>(null);
  const [reviewRating, setReviewRating] = useState(5);
  const [reviewComment, setReviewComment] = useState("");
  const [reviewBusy, setReviewBusy] = useState(false);
  const [docsTarget, setDocsTarget] = useState<{
    pluginId: string;
    name: string;
    version: string;
    supportedLocales: string[];
    guide?: PluginGuideData;
    changelog: PluginChangelogEntryData[];
  } | null>(null);
  const [docsTab, setDocsTab] = useState<"guide" | "changelog">("guide");
  const [sandboxPluginId, setSandboxPluginId] = useState<string | null>(null);
  const [developerMode, setDeveloperMode] = useState<boolean>(() => {
    if (isStore || isWebRuntime) return false;
    try {
      return typeof window !== "undefined" &&
        window.localStorage.getItem(PLUGIN_DEV_MODE_STORAGE_KEY) === "1";
    } catch {
      return false;
    }
  });
  const devTapCountRef = useRef(0);
  const devTapLastMsRef = useRef(0);

  const handleTitleTap = () => {
    if (isStore || isWebRuntime) return;
    const now = Date.now();
    if (now - devTapLastMsRef.current > DEV_MODE_TAP_WINDOW_MS) {
      devTapCountRef.current = 1;
    } else {
      devTapCountRef.current += 1;
    }
    devTapLastMsRef.current = now;
    if (devTapCountRef.current < DEV_MODE_TAP_TARGET) {
      return;
    }
    devTapCountRef.current = 0;
    const next = !developerMode;
    setDeveloperMode(next);
    try {
      if (typeof window !== "undefined") {
        if (next) {
          window.localStorage.setItem(PLUGIN_DEV_MODE_STORAGE_KEY, "1");
        } else {
          window.localStorage.removeItem(PLUGIN_DEV_MODE_STORAGE_KEY);
          setInstallDialogOpen(false);
        }
      }
    } catch {
      // Ignore storage errors in restricted webviews.
    }
    onShowToast?.(
      t(next ? "plugins.devModeEnabledToast" : "plugins.devModeDisabledToast")
    );
  };

  useEffect(() => {
    const handleCloseConfig = () => {
      setConfigPluginId(null);
      setSandboxPluginId(null);
    };
    window.addEventListener("kuku:close-plugin-config-dialog", handleCloseConfig);
    return () => {
      window.removeEventListener("kuku:close-plugin-config-dialog", handleCloseConfig);
    };
  }, []);

  useEffect(() => {
    if (!backHandlerRef) return;
    backHandlerRef.current = () => {
      if (sandboxPluginId) {
        setSandboxPluginId(null);
        return true;
      }
      if (configPluginId) {
        setConfigPluginId(null);
        return true;
      }
      if (uninstallTarget) {
        setUninstallTarget(null);
        setPurgeOnUninstall(false);
        return true;
      }
      if (installDialogOpen) {
        setInstallDialogOpen(false);
        return true;
      }
      if (reportPluginId) {
        setReportPluginId(null);
        return true;
      }
      if (docsTarget) {
        setDocsTarget(null);
        return true;
      }
      if (reviewsTarget) {
        reviewsReqSeqRef.current += 1;
        setReviewsLoading(false);
        setReviewsError(null);
        setReviewsTarget(null);
        return true;
      }
      if (pendingInstallConfirm) {
        setPendingInstallConfirm(null);
        return true;
      }
      return false;
    };
    return () => {
      backHandlerRef.current = null;
    };
  }, [
    backHandlerRef,
    sandboxPluginId,
    configPluginId,
    uninstallTarget,
    installDialogOpen,
    reportPluginId,
    docsTarget,
    reviewsTarget,
    pendingInstallConfirm,
  ]);

  const enabledCount = useMemo(
    () =>
      visibleCatalog.filter((p) => {
        const st = snapshot.plugins[p.id];
        return Boolean(st && (pluginRegistry.isPluginBundled(p.id) || st.installed) && st.enabled && !st.quarantined);
      }).length,
    [visibleCatalog, snapshot]
  );

  const installedOfficialPlugins = useMemo(
    () =>
      visibleCatalog.filter((p) => {
        const st = snapshot.plugins[p.id];
        return pluginRegistry.isPluginBundled(p.id) || Boolean(st?.installed);
      }),
    [visibleCatalog, snapshot]
  );

  const customInstalledPlugins = useMemo(() => {
    if (isStore) return [];
    return Object.entries(snapshot.plugins).filter(
      ([id, st]) => !isOfficialPluginId(id) && !isRetiredOfficialPluginId(id) && Boolean(st?.installed)
    );
  }, [isStore, snapshot.plugins]);

  const totalInstalledCount = installedOfficialPlugins.length + customInstalledPlugins.length;

  const filteredPlugins = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return installedOfficialPlugins.filter((p) => {
      if (selectedCategory !== "all" && p.category !== selectedCategory) return false;
      if (!q) return true;
      const hay = `${p.id} ${t(p.titleKey)} ${t(p.descKey)} ${t(p.keywordsKey)} ${p.keywords}`.toLowerCase();
      return hay.includes(q);
    });
  }, [installedOfficialPlugins, selectedCategory, searchQuery, t]);

  const filteredCustomInstalledPlugins = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    const activeLocale = currentLocale ?? sandboxHostContext?.locale;
    return customInstalledPlugins.filter(([id]) => {
      const cm = snapshot.customManifests?.[id];
      const cat: PluginCategory =
        cm?.category === "ops" || cm?.category === "display" || cm?.category === "input" || cm?.category === "security"
          ? cm.category
          : "ops";
      if (selectedCategory !== "all" && cat !== selectedCategory) return false;
      if (!q) return true;
      const title = resolvePluginLocalizedText(cm?.displayName, activeLocale, id, 48);
      const desc = resolvePluginLocalizedText(cm?.description, activeLocale, "", 240);
      return `${id} ${title} ${desc}`.toLowerCase().includes(q);
    });
  }, [customInstalledPlugins, snapshot.customManifests, selectedCategory, searchQuery, currentLocale, sandboxHostContext?.locale]);

  const configPlugin: OfficialPluginDescriptor | undefined = configPluginId
    ? getOfficialPluginDescriptor(configPluginId)
    : undefined;

  const MAX_LOCAL_KPK_BYTES = 15 * 1024 * 1024;
  const effectiveCloudBase = (cloudApiBase ?? "").trim();

  const handleOpenExternalLink = (rawUrl?: string | null) => {
    const clean = (rawUrl ?? "").trim();
    if (!clean.startsWith("https://") && !clean.startsWith("http://")) return;
    void import("@/api/remote")
      .then((m) => m.remoteApi.openExternalUrl(clean))
      .catch(() => {
        if (typeof window !== "undefined") {
          window.open(clean, "_blank", "noopener,noreferrer");
        }
      });
  };

  const resolvePluginRepoUrl = (pluginId: string, rawUrl?: string | null): string | undefined => {
    if (isOfficialPluginId(pluginId)) {
      return `https://github.com/kukuvm/kuku-plugins/tree/main/plugins/${pluginId}`;
    }
    const clean = (rawUrl ?? "").trim();
    return clean.startsWith("https://") ? clean : undefined;
  };

  useEffect(() => {
    if (isStore || !effectiveCloudBase) return;
    let cancelled = false;
    void (async () => {
      try {
        const remoteMod = await import("@/api/remote");
        const bundle = await remoteMod.fetchCloudPluginCatalogBundle(effectiveCloudBase, {
          platform: isNativeMobilePlatform ? "android_full" : isWebRuntime ? "web" : "desktop",
          flavor: "full",
          channel: "website",
          hostApi: 1,
        });
        if (!cancelled) {
          if (bundle.marketplaceVerifiedPubkeyHex) {
            setCloudVerifiedPubkeyHex(bundle.marketplaceVerifiedPubkeyHex);
          }
          if (bundle.killSwitchPubkeyHex) {
            setCloudKillSwitchPubkeyHex(bundle.killSwitchPubkeyHex);
          }
          const activeItems = bundle.items.filter(
            (it) => !isRetiredOfficialPluginId(String(it.pluginId ?? it.plugin_id ?? it.id ?? ""))
          );
          if (activeItems.length > 0 || bundle.items.length > 0) {
            setCloudCatalogItems(activeItems);
            setCloudCatalogCount(activeItems.length);
          }
        }
      } catch {
        // Silent background metadata fetch; user can manually retry via Sync.
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [isStore, effectiveCloudBase, isNativeMobilePlatform, isWebRuntime]);

  const cloudMetaById = useMemo(() => {
    const map = new Map<
      string,
      {
        latestVersion?: string;
        installCount?: number;
        uniqueDownloaderCount?: number;
        ratingAvgX100?: number;
        ratingCount?: number;
        manifestI18nJson?: Record<string, unknown>;
      }
    >();
    if (isStore) return map;
    for (const item of cloudCatalogItems) {
      const id = String(item.pluginId ?? item.plugin_id ?? "");
      if (!id || isRetiredOfficialPluginId(id)) continue;
      const latestVersion =
        typeof (item.latestVersion ?? item.latest_version) === "string" &&
        String(item.latestVersion ?? item.latest_version).trim()
          ? String(item.latestVersion ?? item.latest_version).trim()
          : undefined;
      const installCount =
        typeof (item.installCount ?? item.install_count) === "number"
          ? Number(item.installCount ?? item.install_count)
          : undefined;
      const uniqueDownloaderCount =
        typeof (item.uniqueDownloaderCount ?? item.unique_downloader_count) === "number"
          ? Number(item.uniqueDownloaderCount ?? item.unique_downloader_count)
          : undefined;
      const ratingAvgX100 =
        typeof (item.ratingAvgX100 ?? item.rating_avg_x100) === "number"
          ? Number(item.ratingAvgX100 ?? item.rating_avg_x100)
          : undefined;
      const ratingCount =
        typeof (item.ratingCount ?? item.rating_count) === "number"
          ? Number(item.ratingCount ?? item.rating_count)
          : undefined;
      const rawI18n = item.manifestI18nJson ?? item.manifest_i18n_json;
      const manifestI18nJson =
        rawI18n && typeof rawI18n === "object" && !Array.isArray(rawI18n)
          ? (rawI18n as Record<string, unknown>)
          : undefined;
      map.set(id, {
        latestVersion,
        installCount,
        uniqueDownloaderCount,
        ratingAvgX100,
        ratingCount,
        manifestI18nJson,
      });
    }
    return map;
  }, [isStore, cloudCatalogItems]);

  const handleTogglePlugin = (plugin: OfficialPluginDescriptor, checked: boolean) => {
    if (checked) {
      const ok = pluginRegistry.enablePlugin(plugin.id);
      if (ok) {
        onShowToast?.(t("plugins.enabledToast", { name: t(plugin.titleKey) }));
        if (!isStore && effectiveCloudBase) {
          void (async () => {
            try {
              const remoteMod = await import("@/api/remote");
              await remoteMod.recordCloudPluginDownload(
                effectiveCloudBase,
                plugin.id,
                {
                  pluginVersion: plugin.version,
                  clientPlatform: isNativeMobilePlatform ? "mobile" : isWebRuntime ? "web" : "desktop",
                  appVersion: sandboxHostContext?.appVersion ?? "0.1.9",
                  source: "builtin_enable",
                },
                authToken
              );
            } catch {
              // Best-effort telemetry; never block enabling.
            }
          })();
        }
      }
    } else {
      pluginRegistry.disablePlugin(plugin.id);
      onShowToast?.(t("plugins.disabledToast", { name: t(plugin.titleKey) }));
    }
  };

  const handleConfirmUninstall = () => {
    if (!uninstallTarget) return;
    if (pluginRegistry.isPluginBundled(uninstallTarget.id)) {
      onShowToast?.(t("plugins.uninstallBundledBlockedToast"));
      setUninstallTarget(null);
      setPurgeOnUninstall(false);
      return;
    }
    const ok = pluginRegistry.uninstallPlugin(uninstallTarget.id, {
      purgeConfig: purgeOnUninstall,
    });
    if (ok) {
      onShowToast?.(
        t(
          purgeOnUninstall
            ? "plugins.uninstalledPurgedToast"
            : "plugins.uninstalledKeepCfgToast",
          { name: uninstallTarget.name }
        )
      );
    } else {
      onShowToast?.(t("plugins.uninstallBundledBlockedToast"));
    }
    setUninstallTarget(null);
    setPurgeOnUninstall(false);
  };

  const handleSelectKpkFile = (ev: React.ChangeEvent<HTMLInputElement>) => {
    const file = ev.target.files?.[0];
    setInstallFeedback(null);
    if (!file) return;
    if (file.size > MAX_LOCAL_KPK_BYTES) {
      setInstallFeedback({ ok: false, message: t("plugins.kpkTooLargeErr") });
      ev.target.value = "";
      return;
    }
    setInstallFileName(file.name);
    const reader = new FileReader();
    reader.onload = () => {
      const raw = typeof reader.result === "string" ? reader.result : "";
      const commaIdx = raw.indexOf(",");
      setInstallBase64(commaIdx >= 0 ? raw.slice(commaIdx + 1) : raw);
    };
    reader.readAsDataURL(file);
  };

  const handleInstallLocalKpk = async () => {
    if (
      (typeof __KUKU_STORE_CHANNEL__ !== "undefined" && __KUKU_STORE_CHANNEL__) ||
      !developerMode ||
      isWebRuntime
    ) {
      return;
    }
    if (!installBase64) {
      setInstallFeedback({ ok: false, message: t("plugins.kpkSelectFileErr") });
      return;
    }
    const pubkey = installPubkeyHex.trim();
    if (!/^[0-9a-fA-F]{64}$/.test(pubkey)) {
      setInstallFeedback({ ok: false, message: t("plugins.kpkInvalidPubkeyErr") });
      return;
    }
    setInstallBusy(true);
    setInstallFeedback(null);
    try {
      const remoteMod = await import("@/api/remote");
      const manifest = await remoteMod.installNativePluginKpkBase64(
        installBase64,
        pubkey,
        installAutoEnable
      );
      const msg = t("plugins.kpkInstallSuccess", {
        id: manifest.id,
        version: manifest.version,
      });
      setInstallFeedback({ ok: true, message: msg });
      onShowToast?.(msg);
      const snap = await remoteMod.getNativePluginHostSnapshot();
      if (snap && typeof snap === "object") {
        pluginRegistry.applyNativeSnapshot(
          snap as Parameters<typeof pluginRegistry.applyNativeSnapshot>[0]
        );
      }
    } catch (err) {
      setInstallFeedback({
        ok: false,
        message: err instanceof Error ? err.message : String(err),
      });
    } finally {
      setInstallBusy(false);
    }
  };

  const handleSyncCloudMarket = async () => {
    if (typeof __KUKU_STORE_CHANNEL__ !== "undefined" && __KUKU_STORE_CHANNEL__) {
      return;
    }
    if (!effectiveCloudBase) {
      onShowToast?.(t("plugins.cloudBaseMissingToast"));
      return;
    }
    setSyncBusy(true);
    try {
      const remoteMod = await import("@/api/remote");
      const bundle = await remoteMod.fetchCloudPluginCatalogBundle(effectiveCloudBase, {
        platform: isNativeMobilePlatform ? "android_full" : isWebRuntime ? "web" : "desktop",
        flavor: "full",
        channel: "website",
        hostApi: 1,
      });
      if (bundle.marketplaceVerifiedPubkeyHex) {
        setCloudVerifiedPubkeyHex(bundle.marketplaceVerifiedPubkeyHex);
      }
      if (bundle.killSwitchPubkeyHex) {
        setCloudKillSwitchPubkeyHex(bundle.killSwitchPubkeyHex);
      }
      const activeItems = bundle.items.filter(
        (it) => !isRetiredOfficialPluginId(String(it.pluginId ?? it.plugin_id ?? it.id ?? ""))
      );
      setCloudCatalogCount(activeItems.length);
      setCloudCatalogItems(activeItems);
      let disabledCount = 0;
      const effectiveKillPk = (bundle.killSwitchPubkeyHex || cloudKillSwitchPubkeyHex || killSwitchPubkeyHex || "").trim();
      const crlJson = await remoteMod.fetchCloudPluginRevocations(effectiveCloudBase);
      if (crlJson && /^[0-9a-fA-F]{64}$/.test(effectiveKillPk)) {
        try {
          const disabled = await remoteMod.syncNativePluginRevocationsJson(
            crlJson,
            effectiveKillPk
          );
          disabledCount = disabled.length;
        } catch {
          // Ignore non-native web preview CRL persistence errors.
        }
      }
      onShowToast?.(
        t("plugins.marketSyncedToast", {
          count: activeItems.length,
          revoked: disabledCount,
        })
      );
    } catch (err) {
      onShowToast?.(
        t("plugins.marketSyncFailedToast", {
          error: err instanceof Error ? err.message : String(err),
        })
      );
    } finally {
      setSyncBusy(false);
    }
  };

  const handleSubmitReport = async () => {
    if (typeof __KUKU_STORE_CHANNEL__ !== "undefined" && __KUKU_STORE_CHANNEL__) {
      return;
    }
    if (!reportPluginId || !effectiveCloudBase) {
      onShowToast?.(t("plugins.cloudBaseMissingToast"));
      return;
    }
    setReportBusy(true);
    try {
      const remoteMod = await import("@/api/remote");
      const ok = await remoteMod.submitCloudPluginAbuseReport(
        effectiveCloudBase,
        reportPluginId,
        reportReason.trim() || "security",
        reportDetail.trim(),
        authToken
      );
      if (ok) {
        onShowToast?.(t("plugins.reportSubmittedToast"));
        setReportPluginId(null);
        setReportDetail("");
      } else {
        onShowToast?.(t("plugins.reportFailedToast"));
      }
    } catch {
      onShowToast?.(t("plugins.reportFailedToast"));
    } finally {
      setReportBusy(false);
    }
  };

  const updatablePlugins = useMemo(() => {
    if (isStore || isWebRuntime) {
      return [] as Array<{
        pluginId: string;
        name: string;
        description: string;
        category: PluginCategory;
        fromVersion: string;
        version: string;
        isOfficial: boolean;
      }>;
    }
    const list: Array<{
      pluginId: string;
      name: string;
      description: string;
      category: PluginCategory;
      fromVersion: string;
      version: string;
      isOfficial: boolean;
    }> = [];
    const activeLocale = currentLocale ?? sandboxHostContext?.locale;
    for (const [id, st] of Object.entries(snapshot.plugins)) {
      if (!st?.installed || pluginRegistry.isPluginBundled(id)) continue;
      const meta = cloudMetaById.get(id);
      if (meta?.latestVersion && compareSemver3(meta.latestVersion, st.version) > 0) {
        const desc = getOfficialPluginDescriptor(id);
        const cm = snapshot.customManifests?.[id];
        const name = desc
          ? t(desc.titleKey)
          : resolvePluginLocalizedText(cm?.displayName, activeLocale, id, 48);
        const rawCloudDesc = meta.manifestI18nJson?.description as Record<string, string> | undefined;
        const description = resolvePluginLocalizedText(
          rawCloudDesc,
          activeLocale,
          desc
            ? t(desc.descKey)
            : resolvePluginLocalizedText(
                cm?.description,
                activeLocale,
                t("plugins.noDescriptionFallback"),
                240
              ),
          240
        );
        const rawCat = cm?.category ?? desc?.category;
        const category: PluginCategory =
          rawCat === "ops" || rawCat === "display" || rawCat === "input" || rawCat === "security"
            ? rawCat
            : "ops";
        list.push({
          pluginId: id,
          name,
          description,
          category,
          fromVersion: st.version,
          version: meta.latestVersion,
          isOfficial: Boolean(desc),
        });
      }
    }
    return list;
  }, [isStore, isWebRuntime, snapshot.plugins, snapshot.customManifests, cloudMetaById, t, currentLocale, sandboxHostContext?.locale]);

  const marketCatalogItems = useMemo(() => {
    if (isStore) return [];
    const activeLocale = currentLocale ?? sandboxHostContext?.locale;
    const seen = new Set<string>();
    const normalizeCategory = (raw: unknown): PluginCategory =>
      raw === "ops" || raw === "display" || raw === "input" || raw === "security" ? raw : "ops";

    type MarketEntry = {
      pluginId: string;
      name: string;
      description: string;
      version: string;
      category: PluginCategory;
      publisher: string;
      trustTier: "official" | "community";
      repoUrl?: string;
      installCount: number;
      uniqueDownloaderCount: number;
      ratingCount: number;
      ratingAvgX100: number;
      rawI18n: Record<string, unknown>;
      officialDesc?: OfficialPluginDescriptor;
      isBundled: boolean;
      isInstalled: boolean;
      installedVersion?: string;
      hasUpdate: boolean;
      needsCloudDownload: boolean;
    };

    const out: MarketEntry[] = [];

    for (const item of cloudCatalogItems) {
      const cid = String(item.pluginId ?? item.plugin_id ?? item.id ?? "").trim();
      if (!cid || seen.has(cid) || isRetiredOfficialPluginId(cid)) continue;
      seen.add(cid);
      const offDesc = isOfficialPluginId(cid) ? getOfficialPluginDescriptor(cid) : undefined;
      const rawI18n = (item.manifestI18nJson ?? item.manifest_i18n_json ?? {}) as Record<string, unknown>;
      const i18nName = rawI18n.display_name as Record<string, string> | undefined;
      const i18nDesc = rawI18n.description as Record<string, string> | undefined;
      const fallbackName = offDesc
        ? t(offDesc.titleKey)
        : String(item.display_name_zh ?? item.display_name_en ?? item.name ?? cid);
      const name = resolvePluginLocalizedText(i18nName, activeLocale, fallbackName, 48);
      const fallbackDesc = offDesc
        ? t(offDesc.descKey)
        : String(item.summary_zh ?? item.summary_en ?? item.description ?? "").trim() ||
          t("plugins.noDescriptionFallback");
      const description = resolvePluginLocalizedText(i18nDesc, activeLocale, fallbackDesc, 240);
      const cloudLatestVersion =
        typeof (item.latestVersion ?? item.latest_version) === "string" &&
        String(item.latestVersion ?? item.latest_version).trim()
          ? String(item.latestVersion ?? item.latest_version).trim()
          : undefined;
      const candidateVersion =
        cloudLatestVersion ??
        (String(item.version ?? offDesc?.version ?? "1.0.0").trim() || "1.0.0");
      const version =
        offDesc && compareSemver3(offDesc.version, candidateVersion) > 0
          ? offDesc.version
          : candidateVersion;
      const publisher = String(item.publisher ?? "kuku-official").trim() || "kuku-official";
      const trustTier: "official" | "community" =
        offDesc || String(item.trustTier ?? item.trust_tier ?? "") === "official"
          ? "official"
          : "community";
      const repoUrl = resolvePluginRepoUrl(
        cid,
        typeof (item.repoUrl ?? item.repo_url) === "string"
          ? String(item.repoUrl ?? item.repo_url)
          : undefined
      );
      const curSt = snapshot.plugins[cid];
      const isBundled = pluginRegistry.isPluginBundled(cid);
      const isInstalled = isBundled || Boolean(curSt?.installed);
      const hasUpdate =
        !isWebRuntime &&
        isInstalled &&
        !isBundled &&
        Boolean(cloudLatestVersion && compareSemver3(cloudLatestVersion, curSt?.version) > 0);
      const needsCloudDownload =
        !offDesc ||
        (!isWebRuntime &&
          !isBundled &&
          Boolean(cloudLatestVersion)) ||
        (!isWebRuntime &&
          Boolean(cloudLatestVersion && compareSemver3(cloudLatestVersion, offDesc.version) > 0));
      out.push({
        pluginId: cid,
        name,
        description,
        version,
        category: normalizeCategory(item.category ?? offDesc?.category),
        publisher,
        trustTier,
        repoUrl,
        installCount: Number(item.installCount ?? item.install_count ?? 0),
        uniqueDownloaderCount: Number(item.uniqueDownloaderCount ?? item.unique_downloader_count ?? 0),
        ratingCount: Number(item.ratingCount ?? item.rating_count ?? 0),
        ratingAvgX100: Number(item.ratingAvgX100 ?? item.rating_avg_x100 ?? 0),
        rawI18n,
        officialDesc: offDesc,
        isBundled,
        isInstalled,
        installedVersion: curSt?.version,
        hasUpdate,
        needsCloudDownload,
      });
    }

    for (const offDesc of visibleCatalog) {
      if (seen.has(offDesc.id)) continue;
      seen.add(offDesc.id);
      const curSt = snapshot.plugins[offDesc.id];
      const isBundled = pluginRegistry.isPluginBundled(offDesc.id);
      const isInstalled = isBundled || Boolean(curSt?.installed);
      out.push({
        pluginId: offDesc.id,
        name: t(offDesc.titleKey),
        description: t(offDesc.descKey),
        version: offDesc.version,
        category: offDesc.category,
        publisher: "kuku-official",
        trustTier: "official",
        repoUrl: resolvePluginRepoUrl(offDesc.id),
        installCount: 0,
        uniqueDownloaderCount: 0,
        ratingCount: 0,
        ratingAvgX100: 0,
        rawI18n: {},
        officialDesc: offDesc,
        isBundled,
        isInstalled,
        installedVersion: curSt?.version,
        hasUpdate: false,
        needsCloudDownload: false,
      });
    }

    return out;
  }, [isStore, isWebRuntime, cloudCatalogItems, visibleCatalog, snapshot.plugins, currentLocale, sandboxHostContext?.locale, t]);

  const availableMarketCount = useMemo(
    () => marketCatalogItems.filter((item) => !item.isInstalled || item.hasUpdate).length,
    [marketCatalogItems]
  );

  const filteredMarketItems = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return marketCatalogItems.filter((item) => {
      if (marketFilter === "available" && item.isInstalled && !item.hasUpdate) return false;
      if (selectedCategory !== "all" && item.category !== selectedCategory) return false;
      if (!q) return true;
      return `${item.pluginId} ${item.name} ${item.description} ${item.publisher}`.toLowerCase().includes(q);
    });
  }, [marketCatalogItems, marketFilter, selectedCategory, searchQuery]);

  const filteredUpdatablePlugins = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return updatablePlugins.filter((item) => {
      if (selectedCategory !== "all" && item.category !== selectedCategory) return false;
      if (!q) return true;
      return `${item.pluginId} ${item.name} ${item.description}`.toLowerCase().includes(q);
    });
  }, [updatablePlugins, selectedCategory, searchQuery]);

  const executeVerifiedCloudReleaseInstall = async (
    rel: import("../api/remote").CloudPluginReleaseInfo,
    pubkey: string
  ) => {
    const remoteMod = await import("@/api/remote");
    const bytes = await remoteMod.downloadCloudPluginKpkBytes(effectiveCloudBase, rel);
    let binary = "";
    for (let i = 0; i < bytes.length; i += 0x8000) {
      binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
    }
    const manifest = await remoteMod.installNativePluginKpkBase64(btoa(binary), pubkey, true);
    const snap = await remoteMod.getNativePluginHostSnapshot();
    if (snap && typeof snap === "object") {
      pluginRegistry.applyNativeSnapshot(
        snap as Parameters<typeof pluginRegistry.applyNativeSnapshot>[0]
      );
    }
    void remoteMod.recordCloudPluginDownload(
      effectiveCloudBase,
      manifest.id,
      {
        releaseId: rel.id,
        pluginVersion: manifest.version,
        clientPlatform: isNativeMobilePlatform ? "mobile" : "desktop",
        appVersion: sandboxHostContext?.appVersion ?? "0.1.9",
        source: "cloud_kpk",
      },
      authToken
    );
    onShowToast?.(
      t("plugins.cloudInstalledToast", {
        id: manifest.id,
        version: manifest.version,
      })
    );
  };

  const computePluginPermissionDiff = (
    pluginId: string,
    rel: import("../api/remote").CloudPluginReleaseInfo
  ): { addedPermissions: string[]; addedDomains: string[]; fromVersion: string } => {
    const st = snapshot.plugins[pluginId];
    const desc = getOfficialPluginDescriptor(pluginId);
    const cm = snapshot.customManifests?.[pluginId];
    const isExisting = Boolean(st?.installed);
    const oldPerms = new Set<string>(
      isExisting ? (desc?.permissions ?? cm?.permissions ?? []) : []
    );
    const oldDomains = new Set<string>(
      isExisting ? (cm?.declaredDomains ?? []) : []
    );
    const addedPermissions = (rel.permissions ?? []).filter((p) => !oldPerms.has(p));
    const addedDomains = (rel.declaredDomains ?? []).filter((d) => !oldDomains.has(d));
    return {
      addedPermissions,
      addedDomains,
      fromVersion: isExisting ? (st?.version ?? "0.0.0") : "new",
    };
  };

  const handleInstallCloudPlugin = async (pluginId: string, skipConfirm = false): Promise<boolean> => {
    if (
      (typeof __KUKU_STORE_CHANNEL__ !== "undefined" && __KUKU_STORE_CHANNEL__) ||
      !effectiveCloudBase ||
      isWebRuntime
    ) {
      return false;
    }
    setInstallingCloudId(pluginId);
    try {
      const remoteMod = await import("@/api/remote");
      const isOfficial = isOfficialPluginId(pluginId) || pluginId.startsWith("kuku.");
      let pubkey = isOfficial ? OFFICIAL_OTA_AUTHORITY_PUBKEY_HEX : cloudVerifiedPubkeyHex.trim();
      if (!isOfficial && !/^[0-9a-fA-F]{64}$/.test(pubkey)) {
        const fetched = await remoteMod.fetchCloudPluginPubkeys(effectiveCloudBase);
        pubkey = (fetched?.marketplaceVerifiedPubkeyHex ?? "").trim();
        if (pubkey) setCloudVerifiedPubkeyHex(pubkey);
        if (fetched?.killSwitchPubkeyHex) setCloudKillSwitchPubkeyHex(fetched.killSwitchPubkeyHex);
      }
      if (!/^[0-9a-fA-F]{64}$/.test(pubkey)) {
        throw new Error(t("plugins.missingVerifyPubkeyErr"));
      }
      const plat = isNativeMobilePlatform ? "android" : "desktop";
      const rel = await remoteMod.fetchCloudPluginLatestRelease(
        effectiveCloudBase,
        pluginId,
        plat,
        1
      );
      if (!skipConfirm) {
        const diff = computePluginPermissionDiff(pluginId, rel);
        if (diff.addedPermissions.length > 0 || diff.addedDomains.length > 0) {
          const desc = getOfficialPluginDescriptor(pluginId);
          const cm = snapshot.customManifests?.[pluginId];
          const displayName = desc
            ? t(desc.titleKey)
            : resolvePluginLocalizedText(
                cm?.displayName,
                currentLocale ?? sandboxHostContext?.locale,
                pluginId,
                48
              );
          setPendingInstallConfirm({
            pluginId,
            name: displayName,
            fromVersion: diff.fromVersion,
            toVersion: rel.version,
            release: rel,
            pubkey,
            addedPermissions: diff.addedPermissions,
            addedDomains: diff.addedDomains,
          });
          return false;
        }
      }
      await executeVerifiedCloudReleaseInstall(rel, pubkey);
      return true;
    } catch (err) {
      onShowToast?.(
        t("plugins.cloudInstallFailedToast", {
          error: err instanceof Error ? err.message : String(err),
        })
      );
      return false;
    } finally {
      setInstallingCloudId(null);
    }
  };

  const handleUpdateAllPlugins = async () => {
    if (isStore || isWebRuntime || updatablePlugins.length === 0) return;
    setUpdatingAllBusy(true);
    let updated = 0;
    try {
      for (const item of updatablePlugins) {
        const ok = await handleInstallCloudPlugin(item.pluginId, false);
        if (ok) {
          updated += 1;
        } else {
          break;
        }
      }
      if (updated > 0) {
        onShowToast?.(t("plugins.batchUpdatedToast", { updated }));
      }
    } finally {
      setUpdatingAllBusy(false);
    }
  };

  const handleConfirmPendingInstall = async () => {
    if (!pendingInstallConfirm) return;
    const req = pendingInstallConfirm;
    setPendingInstallConfirm(null);
    setInstallingCloudId(req.pluginId);
    try {
      await executeVerifiedCloudReleaseInstall(req.release, req.pubkey);
    } catch (err) {
      onShowToast?.(
        t("plugins.cloudInstallFailedToast", {
          error: err instanceof Error ? err.message : String(err),
        })
      );
    } finally {
      setInstallingCloudId(null);
    }
  };

  const handleInstallOfficialPlugin = async (
    plugin: OfficialPluginDescriptor,
    opts?: { forceCloudDownload?: boolean }
  ) => {
    if (isStore) return;
    const isBundled = pluginRegistry.isPluginBundled(plugin.id);
    if (isBundled && !opts?.forceCloudDownload) {
      handleTogglePlugin(plugin, true);
      return;
    }
    const cloudLatestVersion = cloudMetaById.get(plugin.id)?.latestVersion;
    const hasNewerCloudRelease = Boolean(
      cloudLatestVersion && compareSemver3(cloudLatestVersion, plugin.version) > 0
    );
    const shouldTryCloudKpk =
      !isWebRuntime &&
      Boolean(effectiveCloudBase) &&
      (Boolean(opts?.forceCloudDownload) || !isBundled || hasNewerCloudRelease);
    let attemptedCloudFallback = false;
    if (shouldTryCloudKpk) {
      setInstallingCloudId(plugin.id);
      try {
        const remoteMod = await import("@/api/remote");
        const pubkey = OFFICIAL_OTA_AUTHORITY_PUBKEY_HEX;
        const plat = isNativeMobilePlatform ? "android" : "desktop";
        const rel = await remoteMod.fetchCloudPluginLatestRelease(
          effectiveCloudBase,
          plugin.id,
          plat,
          1
        );
        if (/^[0-9a-fA-F]{64}$/.test(pubkey)) {
          const bytes = await remoteMod.downloadCloudPluginKpkBytes(effectiveCloudBase, rel);
          let binary = "";
          for (let i = 0; i < bytes.length; i += 0x8000) {
            binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
          }
          const manifest = await remoteMod.installNativePluginKpkBase64(btoa(binary), pubkey, true);
          const snap = await remoteMod.getNativePluginHostSnapshot();
          if (snap && typeof snap === "object") {
            pluginRegistry.applyNativeSnapshot(
              snap as Parameters<typeof pluginRegistry.applyNativeSnapshot>[0]
            );
          }
          void remoteMod.recordCloudPluginDownload(
            effectiveCloudBase,
            manifest.id,
            {
              releaseId: rel.id,
              pluginVersion: manifest.version,
              clientPlatform: isNativeMobilePlatform ? "mobile" : "desktop",
              appVersion: sandboxHostContext?.appVersion ?? "0.1.9",
              source: "cloud_kpk",
            },
            authToken
          );
          onShowToast?.(
            t("plugins.cloudInstalledToast", {
              id: manifest.id,
              version: manifest.version,
            })
          );
          return;
        }
      } catch (err) {
        if (opts?.forceCloudDownload) {
          onShowToast?.(
            t("plugins.cloudInstallFailedToast", {
              error: err instanceof Error ? err.message : String(err),
            })
          );
          return;
        }
        attemptedCloudFallback = true;
        // No published cloud .kpk release yet or offline; gracefully activate built-in module.
      } finally {
        setInstallingCloudId(null);
      }
    }
    const ok = pluginRegistry.installOfficialPlugin(plugin.id, {
      version: plugin.version,
      autoEnable: true,
    });
    if (ok) {
      onShowToast?.(
        t(
          attemptedCloudFallback
            ? "plugins.installedBuiltInFallbackToast"
            : "plugins.enabledToast",
          { name: t(plugin.titleKey) }
        )
      );
      if (effectiveCloudBase) {
        void (async () => {
          try {
            const remoteMod = await import("@/api/remote");
            await remoteMod.recordCloudPluginDownload(
              effectiveCloudBase,
              plugin.id,
              {
                pluginVersion: plugin.version,
                clientPlatform: isNativeMobilePlatform ? "mobile" : isWebRuntime ? "web" : "desktop",
                appVersion: sandboxHostContext?.appVersion ?? "0.1.9",
                source: "builtin_enable",
              },
              authToken
            );
          } catch {
            // Best-effort telemetry.
          }
        })();
      }
    }
  };

  const handleSubmitFeedback = async () => {
    if (typeof __KUKU_STORE_CHANNEL__ !== "undefined" && __KUKU_STORE_CHANNEL__) return;
    if (!feedbackTarget || !effectiveCloudBase) {
      onShowToast?.(t("plugins.cloudBaseMissingToast"));
      return;
    }
    if (!feedbackTitle.trim() || !feedbackContent.trim()) {
      onShowToast?.(t("plugins.feedbackFieldsRequired"));
      return;
    }
    setFeedbackBusy(true);
    try {
      const remoteMod = await import("@/api/remote");
      const ok = await remoteMod.submitCloudPluginFeedback(
        effectiveCloudBase,
        feedbackTarget.pluginId,
        {
          category: feedbackCategory,
          title: feedbackTitle.trim(),
          content: feedbackContent.trim(),
          pluginVersion: feedbackTarget.version,
          clientPlatform: isNativeMobilePlatform ? "mobile" : isWebRuntime ? "web" : "desktop",
          appVersion: sandboxHostContext?.appVersion ?? "0.1.9",
        },
        authToken
      );
      if (ok) {
        onShowToast?.(t("plugins.feedbackSubmittedToast"));
        setFeedbackTarget(null);
        setFeedbackTitle("");
        setFeedbackContent("");
      } else {
        onShowToast?.(t("plugins.feedbackFailedToast"));
      }
    } catch {
      onShowToast?.(t("plugins.feedbackFailedToast"));
    } finally {
      setFeedbackBusy(false);
    }
  };

  const handleOpenMyFeedback = async () => {
    if (typeof __KUKU_STORE_CHANNEL__ !== "undefined" && __KUKU_STORE_CHANNEL__) return;
    const seq = (myFeedbackReqSeqRef.current += 1);
    setMyFeedbackOpen(true);
    setMyFeedbackError(null);
    if (!effectiveCloudBase || (!authToken && !isSignedIn)) {
      setMyFeedbackLoading(false);
      setMyFeedbackItems([]);
      return;
    }
    setMyFeedbackLoading(true);
    try {
      const remoteMod = await import("@/api/remote");
      const items = await remoteMod.fetchMyCloudPluginFeedback(effectiveCloudBase, authToken);
      if (seq === myFeedbackReqSeqRef.current) {
        setMyFeedbackItems(items);
      }
    } catch (err) {
      if (seq === myFeedbackReqSeqRef.current) {
        setMyFeedbackItems([]);
        setMyFeedbackError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (seq === myFeedbackReqSeqRef.current) {
        setMyFeedbackLoading(false);
      }
    }
  };

  const handleOpenReviews = async (target: { pluginId: string; name: string; version: string }) => {
    if (typeof __KUKU_STORE_CHANNEL__ !== "undefined" && __KUKU_STORE_CHANNEL__) return;
    const seq = (reviewsReqSeqRef.current += 1);
    setReviewsTarget(target);
    setReviewsError(null);
    setReviewsPage(null);
    setReviewRating(5);
    setReviewComment("");
    if (!effectiveCloudBase) {
      setReviewsLoading(false);
      return;
    }
    setReviewsLoading(true);
    try {
      const remoteMod = await import("@/api/remote");
      const page = await remoteMod.fetchCloudPluginReviews(
        effectiveCloudBase,
        target.pluginId,
        authToken
      );
      if (seq === reviewsReqSeqRef.current) {
        setReviewsPage(page);
        if (page.myReview) {
          setReviewRating(page.myReview.rating);
          setReviewComment(page.myReview.comment);
        }
      }
    } catch (err) {
      if (seq === reviewsReqSeqRef.current) {
        setReviewsPage(null);
        setReviewsError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (seq === reviewsReqSeqRef.current) {
        setReviewsLoading(false);
      }
    }
  };

  const handleSubmitReview = async () => {
    if (typeof __KUKU_STORE_CHANNEL__ !== "undefined" && __KUKU_STORE_CHANNEL__) return;
    if (!reviewsTarget || !effectiveCloudBase) return;
    if (!isSignedIn && !authToken) {
      onShowToast?.(t("plugins.reviewsSignInRequired"));
      return;
    }
    setReviewBusy(true);
    const submitSeq = reviewsReqSeqRef.current;
    const submitPluginId = reviewsTarget.pluginId;
    try {
      const remoteMod = await import("@/api/remote");
      await remoteMod.submitCloudPluginReview(
        effectiveCloudBase,
        submitPluginId,
        {
          rating: reviewRating,
          comment: reviewComment.trim(),
          pluginVersion: reviewsTarget.version,
        },
        authToken
      );
      onShowToast?.(t("plugins.reviewsSubmittedToast"));
      const page = await remoteMod.fetchCloudPluginReviews(
        effectiveCloudBase,
        submitPluginId,
        authToken
      );
      if (reviewsReqSeqRef.current === submitSeq) {
        setReviewsPage(page);
      }
      setCloudCatalogItems((prev) =>
        prev.map((it) => {
          const cid = String(it.pluginId ?? it.plugin_id ?? "");
          if (cid !== submitPluginId) return it;
          return {
            ...it,
            ratingAvgX100: page.ratingAvgX100,
            ratingCount: page.ratingCount,
            installCount: page.totalDownloads,
            uniqueDownloaderCount: page.uniqueDownloaders,
          };
        })
      );
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (msg.toLowerCase().includes("own plugin")) {
        onShowToast?.(t("plugins.reviewsSelfForbidden"));
      } else {
        onShowToast?.(t("plugins.reviewsFailedToast"));
      }
    } finally {
      setReviewBusy(false);
    }
  };

  const pageTitle = isStore ? t("plugins.navTitleStore") : t("plugins.navTitle");
  const pageSubtitle = isStore ? t("plugins.subtitleStore") : t("plugins.subtitleWebsite");
  const effectiveBack = onBackMobile ?? onBack;
  const showMobileSubbar = Boolean(isMobile && effectiveBack);

  const mainContent = (
    <div className="kr-pro-content kr-scroll ku-plugins-root">
      <section className="ku-plugins-page">
      <header className="ku-plugins-header">
        <div className="ku-plugins-header-main">
          {!showMobileSubbar && (
          <div className="ku-plugins-title-row">
            {onBack && (
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                className="shrink-0"
                aria-label={t("proHome.toolbarBackHome")}
                title={t("proHome.toolbarBackHome")}
                onClick={onBack}
              >
                <ArrowLeft className="size-4" />
              </Button>
            )}
            <Puzzle className="size-5 text-primary" />
            <h2
              className="ku-plugins-title select-none"
              onClick={handleTitleTap}
            >
              {pageTitle}
            </h2>
            <Badge variant="secondary" className="font-normal">
              {t("plugins.enabledCountBadge", {
                enabled: enabledCount,
                total: totalInstalledCount,
              })}
            </Badge>
          </div>
          )}
          <p className={showMobileSubbar ? "ku-plugins-subtitle ku-plugins-subtitle-mobile" : "ku-plugins-subtitle"}>
            {pageSubtitle}
          </p>
        </div>

        <div className="ku-plugins-header-actions">
          {!isStore && !isWebRuntime && developerMode && (
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="gap-1.5"
              onClick={() => {
                setInstallFeedback(null);
                setInstallDialogOpen(true);
              }}
            >
              <PackagePlus className="size-3.5" />
              {t("plugins.installLocalKpkBtn")}
            </Button>
          )}
          {!isStore && effectiveCloudBase && (
            <>
              {!isWebRuntime && updatablePlugins.length > 0 && (
                <Button
                  type="button"
                  size="sm"
                  className="gap-1.5"
                  disabled={updatingAllBusy || Boolean(installingCloudId)}
                  onClick={() => {
                    void handleUpdateAllPlugins();
                  }}
                >
                  <Download className="size-3.5" />
                  {updatingAllBusy
                    ? t("plugins.updatingAllBtn")
                    : t("plugins.updateAllBtn", { count: updatablePlugins.length })}
                </Button>
              )}
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="gap-1.5"
                disabled={syncBusy}
                onClick={() => {
                  void handleSyncCloudMarket();
                }}
              >
                <RefreshCw className={`size-3.5 ${syncBusy ? "animate-spin" : ""}`} />
                {cloudCatalogCount !== null
                  ? t("plugins.syncMarketCountBtn", { count: cloudCatalogCount })
                  : t("plugins.checkUpdatesBtn")}
              </Button>
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="gap-1.5"
                onClick={() => {
                  void handleOpenMyFeedback();
                }}
              >
                <MessageSquare className="size-3.5" />
                {t("plugins.feedbackMyBtn")}
              </Button>
            </>
          )}
          {enabledCount > 0 && onOpenSettingsSection && (
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="gap-1.5"
              onClick={() => onOpenSettingsSection("extensions")}
            >
              <Settings2 className="size-3.5" />
              {t("plugins.openExtensionsSettingsBtn")}
            </Button>
          )}
        </div>
      </header>

      {detectedMigrations.length > 0 && (
        <Card className="ku-plugins-migration shadow-none">
          <div className="ku-plugins-migration-inner">
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-2 text-sm font-semibold">
                <Sparkles className="size-4 text-amber-600 dark:text-amber-400" />
                <span>{t("plugins.migrationBannerTitle")}</span>
              </div>
              <p className="mt-1 text-xs leading-relaxed text-muted-foreground">
                {t("plugins.migrationBannerDesc", {
                  count: detectedMigrations.length,
                })}
              </p>
              <div className="mt-2 flex flex-wrap gap-1.5">
                {detectedMigrations.map((id) => {
                  const desc = getOfficialPluginDescriptor(id);
                  return (
                    <Badge key={id} variant="outline">
                      {desc ? t(desc.titleKey) : id}
                    </Badge>
                  );
                })}
              </div>
            </div>
            <div className="flex shrink-0 items-center gap-2">
              <Button
                type="button"
                size="sm"
                onClick={() => {
                  pluginRegistry.restoreDetectedPlugins(detectedMigrations);
                  onShowToast?.(
                    t("plugins.migrationRestoredToast", {
                      count: detectedMigrations.length,
                    })
                  );
                }}
              >
                {t("plugins.migrationRestoreAllBtn")}
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                onClick={() => pluginRegistry.dismissMigrationPrompt()}
              >
                {t("plugins.migrationDismissBtn")}
              </Button>
            </div>
          </div>
        </Card>
      )}

      {!isStore && (
        <nav className="ku-plugins-tabs" role="tablist" aria-label={pageTitle}>
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === "installed"}
            className={`ku-plugins-tab-btn${activeTab === "installed" ? " is-active" : ""}`}
            onClick={() => setActiveTab("installed")}
          >
            <span>{t("plugins.tabInstalled")}</span>
            <span className="ku-plugins-tab-count">{totalInstalledCount}</span>
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === "market"}
            className={`ku-plugins-tab-btn${activeTab === "market" ? " is-active" : ""}`}
            onClick={() => setActiveTab("market")}
          >
            <span>{t("plugins.tabMarket")}</span>
            <span className="ku-plugins-tab-count">{availableMarketCount}</span>
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === "updates"}
            className={`ku-plugins-tab-btn${activeTab === "updates" ? " is-active" : ""}`}
            onClick={() => setActiveTab("updates")}
          >
            <span>{t("plugins.tabUpdates")}</span>
            <span
              className={`ku-plugins-tab-count${updatablePlugins.length > 0 ? " is-accent" : ""}`}
            >
              {updatablePlugins.length}
            </span>
          </button>
        </nav>
      )}

      <div className="ku-plugins-toolbar">
        <div className="ku-plugins-search">
          <Search
            className="ku-plugins-search-icon"
            aria-hidden="true"
          />
          <Input
            type="text"
            value={searchQuery}
            onChange={(ev) => setSearchQuery(ev.target.value)}
            placeholder={t("plugins.searchPlaceholder")}
            className="ku-plugins-search-input text-xs"
          />
        </div>
        <div className="ku-plugins-cats">
          {CATEGORY_ORDER.map((cat) => (
            <Button
              key={cat}
              type="button"
              size="sm"
              variant={selectedCategory === cat ? "secondary" : "ghost"}
              className="h-8 text-xs"
              onClick={() => setSelectedCategory(cat)}
            >
              {t(getCategoryLabelKey(cat))}
            </Button>
          ))}
        </div>
      </div>

      {(isStore || activeTab === "installed") && (
        totalInstalledCount === 0 ? (
          <Card className="ku-plugins-empty flex flex-col items-center gap-3">
            <div className="text-sm font-medium text-foreground">
              {t("plugins.installedEmptyTitle")}
            </div>
            <p className="max-w-md text-xs text-muted-foreground">
              {t("plugins.installedEmptyDesc")}
            </p>
            {!isStore && (
              <Button
                type="button"
                size="sm"
                className="gap-1.5"
                onClick={() => setActiveTab("market")}
              >
                <Puzzle className="size-3.5" />
                {t("plugins.goToMarketBtn")}
              </Button>
            )}
          </Card>
        ) : filteredPlugins.length === 0 && filteredCustomInstalledPlugins.length === 0 ? (
          <Card className="ku-plugins-empty">
            {t("plugins.emptySearchResult")}
          </Card>
        ) : (
          <div className="ku-plugins-grid">
            {filteredPlugins.map((plugin) => {
              const st = snapshot.plugins[plugin.id];
              const isBundled = pluginRegistry.isPluginBundled(plugin.id);
              const isInstalled = isBundled || Boolean(st?.installed);
              const isEnabled = Boolean(st && isInstalled && st.enabled && !st.quarantined);
              const isQuarantined = Boolean(st?.quarantined);
              const cloudMeta = !isStore ? cloudMetaById.get(plugin.id) : undefined;
              const hasCloudUpdate =
                !isStore &&
                !isWebRuntime &&
                isInstalled &&
                Boolean(cloudMeta?.latestVersion) &&
                compareSemver3(cloudMeta?.latestVersion, st?.version ?? plugin.version) > 0;
              const canOpenWorkspace =
                isEnabled &&
                (plugin.id === "kuku.screen-wall" ||
                  plugin.id === "kuku.file-tools" ||
                  plugin.id === "kuku.folder-mapping" ||
                  plugin.id === "kuku.port-mapping" ||
                  plugin.id === "kuku.app-launcher" ||
                  plugin.id === "kuku.terminal") &&
                Boolean(onOpenPluginWorkspace);

              return (
                <Card
                  key={plugin.id}
                  data-plugin-card={plugin.id}
                  className="ku-plugins-card"
                >
                  <div className="ku-plugins-card-head">
                    <div className="ku-plugins-card-info">
                      <div className="ku-plugins-card-meta">
                        <h3 className="ku-plugins-card-title">{t(plugin.titleKey)}</h3>
                        <Badge variant="outline" className="font-normal">
                          v{st?.version ?? plugin.version}
                        </Badge>
                        <Badge variant="secondary" className="font-normal">
                          <ShieldCheck />
                          {t("plugins.officialBadge")}
                        </Badge>
                        {isBundled && (
                          <Badge variant="outline" className="font-normal">
                            {t("plugins.bundledBadge")}
                          </Badge>
                        )}
                        {plugin.topology === "dual_peer" && (
                          <Badge variant="outline" className="font-normal">
                            <Layers />
                            {t("plugins.dualPeerBadge")}
                          </Badge>
                        )}
                        {!isStore && (() => {
                          const meta = cloudMetaById.get(plugin.id);
                          if (!meta) return null;
                          const dl = meta.installCount ?? 0;
                          const rc = meta.ratingCount ?? 0;
                          const avg = meta.ratingAvgX100 ?? 0;
                          return (
                            <>
                              {dl > 0 && (
                                <Badge variant="outline" className="gap-1 font-normal">
                                  <Download className="size-3" />
                                  {t("plugins.downloadsBadge", { count: dl })}
                                </Badge>
                              )}
                              {rc > 0 && (
                                <Badge variant="outline" className="gap-1 font-normal">
                                  <Star className="size-3 fill-amber-400 text-amber-500" />
                                  {(avg / 100).toFixed(1)} ({rc})
                                </Badge>
                              )}
                            </>
                          );
                        })()}
                      </div>
                      <p className="ku-plugins-card-desc">
                        {t(plugin.descKey)}
                      </p>
                    </div>

                    {!isQuarantined && (
                      <Switch
                        checked={isEnabled}
                        aria-label={t(plugin.titleKey)}
                        onCheckedChange={(checked) => handleTogglePlugin(plugin, checked)}
                      />
                    )}
                  </div>

                  {isQuarantined && (
                    <div className="ku-plugins-quarantine">
                      <div className="min-w-0">
                        <div className="flex items-center gap-1.5 font-semibold text-destructive">
                          <ShieldAlert className="size-3.5" />
                          <span>{t("plugins.quarantinedTitle")}</span>
                        </div>
                        {st?.lastError && (
                          <p className="mt-0.5 truncate text-[11px] text-muted-foreground">
                            {st.lastError}
                          </p>
                        )}
                      </div>
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        className="h-7 shrink-0 gap-1 text-[11px]"
                        onClick={() => {
                          pluginRegistry.clearPluginQuarantine(plugin.id);
                          onShowToast?.(
                            t("plugins.quarantineClearedToast", { name: t(plugin.titleKey) })
                          );
                        }}
                      >
                        <RotateCcw className="size-3" />
                        {t("plugins.resetQuarantineBtn")}
                      </Button>
                    </div>
                  )}

                  <div className="ku-plugins-card-foot">
                    <div className="ku-plugins-card-status">
                      <CheckCircle2
                        className={`size-3.5 ${isEnabled ? "text-emerald-500" : "text-muted-foreground/50"}`}
                      />
                      <span>
                        {isQuarantined
                          ? t("plugins.statusQuarantined")
                          : isEnabled
                            ? t("plugins.statusEnabled")
                            : t("plugins.statusDisabled")}
                      </span>
                      {!isStore && (
                        <button
                          type="button"
                          onClick={() => handleOpenExternalLink(resolvePluginRepoUrl(plugin.id))}
                          className="ml-2 inline-flex cursor-pointer items-center gap-1 border-0 bg-transparent p-0 text-xs text-primary hover:underline"
                        >
                          <ExternalLink className="size-3" />
                          <span>{t("plugins.feedbackRepoLink")}</span>
                        </button>
                      )}
                    </div>

                    <div className="ku-plugins-card-actions">
                      {canOpenWorkspace && (
                        <Button
                          type="button"
                          variant="ghost"
                          size="sm"
                          className="h-7 gap-1 px-2 text-xs"
                          onClick={() => onOpenPluginWorkspace?.(plugin.id)}
                        >
                          {t("plugins.openBtn")}
                          <ChevronRight className="size-3.5" />
                        </Button>
                      )}
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        className="h-7 gap-1 px-2 text-xs text-muted-foreground"
                        onClick={() => {
                          const offDoc = officialDocsMap[plugin.id];
                          const cloudI18n = cloudMetaById.get(plugin.id)?.manifestI18nJson ?? {};
                          const guide = (offDoc?.guide ?? cloudI18n.guide) as PluginGuideData | undefined;
                          const changelog = (offDoc?.changelog ??
                            (Array.isArray(cloudI18n.changelog) ? cloudI18n.changelog : [])) as PluginChangelogEntryData[];
                          const supportedLocales =
                            offDoc?.i18n?.supported_locales ??
                            (Array.isArray(cloudI18n.supported_locales)
                              ? (cloudI18n.supported_locales as string[])
                              : ["en"]);
                          setDocsTab("guide");
                          setDocsTarget({
                            pluginId: plugin.id,
                            name: t(plugin.titleKey),
                            version: st?.version ?? plugin.version,
                            supportedLocales,
                            guide,
                            changelog,
                          });
                        }}
                      >
                        <BookOpen className="size-3" />
                        {t("plugins.docsBtn")}
                      </Button>
                      {isEnabled && (
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          className="h-7 gap-1 px-2 text-xs"
                          onClick={() => setConfigPluginId(plugin.id)}
                        >
                          <Settings2 className="size-3" />
                          {t("plugins.configureBtn")}
                        </Button>
                      )}
                      {!isStore && effectiveCloudBase && (
                        <>
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            className="h-7 gap-1 px-2 text-xs text-muted-foreground"
                            onClick={() => {
                              void handleOpenReviews({
                                pluginId: plugin.id,
                                name: t(plugin.titleKey),
                                version: st?.version ?? plugin.version,
                              });
                            }}
                          >
                            <Star className="size-3" />
                            {t("plugins.reviewsBtn")}
                          </Button>
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            className="h-7 gap-1 px-2 text-xs text-muted-foreground"
                            onClick={() => {
                              setFeedbackTarget({
                                pluginId: plugin.id,
                                name: t(plugin.titleKey),
                                publisher: "kuku-official",
                                version: st?.version ?? plugin.version,
                                repoUrl: resolvePluginRepoUrl(plugin.id),
                              });
                              setFeedbackCategory("bug");
                              setFeedbackTitle("");
                              setFeedbackContent("");
                            }}
                          >
                            <MessageSquare className="size-3" />
                            {t("plugins.feedbackBtn")}
                          </Button>
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            className="h-7 gap-1 px-2 text-xs text-muted-foreground"
                            onClick={() => {
                              setReportPluginId(plugin.id);
                              setReportReason("security");
                              setReportDetail("");
                            }}
                          >
                            <Flag className="size-3" />
                            {t("plugins.reportBtn")}
                          </Button>
                        </>
                      )}
                      {hasCloudUpdate && cloudMeta?.latestVersion && (
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          className="h-7 gap-1 px-2 text-xs"
                          disabled={installingCloudId === plugin.id}
                          onClick={() => {
                            void handleInstallOfficialPlugin(plugin, { forceCloudDownload: true });
                          }}
                        >
                          <Download className="size-3" />
                          {t("plugins.updateToVersionBtn", { version: cloudMeta.latestVersion })}
                        </Button>
                      )}
                      {!isStore && !isBundled && isInstalled && (
                        <Button
                          type="button"
                          variant="ghost"
                          size="sm"
                          className="h-7 gap-1 px-2 text-xs text-muted-foreground hover:text-destructive"
                          onClick={() => {
                            setPurgeOnUninstall(false);
                            setUninstallTarget({
                              id: plugin.id,
                              name: t(plugin.titleKey),
                            });
                          }}
                        >
                          <Trash2 className="size-3" />
                          {t("plugins.removeBtn")}
                        </Button>
                      )}
                    </div>
                  </div>
                </Card>
              );
            })}

            {!isStore && filteredCustomInstalledPlugins.map(([id, st]) => {
              const isEnabled = Boolean(st.enabled && !st.quarantined);
              const cm = snapshot.customManifests?.[id];
              const activeLocale = currentLocale ?? sandboxHostContext?.locale;
              const displayTitle = resolvePluginLocalizedText(cm?.displayName, activeLocale, id, 48);
              const displayDesc = resolvePluginLocalizedText(
                cm?.description,
                activeLocale,
                t("plugins.noDescriptionFallback"),
                240
              );
              const perms = cm?.permissions?.length
                ? cm.permissions
                : ["storage.local", "ui.settings"];
              const entryPath =
                cm?.slots?.find((s) => typeof s.entry === "string" && s.entry.trim())?.entry ||
                "ui/index.html";
              return (
                <Card key={id} data-plugin-card={id} className="ku-plugins-card">
                  <div className="ku-plugins-card-head">
                    <div className="ku-plugins-card-info">
                      <div className="ku-plugins-card-meta">
                        <h3 className="ku-plugins-card-title">{displayTitle}</h3>
                        <Badge variant="outline" className="font-normal">
                          v{st.version}
                        </Badge>
                        <Badge variant="secondary" className="font-normal">
                          {t("plugins.communityBadge", {
                            author: cm?.publisher || "community",
                          })}
                        </Badge>
                        <Badge variant="outline" className="font-normal">
                          {t("plugins.permissionsCountBadge", { count: perms.length })}
                        </Badge>
                      </div>
                      <p className="ku-plugins-card-desc">{displayDesc}</p>
                    </div>
                    {!st.quarantined && (
                      <Switch
                        checked={isEnabled}
                        onCheckedChange={(checked) => {
                          if (checked) pluginRegistry.enablePlugin(id);
                          else pluginRegistry.disablePlugin(id);
                        }}
                      />
                    )}
                  </div>
                  {st.quarantined && (
                    <div className="ku-plugins-quarantine">
                      <div className="min-w-0">
                        <div className="flex items-center gap-1.5 font-semibold text-destructive">
                          <ShieldAlert className="size-3.5" />
                          <span>{t("plugins.quarantinedTitle")}</span>
                        </div>
                        {st.lastError && (
                          <p className="mt-0.5 truncate text-[11px] text-muted-foreground">
                            {st.lastError}
                          </p>
                        )}
                      </div>
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        className="h-7 shrink-0 gap-1 text-[11px]"
                        onClick={() => pluginRegistry.clearPluginQuarantine(id)}
                      >
                        <RotateCcw className="size-3" />
                        {t("plugins.resetQuarantineBtn")}
                      </Button>
                    </div>
                  )}
                  <div className="ku-plugins-card-foot">
                    <div className="ku-plugins-card-status">
                      <CheckCircle2
                        className={`size-3.5 ${isEnabled ? "text-emerald-500" : "text-muted-foreground/50"}`}
                      />
                      <span>{isEnabled ? t("plugins.statusEnabled") : t("plugins.statusDisabled")}</span>
                      {cm?.repositoryUrl && (
                        <button
                          type="button"
                          onClick={() => handleOpenExternalLink(cm.repositoryUrl)}
                          className="ml-2 inline-flex cursor-pointer items-center gap-1 border-0 bg-transparent p-0 text-xs text-primary hover:underline"
                        >
                          <ExternalLink className="size-3" />
                          <span>{t("plugins.feedbackRepoLink")}</span>
                        </button>
                      )}
                    </div>
                    <div className="ku-plugins-card-actions">
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        className="h-7 gap-1 px-2 text-xs text-muted-foreground"
                        onClick={() => {
                          const cloudI18n = cloudMetaById.get(id)?.manifestI18nJson ?? {};
                          const guide = (cm?.guide ?? cloudI18n.guide) as PluginGuideData | undefined;
                          const changelog = (cm?.changelog ??
                            (Array.isArray(cloudI18n.changelog) ? cloudI18n.changelog : [])) as PluginChangelogEntryData[];
                          const supportedLocales =
                            cm?.i18n?.supported_locales ??
                            (Array.isArray(cloudI18n.supported_locales)
                              ? (cloudI18n.supported_locales as string[])
                              : ["en"]);
                          setDocsTab("guide");
                          setDocsTarget({
                            pluginId: id,
                            name: displayTitle,
                            version: st.version,
                            supportedLocales,
                            guide,
                            changelog,
                          });
                        }}
                      >
                        <BookOpen className="size-3" />
                        {t("plugins.docsBtn")}
                      </Button>
                      {effectiveCloudBase && (
                        <Button
                          type="button"
                          variant="ghost"
                          size="sm"
                          className="h-7 gap-1 px-2 text-xs text-muted-foreground"
                          onClick={() => {
                            setFeedbackTarget({
                              pluginId: id,
                              name: displayTitle,
                              publisher: cm?.publisher || "community",
                              version: st.version,
                              repoUrl: cm?.repositoryUrl,
                            });
                            setFeedbackCategory("bug");
                            setFeedbackTitle("");
                            setFeedbackContent("");
                          }}
                        >
                          <MessageSquare className="size-3" />
                          {t("plugins.feedbackBtn")}
                        </Button>
                      )}
                      {isEnabled && (
                        <>
                          <Button
                            type="button"
                            variant="outline"
                            size="sm"
                            className="h-7 gap-1 px-2 text-xs"
                            onClick={() => setSandboxPluginId(id)}
                          >
                            <Play className="size-3" />
                            {t("plugins.openSandboxBtn")}
                          </Button>
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            className="h-7 gap-1 px-2 text-xs"
                            onClick={() => {
                              openPluginFloatingPanel({
                                pluginId: id,
                                title: displayTitle,
                                entryPath,
                                permissions: perms,
                              });
                              onShowToast?.(t("plugins.openFloatingBtn"));
                            }}
                          >
                            {t("plugins.openFloatingBtn")}
                          </Button>
                        </>
                      )}
                      {!isWebRuntime && (() => {
                        const cloudMeta = cloudMetaById.get(id);
                        if (
                          !cloudMeta?.latestVersion ||
                          compareSemver3(cloudMeta.latestVersion, st.version) <= 0
                        ) {
                          return null;
                        }
                        return (
                          <Button
                            type="button"
                            variant="outline"
                            size="sm"
                            className="h-7 gap-1 px-2 text-xs"
                            disabled={installingCloudId === id}
                            onClick={() => {
                              void handleInstallCloudPlugin(id);
                            }}
                          >
                            <Download className="size-3" />
                            {t("plugins.updateToVersionBtn", { version: cloudMeta.latestVersion })}
                          </Button>
                        );
                      })()}
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        className="h-7 gap-1 px-2 text-xs text-muted-foreground hover:text-destructive"
                        onClick={() => {
                          setPurgeOnUninstall(false);
                          setUninstallTarget({ id, name: displayTitle });
                        }}
                      >
                        <Trash2 className="size-3" />
                        {t("plugins.removeBtn")}
                      </Button>
                    </div>
                  </div>
                </Card>
              );
            })}
          </div>
        )
      )}

      {!isStore && activeTab === "market" && (
        <section className="flex flex-col gap-3">
          <div className="ku-plugins-market-bar">
            <div className="ku-plugins-market-filters">
              <Button
                type="button"
                size="sm"
                variant={marketFilter === "available" ? "secondary" : "ghost"}
                className="h-7 text-xs"
                onClick={() => setMarketFilter("available")}
              >
                {t("plugins.marketFilterAvailable")} ({availableMarketCount})
              </Button>
              <Button
                type="button"
                size="sm"
                variant={marketFilter === "all" ? "secondary" : "ghost"}
                className="h-7 text-xs"
                onClick={() => setMarketFilter("all")}
              >
                {t("plugins.marketFilterAll")} ({marketCatalogItems.length})
              </Button>
            </div>
          </div>

          {filteredMarketItems.length === 0 ? (
            <Card className="ku-plugins-empty flex flex-col items-center gap-3">
              <p className="max-w-md text-xs text-muted-foreground">
                {marketFilter === "available" && !searchQuery.trim() && selectedCategory === "all"
                  ? t("plugins.marketAllInstalledEmpty")
                  : t("plugins.emptySearchResult")}
              </p>
              {marketFilter === "available" && !searchQuery.trim() && selectedCategory === "all" && (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={() => setMarketFilter("all")}
                >
                  {t("plugins.marketFilterAll")}
                </Button>
              )}
            </Card>
          ) : (
            <div className="ku-plugins-grid">
              {filteredMarketItems.map((item) => (
                <Card key={item.pluginId} data-market-card={item.pluginId} className="ku-plugins-card">
                  <div className="ku-plugins-card-head">
                    <div className="ku-plugins-card-info">
                      <div className="ku-plugins-card-meta">
                        <h3 className="ku-plugins-card-title">{item.name}</h3>
                        <Badge variant="outline" className="font-normal">
                          v{item.version}
                        </Badge>
                        <Badge variant="secondary" className="font-normal">
                          {item.trustTier === "official" ? (
                            <>
                              <ShieldCheck />
                              {t("plugins.officialBadge")}
                            </>
                          ) : (
                            t("plugins.communityBadge", { author: item.publisher })
                          )}
                        </Badge>
                        <Badge variant="outline" className="font-normal">
                          {t(getCategoryLabelKey(item.category))}
                        </Badge>
                        {item.installCount > 0 && (
                          <Badge variant="outline" className="gap-1 font-normal">
                            <Download className="size-3" />
                            {t("plugins.downloadsBadge", { count: item.installCount })}
                          </Badge>
                        )}
                        {item.uniqueDownloaderCount > 0 && (
                          <Badge variant="outline" className="font-normal">
                            {t("plugins.uniqueUsersBadge", { count: item.uniqueDownloaderCount })}
                          </Badge>
                        )}
                        {item.ratingCount > 0 && (
                          <Badge variant="outline" className="gap-1 font-normal">
                            <Star className="size-3 fill-amber-400 text-amber-500" />
                            {(item.ratingAvgX100 / 100).toFixed(1)} ({item.ratingCount})
                          </Badge>
                        )}
                      </div>
                      <p className="ku-plugins-card-desc">{item.description}</p>
                    </div>

                    <div className="shrink-0">
                      {!item.isInstalled ? (
                        <Button
                          type="button"
                          size="sm"
                          className="h-8 gap-1.5 text-xs"
                          disabled={installingCloudId === item.pluginId}
                          onClick={() => {
                            if (item.officialDesc) {
                              void handleInstallOfficialPlugin(item.officialDesc);
                            } else {
                              void handleInstallCloudPlugin(item.pluginId);
                            }
                          }}
                        >
                          {item.needsCloudDownload ? (
                            <>
                              <Download className="size-3.5" />
                              {installingCloudId === item.pluginId
                                ? t("plugins.downloadingBtn")
                                : t("plugins.downloadInstallBtn")}
                            </>
                          ) : (
                            <>
                              <PackagePlus className="size-3.5" />
                              {t("plugins.cloudInstallBtn")}
                            </>
                          )}
                        </Button>
                      ) : item.hasUpdate ? (
                        <Button
                          type="button"
                          size="sm"
                          className="h-8 gap-1.5 text-xs"
                          disabled={installingCloudId === item.pluginId}
                          onClick={() => {
                            if (item.officialDesc) {
                              void handleInstallOfficialPlugin(item.officialDesc, {
                                forceCloudDownload: true,
                              });
                            } else {
                              void handleInstallCloudPlugin(item.pluginId);
                            }
                          }}
                        >
                          <Download className="size-3.5" />
                          {installingCloudId === item.pluginId
                            ? t("plugins.cloudInstallingBtn")
                            : t("plugins.updateToVersionBtn", { version: item.version })}
                        </Button>
                      ) : (
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          className="h-8 gap-1.5 text-xs"
                          onClick={() => {
                            setActiveTab("installed");
                            setSearchQuery(item.name);
                          }}
                        >
                          <CheckCircle2 className="size-3.5 text-emerald-500" />
                          {t("plugins.marketManageBtn")}
                        </Button>
                      )}
                    </div>
                  </div>

                  <div className="ku-plugins-card-foot">
                    <div className="ku-plugins-card-status">
                      {item.repoUrl && (
                        <button
                          type="button"
                          onClick={() => handleOpenExternalLink(item.repoUrl)}
                          className="inline-flex cursor-pointer items-center gap-1 border-0 bg-transparent p-0 text-xs text-primary hover:underline"
                        >
                          <ExternalLink className="size-3" />
                          <span>{t("plugins.feedbackRepoLink")}</span>
                        </button>
                      )}
                    </div>
                    <div className="ku-plugins-card-actions">
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        className="h-7 gap-1 px-2 text-xs text-muted-foreground"
                        onClick={() => {
                          const offDoc = isOfficialPluginId(item.pluginId)
                            ? officialDocsMap[item.pluginId]
                            : undefined;
                          const guide = (item.rawI18n.guide ?? offDoc?.guide) as PluginGuideData | undefined;
                          const changelog = (Array.isArray(item.rawI18n.changelog)
                            ? item.rawI18n.changelog
                            : offDoc?.changelog ?? []) as PluginChangelogEntryData[];
                          const supportedLocales = Array.isArray(item.rawI18n.supported_locales)
                            ? (item.rawI18n.supported_locales as string[])
                            : offDoc?.i18n?.supported_locales ?? ["en"];
                          setDocsTab("guide");
                          setDocsTarget({
                            pluginId: item.pluginId,
                            name: item.name,
                            version: item.version,
                            supportedLocales,
                            guide,
                            changelog,
                          });
                        }}
                      >
                        <BookOpen className="size-3" />
                        {t("plugins.docsBtn")}
                      </Button>
                      {effectiveCloudBase && (
                        <>
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            className="h-7 gap-1 px-2 text-xs text-muted-foreground"
                            onClick={() => {
                              void handleOpenReviews({
                                pluginId: item.pluginId,
                                name: item.name,
                                version: item.version,
                              });
                            }}
                          >
                            <Star className="size-3" />
                            {t("plugins.reviewsBtn")}
                          </Button>
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            className="h-7 gap-1 px-2 text-xs text-muted-foreground"
                            onClick={() => {
                              setFeedbackTarget({
                                pluginId: item.pluginId,
                                name: item.name,
                                publisher: item.publisher,
                                version: item.version,
                                repoUrl: item.repoUrl,
                              });
                              setFeedbackCategory("bug");
                              setFeedbackTitle("");
                              setFeedbackContent("");
                            }}
                          >
                            <MessageSquare className="size-3" />
                            {t("plugins.feedbackBtn")}
                          </Button>
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            className="h-7 gap-1 px-2 text-xs text-muted-foreground"
                            onClick={() => {
                              setReportPluginId(item.pluginId);
                              setReportReason("security");
                              setReportDetail("");
                            }}
                          >
                            <Flag className="size-3" />
                            {t("plugins.reportBtn")}
                          </Button>
                        </>
                      )}
                    </div>
                  </div>
                </Card>
              ))}
            </div>
          )}
        </section>
      )}

      {!isStore && activeTab === "updates" && (
        <section className="flex flex-col gap-3">
          {filteredUpdatablePlugins.length === 0 ? (
            <Card className="ku-plugins-empty flex flex-col items-center gap-3">
              <p className="max-w-md text-xs text-muted-foreground">
                {searchQuery.trim() || selectedCategory !== "all"
                  ? t("plugins.emptySearchResult")
                  : t("plugins.updatesEmptyDesc")}
              </p>
              {effectiveCloudBase && (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="gap-1.5"
                  disabled={syncBusy}
                  onClick={() => {
                    void handleSyncCloudMarket();
                  }}
                >
                  <RefreshCw className={`size-3.5 ${syncBusy ? "animate-spin" : ""}`} />
                  {t("plugins.checkUpdatesBtn")}
                </Button>
              )}
            </Card>
          ) : (
            <div className="ku-plugins-grid">
              {filteredUpdatablePlugins.map((upd) => (
                <Card key={upd.pluginId} data-update-card={upd.pluginId} className="ku-plugins-card">
                  <div className="ku-plugins-card-head">
                    <div className="ku-plugins-card-info">
                      <div className="ku-plugins-card-meta">
                        <h3 className="ku-plugins-card-title">{upd.name}</h3>
                        <Badge variant="outline" className="font-normal">
                          {t("plugins.versionUpgradeLabel", {
                            from: upd.fromVersion,
                            to: upd.version,
                          })}
                        </Badge>
                        <Badge variant="secondary" className="font-normal">
                          {upd.isOfficial ? (
                            <>
                              <ShieldCheck />
                              {t("plugins.officialBadge")}
                            </>
                          ) : (
                            t("plugins.communityBadge", {
                              author: snapshot.customManifests?.[upd.pluginId]?.publisher || "community",
                            })
                          )}
                        </Badge>
                      </div>
                      <p className="ku-plugins-card-desc">{upd.description}</p>
                    </div>
                    <Button
                      type="button"
                      size="sm"
                      className="h-8 shrink-0 gap-1.5 text-xs"
                      disabled={installingCloudId === upd.pluginId}
                      onClick={() => {
                        const offDesc = getOfficialPluginDescriptor(upd.pluginId);
                        if (offDesc) {
                          void handleInstallOfficialPlugin(offDesc, { forceCloudDownload: true });
                        } else {
                          void handleInstallCloudPlugin(upd.pluginId);
                        }
                      }}
                    >
                      <Download className="size-3.5" />
                      {installingCloudId === upd.pluginId
                        ? t("plugins.cloudInstallingBtn")
                        : t("plugins.updateToVersionBtn", { version: upd.version })}
                    </Button>
                  </div>
                  <div className="ku-plugins-card-foot">
                    <div className="ku-plugins-card-status">
                      <span>{t(getCategoryLabelKey(upd.category))}</span>
                    </div>
                    <div className="ku-plugins-card-actions">
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        className="h-7 gap-1 px-2 text-xs text-muted-foreground"
                        onClick={() => {
                          const offDoc = isOfficialPluginId(upd.pluginId)
                            ? officialDocsMap[upd.pluginId]
                            : undefined;
                          const cloudI18n = cloudMetaById.get(upd.pluginId)?.manifestI18nJson ?? {};
                          const cm = snapshot.customManifests?.[upd.pluginId];
                          const guide = (offDoc?.guide ?? cm?.guide ?? cloudI18n.guide) as PluginGuideData | undefined;
                          const changelog = (offDoc?.changelog ??
                            cm?.changelog ??
                            (Array.isArray(cloudI18n.changelog) ? cloudI18n.changelog : [])) as PluginChangelogEntryData[];
                          const supportedLocales =
                            offDoc?.i18n?.supported_locales ??
                            cm?.i18n?.supported_locales ??
                            (Array.isArray(cloudI18n.supported_locales)
                              ? (cloudI18n.supported_locales as string[])
                              : ["en"]);
                          setDocsTab("changelog");
                          setDocsTarget({
                            pluginId: upd.pluginId,
                            name: upd.name,
                            version: upd.version,
                            supportedLocales,
                            guide,
                            changelog,
                          });
                        }}
                      >
                        <History className="size-3" />
                        {t("plugins.changelogTab")}
                      </Button>
                    </div>
                  </div>
                </Card>
              ))}
            </div>
          )}
        </section>
      )}

      <Dialog
        open={Boolean(configPlugin)}
        onOpenChange={(open) => {
          if (!open) setConfigPluginId(null);
        }}
      >
        <DialogContent className="w-[min(calc(100dvw-24px),36rem)] max-h-[82dvh] max-w-xl sm:max-w-xl overflow-y-auto">
          {configPlugin && (
            <>
              <DialogHeader>
                <DialogTitle className="flex items-center gap-2">
                  <span>{t(configPlugin.titleKey)}</span>
                  <Badge variant="outline" className="text-[10px] font-normal">
                    v{configPlugin.version}
                  </Badge>
                </DialogTitle>
                <DialogDescription>{t(configPlugin.descKey)}</DialogDescription>
              </DialogHeader>

              <PluginSlotErrorBoundary pluginId={configPlugin.id}>
                <div className="flex flex-col gap-4 py-1">
                  {!configPlugin.hasRichSettingsPanel && (
                    <PluginSettingsSchemaForm plugin={configPlugin} t={t} />
                  )}
                  {configPlugin.hasRichSettingsPanel && (
                    <PluginIframeSandbox
                      key={`${configPlugin.id}:${configResetSeq}`}
                      pluginId={configPlugin.id}
                      entryPath="ui/index.html?surface=settings"
                      permissions={configPlugin.permissions}
                      title={t(configPlugin.titleKey)}
                      hostContext={sandboxHostContext}
                      allowStaticBundledInStore={configPlugin.storeBundled}
                      autoHeight={{ min: 64, max: 680 }}
                      className="block h-[136px] w-full border-0 bg-transparent transition-[height] duration-150"
                    />
                  )}
                </div>
              </PluginSlotErrorBoundary>

              <DialogFooter className="flex flex-wrap items-center justify-between gap-2 sm:justify-between">
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="text-xs text-muted-foreground"
                  onClick={() => {
                    pluginRegistry.resetPluginConfig(configPlugin.id);
                    setConfigResetSeq((n) => n + 1);
                    onShowToast?.(
                      t("plugins.configResetToast", { name: t(configPlugin.titleKey) })
                    );
                  }}
                >
                  <RotateCcw className="mr-1 size-3" />
                  {t("plugins.resetConfigBtn")}
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  onClick={() => setConfigPluginId(null)}
                >
                  {t("plugins.closeBtn")}
                </Button>
              </DialogFooter>
            </>
          )}
        </DialogContent>
      </Dialog>

      <Dialog
        open={Boolean(uninstallTarget)}
        onOpenChange={(open) => {
          if (!open) {
            setUninstallTarget(null);
            setPurgeOnUninstall(false);
          }
        }}
      >
        <DialogContent className="w-[min(calc(100dvw-24px),28rem)] max-h-[82dvh] max-w-md overflow-y-auto">
          {uninstallTarget && (
            <>
              <DialogHeader>
                <DialogTitle>
                  {t("plugins.uninstallTitle", { name: uninstallTarget.name })}
                </DialogTitle>
                <DialogDescription>{t("plugins.uninstallDesc")}</DialogDescription>
              </DialogHeader>

              <label className="flex cursor-pointer items-start gap-2.5 rounded-lg border border-border/70 bg-muted/30 p-3 text-xs">
                <input
                  type="checkbox"
                  checked={purgeOnUninstall}
                  onChange={(ev) => setPurgeOnUninstall(ev.target.checked)}
                  className="mt-0.5"
                />
                <span>{t("plugins.purgeConfigLabel")}</span>
              </label>

              <DialogFooter>
                <Button
                  type="button"
                  variant="ghost"
                  onClick={() => {
                    setUninstallTarget(null);
                    setPurgeOnUninstall(false);
                  }}
                >
                  {t("plugins.cancelBtn")}
                </Button>
                <Button
                  type="button"
                  variant="destructive"
                  onClick={handleConfirmUninstall}
                >
                  {t("plugins.confirmRemoveBtn")}
                </Button>
              </DialogFooter>
            </>
          )}
        </DialogContent>
      </Dialog>

      {!isStore && developerMode && (
        <Dialog
          open={installDialogOpen}
          onOpenChange={(open) => {
            if (!open) setInstallDialogOpen(false);
          }}
        >
          <DialogContent className="w-[min(calc(100dvw-24px),28rem)] max-h-[82dvh] max-w-md overflow-y-auto">
            <DialogHeader>
              <DialogTitle>{t("plugins.installKpkTitle")}</DialogTitle>
              <DialogDescription>{t("plugins.installKpkDesc")}</DialogDescription>
            </DialogHeader>

            <div className="flex flex-col gap-3 text-xs">
              <div className="flex flex-col gap-1">
                <label className="font-medium">{t("plugins.kpkFileLabel")}</label>
                <input
                  type="file"
                  accept=".kpk,.zip"
                  onChange={handleSelectKpkFile}
                  className="text-xs"
                />
                {installFileName && (
                  <span className="text-[11px] text-muted-foreground">{installFileName}</span>
                )}
              </div>

              <div className="flex flex-col gap-1">
                <label className="font-medium">{t("plugins.kpkPubkeyLabel")}</label>
                <Input
                  type="text"
                  value={installPubkeyHex}
                  onChange={(ev) => setInstallPubkeyHex(ev.target.value)}
                  placeholder={t("plugins.kpkPubkeyPlaceholder")}
                  className="h-8 font-mono text-[11px]"
                />
              </div>

              <label className="flex cursor-pointer items-center gap-2 text-xs">
                <input
                  type="checkbox"
                  checked={installAutoEnable}
                  onChange={(ev) => setInstallAutoEnable(ev.target.checked)}
                />
                <span>{t("plugins.kpkAutoEnableLabel")}</span>
              </label>

              {installFeedback && (
                <div
                  className={`rounded-md border px-3 py-2 text-[11px] ${
                    installFeedback.ok
                      ? "border-emerald-500/40 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300"
                      : "border-destructive/40 bg-destructive/10 text-destructive"
                  }`}
                >
                  {installFeedback.message}
                </div>
              )}
            </div>

            <DialogFooter>
              <Button
                type="button"
                variant="ghost"
                onClick={() => setInstallDialogOpen(false)}
              >
                {t("plugins.cancelBtn")}
              </Button>
              <Button
                type="button"
                disabled={installBusy}
                onClick={() => {
                  void handleInstallLocalKpk();
                }}
              >
                {t("plugins.kpkVerifyInstallBtn")}
              </Button>
            </DialogFooter>
          </DialogContent>
        </Dialog>
      )}

      {!isStore && (
        <Dialog
          open={Boolean(reportPluginId)}
          onOpenChange={(open) => {
            if (!open) setReportPluginId(null);
          }}
        >
          <DialogContent className="w-[min(calc(100dvw-24px),28rem)] max-h-[82dvh] max-w-md overflow-y-auto">
            <DialogHeader>
              <DialogTitle>{t("plugins.reportTitle")}</DialogTitle>
              <DialogDescription>
                {reportPluginId ?? ""}
              </DialogDescription>
            </DialogHeader>

            <div className="flex flex-col gap-3 text-xs">
              <div className="flex flex-col gap-1">
                <label className="font-medium">{t("plugins.reportReasonLabel")}</label>
                <Input
                  type="text"
                  value={reportReason}
                  onChange={(ev) => setReportReason(ev.target.value)}
                  className="h-8 text-xs"
                />
              </div>
              <div className="flex flex-col gap-1">
                <label className="font-medium">{t("plugins.reportDetailLabel")}</label>
                <textarea
                  value={reportDetail}
                  onChange={(ev) => setReportDetail(ev.target.value)}
                  rows={3}
                  className="rounded-md border border-input bg-background px-2.5 py-1.5 text-xs"
                />
              </div>
            </div>

            <DialogFooter>
              <Button
                type="button"
                variant="ghost"
                onClick={() => setReportPluginId(null)}
              >
                {t("plugins.cancelBtn")}
              </Button>
              <Button
                type="button"
                disabled={reportBusy}
                onClick={() => {
                  void handleSubmitReport();
                }}
              >
                {t("plugins.reportSubmitBtn")}
              </Button>
            </DialogFooter>
          </DialogContent>
        </Dialog>
      )}

      {!isStore && (
        <Dialog
          open={Boolean(feedbackTarget)}
          onOpenChange={(open) => {
            if (!open) setFeedbackTarget(null);
          }}
        >
          <DialogContent className="w-[min(calc(100dvw-24px),30rem)] max-h-[82dvh] max-w-lg sm:max-w-lg overflow-y-auto">
            <DialogHeader>
              <DialogTitle>{t("plugins.feedbackTitle")}</DialogTitle>
              <DialogDescription>
                {feedbackTarget ? `${feedbackTarget.name} (${feedbackTarget.pluginId})` : ""}
              </DialogDescription>
            </DialogHeader>
            {feedbackTarget && (
              <div className="flex flex-col gap-3 text-xs">
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border/70 bg-muted/40 px-3 py-2 text-[11px]">
                  <span>
                    {feedbackTarget.pluginId.startsWith("kuku.")
                      ? t("plugins.feedbackRouteOfficial")
                      : t("plugins.feedbackRouteCommunity", {
                          author: feedbackTarget.publisher,
                        })}
                  </span>
                  {feedbackTarget.repoUrl && (
                    <button
                      type="button"
                      onClick={() => handleOpenExternalLink(feedbackTarget.repoUrl)}
                      className="inline-flex cursor-pointer items-center gap-1 border-0 bg-transparent p-0 text-primary hover:underline"
                    >
                      <ExternalLink className="size-3" />
                      <span>{t("plugins.feedbackRepoLink")}</span>
                    </button>
                  )}
                </div>
                <div className="flex flex-col gap-1">
                  <label className="font-medium">{t("plugins.feedbackCategoryLabel")}</label>
                  <select
                    value={feedbackCategory}
                    onChange={(ev) => setFeedbackCategory(ev.target.value)}
                    className="h-8 rounded-md border border-input bg-background px-2 text-xs"
                  >
                    <option value="bug">{t("plugins.feedbackCatBug")}</option>
                    <option value="feature">{t("plugins.feedbackCatFeature")}</option>
                    <option value="question">{t("plugins.feedbackCatQuestion")}</option>
                    <option value="ux">{t("plugins.feedbackCatUx")}</option>
                  </select>
                </div>
                <div className="flex flex-col gap-1">
                  <label className="font-medium">{t("plugins.feedbackTitleLabel")}</label>
                  <Input
                    type="text"
                    value={feedbackTitle}
                    maxLength={120}
                    onChange={(ev) => setFeedbackTitle(ev.target.value)}
                    placeholder={t("plugins.feedbackTitlePlaceholder")}
                    className="h-8 text-xs"
                  />
                </div>
                <div className="flex flex-col gap-1">
                  <label className="font-medium">{t("plugins.feedbackContentLabel")}</label>
                  <textarea
                    value={feedbackContent}
                    maxLength={2000}
                    rows={4}
                    onChange={(ev) => setFeedbackContent(ev.target.value)}
                    placeholder={t("plugins.feedbackContentPlaceholder")}
                    className="rounded-md border border-input bg-background px-2.5 py-1.5 text-xs"
                  />
                </div>
              </div>
            )}
            <DialogFooter>
              <Button type="button" variant="ghost" onClick={() => setFeedbackTarget(null)}>
                {t("plugins.cancelBtn")}
              </Button>
              <Button
                type="button"
                disabled={feedbackBusy}
                onClick={() => {
                  void handleSubmitFeedback();
                }}
              >
                {t("plugins.feedbackSubmitBtn")}
              </Button>
            </DialogFooter>
          </DialogContent>
        </Dialog>
      )}

      {!isStore && (
        <Dialog
          open={Boolean(reviewsTarget)}
          onOpenChange={(open) => {
            if (!open) {
              reviewsReqSeqRef.current += 1;
              setReviewsLoading(false);
              setReviewsError(null);
              setReviewsTarget(null);
            }
          }}
        >
          <DialogContent className="w-[min(calc(100dvw-24px),36rem)] max-h-[84dvh] max-w-xl sm:max-w-xl overflow-y-auto">
            <DialogHeader>
              <DialogTitle>{t("plugins.reviewsTitle")}</DialogTitle>
              <DialogDescription>
                {reviewsTarget ? `${reviewsTarget.name} (${reviewsTarget.pluginId})` : ""}
              </DialogDescription>
            </DialogHeader>
            {reviewsLoading ? (
              <div className="flex items-center justify-center gap-2 py-8 text-xs text-muted-foreground">
                <Loader2 className="size-4 animate-spin" />
                <span>{t("plugins.reviewsLoading")}</span>
              </div>
            ) : reviewsError ? (
              <div className="flex flex-col items-center gap-3 rounded-lg border border-destructive/40 bg-destructive/10 px-4 py-6 text-center text-xs text-destructive">
                <div className="flex items-center gap-1.5 font-medium">
                  <AlertCircle className="size-4 shrink-0" />
                  <span>{t("plugins.reviewsLoadFailed", { error: reviewsError })}</span>
                </div>
                {reviewsTarget && (
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    onClick={() => {
                      void handleOpenReviews(reviewsTarget);
                    }}
                  >
                    <RefreshCw className="mr-1.5 size-3.5" />
                    {t("plugins.retryBtn")}
                  </Button>
                )}
              </div>
            ) : (
              <div className="flex flex-col gap-4 text-xs">
                {reviewsPage && (
                  <div className="flex flex-wrap items-center gap-4 rounded-lg border border-border/70 bg-muted/30 p-3">
                    <div className="flex flex-col items-center">
                      <span className="text-2xl font-bold leading-none">
                        {reviewsPage.ratingCount > 0
                          ? (reviewsPage.ratingAvgX100 / 100).toFixed(1)
                          : "-"}
                      </span>
                      <div className="mt-1 flex items-center gap-0.5">
                        {[1, 2, 3, 4, 5].map((n) => (
                          <Star
                            key={n}
                            className={`size-3 ${
                              n <= Math.round(reviewsPage.ratingAvgX100 / 100)
                                ? "fill-amber-400 text-amber-500"
                                : "text-muted-foreground/40"
                            }`}
                          />
                        ))}
                      </div>
                      <span className="mt-0.5 text-[11px] text-muted-foreground">
                        {t("plugins.reviewsSummaryCounts", {
                          ratings: reviewsPage.ratingCount,
                          downloads: reviewsPage.totalDownloads,
                          users: reviewsPage.uniqueDownloaders,
                        })}
                      </span>
                    </div>
                    <div className="flex min-w-[160px] flex-1 flex-col gap-1">
                      {[5, 4, 3, 2, 1].map((star) => {
                        const cnt = reviewsPage.ratingDistribution?.[star - 1] ?? 0;
                        const pct =
                          reviewsPage.ratingCount > 0
                            ? Math.round((cnt / reviewsPage.ratingCount) * 100)
                            : 0;
                        return (
                          <div key={star} className="flex items-center gap-2 text-[11px]">
                            <span className="w-5 text-right">{star}</span>
                            <div className="h-2 flex-1 overflow-hidden rounded-full bg-muted">
                              <div
                                className="h-full rounded-full bg-amber-400"
                                style={{ width: `${pct}%` }}
                              />
                            </div>
                            <span className="w-6 text-right text-muted-foreground">{cnt}</span>
                          </div>
                        );
                      })}
                    </div>
                  </div>
                )}

                <div className="flex flex-col gap-2 rounded-lg border border-border/70 p-3">
                  <div className="flex items-center justify-between gap-2">
                    <span className="font-medium">{t("plugins.reviewsYourRatingLabel")}</span>
                    <div className="flex items-center gap-1">
                      {[1, 2, 3, 4, 5].map((n) => (
                        <button
                          key={n}
                          type="button"
                          aria-label={`${n}`}
                          className="p-0.5"
                          onClick={() => setReviewRating(n)}
                        >
                          <Star
                            className={`size-5 ${
                              n <= reviewRating
                                ? "fill-amber-400 text-amber-500"
                                : "text-muted-foreground/40"
                            }`}
                          />
                        </button>
                      ))}
                    </div>
                  </div>
                  <textarea
                    value={reviewComment}
                    maxLength={1000}
                    rows={3}
                    onChange={(ev) => setReviewComment(ev.target.value)}
                    placeholder={t("plugins.reviewsCommentPlaceholder")}
                    className="rounded-md border border-input bg-background px-2.5 py-1.5 text-xs"
                  />
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-[11px] text-muted-foreground">
                      {!isSignedIn && !authToken
                        ? t("plugins.reviewsSignInRequired")
                        : reviewsPage?.myReview?.verifiedDownload
                          ? t("plugins.reviewsVerifiedBadge")
                          : ""}
                    </span>
                    <Button
                      type="button"
                      size="sm"
                      disabled={reviewBusy || (!isSignedIn && !authToken)}
                      onClick={() => {
                        void handleSubmitReview();
                      }}
                    >
                      {reviewsPage?.myReview
                        ? t("plugins.reviewsUpdateBtn")
                        : t("plugins.reviewsSubmitBtn")}
                    </Button>
                  </div>
                </div>

                <div className="flex flex-col gap-2">
                  {!reviewsPage || reviewsPage.reviews.length === 0 ? (
                    <div className="py-4 text-center text-xs text-muted-foreground">
                      {t("plugins.reviewsEmpty")}
                    </div>
                  ) : (
                    reviewsPage.reviews.map((rev) => (
                      <Card key={rev.id} className="flex flex-col gap-1.5 p-3 shadow-none">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <div className="flex items-center gap-1.5">
                            <span className="font-semibold">{rev.userLabel}</span>
                            {rev.verifiedDownload && (
                              <Badge variant="secondary" className="text-[10px]">
                                {t("plugins.reviewsVerifiedBadge")}
                              </Badge>
                            )}
                          </div>
                          <div className="flex items-center gap-0.5">
                            {[1, 2, 3, 4, 5].map((n) => (
                              <Star
                                key={n}
                                className={`size-3 ${
                                  n <= rev.rating
                                    ? "fill-amber-400 text-amber-500"
                                    : "text-muted-foreground/30"
                                }`}
                              />
                            ))}
                          </div>
                        </div>
                        {rev.comment && (
                          <p className="text-[11px] text-muted-foreground">{rev.comment}</p>
                        )}
                        {rev.authorReply && (
                          <div className="mt-1 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-2.5 py-1.5 text-[11px]">
                            <span className="font-medium">
                              {t("plugins.feedbackAuthorReplyPrefix")}{" "}
                            </span>
                            <span>{rev.authorReply}</span>
                          </div>
                        )}
                      </Card>
                    ))
                  )}
                </div>
              </div>
            )}
            <DialogFooter>
              <Button
                type="button"
                variant="outline"
                onClick={() => {
                  reviewsReqSeqRef.current += 1;
                  setReviewsLoading(false);
                  setReviewsError(null);
                  setReviewsTarget(null);
                }}
              >
                {t("plugins.closeBtn")}
              </Button>
            </DialogFooter>
          </DialogContent>
        </Dialog>
      )}

      {!isStore && (
        <Dialog
          open={myFeedbackOpen}
          onOpenChange={(open) => {
            setMyFeedbackOpen(open);
            if (!open) {
              myFeedbackReqSeqRef.current += 1;
              setMyFeedbackLoading(false);
              setMyFeedbackError(null);
            }
          }}
        >
          <DialogContent className="w-[min(calc(100dvw-24px),36rem)] max-h-[82dvh] max-w-xl sm:max-w-xl overflow-y-auto">
            <DialogHeader>
              <DialogTitle>{t("plugins.feedbackMyBtn")}</DialogTitle>
            </DialogHeader>
            {myFeedbackLoading ? (
              <div className="flex items-center justify-center gap-2 py-8 text-xs text-muted-foreground">
                <Loader2 className="size-4 animate-spin" />
                <span>{t("plugins.feedbackLoading")}</span>
              </div>
            ) : myFeedbackError ? (
              <div className="flex flex-col items-center gap-3 rounded-lg border border-destructive/40 bg-destructive/10 px-4 py-6 text-center text-xs text-destructive">
                <div className="flex items-center gap-1.5 font-medium">
                  <AlertCircle className="size-4 shrink-0" />
                  <span>{t("plugins.feedbackLoadFailed", { error: myFeedbackError })}</span>
                </div>
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  onClick={() => {
                    void handleOpenMyFeedback();
                  }}
                >
                  <RefreshCw className="mr-1.5 size-3.5" />
                  {t("plugins.retryBtn")}
                </Button>
              </div>
            ) : myFeedbackItems.length === 0 ? (
              <div className="py-6 text-center text-xs text-muted-foreground">
                {t("plugins.feedbackEmptyMine")}
              </div>
            ) : (
              <div className="flex flex-col gap-2.5 text-xs">
                {myFeedbackItems.map((fb) => (
                  <Card key={fb.id} className="flex flex-col gap-1.5 p-3 shadow-none">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-1.5">
                        <Badge variant="outline" className="font-mono text-[10px]">
                          {fb.pluginId}
                        </Badge>
                        <Badge variant="secondary" className="text-[10px]">
                          {fb.category}
                        </Badge>
                      </div>
                      <Badge
                        variant={fb.status === "resolved" ? "default" : "outline"}
                        className="text-[10px]"
                      >
                        {fb.status}
                      </Badge>
                    </div>
                    <div className="font-semibold">{fb.title}</div>
                    <p className="text-[11px] text-muted-foreground">{fb.content}</p>
                    {fb.authorReply && (
                      <div className="mt-1 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-2.5 py-1.5 text-[11px]">
                        <span className="font-medium">
                          {t("plugins.feedbackAuthorReplyPrefix")}{" "}
                        </span>
                        <span>{fb.authorReply}</span>
                      </div>
                    )}
                  </Card>
                ))}
              </div>
            )}
            <DialogFooter>
              <Button
                type="button"
                variant="outline"
                onClick={() => {
                  myFeedbackReqSeqRef.current += 1;
                  setMyFeedbackLoading(false);
                  setMyFeedbackError(null);
                  setMyFeedbackOpen(false);
                }}
              >
                {t("plugins.closeBtn")}
              </Button>
            </DialogFooter>
          </DialogContent>
        </Dialog>
      )}

      {!isStore && (
        <Dialog
          open={Boolean(pendingInstallConfirm)}
          onOpenChange={(open) => {
            if (!open) setPendingInstallConfirm(null);
          }}
        >
          <DialogContent className="w-[min(calc(100dvw-24px),30rem)] max-h-[82dvh] max-w-lg sm:max-w-lg overflow-y-auto">
            {pendingInstallConfirm && (
              <>
                <DialogHeader>
                  <DialogTitle className="flex items-center gap-2">
                    <ShieldAlert className="size-4 text-amber-600 dark:text-amber-400" />
                    <span>{t("plugins.permDiffTitle")}</span>
                  </DialogTitle>
                  <DialogDescription>
                    {t("plugins.permDiffDesc", {
                      name: pendingInstallConfirm.name,
                      from: pendingInstallConfirm.fromVersion,
                      to: pendingInstallConfirm.toVersion,
                    })}
                  </DialogDescription>
                </DialogHeader>
                <div className="flex flex-col gap-3 text-xs">
                  {pendingInstallConfirm.addedPermissions.length > 0 && (
                    <div className="flex flex-col gap-1.5">
                      <span className="font-medium">{t("plugins.permDiffAddedPerms")}</span>
                      <div className="flex flex-wrap gap-1.5">
                        {pendingInstallConfirm.addedPermissions.map((perm) => (
                          <Badge key={perm} variant="destructive" className="font-mono text-[10.5px]">
                            + {perm}
                          </Badge>
                        ))}
                      </div>
                    </div>
                  )}
                  {pendingInstallConfirm.addedDomains.length > 0 && (
                    <div className="flex flex-col gap-1.5">
                      <span className="font-medium">{t("plugins.permDiffAddedDomains")}</span>
                      <div className="flex flex-wrap gap-1.5">
                        {pendingInstallConfirm.addedDomains.map((dom) => (
                          <Badge key={dom} variant="outline" className="border-amber-500/60 font-mono text-[10.5px] text-amber-700 dark:text-amber-300">
                            + {dom}
                          </Badge>
                        ))}
                      </div>
                    </div>
                  )}
                  {(() => {
                    const cloudI18n = cloudMetaById.get(pendingInstallConfirm.pluginId)?.manifestI18nJson ?? {};
                    const offDoc = officialDocsMap[pendingInstallConfirm.pluginId];
                    const list = (Array.isArray(cloudI18n.changelog)
                      ? cloudI18n.changelog
                      : offDoc?.changelog ?? []) as PluginChangelogEntryData[];
                    const latest = list.find((e) => e.version === pendingInstallConfirm.toVersion) ?? list[0];
                    if (!latest || !latest.changes?.length) return null;
                    const activeLoc = currentLocale ?? sandboxHostContext?.locale;
                    return (
                      <div className="flex flex-col gap-1.5 rounded-md border bg-muted/40 p-2.5">
                        <span className="font-medium">
                          {t("plugins.changelogTab")} (v{latest.version})
                        </span>
                        <ul className="flex flex-col gap-1 text-[11px] text-muted-foreground">
                          {latest.changes.slice(0, 5).map((item, idx) => (
                            <li key={idx} className="flex items-start gap-1.5">
                              <Badge variant="outline" className="shrink-0 px-1 py-0 text-[10px]">
                                {item.type}
                              </Badge>
                              <span>{resolvePluginLocalizedText(item.text, activeLoc, "", 300)}</span>
                            </li>
                          ))}
                        </ul>
                      </div>
                    );
                  })()}
                </div>
                <DialogFooter>
                  <Button
                    type="button"
                    variant="ghost"
                    onClick={() => setPendingInstallConfirm(null)}
                  >
                    {t("plugins.cancelBtn")}
                  </Button>
                  <Button
                    type="button"
                    onClick={() => {
                      void handleConfirmPendingInstall();
                    }}
                  >
                    {t("plugins.permDiffConfirmBtn")}
                  </Button>
                </DialogFooter>
              </>
            )}
          </DialogContent>
        </Dialog>
      )}

      <Dialog
        open={Boolean(docsTarget)}
        onOpenChange={(open) => {
          if (!open) setDocsTarget(null);
        }}
      >
        <DialogContent className="w-[min(calc(100dvw-24px),38rem)] max-h-[84dvh] max-w-2xl sm:max-w-2xl overflow-y-auto">
          {docsTarget && (() => {
            const activeLoc = currentLocale ?? sandboxHostContext?.locale;
            const summary = resolvePluginLocalizedText(docsTarget.guide?.summary, activeLoc, "", 400);
            const sections = docsTarget.guide?.sections ?? [];
            return (
              <>
                <DialogHeader>
                  <DialogTitle className="flex flex-wrap items-center gap-2">
                    <BookOpen className="size-4 text-primary" />
                    <span>{docsTarget.name}</span>
                    <Badge variant="outline" className="font-normal">
                      v{docsTarget.version}
                    </Badge>
                  </DialogTitle>
                  <DialogDescription className="flex flex-wrap items-center gap-1.5 pt-1">
                    <span className="text-[11px]">{t("plugins.docsLocalesLabel")}</span>
                    {docsTarget.supportedLocales.map((loc) => (
                      <Badge key={loc} variant="secondary" className="px-1.5 py-0 text-[10px] font-mono">
                        {loc}
                      </Badge>
                    ))}
                  </DialogDescription>
                </DialogHeader>
                <div className="flex items-center gap-2 border-b pb-2">
                  <Button
                    type="button"
                    size="sm"
                    variant={docsTab === "guide" ? "default" : "ghost"}
                    className="h-7 gap-1.5 px-3 text-xs"
                    onClick={() => setDocsTab("guide")}
                  >
                    <BookOpen className="size-3.5" />
                    {t("plugins.guideTab")}
                  </Button>
                  <Button
                    type="button"
                    size="sm"
                    variant={docsTab === "changelog" ? "default" : "ghost"}
                    className="h-7 gap-1.5 px-3 text-xs"
                    onClick={() => setDocsTab("changelog")}
                  >
                    <History className="size-3.5" />
                    {t("plugins.changelogTab")}
                  </Button>
                </div>
                {docsTab === "guide" ? (
                  <div className="flex flex-col gap-3 py-1 text-xs">
                    {summary && (
                      <p className="rounded-md bg-muted/50 p-3 leading-relaxed text-foreground">
                        {summary}
                      </p>
                    )}
                    {sections.length > 0 ? (
                      sections.map((sec) => (
                        <div key={sec.id} className="flex flex-col gap-1 rounded-md border p-3">
                          <h4 className="font-semibold">
                            {resolvePluginLocalizedText(sec.title, activeLoc, sec.id, 80)}
                          </h4>
                          <p className="whitespace-pre-line leading-relaxed text-muted-foreground">
                            {resolvePluginLocalizedMultilineText(sec.body, activeLoc, "", 2000)}
                          </p>
                        </div>
                      ))
                    ) : (
                      <p className="py-4 text-center text-muted-foreground">
                        {t("plugins.docsEmptyGuide")}
                      </p>
                    )}
                  </div>
                ) : (
                  <div className="flex flex-col gap-3 py-1 text-xs">
                    {docsTarget.changelog.length > 0 ? (
                      docsTarget.changelog.map((entry) => (
                        <div key={entry.version} className="flex flex-col gap-2 rounded-md border p-3">
                          <div className="flex items-center justify-between gap-2">
                            <span className="font-mono font-semibold">v{entry.version}</span>
                            <span className="text-[11px] text-muted-foreground">{entry.date}</span>
                          </div>
                          <ul className="flex flex-col gap-1.5">
                            {(entry.changes ?? []).map((item, idx) => (
                              <li key={idx} className="flex items-start gap-2">
                                <Badge variant="secondary" className="shrink-0 px-1.5 py-0 text-[10px] uppercase">
                                  {item.type}
                                </Badge>
                                <span className="leading-relaxed text-muted-foreground">
                                  {resolvePluginLocalizedText(item.text, activeLoc, "", 300)}
                                </span>
                              </li>
                            ))}
                          </ul>
                        </div>
                      ))
                    ) : (
                      <p className="py-4 text-center text-muted-foreground">
                        {t("plugins.docsEmptyChangelog")}
                      </p>
                    )}
                  </div>
                )}
                <DialogFooter>
                  <Button type="button" variant="outline" onClick={() => setDocsTarget(null)}>
                    {t("plugins.closeBtn")}
                  </Button>
                </DialogFooter>
              </>
            );
          })()}
        </DialogContent>
      </Dialog>

      {!isStore && (
        <Dialog
          open={Boolean(sandboxPluginId)}
          onOpenChange={(open) => {
            if (!open) setSandboxPluginId(null);
          }}
        >
          <DialogContent className="w-[min(calc(100dvw-24px),46rem)] max-h-[85dvh] max-w-2xl sm:max-w-2xl overflow-y-auto">
            <DialogHeader>
              <DialogTitle className="font-mono text-sm">
                {sandboxPluginId
                  ? resolvePluginLocalizedText(
                      snapshot.customManifests?.[sandboxPluginId]?.displayName,
                      currentLocale ?? sandboxHostContext?.locale,
                      sandboxPluginId,
                      48
                    )
                  : ""}
              </DialogTitle>
            </DialogHeader>
            {sandboxPluginId && (() => {
              const officialDesc = getOfficialPluginDescriptor(sandboxPluginId);
              const cm = snapshot.customManifests?.[sandboxPluginId];
              const perms = cm?.permissions?.length
                ? cm.permissions
                : officialDesc?.permissions?.length
                  ? officialDesc.permissions
                  : ["storage.local", "ui.settings"];
              const entryPath =
                cm?.slots?.find((s) => typeof s.entry === "string" && s.entry.trim())?.entry ||
                "ui/index.html";
              const resolvedTitle = officialDesc
                ? t(officialDesc.titleKey)
                : resolvePluginLocalizedText(
                    cm?.displayName,
                    currentLocale ?? sandboxHostContext?.locale,
                    sandboxPluginId,
                    48
                  );
              return (
                <PluginIframeSandbox
                  pluginId={sandboxPluginId}
                  entryPath={entryPath}
                  permissions={perms}
                  title={resolvedTitle}
                  allowStaticBundledInStore={Boolean(officialDesc?.storeBundled)}
                  className="block h-[min(74dvh,560px)] w-full rounded-lg border border-border/70 bg-background"
                  hostContext={
                    sandboxHostContext ?? {
                      hosts: (richPanelContext?.hosts as ConnectedHostView[] | undefined) ?? [],
                      onToast: onShowToast,
                    }
                  }
                />
              );
            })()}
          </DialogContent>
        </Dialog>
      )}

      </section>
    </div>
  );

  if (!showMobileSubbar) {
    return mainContent;
  }

  return (
    <div className="ku-plugins-mobile-shell">
      <header className="kr-me-subbar ku-me-subbar">
        <Button
          type="button"
          variant="ghost"
          size="icon"
          className="size-10 shrink-0"
          aria-label={t("mobile.tabMe")}
          onClick={effectiveBack}
        >
          <ArrowLeft />
        </Button>
        <h2
          className="min-w-0 flex-1 truncate text-center text-base font-semibold select-none"
          onClick={handleTitleTap}
        >
          {pageTitle}
        </h2>
        <Badge variant="secondary" className="shrink-0 font-normal">
          {enabledCount}/{visibleCatalog.length}
        </Badge>
      </header>
      {mainContent}
    </div>
  );
}
