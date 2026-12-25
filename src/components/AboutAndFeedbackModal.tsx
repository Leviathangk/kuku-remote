import {
  Archive,
  ArchiveRestore,
  ChevronDown,
  ChevronsDownUp,
  ChevronsUpDown,
  LoaderCircle,
  MessagesSquare,
  RefreshCw,
  Search,
  X,
} from "lucide-react";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Switch } from "@/components/ui/switch";
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { isIosClient, isIpadClient, listenHostEvent, remoteApi } from "../api/remote";
import { CLOUD_COMPILED_IN, isCloudEnabled } from "../config/cloudFeature";
import { AppUpdateCard } from "./UpdateAndAnnouncementCenter";
import { isStorePluginChannel } from "../plugins/pluginRegistry";
import { useBackdropClose } from "./RemoteModals";
import { KrSelect } from "./KrSelect";
import { attachGithubIssueToFeedbackDescription } from "../utils/githubIssueRef";
import {
  composeCombinedFeedbackDiagnosticLog,
  formatRemoteHostDiagErrorKey,
} from "../utils/feedbackRemoteDiag";
import {
  archiveFeedback,
  archiveResolvedFeedbacks,
  filterAndPartitionFeedbackHistory,
  isFeedbackArchived,
  isFeedbackCollapsed,
  isUserArchived,
  loadFeedbackHistoryPrefs,
  saveFeedbackHistoryPrefs,
  setFeedbackCollapsedBatch,
  unarchiveFeedback,
  type FeedbackHistoryFilter,
  type FeedbackHistoryPrefs,
} from "../utils/feedbackHistoryState";
import type {
  BuildFlavorInfo,
  CloudFeedbackLookupTicket,
  CloudFeedbackStatusItem,
  ConnectedHostView,
  DiagnosticLogSnapshot,
  FeedbackScreenshotUpload,
  FeedbackSystemDiagnostics,
  PublicChangelogEntry,
  RemoteHostDiagnosticLogSummary,
} from "../types/remote";

const LOCAL_TICKETS_KEY = "kuku_remote_feedback_tickets_v1";
const MAX_FEEDBACK_IMAGE_BYTES = 5 * 1024 * 1024;
const MAX_FEEDBACK_SCREENSHOTS = 3;
const DIRECT_FEEDBACK_IMAGE_TYPES = new Set([
  "image/png",
  "image/jpeg",
  "image/webp",
]);
const FEEDBACK_IMAGE_EXT_RE = /\.(png|jpe?g|webp|bmp|gif|avif|tiff?|heic|heif)$/i;

type FeedbackImageReadError = "too_large" | "unsupported" | "read_failed";

function inferImageMimeFromName(name: string): string {
  const lower = name.toLowerCase();
  if (lower.endsWith(".png")) return "image/png";
  if (lower.endsWith(".jpg") || lower.endsWith(".jpeg")) return "image/jpeg";
  if (lower.endsWith(".webp")) return "image/webp";
  if (lower.endsWith(".bmp")) return "image/bmp";
  if (lower.endsWith(".gif")) return "image/gif";
  if (lower.endsWith(".avif")) return "image/avif";
  if (lower.endsWith(".tif") || lower.endsWith(".tiff")) return "image/tiff";
  if (lower.endsWith(".heic")) return "image/heic";
  if (lower.endsWith(".heif")) return "image/heif";
  return "";
}

function isCandidateFeedbackImageFile(file: File): boolean {
  const rawType = (file.type || "").toLowerCase();
  if (rawType.startsWith("image/")) return true;
  if (!rawType && FEEDBACK_IMAGE_EXT_RE.test(file.name || "")) return true;
  return false;
}

function extractClipboardImageFiles(
  dataTransfer: DataTransfer | null | undefined
): File[] {
  if (!dataTransfer) return [];
  const results: File[] = [];
  const seenKeys = new Map<string, number>();
  const keyOf = (f: File) => `${f.name}|${f.size}|${f.lastModified}`;
  const items = dataTransfer.items;
  if (items) {
    for (let i = 0; i < items.length; i += 1) {
      const it = items[i];
      if (!it || it.kind !== "file") continue;
      const itemType = (it.type || "").toLowerCase();
      if (itemType && !itemType.startsWith("image/")) continue;
      const file = it.getAsFile();
      if (file && isCandidateFeedbackImageFile(file)) {
        const k = keyOf(file);
        seenKeys.set(k, (seenKeys.get(k) ?? 0) + 1);
        results.push(file);
      }
    }
  }
  const files = dataTransfer.files;
  if (files) {
    const remaining = new Map(seenKeys);
    for (let i = 0; i < files.length; i += 1) {
      const file = files[i];
      if (!file || !isCandidateFeedbackImageFile(file)) continue;
      const k = keyOf(file);
      const count = remaining.get(k) ?? 0;
      if (count > 0) {
        remaining.set(k, count - 1);
        continue;
      }
      results.push(file);
    }
  }
  return results;
}

function readBlobAsDataUrl(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const dataUrl = typeof reader.result === "string" ? reader.result : "";
      if (!dataUrl) {
        reject("read_failed" satisfies FeedbackImageReadError);
        return;
      }
      resolve(dataUrl);
    };
    reader.onerror = () => reject("read_failed" satisfies FeedbackImageReadError);
    reader.readAsDataURL(blob);
  });
}

async function convertImageFileToPngDataUrl(file: File): Promise<string> {
  let width = 0;
  let height = 0;
  let drawable: CanvasImageSource | null = null;
  let cleanup: (() => void) | null = null;
  try {
    if (typeof createImageBitmap === "function") {
      try {
        const bitmap = await createImageBitmap(file);
        width = bitmap.width;
        height = bitmap.height;
        drawable = bitmap;
        cleanup = () => {
          try {
            bitmap.close();
          } catch {
            // ignore
          }
        };
      } catch {
        drawable = null;
      }
    }
    if (!drawable) {
      const objUrl = URL.createObjectURL(file);
      const img = await new Promise<HTMLImageElement>((resolve, reject) => {
        const el = new Image();
        el.onload = () => resolve(el);
        el.onerror = () => reject("unsupported" satisfies FeedbackImageReadError);
        el.src = objUrl;
      }).catch((err) => {
        URL.revokeObjectURL(objUrl);
        throw err;
      });
      width = img.naturalWidth || img.width;
      height = img.naturalHeight || img.height;
      drawable = img;
      cleanup = () => URL.revokeObjectURL(objUrl);
    }
    if (!drawable || width <= 0 || height <= 0) {
      throw "unsupported" satisfies FeedbackImageReadError;
    }
    const canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext("2d");
    if (!ctx) {
      throw "read_failed" satisfies FeedbackImageReadError;
    }
    ctx.drawImage(drawable, 0, 0, width, height);
    const pngDataUrl = canvas.toDataURL("image/png");
    if (
      !pngDataUrl ||
      pngDataUrl === "data:," ||
      !pngDataUrl.startsWith("data:image/png;base64,")
    ) {
      throw "unsupported" satisfies FeedbackImageReadError;
    }
    const base64Part = pngDataUrl.slice(pngDataUrl.indexOf(",") + 1);
    const approxBytes = Math.floor((base64Part.length * 3) / 4);
    if (approxBytes > MAX_FEEDBACK_IMAGE_BYTES) {
      throw "too_large" satisfies FeedbackImageReadError;
    }
    return pngDataUrl;
  } finally {
    cleanup?.();
  }
}

async function normalizeFeedbackImageFile(
  file: File,
  fallbackIndex: number
): Promise<FeedbackScreenshotUpload> {
  if (file.size > MAX_FEEDBACK_IMAGE_BYTES) {
    throw "too_large" satisfies FeedbackImageReadError;
  }
  const rawType = (file.type || "").toLowerCase();
  let mime = rawType === "image/jpg" ? "image/jpeg" : rawType;
  if (!mime) {
    mime = inferImageMimeFromName(file.name || "");
  }
  if (DIRECT_FEEDBACK_IMAGE_TYPES.has(mime)) {
    const dataUrl = await readBlobAsDataUrl(file);
    return {
      file_name: file.name || `screenshot_${fallbackIndex}.png`,
      content_type: mime,
      data_base64: dataUrl,
    };
  }
  if (mime.startsWith("image/") || FEEDBACK_IMAGE_EXT_RE.test(file.name || "")) {
    const pngDataUrl = await convertImageFileToPngDataUrl(file);
    const baseName = (file.name || `screenshot_${fallbackIndex}`).replace(/\.[^.]+$/, "");
    return {
      file_name: `${baseName || `screenshot_${fallbackIndex}`}.png`,
      content_type: "image/png",
      data_base64: pngDataUrl,
    };
  }
  throw "unsupported" satisfies FeedbackImageReadError;
}

function loadSavedTickets(): CloudFeedbackLookupTicket[] {
  try {
    const raw = window.localStorage.getItem(LOCAL_TICKETS_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter(
        (it) =>
          it &&
          typeof it.feedback_id === "string" &&
          typeof it.lookup_token === "string" &&
          it.feedback_id.length > 0 &&
          it.lookup_token.length > 0
      )
      .slice(0, 30);
  } catch {
    return [];
  }
}

function saveTicket(ticket: CloudFeedbackLookupTicket): CloudFeedbackLookupTicket[] {
  const cur = loadSavedTickets().filter((x) => x.feedback_id !== ticket.feedback_id);
  const next = [ticket, ...cur].slice(0, 30);
  try {
    window.localStorage.setItem(LOCAL_TICKETS_KEY, JSON.stringify(next));
  } catch {
    // ignore storage quota errors
  }
  return next;
}

function detectLocalSystemPreview(flavorInfo: BuildFlavorInfo | null): FeedbackSystemDiagnostics {
  const ua = typeof navigator !== "undefined" ? navigator.userAgent : "";
  const isIosOrIpad =
    flavorInfo?.os_platform === "ios" ||
    flavorInfo?.os_platform === "ipados" ||
    isIosClient();

  let osVer = flavorInfo?.os_platform ?? "unknown";
  const iosLikeMatch = ua.match(/OS ([0-9_]+) like Mac OS X/i);
  const macMatch = ua.match(/Mac OS X ([0-9_]+)/i);
  const winMatch = ua.match(/Windows NT ([0-9.]+)/i);
  const androidMatch = ua.match(/Android ([0-9.]+)/i);
  if (isIosOrIpad) {
    if (isIpadClient()) {
      osVer = iosLikeMatch ? `iPadOS ${iosLikeMatch[1].replace(/_/g, ".")}` : "iPadOS";
    } else {
      osVer = iosLikeMatch ? `iOS ${iosLikeMatch[1].replace(/_/g, ".")}` : "iOS";
    }
  } else if (macMatch) {
    osVer = `macOS ${macMatch[1].replace(/_/g, ".")}`;
  } else if (winMatch) {
    osVer = `Windows NT ${winMatch[1]}`;
  } else if (androidMatch) {
    osVer = `Android ${androidMatch[1]}`;
  } else if (/Linux/i.test(ua)) {
    osVer = "Linux";
  }

  const rawArch = (flavorInfo?.cpu_arch ?? "").trim().toLowerCase();
  let cpuArch: string;
  if (rawArch) {
    cpuArch =
      rawArch === "aarch64" || rawArch === "arm64"
        ? "arm64"
        : rawArch === "x86_64" || rawArch === "amd64" || rawArch === "x64"
        ? "x64"
        : rawArch;
  } else if (
    isIosOrIpad ||
    /arm64|aarch64/i.test(ua) ||
    (flavorInfo?.os_platform ?? "").toLowerCase().includes("arm64")
  ) {
    cpuArch = "arm64";
  } else {
    cpuArch = "x64";
  }

  let scr: string | null = null;
  if (typeof window !== "undefined" && window.screen) {
    const baseScr = `${window.screen.width}×${window.screen.height} @${window.devicePixelRatio || 1}x`;
    const vw = Math.round(window.innerWidth || 0);
    const vh = Math.round(window.innerHeight || 0);
    const hasSplitViewport =
      vw > 0 &&
      vh > 0 &&
      (vw !== window.screen.width || vh !== window.screen.height);
    scr = hasSplitViewport ? `${baseScr} (viewport ${vw}×${vh})` : baseScr;
  }

  const mem =
    typeof navigator !== "undefined" && "deviceMemory" in navigator
      ? Number((navigator as unknown as { deviceMemory?: number }).deviceMemory) || null
      : null;

  return {
    os_platform: flavorInfo?.os_platform ?? "desktop",
    os_version: osVer,
    cpu_arch: cpuArch,
    memory_gb: mem,
    screen_info: scr,
    extra_summary: flavorInfo?.flavor ? `edition=${flavorInfo.flavor}` : null,
  };
}

interface AboutAndFeedbackModalProps {
  open: boolean;
  initialTab?: "about" | "feedback" | "history";
  initialCategory?: string;
  focusChangelog?: boolean;
  onClose: () => void;
  t: (key: string, params?: Record<string, string | number>) => string;
  language: string;
  flavorInfo: BuildFlavorInfo | null;
  accountEmail?: string | null;
  isSignedIn?: boolean;
  onFeedbackSeen?: (latestMs: number) => void;
  onShowToast: (msg: string) => void;
  hasActiveRemoteSession?: boolean;
  connectedHosts?: ConnectedHostView[];
  activeHostId?: string | null;
}

export function AboutAndFeedbackModal(props: AboutAndFeedbackModalProps) {
  const feedbackFormId = React.useId();
  const {
    open,
    initialTab = "about",
    initialCategory,
    focusChangelog = false,
    onClose,
    t,
    language,
    flavorInfo,
    accountEmail,
    isSignedIn = false,
    onFeedbackSeen,
    onShowToast,
    hasActiveRemoteSession = false,
    connectedHosts = [],
    activeHostId = null,
  } = props;

  const cloudEnabled = CLOUD_COMPILED_IN && isCloudEnabled(flavorInfo);
  const isStoreChannel = isStorePluginChannel();
  const [tab, setTab] = useState<"about" | "feedback" | "history">(
    cloudEnabled ? initialTab : "about"
  );
  const [remoteChangelogs, setRemoteChangelogs] = useState<PublicChangelogEntry[] | null>(null);
  const [changelogsLoading, setChangelogsLoading] = useState(false);
  const changelogSectionRef = useRef<HTMLDivElement | null>(null);
  const changelogs = useMemo<PublicChangelogEntry[]>(() => {
    if (remoteChangelogs && remoteChangelogs.length > 0) return remoteChangelogs;
    const t018 = t("app.cl018Title");
    const i018 = [t("app.cl018Item1"), t("app.cl018Item2"), t("app.cl018Item3"), t("app.cl018Item4")];
    const t017 = t("app.cl017Title");
    const i017 = [t("app.cl017Item1"), t("app.cl017Item2")];
    return [
      {
        version: flavorInfo?.app_version ?? "0.1.8.0021",
        date: "2026-12-01",
        product: "all",
        title_zh: t018,
        title_en: t018,
        items_zh: i018,
        items_en: i018,
      },
      {
        version: "0.1.7",
        date: "2026-11-22",
        product: "all",
        title_zh: t017,
        title_en: t017,
        items_zh: i017,
        items_en: i017,
      },
    ];
  }, [remoteChangelogs, flavorInfo?.app_version, t]);
  const [tickets, setTickets] = useState<CloudFeedbackLookupTicket[]>(() => loadSavedTickets());
  const [historyItems, setHistoryItems] = useState<CloudFeedbackStatusItem[]>([]);
  const [historyLoading, setHistoryLoading] = useState(false);
  const [historyPrefs, setHistoryPrefs] = useState<FeedbackHistoryPrefs>(() =>
    loadFeedbackHistoryPrefs()
  );
  const [historyFilter, setHistoryFilter] = useState<FeedbackHistoryFilter>("active");
  const [historyQuery, setHistoryQuery] = useState("");

  const [category, setCategory] = useState("bug");
  const [githubIssueRef, setGithubIssueRef] = useState("");
  const [description, setDescription] = useState("");
  const [exportingZip, setExportingZip] = useState(false);
  const [screenshots, setScreenshots] = useState<FeedbackScreenshotUpload[]>([]);
  const [consentVersion, setConsentVersion] = useState(true);
  const [consentSystem, setConsentSystem] = useState(false);
  const [consentLogs, setConsentLogs] = useState(true);
  const [consentEmail, setConsentEmail] = useState(false);
  const [emailNotify, setEmailNotify] = useState(false);
  const [consentAccount, setConsentAccount] = useState(true);
  const [contactEmail, setContactEmail] = useState(accountEmail ?? "");
  const [submitting, setSubmitting] = useState(false);
  const [submitError, setSubmitError] = useState<string | null>(null);
  const submittingRef = useRef(false);
  const wasOpenRef = useRef(false);
  const lastSubmitDescRef = useRef<string>("");
  const lastSubmittedAtRef = useRef<number>(0);
  const [logSnapshot, setLogSnapshot] = useState<DiagnosticLogSnapshot | null>(null);
  const [showLogPreview, setShowLogPreview] = useState(false);
  const [logWarnOnly, setLogWarnOnly] = useState(false);
  const [selectedRemoteHostId, setSelectedRemoteHostId] = useState<string>("");
  const [consentRemoteHostLogs, setConsentRemoteHostLogs] = useState(false);
  const [showRemoteLogPreview, setShowRemoteLogPreview] = useState(false);
  const [remoteLogLoading, setRemoteLogLoading] = useState(false);
  const [remoteLogError, setRemoteLogError] = useState<string | null>(null);
  const [remoteLogSummaryByHost, setRemoteLogSummaryByHost] = useState<
    Record<string, RemoteHostDiagnosticLogSummary>
  >({});
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [mainDropActive, setMainDropActive] = useState(false);
  const [fuDropActive, setFuDropActive] = useState(false);
  const fuTextareaRef = useRef<HTMLTextAreaElement | null>(null);
  const screenshotsLenRef = useRef(0);
  screenshotsLenRef.current = screenshots.length;

  // Follow-up / post-resolution review / versioned reopen composer state
  const [activeFollowup, setActiveFollowup] = useState<{
    feedbackId: string;
    mode: "comment" | "reopen";
  } | null>(null);
  const [fuText, setFuText] = useState("");
  const [fuRating, setFuRating] = useState<number | null>(null);
  const [fuConsentVersion, setFuConsentVersion] = useState(true);
  const [fuConsentSystem, setFuConsentSystem] = useState(false);
  const [fuConsentLogs, setFuConsentLogs] = useState(true);
  const [fuConsentRemoteHostLogs, setFuConsentRemoteHostLogs] = useState(false);
  const [fuShowRemoteLogPreview, setFuShowRemoteLogPreview] = useState(false);
  const [fuScreenshots, setFuScreenshots] = useState<FeedbackScreenshotUpload[]>([]);
  const fuScreenshotsLenRef = useRef(0);
  fuScreenshotsLenRef.current = fuScreenshots.length;
  const [fuShowLogPreview, setFuShowLogPreview] = useState(false);
  const [fuSubmitting, setFuSubmitting] = useState(false);
  const fuSubmittingRef = useRef(false);
  const fuFileInputRef = useRef<HTMLInputElement | null>(null);
  const backdropProps = useBackdropClose(onClose);

  const appVersion = flavorInfo?.app_version ?? "0.1.8.0010";
  const isZh = language.toLowerCase().startsWith("zh");
  const sysPreview = useMemo(() => {
    void open;
    return detectLocalSystemPreview(flavorInfo);
  }, [flavorInfo, open]);
  const sysPreviewText = useMemo(() => {
    const parts = [sysPreview.os_platform, sysPreview.os_version, sysPreview.cpu_arch];
    if (sysPreview.screen_info) parts.push(sysPreview.screen_info);
    if (sysPreview.extra_summary) parts.push(sysPreview.extra_summary);
    return parts.filter(Boolean).join(" · ");
  }, [sysPreview]);

  const refreshDiagSnapshot = async (warnOnly = logWarnOnly) => {
    try {
      const snap = await remoteApi.getDiagnosticLogSnapshot(250, warnOnly);
      setLogSnapshot(snap);
    } catch {
      // ignore in browser preview without Tauri runtime
    }
  };

  useEffect(() => {
    if (connectedHosts.length === 0) {
      setSelectedRemoteHostId("");
      setConsentRemoteHostLogs(false);
      setFuConsentRemoteHostLogs(false);
      setRemoteLogError(null);
      return;
    }
    setSelectedRemoteHostId((cur) => {
      if (activeHostId && connectedHosts.some((h) => h.host_id === activeHostId)) {
        return activeHostId;
      }
      if (cur && connectedHosts.some((h) => h.host_id === cur)) {
        return cur;
      }
      return connectedHosts[0]!.host_id;
    });
  }, [connectedHosts, activeHostId]);

  const selectedRemoteHost = useMemo(
    () => connectedHosts.find((h) => h.host_id === selectedRemoteHostId) ?? null,
    [connectedHosts, selectedRemoteHostId]
  );
  const activeRemoteSummary = selectedRemoteHostId
    ? remoteLogSummaryByHost[selectedRemoteHostId] ?? null
    : null;

  const formatRemoteHostDiagError = (err: unknown): string => {
    const raw = String(err ?? "");
    const kind = formatRemoteHostDiagErrorKey(raw);
    if (kind === "disabled") return t("app.fbRemoteHostDisabledErr");
    if (kind === "unsupported") return t("app.fbRemoteHostUnsupportedErr");
    return t("app.fbRemoteHostFetchFailedErr", { err: raw });
  };

  const loadRemoteHostLogSummary = async (
    hostId: string,
    force = false
  ): Promise<RemoteHostDiagnosticLogSummary | null> => {
    if (!hostId) return null;
    if (!force && remoteLogSummaryByHost[hostId]) {
      setRemoteLogError(null);
      return remoteLogSummaryByHost[hostId]!;
    }
    setRemoteLogLoading(true);
    setRemoteLogError(null);
    try {
      const summary = await remoteApi.fetchRemoteHostDiagnosticLogSummary(hostId, 250);
      setRemoteLogSummaryByHost((prev) => ({ ...prev, [hostId]: summary }));
      return summary;
    } catch (err) {
      setRemoteLogError(formatRemoteHostDiagError(err));
      return null;
    } finally {
      setRemoteLogLoading(false);
    }
  };

  const refreshChangelogs = useCallback(async () => {
    if (!cloudEnabled) return;
    setChangelogsLoading(true);
    try {
      const list = await remoteApi.fetchAppChangelogs();
      if (Array.isArray(list) && list.length > 0) {
        setRemoteChangelogs(list);
      }
    } catch {
      // Keep existing cached changelogs or fallback on transient failure.
    } finally {
      setChangelogsLoading(false);
    }
  }, [cloudEnabled]);

  useEffect(() => {
    const wasOpen = wasOpenRef.current;
    wasOpenRef.current = open;
    if (!open) return;
    if (!wasOpen) {
      setTab(cloudEnabled ? initialTab : "about");
      setSubmitError(null);
      if (initialCategory) {
        setCategory(initialCategory);
        if (
          initialCategory === "bug" ||
          initialCategory === "connection" ||
          initialCategory === "performance" ||
          initialCategory === "kuku_gfx"
        ) {
          setConsentLogs(true);
        }
      }
    }
    if (accountEmail && !contactEmail) {
      setContactEmail(accountEmail);
    }
    if (!cloudEnabled) return;
    let cancelled = false;
    setChangelogsLoading(true);
    remoteApi
      .fetchAppChangelogs()
      .then((list) => {
        if (!cancelled && Array.isArray(list) && list.length > 0) {
          setRemoteChangelogs(list);
        }
      })
      .catch(() => {})
      .finally(() => {
        if (!cancelled) setChangelogsLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [open, initialTab, initialCategory, accountEmail, cloudEnabled]);

  useEffect(() => {
    if (!open || tab !== "about" || !focusChangelog || !cloudEnabled) return;
    const rafId = window.requestAnimationFrame(() => {
      changelogSectionRef.current?.scrollIntoView({ block: "start", behavior: "smooth" });
    });
    return () => {
      window.cancelAnimationFrame(rafId);
    };
  }, [open, tab, focusChangelog, cloudEnabled]);

  useEffect(() => {
    if (open && (tab === "about" || tab === "feedback")) {
      void refreshDiagSnapshot(logWarnOnly);
    }
  }, [open, tab, logWarnOnly]);

  const refreshHistory = async (tkList = tickets) => {
    if (!cloudEnabled) {
      setHistoryItems([]);
      return;
    }
    if (!isSignedIn && tkList.length === 0) {
      setHistoryItems([]);
      return;
    }
    setHistoryLoading(true);
    try {
      const res = await remoteApi.lookupAppFeedbackTickets(tkList);
      setHistoryItems(res);
      if (tab === "history" && res.length > 0 && onFeedbackSeen) {
        const latestMs = res.reduce(
          (acc, it) => Math.max(acc, it.updated_at_ms ?? it.created_at_ms),
          0
        );
        if (latestMs > 0) onFeedbackSeen(latestMs);
      }
    } catch {
      // ignore offline error
    } finally {
      setHistoryLoading(false);
    }
  };

  useEffect(() => {
    if (!open) return;
    if (isSignedIn || tickets.length > 0) {
      void refreshHistory();
    }
  }, [open, tab, isSignedIn]);

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void listenHostEvent("feedback-updated", () => {
      if (!cancelled) void refreshHistory();
    }).then((fn) => {
      if (cancelled) {
        fn();
      } else {
        unlisten = fn;
      }
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [open, isSignedIn, tickets]);

  const updateHistoryPrefs = (
    updater: (prev: FeedbackHistoryPrefs) => FeedbackHistoryPrefs
  ) => {
    setHistoryPrefs((prev) => saveFeedbackHistoryPrefs(updater(prev)));
  };

  const historyPartition = useMemo(
    () =>
      filterAndPartitionFeedbackHistory(historyItems, {
        filter: historyFilter,
        query: historyQuery,
        archivedIds: historyPrefs.archivedIds,
      }),
    [historyItems, historyFilter, historyQuery, historyPrefs.archivedIds]
  );

  const resolvedUnarchivedCount = useMemo(
    () =>
      historyItems.filter(
        (it) =>
          it.status === "resolved" &&
          !isFeedbackArchived(it, historyPrefs.archivedIds)
      ).length,
    [historyItems, historyPrefs.archivedIds]
  );

  const allVisibleCollapsed = useMemo(
    () =>
      historyPartition.visibleItems.length > 0 &&
      historyPartition.visibleItems.every((it) =>
        isFeedbackCollapsed(it, historyPrefs, activeFollowup?.feedbackId ?? null)
      ),
    [historyPartition.visibleItems, historyPrefs, activeFollowup?.feedbackId]
  );

  if (!open) return null;

  const showImageReadError = (err: unknown) => {
    if (err === "too_large") {
      onShowToast(t("app.fbImageTooLargeToast"));
    } else if (err === "unsupported") {
      onShowToast(t("app.fbImageUnsupportedToast"));
    } else {
      onShowToast(t("app.fbImageReadFailedToast"));
    }
  };

  const appendImageFile = (file: File) => {
    if (screenshotsLenRef.current >= MAX_FEEDBACK_SCREENSHOTS) {
      onShowToast(t("app.fbImageLimitToast"));
      return;
    }
    const targetIdx = screenshotsLenRef.current + 1;
    void normalizeFeedbackImageFile(file, targetIdx)
      .then((upload) => {
        setScreenshots((prev) => {
          if (prev.length >= MAX_FEEDBACK_SCREENSHOTS) {
            onShowToast(t("app.fbImageLimitToast"));
            return prev;
          }
          screenshotsLenRef.current = prev.length + 1;
          return [...prev, upload];
        });
      })
      .catch(showImageReadError);
  };

  const appendImageFiles = (files: File[]) => {
    if (files.length === 0) return;
    const remaining = MAX_FEEDBACK_SCREENSHOTS - screenshotsLenRef.current;
    if (remaining <= 0) {
      onShowToast(t("app.fbImageLimitToast"));
      return;
    }
    if (files.length > remaining) {
      onShowToast(t("app.fbImageLimitToast"));
    }
    files.slice(0, remaining).forEach(appendImageFile);
  };

  const handlePaste = (e: React.ClipboardEvent) => {
    const pastedImages = extractClipboardImageFiles(e.clipboardData);
    if (pastedImages.length > 0) {
      e.preventDefault();
      appendImageFiles(pastedImages);
    }
  };

  const handleCopyDiagLogs = async () => {
    try {
      await navigator.clipboard.writeText(logSnapshot?.log_text || "");
      onShowToast(t("app.fbLogsCopiedToast"));
    } catch {
      // ignore clipboard errors
    }
  };

  const handleExportDiagLogsZip = async () => {
    if (exportingZip) return;
    setExportingZip(true);
    try {
      const res = await remoteApi.exportDiagnosticLogsZip(JSON.stringify(sysPreview));
      onShowToast(t("app.fbLogsExportedToast", { path: res.zip_path }));
    } catch (err) {
      onShowToast(String(err));
    } finally {
      setExportingZip(false);
    }
  };

  const handleClearDiagLogs = async () => {
    try {
      await remoteApi.clearDiagnosticLogs();
      await refreshDiagSnapshot(logWarnOnly);
      onShowToast(t("app.fbLogsClearedToast"));
    } catch {
      // ignore
    }
  };

  const handleToggleEmailNotify = (next: boolean) => {
    setEmailNotify(next);
    if (next) {
      setConsentEmail(true);
      if (!contactEmail.trim() && accountEmail) {
        setContactEmail(accountEmail);
      }
    } else {
      setConsentEmail(false);
    }
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!description.trim() || submitting || submittingRef.current) return;
    const trimmedEmail = contactEmail.trim();
    if (emailNotify && (!trimmedEmail || !trimmedEmail.includes("@"))) {
      const msg = t("app.fbEmailNotifyMissingEmailToast");
      setSubmitError(msg);
      onShowToast(msg);
      return;
    }
    submittingRef.current = true;
    setSubmitting(true);
    setSubmitError(null);
    const attemptDesc = description.trim();
    lastSubmitDescRef.current = attemptDesc;
    try {
      const latestSnap = consentLogs
        ? await remoteApi.getDiagnosticLogSnapshot(250, false).catch(() => logSnapshot)
        : null;
      const localDiagText =
        consentLogs && latestSnap?.log_text?.trim() ? latestSnap.log_text : null;

      let remoteSummaryForSubmit: RemoteHostDiagnosticLogSummary | null = null;
      if (consentRemoteHostLogs && selectedRemoteHostId) {
        remoteSummaryForSubmit = await loadRemoteHostLogSummary(selectedRemoteHostId);
        if (!remoteSummaryForSubmit) {
          const msg =
            remoteLogError ?? t("app.fbRemoteHostFetchFailedErr", { err: "unavailable" });
          setSubmitError(msg);
          onShowToast(msg);
          return;
        }
      }

      const combinedDiag = composeCombinedFeedbackDiagnosticLog({
        localLogText: localDiagText,
        remoteHostName: selectedRemoteHost?.host_name ?? null,
        remoteSummary: remoteSummaryForSubmit,
      });

      const shouldShareEmail = (emailNotify || consentEmail) && trimmedEmail.length > 0;
      const consented: string[] = [];
      if (consentVersion) consented.push("app_version");
      if (consentSystem) consented.push("system_info");
      if (combinedDiag.diagnosticLog) consented.push("diagnostic_log");
      if (combinedDiag.includedRemote) consented.push("remote_host_diagnostic_log");
      if (shouldShareEmail) consented.push("contact_email");
      if (emailNotify) consented.push("email_notify");
      if (screenshots.length > 0) consented.push("screenshots");
      if (isSignedIn && consentAccount) consented.push("account_identity");

      const finalDescription = attachGithubIssueToFeedbackDescription(
        description,
        githubIssueRef
      );
      const res = await remoteApi.submitAppFeedback({
        product: "kuku-remote",
        category,
        title: "",
        description: finalDescription,
        // Strictly omit any field the user did not consent to share
        app_version: consentVersion ? appVersion : null,
        system_info: consentSystem ? sysPreview : null,
        contact_email: shouldShareEmail ? trimmedEmail : null,
        email_notify: emailNotify,
        screenshots,
        diagnostic_log: combinedDiag.diagnosticLog,
        consented_fields: consented,
        bind_account: isSignedIn ? consentAccount : false,
      });

      const updatedTickets = saveTicket({
        feedback_id: res.feedback_id,
        lookup_token: res.lookup_token,
      });
      setTickets(updatedTickets);
      const nowMs = Date.now();
      const optimisticItem: CloudFeedbackStatusItem = {
        feedback_id: res.feedback_id,
        product: "kuku-remote",
        category,
        description_excerpt: finalDescription.slice(0, 160),
        title: "",
        description: finalDescription,
        status: "pending",
        screenshot_count: screenshots.length,
        created_at_ms: nowMs,
        updated_at_ms: nowMs,
        replies: [],
        followups: [],
        app_version: consentVersion ? appVersion : null,
        has_diagnostic_log: Boolean(combinedDiag.diagnosticLog),
        bound_to_account: isSignedIn ? consentAccount : false,
      };
      setHistoryItems((prev) =>
        prev.some((it) => it.feedback_id === res.feedback_id)
          ? prev
          : [optimisticItem, ...prev]
      );
      setHistoryFilter("active");
      setHistoryQuery("");
      setDescription("");
      setGithubIssueRef("");
      setScreenshots([]);
      setEmailNotify(false);
      setConsentEmail(false);
      setConsentRemoteHostLogs(false);
      setShowRemoteLogPreview(false);
      setSubmitError(null);
      lastSubmittedAtRef.current = nowMs;
      onShowToast(t("app.fbSubmittedToast"));
      setTab("history");
      void refreshHistory(updatedTickets);
    } catch (err) {
      const errText = String(err);
      const isDuplicate = /\u91cd\u590d\u63d0\u4ea4|duplicate|429/i.test(errText);
      if (isDuplicate && lastSubmitDescRef.current === attemptDesc) {
        setDescription("");
        setGithubIssueRef("");
        setScreenshots([]);
        setEmailNotify(false);
        setConsentEmail(false);
        setConsentRemoteHostLogs(false);
        setShowRemoteLogPreview(false);
        setSubmitError(null);
        setHistoryFilter("active");
        setHistoryQuery("");
        lastSubmittedAtRef.current = Date.now();
        onShowToast(t("app.fbDuplicateAlreadySubmittedToast"));
        setTab("history");
        void refreshHistory(tickets);
      } else {
        setSubmitError(errText);
        onShowToast(errText);
      }
    } finally {
      submittingRef.current = false;
      setSubmitting(false);
    }
  };

  const appendFollowupImageFile = (file: File) => {
    if (fuScreenshotsLenRef.current >= MAX_FEEDBACK_SCREENSHOTS) {
      onShowToast(t("app.fbImageLimitToast"));
      return;
    }
    const targetIdx = fuScreenshotsLenRef.current + 1;
    void normalizeFeedbackImageFile(file, targetIdx)
      .then((upload) => {
        setFuScreenshots((prev) => {
          if (prev.length >= MAX_FEEDBACK_SCREENSHOTS) {
            onShowToast(t("app.fbImageLimitToast"));
            return prev;
          }
          fuScreenshotsLenRef.current = prev.length + 1;
          return [...prev, upload];
        });
      })
      .catch(showImageReadError);
  };

  const appendFollowupImageFiles = (files: File[]) => {
    if (files.length === 0) return;
    const remaining = MAX_FEEDBACK_SCREENSHOTS - fuScreenshotsLenRef.current;
    if (remaining <= 0) {
      onShowToast(t("app.fbImageLimitToast"));
      return;
    }
    if (files.length > remaining) {
      onShowToast(t("app.fbImageLimitToast"));
    }
    files.slice(0, remaining).forEach(appendFollowupImageFile);
  };

  const openFollowupComposer = (item: CloudFeedbackStatusItem, mode: "comment" | "reopen") => {
    setActiveFollowup({ feedbackId: item.feedback_id, mode });
    setFuText("");
    setFuRating(null);
    setFuScreenshots([]);
    fuScreenshotsLenRef.current = 0;
    setFuDropActive(false);
    setFuShowLogPreview(false);
    setFuConsentVersion(true);
    setFuConsentSystem(mode === "reopen");
    setFuConsentLogs(mode === "reopen");
    setFuConsentRemoteHostLogs(false);
    setFuShowRemoteLogPreview(false);
    if (mode === "reopen") {
      void refreshDiagSnapshot(false);
    }
    requestAnimationFrame(() => {
      fuTextareaRef.current?.focus();
    });
  };

  const handleFollowupSubmit = async (e: React.FormEvent, item: CloudFeedbackStatusItem) => {
    e.preventDefault();
    if (!activeFollowup || fuText.trim().length < 2 || fuSubmitting || fuSubmittingRef.current) return;
    const submittedId = item.feedback_id;
    const submittedMode = activeFollowup.mode;
    fuSubmittingRef.current = true;
    setFuSubmitting(true);
    try {
      const latestSnap = fuConsentLogs
        ? await remoteApi.getDiagnosticLogSnapshot(250, false).catch(() => logSnapshot)
        : null;
      const localDiagText =
        fuConsentLogs && latestSnap?.log_text?.trim() ? latestSnap.log_text : null;

      let remoteSummaryForSubmit: RemoteHostDiagnosticLogSummary | null = null;
      if (fuConsentRemoteHostLogs && selectedRemoteHostId) {
        remoteSummaryForSubmit = await loadRemoteHostLogSummary(selectedRemoteHostId);
        if (!remoteSummaryForSubmit) {
          onShowToast(
            remoteLogError ?? t("app.fbRemoteHostFetchFailedErr", { err: "unavailable" })
          );
          return;
        }
      }

      const combinedDiag = composeCombinedFeedbackDiagnosticLog({
        localLogText: localDiagText,
        remoteHostName: selectedRemoteHost?.host_name ?? null,
        remoteSummary: remoteSummaryForSubmit,
      });

      const consented: string[] = [];
      if (fuConsentVersion) consented.push("app_version");
      if (fuConsentSystem) consented.push("system_info");
      if (combinedDiag.diagnosticLog) consented.push("diagnostic_log");
      if (combinedDiag.includedRemote) consented.push("remote_host_diagnostic_log");
      if (fuScreenshots.length > 0) consented.push("screenshots");

      const localTk = tickets.find((tk) => tk.feedback_id === submittedId);
      const res = await remoteApi.followupAppFeedback(submittedId, {
        action: submittedMode,
        description: fuText.trim(),
        lookup_token: localTk?.lookup_token ?? null,
        app_version: fuConsentVersion ? appVersion : null,
        system_info: fuConsentSystem ? sysPreview : null,
        screenshots: fuScreenshots,
        diagnostic_log: combinedDiag.diagnosticLog,
        consented_fields: consented,
        rating: submittedMode === "comment" ? fuRating : null,
      });

      setHistoryItems((prev) =>
        prev.map((it) => (it.feedback_id === res.item.feedback_id ? res.item : it))
      );
      if (submittedMode === "reopen") {
        updateHistoryPrefs((prev) =>
          setFeedbackCollapsedBatch(
            unarchiveFeedback(prev, res.item.feedback_id),
            [res.item.feedback_id],
            false
          )
        );
      }
      if (onFeedbackSeen) {
        onFeedbackSeen(res.updated_at_ms);
      }
      onShowToast(
        submittedMode === "reopen"
          ? t("app.fbReopenSuccessToast", { version: appVersion })
          : t("app.fbFollowupSuccessToast")
      );
      setActiveFollowup((cur) => (cur?.feedbackId === submittedId ? null : cur));
      setFuText("");
      setFuScreenshots([]);
      setFuRating(null);
    } catch (err) {
      onShowToast(String(err));
    } finally {
      fuSubmittingRef.current = false;
      setFuSubmitting(false);
    }
  };

  const statusLabel = (st: string) => {
    if (st === "replied") return t("app.fbStatusReplied");
    if (st === "resolved") return t("app.fbStatusResolved");
    if (st === "archived") return t("app.fbStatusArchived");
    if (st === "in_progress") return t("app.fbStatusInProgress");
    return t("app.fbStatusPending");
  };

  return (
    <div className="kr-modal-backdrop" {...backdropProps}>
      <Card className="ku-feedback" role="dialog" aria-modal="true" aria-labelledby="ku-feedback-title"
        onClick={(e) => e.stopPropagation()}>
        <div className="flex shrink-0 items-center justify-between gap-2">
          <h2 className="text-base font-semibold" id="ku-feedback-title">{t("proHome.toolbarHelp")}</h2>
          <Button type="button" variant="ghost" size="icon-sm" onClick={onClose} aria-label={t("desk.close")}>
            <X />
          </Button>
        </div>
        <Tabs className="min-h-0 flex-1 gap-4" value={tab} onValueChange={v => setTab(v as typeof tab)}>
          <TabsList className="w-full shrink-0" aria-label={t("app.aboutModalTitle")}>
            <TabsTrigger value="about">{t("app.aboutTabInfo")}</TabsTrigger>
            {cloudEnabled && <TabsTrigger value="feedback">{t("app.aboutTabFeedback")}</TabsTrigger>}
            {cloudEnabled && (
              <TabsTrigger value="history">{t("app.aboutTabHistory", { count: Math.max(historyItems.length, tickets.length) })}</TabsTrigger>
            )}
          </TabsList>
          <TabsContent value={tab} key={tab} className="kr-modal-scroll kr-scroll">
          {tab === "about" && (
            <>
              {cloudEnabled && !isStoreChannel && (
                <AppUpdateCard
                  currentVersion={appVersion}
                  language={language}
                  t={t}
                  onShowToast={onShowToast}
                  hasActiveRemoteSession={hasActiveRemoteSession}
                />
              )}

              <div
                style={{
                  padding: "12px 14px",
                  borderRadius: 10,
                  background: "var(--bg-elevated)",
                  border: "1px solid var(--accent-border)",
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  flexWrap: "wrap",
                  gap: 10,
                }}
              >
                <div>
                  <div style={{ fontSize: 15, fontWeight: 700 }}>{t("app.brand")}</div>
                  <div style={{ fontSize: 12, color: "var(--text-secondary)", marginTop: 3 }}>
                    {t("app.aboutCurrentVersion", { version: appVersion })} ·{" "}
                    {t("app.aboutPlatformBadge", { platform: flavorInfo?.os_platform ?? "native" })}
                  </div>
                  <div style={{ display: "flex", gap: 8, flexWrap: "wrap", marginTop: 8 }}>
                    <Button
                      type="button"
                      variant="outline" size="sm"
                      style={{ height: 26, minHeight: 26, padding: "0 10px", fontSize: 11.5 }}
                      onClick={() => void remoteApi.openExternalUrl("https://github.com/kukuvm/kuku-remote")}
                    >
                      GitHub · kuku-remote (AGPL-3.0) ↗
                    </Button>
                    <Button
                      type="button"
                      variant="outline" size="sm"
                      style={{ height: 26, minHeight: 26, padding: "0 10px", fontSize: 11.5 }}
                      onClick={() => void remoteApi.openExternalUrl("https://github.com/kukuvm/kuku-relay")}
                    >
                      GitHub · kuku-relay (MIT) ↗
                    </Button>
                  </div>
                </div>
                {cloudEnabled && (
                  <Button
                    type="button"
                    size="sm"
                    onClick={() => setTab("feedback")}
                  >
                    {t("app.aboutFeedbackEntryBtn")}
                  </Button>
                )}
              </div>

              <div
                style={{
                  padding: "10px 12px",
                  borderRadius: 9,
                  background: "var(--bg-elevated)",
                  border: "1px solid var(--border-subtle)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 6,
                }}
              >
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
                  <div style={{ fontSize: 12.5, fontWeight: 700 }}>{t("app.fbDiagCardTitle")}</div>
                  <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                    {t("app.fbConsentLogsMeta", {
                      lines: logSnapshot?.total_lines ?? 0,
                      alerts: logSnapshot?.warn_error_count ?? 0,
                    })}
                  </span>
                </div>
                {logSnapshot?.log_file_path && (
                  <code style={{ fontSize: 10.5, color: "var(--text-muted)", wordBreak: "break-all" }}>
                    {t("app.fbDiagCardPath", { path: logSnapshot.log_file_path })}
                  </code>
                )}
                {logSnapshot?.adb_pull_hint && (
                  <code style={{ fontSize: 10.5, color: "var(--text-secondary)", wordBreak: "break-all" }}>
                    {logSnapshot.adb_pull_hint}
                  </code>
                )}
                <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                  <Button
                    type="button"
                    variant="outline" size="sm"
                    style={{ height: 26, minHeight: 26, fontSize: 11.5, padding: "0 9px" }}
                    onClick={() => setShowLogPreview((v) => !v)}
                  >
                    {showLogPreview ? t("app.fbHideLogsBtn") : t("app.fbPreviewLogsBtn")}
                  </Button>
                  <Button
                    type="button"
                    variant="outline" size="sm"
                    style={{ height: 26, minHeight: 26, fontSize: 11.5, padding: "0 9px" }}
                    disabled={!logSnapshot?.log_text}
                    onClick={() => void handleCopyDiagLogs()}
                  >
                    {t("app.fbCopyLogsBtn")}
                  </Button>
                  <Button
                    type="button"
                    variant="outline" size="sm"
                    style={{ height: 26, minHeight: 26, fontSize: 11.5, padding: "0 9px" }}
                    disabled={exportingZip}
                    onClick={() => void handleExportDiagLogsZip()}
                  >
                    {t("app.fbExportLogsZipBtn")}
                  </Button>
                  <Button
                    type="button"
                    variant="outline" size="sm"
                    style={{ height: 26, minHeight: 26, fontSize: 11.5, padding: "0 9px" }}
                    onClick={() => void handleClearDiagLogs()}
                  >
                    {t("app.fbClearLogsBtn")}
                  </Button>
                  {showLogPreview && (
                    <label style={{ display: "flex", alignItems: "center", gap: 4, fontSize: 11, color: "var(--text-secondary)", cursor: "pointer", marginLeft: "auto" }}>
                      <Checkbox
                        checked={logWarnOnly}
                        onCheckedChange={(checked) => setLogWarnOnly(checked === true)}
                      />
                      <span>{t("app.fbLogsWarnOnly")}</span>
                    </label>
                  )}
                </div>
                {showLogPreview && (
                  <pre
                    style={{
                      margin: 0,
                      padding: "8px 10px",
                      maxHeight: 160,
                      overflow: "auto",
                      borderRadius: 7,
                      background: "var(--bg-surface, rgba(0,0,0,0.22))",
                      border: "1px solid var(--border-subtle)",
                      fontSize: 10.5,
                      lineHeight: 1.45,
                      whiteSpace: "pre-wrap",
                      wordBreak: "break-all",
                    }}
                  >
                    {logSnapshot?.log_text || "—"}
                  </pre>
                )}
              </div>

              {cloudEnabled && (
                <div
                  ref={changelogSectionRef}
                  id="about-changelog-section"
                  style={{ display: "flex", flexDirection: "column", gap: 10 }}
                >
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                    <div style={{ fontSize: 13, fontWeight: 700 }}>{t("app.aboutChangelogHeading")}</div>
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      disabled={changelogsLoading}
                      onClick={() => void refreshChangelogs()}
                      aria-label={t("desk.refresh")}
                      style={{ height: 26, minHeight: 26, padding: "0 8px", fontSize: 11.5, gap: 4 }}
                    >
                      <RefreshCw className={`size-3.5 ${changelogsLoading ? "animate-spin" : ""}`} />
                      <span>{t("desk.refresh")}</span>
                    </Button>
                  </div>
                  <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                    {changelogs.map((cl) => {
                      const title = isZh ? cl.title_zh || cl.title_en : cl.title_en || cl.title_zh;
                      const items = isZh
                        ? cl.items_zh && cl.items_zh.length > 0
                          ? cl.items_zh
                          : cl.items_en
                        : cl.items_en && cl.items_en.length > 0
                          ? cl.items_en
                          : cl.items_zh;
                      return (
                        <div
                          key={cl.version}
                          style={{
                            padding: "10px 12px",
                            borderRadius: 9,
                            background: "var(--bg-elevated)",
                            border: "1px solid var(--border-subtle)",
                          }}
                        >
                          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                            <span style={{ fontWeight: 700, fontSize: 13 }}>
                              v{cl.version} · {title}
                            </span>
                            {cl.date && (
                              <span style={{ fontSize: 11, color: "var(--text-muted)", flexShrink: 0 }}>
                                {cl.date}
                              </span>
                            )}
                          </div>
                          <ul style={{ margin: "6px 0 0", paddingLeft: 18, fontSize: 12, color: "var(--text-secondary)", lineHeight: 1.6 }}>
                            {items.map((line, idx) => (
                              <li key={idx}>{line}</li>
                            ))}
                          </ul>
                        </div>
                      );
                    })}
                  </div>
                </div>
              )}
            </>
          )}

          {tab === "feedback" && (
            <form id={feedbackFormId} onSubmit={handleSubmit} onPaste={handlePaste} style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <span style={{ fontSize: 12.5, color: "var(--text-secondary)", flexShrink: 0 }}>
                  {t("app.fbCategoryLabel")}
                </span>
                <KrSelect
                  className="kr-input"
                  ariaLabel={t("app.fbCategoryLabel")}
                  style={{ flex: 1 }}
                  value={category}
                  onChange={(nextCat) => {
                    setCategory(nextCat);
                    if (
                      nextCat === "bug" ||
                      nextCat === "connection" ||
                      nextCat === "performance" ||
                      nextCat === "kuku_gfx"
                    ) {
                      setConsentLogs(true);
                    }
                  }}
                  options={[
                    { value: "bug", label: t("app.fbCatBug") },
                    { value: "connection", label: t("app.fbCatConnection") },
                    { value: "performance", label: t("app.fbCatPerformance") },
                    { value: "kuku_gfx", label: t("app.fbCatKukuGfx") },
                    { value: "i18n", label: t("app.fbCatI18n") },
                    { value: "feature", label: t("app.fbCatFeature") },
                    { value: "account", label: t("app.fbCatAccount") },
                    { value: "other", label: t("app.fbCatOther") },
                  ]}
                />
              </div>

              <Textarea
                aria-label={t("app.fbDescPlaceholder")}
                rows={4}
                required
                value={description}
                onChange={(e) => {
                  setDescription(e.target.value);
                  if (submitError) setSubmitError(null);
                }}
                placeholder={t("app.fbDescPlaceholder")}
                style={{ resize: "vertical", minHeight: 92, padding: "8px 10px", lineHeight: 1.5 }}
              />

              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <span style={{ fontSize: 11.5, color: "var(--text-secondary)", flexShrink: 0 }}>
                  {t("app.fbGithubIssueLabel")}
                </span>
                <Input
                  type="text"
                  aria-label={t("app.fbGithubIssueLabel")}
                  value={githubIssueRef}
                  onChange={(e) => setGithubIssueRef(e.target.value)}
                  placeholder={t("app.fbGithubIssuePlaceholder")}
                  style={{ flex: 1, height: 28, fontSize: 12 }}
                />
              </div>

              {/* Optional Screenshots */}
              <div
                onDragOver={(e) => {
                  e.preventDefault();
                  if (!mainDropActive) setMainDropActive(true);
                }}
                onDragLeave={(e) => {
                  if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
                    setMainDropActive(false);
                  }
                }}
                onDrop={(e) => {
                  e.preventDefault();
                  e.stopPropagation();
                  setMainDropActive(false);
                  const files = Array.from(e.dataTransfer?.files ?? []);
                  appendImageFiles(files);
                }}
                style={{
                  padding: "9px 11px",
                  borderRadius: 9,
                  background: "var(--bg-elevated)",
                  border: mainDropActive
                    ? "1px dashed var(--accent, var(--primary))"
                    : "1px solid var(--border-subtle)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                }}
              >
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                  <span style={{ fontSize: 12, color: "var(--text-secondary)", display: "inline-flex", alignItems: "center", gap: 6 }}>
                    <span>{t("app.fbScreenshotsLabel")}</span>
                    <code style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                      {screenshots.length}/{MAX_FEEDBACK_SCREENSHOTS}
                    </code>
                  </span>
                  {screenshots.length < MAX_FEEDBACK_SCREENSHOTS && (
                    <Button
                      type="button"
                      variant="outline" size="sm"
                      style={{ height: 26, minHeight: 26, fontSize: 11.5, padding: "0 9px" }}
                      onClick={() => fileInputRef.current?.click()}
                    >
                      {t("app.fbAddScreenshotBtn")}
                    </Button>
                  )}
                  <input
                    ref={fileInputRef}
                    type="file"
                    accept="image/png,image/jpeg,image/webp,image/bmp,image/gif"
                    multiple
                    tabIndex={-1}
                    aria-hidden="true"
                    style={{
                      position: "fixed",
                      left: "50%",
                      top: "50%",
                      width: 1,
                      height: 1,
                      opacity: 0,
                      pointerEvents: "none",
                    }}
                    onChange={(e) => {
                      const files = Array.from(e.target.files ?? []);
                      appendImageFiles(files);
                      e.target.value = "";
                    }}
                  />
                </div>
                {screenshots.length > 0 && (
                  <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                    {screenshots.map((shot, idx) => (
                      <div
                        key={idx}
                        style={{
                          position: "relative",
                          width: 84,
                          height: 64,
                          borderRadius: 7,
                          overflow: "hidden",
                          border: "1px solid var(--border-subtle)",
                          background: "#000",
                        }}
                      >
                        <img
                          src={shot.data_base64}
                          alt={shot.file_name}
                          style={{ width: "100%", height: "100%", objectFit: "cover" }}
                        />
                        <Button
                          type="button" aria-label={t("desk.removeScreenshot") + " " + (idx + 1)} size="icon-xs" variant="default" className="absolute top-0.5 right-0.5"
                          onClick={() => setScreenshots((prev) => prev.filter((_, i) => i !== idx))}
                        >
                          ×
                        </Button>
                      </div>
                    ))}
                  </div>
                )}
              </div>

              {/* Email Reply Notification Opt-In (Off by default) */}
              <div
                style={{
                  padding: "10px 12px",
                  borderRadius: 9,
                  background: "var(--bg-elevated)",
                  border: "1px solid var(--border-subtle)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                }}
              >
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12 }}>
                  <label
                    htmlFor="ku-fb-email-notify"
                    style={{ display: "flex", flexDirection: "column", gap: 2, cursor: "pointer", flex: 1 }}
                  >
                    <span style={{ fontSize: 12.5, fontWeight: 600, color: "var(--text-primary)" }}>
                      {t("app.fbEmailNotifyLabel")}
                    </span>
                    <span id="ku-fb-email-notify-hint" style={{ fontSize: 11, color: "var(--text-muted)", lineHeight: 1.4 }}>
                      {t("app.fbEmailNotifyHint")}
                    </span>
                  </label>
                  <div style={{ display: "flex", alignItems: "center", gap: 8, flexShrink: 0 }}>
                    <span
                      style={{
                        fontSize: 11,
                        fontWeight: 600,
                        color: emailNotify ? "var(--accent, var(--primary))" : "var(--text-muted)",
                      }}
                    >
                      {emailNotify ? t("app.fbEmailNotifyStatusOn") : t("app.fbEmailNotifyStatusOff")}
                    </span>
                    <Switch
                      id="ku-fb-email-notify"
                      aria-describedby="ku-fb-email-notify-hint"
                      checked={emailNotify}
                      onCheckedChange={handleToggleEmailNotify}
                    />
                  </div>
                </div>
                {emailNotify && (
                  <Input
                    type="email"
                    aria-label={t("app.fbEmailPlaceholder")}
                    value={contactEmail}
                    onChange={(e) => setContactEmail(e.target.value)}
                    placeholder={t("app.fbEmailPlaceholder")}
                  />
                )}
              </div>

              {/* Explicit Granular User Consent Box */}
              <div
                style={{
                  padding: "10px 12px",
                  borderRadius: 9,
                  background: "var(--bg-elevated)",
                  border: "1px solid var(--border-subtle)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                }}
              >
                <div style={{ fontSize: 11.5, fontWeight: 600, color: "var(--text-secondary)" }}>
                  {t("app.fbPrivacyHeading")}
                </div>

                <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, fontSize: 12, cursor: "pointer" }}>
                  <span style={{ display: "flex", alignItems: "center", gap: 6 }}>
                    <Checkbox
                      checked={consentVersion}
                      onCheckedChange={(checked) => setConsentVersion(checked === true)}
                    />
                    <span>{t("app.fbConsentVersion")}</span>
                  </span>
                  <code style={{ fontSize: 11, color: "var(--text-muted)" }}>v{appVersion}</code>
                </label>

                <label style={{ display: "flex", flexDirection: "column", gap: 3, fontSize: 12, cursor: "pointer" }}>
                  <span style={{ display: "flex", alignItems: "center", gap: 6 }}>
                    <Checkbox
                      checked={consentSystem}
                      onCheckedChange={(checked) => setConsentSystem(checked === true)}
                    />
                    <span>{t("app.fbConsentSystem")}</span>
                  </span>
                  <code style={{ fontSize: 10.5, color: "var(--text-muted)", paddingLeft: 20 }}>
                    {sysPreviewText}
                  </code>
                </label>

                <div style={{ display: "flex", flexDirection: "column", gap: 5, fontSize: 12 }}>
                  <label style={{ display: "flex", alignItems: "flex-start", gap: 6, cursor: "pointer" }}>
                    <Checkbox
                      style={{ marginTop: 2 }}
                      checked={consentLogs}
                      onCheckedChange={(checked) => setConsentLogs(checked === true)}
                    />
                    <span style={{ flex: 1, lineHeight: 1.45 }}>{t("app.fbConsentLogs")}</span>
                  </label>
                  <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap", paddingLeft: 20 }}>
                    <code style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                      {t("app.fbConsentLogsMeta", {
                        lines: logSnapshot?.total_lines ?? 0,
                        alerts: logSnapshot?.warn_error_count ?? 0,
                      })}
                    </code>
                    <Button
                      type="button"
                      variant="outline" size="sm"
                      style={{ height: 22, minHeight: 22, fontSize: 10.5, padding: "0 7px" }}
                      onClick={() => setShowLogPreview((v) => !v)}
                    >
                      {showLogPreview ? t("app.fbHideLogsBtn") : t("app.fbPreviewLogsBtn")}
                    </Button>
                    <Button
                      type="button"
                      variant="outline" size="sm"
                      style={{ height: 22, minHeight: 22, fontSize: 10.5, padding: "0 7px" }}
                      disabled={!logSnapshot?.log_text}
                      onClick={() => void handleCopyDiagLogs()}
                    >
                      {t("app.fbCopyLogsBtn")}
                    </Button>
                    <Button
                      type="button"
                      variant="outline" size="sm"
                      style={{ height: 22, minHeight: 22, fontSize: 10.5, padding: "0 7px" }}
                      disabled={exportingZip}
                      onClick={() => void handleExportDiagLogsZip()}
                    >
                      {t("app.fbExportLogsZipBtn")}
                    </Button>
                    {showLogPreview && (
                      <label style={{ display: "flex", alignItems: "center", gap: 4, fontSize: 10.5, color: "var(--text-secondary)", cursor: "pointer" }}>
                        <Checkbox
                          checked={logWarnOnly}
                          onCheckedChange={(checked) => setLogWarnOnly(checked === true)}
                        />
                        <span>{t("app.fbLogsWarnOnly")}</span>
                      </label>
                    )}
                  </div>
                  {showLogPreview && (
                    <pre
                      style={{
                        margin: "2px 0 0 20px",
                        padding: "7px 9px",
                        maxHeight: 150,
                        overflow: "auto",
                        borderRadius: 7,
                        background: "var(--bg-surface, rgba(0,0,0,0.22))",
                        border: "1px solid var(--border-subtle)",
                        fontSize: 10.5,
                        lineHeight: 1.45,
                        whiteSpace: "pre-wrap",
                        wordBreak: "break-all",
                      }}
                    >
                      {logSnapshot?.log_text || "—"}
                    </pre>
                  )}
                </div>

                {/* Connected remote host diagnostic log summary opt-in (#82 Decision 2B) */}
                <div style={{ display: "flex", flexDirection: "column", gap: 5, fontSize: 12 }}>
                  <label
                    style={{
                      display: "flex",
                      alignItems: "flex-start",
                      gap: 6,
                      cursor: connectedHosts.length > 0 ? "pointer" : "not-allowed",
                      opacity: connectedHosts.length > 0 ? 1 : 0.65,
                    }}
                  >
                    <Checkbox
                      style={{ marginTop: 2 }}
                      disabled={connectedHosts.length === 0}
                      checked={consentRemoteHostLogs && connectedHosts.length > 0}
                      onCheckedChange={(checked) => {
                        const next = checked === true;
                        setConsentRemoteHostLogs(next);
                        if (next && selectedRemoteHostId) {
                          void loadRemoteHostLogSummary(selectedRemoteHostId);
                        }
                      }}
                    />
                    <span style={{ flex: 1, lineHeight: 1.45 }}>
                      {t("app.fbRemoteHostConsentLabel")}
                    </span>
                  </label>
                  {connectedHosts.length === 0 ? (
                    <span style={{ fontSize: 10.5, color: "var(--text-muted)", paddingLeft: 20 }}>
                      {t("app.fbRemoteHostNoneHint")}
                    </span>
                  ) : (
                    <div style={{ display: "flex", flexDirection: "column", gap: 5, paddingLeft: 20 }}>
                      <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                        {connectedHosts.length > 1 ? (
                          <KrSelect
                            className="kr-input"
                            ariaLabel={t("app.fbRemoteHostSelectLabel")}
                            style={{ minWidth: 160, maxWidth: 260, height: 24, fontSize: 11 }}
                            value={selectedRemoteHostId}
                            onChange={(nextId) => {
                              setSelectedRemoteHostId(nextId);
                              setRemoteLogError(null);
                              if (consentRemoteHostLogs) {
                                void loadRemoteHostLogSummary(nextId);
                              }
                            }}
                            options={connectedHosts.map((h) => ({
                              value: h.host_id,
                              label: `${h.host_name} (${h.host_platform})`,
                            }))}
                          />
                        ) : (
                          selectedRemoteHost && (
                            <code style={{ fontSize: 10.5, color: "var(--text-secondary)" }}>
                              {selectedRemoteHost.host_name} · {selectedRemoteHost.host_platform}
                            </code>
                          )
                        )}
                        {consentRemoteHostLogs && activeRemoteSummary && (
                          <code style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                            {t("app.fbRemoteHostMeta", {
                              env: `${activeRemoteSummary.host_os}/${activeRemoteSummary.host_arch} v${activeRemoteSummary.host_version}`,
                              lines: activeRemoteSummary.total_lines,
                              alerts: activeRemoteSummary.warn_error_count,
                            })}
                          </code>
                        )}
                        {consentRemoteHostLogs && (
                          <>
                            <Button
                              type="button"
                              variant="outline"
                              size="sm"
                              disabled={!activeRemoteSummary}
                              style={{ height: 22, minHeight: 22, fontSize: 10.5, padding: "0 7px" }}
                              onClick={() => setShowRemoteLogPreview((v) => !v)}
                            >
                              {showRemoteLogPreview
                                ? t("app.fbHideLogsBtn")
                                : t("app.fbPreviewLogsBtn")}
                            </Button>
                            <Button
                              type="button"
                              variant="outline"
                              size="sm"
                              disabled={remoteLogLoading}
                              style={{ height: 22, minHeight: 22, fontSize: 10.5, padding: "0 7px" }}
                              onClick={() =>
                                void loadRemoteHostLogSummary(selectedRemoteHostId, true)
                              }
                            >
                              {t("app.fbRemoteHostRefreshBtn")}
                            </Button>
                          </>
                        )}
                      </div>
                      {consentRemoteHostLogs && remoteLogLoading && (
                        <span style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                          {t("app.fbRemoteHostLoading")}
                        </span>
                      )}
                      {consentRemoteHostLogs && remoteLogError && (
                        <span style={{ fontSize: 10.5, color: "#fb7185" }}>{remoteLogError}</span>
                      )}
                      {consentRemoteHostLogs && showRemoteLogPreview && activeRemoteSummary && (
                        <pre
                          style={{
                            margin: "2px 0 0",
                            padding: "7px 9px",
                            maxHeight: 150,
                            overflow: "auto",
                            borderRadius: 7,
                            background: "var(--bg-surface, rgba(0,0,0,0.22))",
                            border: "1px solid var(--border-subtle)",
                            fontSize: 10.5,
                            lineHeight: 1.45,
                            whiteSpace: "pre-wrap",
                            wordBreak: "break-all",
                          }}
                        >
                          {activeRemoteSummary.log_text || "—"}
                        </pre>
                      )}
                    </div>
                  )}
                </div>

                <label style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 12, cursor: "pointer" }}>
                  <Checkbox
                    checked={consentEmail}
                    onCheckedChange={(checked) => {
                      const next = checked === true;
                      setConsentEmail(next);
                      if (!next) setEmailNotify(false);
                    }}
                  />
                  <span>{t("app.fbConsentEmail")}</span>
                </label>

                {consentEmail && !emailNotify && (
                  <Input
                    type="email"
                    aria-label={t("app.fbEmailPlaceholder")}
                    value={contactEmail}
                    onChange={(e) => setContactEmail(e.target.value)}
                    placeholder={t("app.fbEmailPlaceholder")}
                  />
                )}

                {isSignedIn ? (
                  <label style={{ display: "flex", alignItems: "flex-start", gap: 6, fontSize: 12, cursor: "pointer" }}>
                    <Checkbox
                      style={{ marginTop: 2 }}
                      checked={consentAccount}
                      onCheckedChange={(checked) => setConsentAccount(checked === true)}
                    />
                    <span style={{ lineHeight: 1.45 }}>
                      {t("app.fbConsentAccount", { email: accountEmail || "KuKu" })}
                    </span>
                  </label>
                ) : (
                  <div style={{ fontSize: 11, color: "var(--text-muted)", lineHeight: 1.45 }}>
                    {t("app.fbGuestSyncHint")}
                  </div>
                )}
              </div>
            </form>
          )}

          {tab === "history" && (
            <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              <div
                style={{
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                  padding: "8px 10px",
                  borderRadius: 8,
                  background: "var(--bg-elevated)",
                  border: "1px solid var(--border-subtle)",
                }}
              >
                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 8,
                    flexWrap: "wrap",
                  }}
                >
                  <span style={{ fontSize: 11.5, color: isSignedIn ? "var(--accent-text)" : "var(--text-muted)" }}>
                    {isSignedIn ? t("app.fbSyncedAccountBadge") : t("app.fbLocalOnlyBadge")}
                  </span>
                  <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                    {resolvedUnarchivedCount > 0 && (
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        style={{ height: 26, minHeight: 26, fontSize: 11.5, padding: "0 9px" }}
                        onClick={() => {
                          const count = resolvedUnarchivedCount;
                          if (
                            historyFilter === "active" &&
                            activeFollowup &&
                            historyItems.some(
                              (it) =>
                                it.feedback_id === activeFollowup.feedbackId &&
                                it.status === "resolved" &&
                                !isFeedbackArchived(it, historyPrefs.archivedIds)
                            )
                          ) {
                            setActiveFollowup(null);
                          }
                          updateHistoryPrefs((prev) =>
                            archiveResolvedFeedbacks(prev, historyItems)
                          );
                          onShowToast(t("app.fbHistoryArchivedResolvedToast", { count }));
                        }}
                      >
                        <Archive className="size-3.5" aria-hidden="true" />
                        {t("app.fbHistoryArchiveResolved")}
                      </Button>
                    )}
                    {historyPartition.visibleItems.length > 0 && (
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        style={{ height: 26, minHeight: 26, fontSize: 11.5, padding: "0 9px" }}
                        onClick={() => {
                          const ids = historyPartition.visibleItems.map(
                            (it) => it.feedback_id
                          );
                          updateHistoryPrefs((prev) =>
                            setFeedbackCollapsedBatch(prev, ids, !allVisibleCollapsed)
                          );
                        }}
                      >
                        {allVisibleCollapsed ? (
                          <ChevronsUpDown className="size-3.5" aria-hidden="true" />
                        ) : (
                          <ChevronsDownUp className="size-3.5" aria-hidden="true" />
                        )}
                        {allVisibleCollapsed
                          ? t("app.fbHistoryExpandAll")
                          : t("app.fbHistoryCollapseAll")}
                      </Button>
                    )}
                    <Button
                      type="button"
                      variant="outline" size="sm"
                      style={{ height: 26, minHeight: 26, fontSize: 11.5, padding: "0 10px" }}
                      disabled={historyLoading}
                      onClick={() => void refreshHistory()}
                    >
                      {t("app.fbHistoryRefreshBtn")}
                    </Button>
                  </div>
                </div>

                {historyItems.length > 0 && (
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 8,
                      flexWrap: "wrap",
                    }}
                  >
                    <div
                      role="group"
                      aria-label={t("app.aboutTabHistory", { count: historyPartition.totalCount })}
                      className="inline-flex items-center gap-1 rounded-md border border-border/70 bg-background/40 p-0.5"
                    >
                      {(
                        [
                          {
                            value: "active" as const,
                            label: t("app.fbHistoryFilterActive", {
                              count: historyPartition.activeCount,
                            }),
                          },
                          {
                            value: "archived" as const,
                            label: t("app.fbHistoryFilterArchived", {
                              count: historyPartition.archivedCount,
                            }),
                          },
                          {
                            value: "all" as const,
                            label: t("app.fbHistoryFilterAll", {
                              count: historyPartition.totalCount,
                            }),
                          },
                        ]
                      ).map((seg) => (
                        <Button
                          key={seg.value}
                          type="button"
                          variant={historyFilter === seg.value ? "default" : "ghost"}
                          size="sm"
                          aria-pressed={historyFilter === seg.value}
                          style={{ height: 24, minHeight: 24, fontSize: 11, padding: "0 8px" }}
                          onClick={() => setHistoryFilter(seg.value)}
                        >
                          {seg.label}
                        </Button>
                      ))}
                    </div>

                    <div className="relative flex min-w-[160px] flex-1 items-center">
                      <Search
                        className="pointer-events-none absolute left-2 size-3.5 text-muted-foreground"
                        aria-hidden="true"
                      />
                      <Input
                        type="search"
                        value={historyQuery}
                        onChange={(e) => setHistoryQuery(e.target.value)}
                        placeholder={t("app.fbHistorySearchPlaceholder")}
                        aria-label={t("app.fbHistorySearchPlaceholder")}
                        style={{ height: 28, fontSize: 12, paddingLeft: 28, paddingRight: historyQuery ? 26 : 8 }}
                      />
                      {historyQuery && (
                        <button
                          type="button"
                          onClick={() => setHistoryQuery("")}
                          aria-label={t("app.fbHistoryClearSearch")}
                          className="absolute right-1.5 inline-flex size-5 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
                        >
                          <X className="size-3.5" aria-hidden="true" />
                        </button>
                      )}
                    </div>
                  </div>
                )}
              </div>

              {historyItems.length === 0 ? (
                <div className="flex min-h-[min(40dvh,360px)] flex-col items-center justify-center gap-3 text-center text-sm text-muted-foreground" role="status">
                  {historyLoading ? (
                    <LoaderCircle className="size-6 motion-safe:animate-spin" aria-label={t("app.fbHistoryRefreshBtn")} />
                  ) : (
                    <>
                      <MessagesSquare className="size-7" aria-hidden="true" />
                      {t("app.fbHistoryEmpty")}
                    </>
                  )}
                </div>
              ) : historyPartition.visibleItems.length === 0 ? (
                <div className="flex min-h-[min(32dvh,260px)] flex-col items-center justify-center gap-3 text-center text-sm text-muted-foreground" role="status">
                  {historyQuery.trim().length > 0 ? (
                    <>
                      <Search className="size-7" aria-hidden="true" />
                      <span>{t("app.fbHistoryEmptySearch")}</span>
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        onClick={() => setHistoryQuery("")}
                      >
                        {t("app.fbHistoryClearSearch")}
                      </Button>
                    </>
                  ) : historyFilter === "active" && historyPartition.archivedCount > 0 ? (
                    <>
                      <Archive className="size-7" aria-hidden="true" />
                      <span>{t("app.fbHistoryAllArchived")}</span>
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        onClick={() => setHistoryFilter("archived")}
                      >
                        {t("app.fbHistoryViewArchived")}
                      </Button>
                    </>
                  ) : historyFilter === "archived" ? (
                    <>
                      <Archive className="size-7" aria-hidden="true" />
                      <span>{t("app.fbHistoryEmptyArchived")}</span>
                    </>
                  ) : (
                    <>
                      <MessagesSquare className="size-7" aria-hidden="true" />
                      <span>{t("app.fbHistoryEmpty")}</span>
                    </>
                  )}
                </div>
              ) : (
                historyPartition.visibleItems.map((item) => {
                  const timeline = [
                    ...item.replies.map((rep) => ({
                      kind: "admin" as const,
                      id: rep.reply_id,
                      createdAtMs: rep.created_at_ms,
                      rep,
                    })),
                    ...(item.followups ?? []).map((fu) => ({
                      kind: "user" as const,
                      id: fu.followup_id,
                      createdAtMs: fu.created_at_ms,
                      fu,
                    })),
                  ].sort((a, b) => a.createdAtMs - b.createdAtMs);
                  const isClosed = item.status === "resolved" || item.status === "archived";
                  const isServerArchived = item.status === "archived";
                  const userArchived = isUserArchived(
                    item.feedback_id,
                    historyPrefs.archivedIds
                  );
                  const isComposingThis = activeFollowup?.feedbackId === item.feedback_id;
                  const isCollapsed = isFeedbackCollapsed(
                    item,
                    historyPrefs,
                    activeFollowup?.feedbackId ?? null
                  );
                  const prevVer = item.latest_app_version || item.app_version;
                  const previewText = (
                    item.title ||
                    item.description ||
                    item.description_excerpt ||
                    ""
                  )
                    .replace(/\s+/g, " ")
                    .trim();

                  return (
                    <Collapsible
                      key={item.feedback_id}
                      open={!isCollapsed}
                      onOpenChange={(nextOpen) => {
                        if (isComposingThis) return;
                        updateHistoryPrefs((prev) =>
                          setFeedbackCollapsedBatch(prev, [item.feedback_id], !nextOpen)
                        );
                      }}
                      style={{
                        padding: "10px 12px",
                        borderRadius: 9,
                        background: "var(--bg-elevated)",
                        border: "1px solid var(--border-subtle)",
                        display: "flex",
                        flexDirection: "column",
                      }}
                    >
                      <div style={{ display: "flex", alignItems: "flex-start", justifyContent: "space-between", gap: 8 }}>
                        <CollapsibleTrigger asChild>
                          <button
                            type="button"
                            className="group flex min-w-0 flex-1 flex-col gap-1.5 rounded-sm text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                            style={{ background: "transparent", border: "none", padding: 0, cursor: "pointer", color: "inherit" }}
                          >
                            <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                              <ChevronDown
                                className="size-3.5 shrink-0 text-muted-foreground transition-transform duration-150 group-data-[state=open]:rotate-180"
                                aria-hidden="true"
                              />
                              <span style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
                                #{item.feedback_id.slice(0, 11)} · {new Date(item.created_at_ms).toLocaleString()}
                              </span>
                              {item.app_version && (
                                <code style={{ fontSize: 10.5, padding: "1px 5px", borderRadius: 4, background: "var(--bg-surface, rgba(0,0,0,0.2))" }}>
                                  v{item.app_version}
                                  {item.latest_app_version && item.latest_app_version !== item.app_version
                                    ? ` → v${item.latest_app_version}`
                                    : ""}
                                </code>
                              )}
                              {item.bound_to_account && (
                                <span style={{ fontSize: 10.5, padding: "1px 6px", borderRadius: 999, background: "var(--accent-soft)", color: "var(--accent-text)", border: "1px solid var(--accent-border)" }}>
                                  {t("app.fbBoundBadge")}
                                </span>
                              )}
                              {(item.reopen_count ?? 0) > 0 && (
                                <span style={{ fontSize: 10.5, padding: "1px 6px", borderRadius: 999, background: "rgba(244,63,94,0.12)", color: "#fb7185", border: "1px solid rgba(244,63,94,0.3)" }}>
                                  {t("app.fbReopenCountBadge", { count: item.reopen_count ?? 0 })}
                                </span>
                              )}
                            </div>

                            {isCollapsed && (previewText || timeline.length > 0) && (
                              <div className="flex w-full min-w-0 items-center gap-2 pl-5">
                                {previewText && (
                                  <span
                                    className="line-clamp-1 min-w-0 flex-1 text-xs"
                                    style={{ color: "var(--text-secondary)" }}
                                  >
                                    {previewText}
                                  </span>
                                )}
                                {timeline.length > 0 && (
                                  <span
                                    className="inline-flex shrink-0 items-center gap-1 rounded-full border px-1.5 py-0.5 text-[10.5px]"
                                    style={{
                                      borderColor: "var(--border-subtle)",
                                      color: "var(--text-muted)",
                                      background: "var(--bg-surface, rgba(0,0,0,0.14))",
                                    }}
                                    title={t("app.fbHistoryThreadCount", { count: timeline.length })}
                                    aria-label={t("app.fbHistoryThreadCount", { count: timeline.length })}
                                  >
                                    <MessagesSquare className="size-3" aria-hidden="true" />
                                    {timeline.length}
                                  </span>
                                )}
                              </div>
                            )}
                          </button>
                        </CollapsibleTrigger>

                        <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                          <span
                            className={`kr-status-pill ${item.replies.length > 0 ? "online" : ""}`}
                            style={{ fontSize: 11, padding: "1px 7px" }}
                          >
                            {statusLabel(item.status)}
                          </span>
                          {isServerArchived ? (
                            <Button
                              type="button"
                              variant="ghost"
                              size="icon-xs"
                              disabled
                              title={t("app.fbHistoryServerArchivedHint")}
                              aria-label={t("app.fbHistoryServerArchivedHint")}
                              onClick={(e) => e.stopPropagation()}
                              style={{ height: 24, minHeight: 24, width: 24 }}
                            >
                              <Archive className="size-3.5" aria-hidden="true" />
                            </Button>
                          ) : (
                            <Button
                              type="button"
                              variant="ghost"
                              size="icon-xs"
                              title={
                                userArchived
                                  ? t("app.fbHistoryUnarchiveBtn")
                                  : t("app.fbHistoryArchiveBtn")
                              }
                              aria-label={
                                userArchived
                                  ? t("app.fbHistoryUnarchiveBtn")
                                  : t("app.fbHistoryArchiveBtn")
                              }
                              onClick={(e) => {
                                e.stopPropagation();
                                if (
                                  !userArchived &&
                                  historyFilter === "active" &&
                                  activeFollowup?.feedbackId === item.feedback_id
                                ) {
                                  setActiveFollowup(null);
                                }
                                updateHistoryPrefs((prev) =>
                                  userArchived
                                    ? unarchiveFeedback(prev, item.feedback_id)
                                    : archiveFeedback(prev, item.feedback_id)
                                );
                              }}
                              style={{ height: 24, minHeight: 24, width: 24 }}
                            >
                              {userArchived ? (
                                <ArchiveRestore className="size-3.5" aria-hidden="true" />
                              ) : (
                                <Archive className="size-3.5" aria-hidden="true" />
                              )}
                            </Button>
                          )}
                        </div>
                      </div>

                      <CollapsibleContent>
                        <div
                          style={{
                            display: "flex",
                            flexDirection: "column",
                            gap: 8,
                            paddingTop: 8,
                          }}
                        >
                        <div style={{ fontSize: 12.5, lineHeight: 1.5, whiteSpace: "pre-wrap" }}>
                          {item.description || item.description_excerpt}
                        </div>

                        {timeline.length > 0 ? (
                          <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                            {timeline.map((entry) =>
                              entry.kind === "admin" ? (
                                <div
                                  key={entry.id}
                                  style={{
                                    padding: "8px 10px",
                                    borderRadius: 8,
                                    background: "var(--accent-soft)",
                                    border: "1px solid var(--accent-border)",
                                    fontSize: 12,
                                    lineHeight: 1.55,
                                  }}
                                >
                                  <div style={{ fontWeight: 700, marginBottom: 3 }}>
                                    {entry.rep.responder_name} · {new Date(entry.rep.created_at_ms).toLocaleString()}
                                  </div>
                                  <div style={{ whiteSpace: "pre-wrap" }}>{entry.rep.body_text}</div>
                                </div>
                              ) : (
                                <div
                                  key={entry.id}
                                  style={{
                                    padding: "8px 10px",
                                    borderRadius: 8,
                                    background:
                                      entry.fu.action === "reopen"
                                        ? "rgba(244,63,94,0.08)"
                                        : "var(--bg-surface, rgba(255,255,255,0.04))",
                                    border:
                                      entry.fu.action === "reopen"
                                        ? "1px solid rgba(244,63,94,0.32)"
                                        : "1px solid var(--border-subtle)",
                                    fontSize: 12,
                                    lineHeight: 1.55,
                                  }}
                                >
                                  <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap", marginBottom: 3 }}>
                                    <span style={{ fontWeight: 700, color: entry.fu.action === "reopen" ? "#fb7185" : "var(--text-primary)" }}>
                                      {entry.fu.action === "reopen" ? t("app.fbUserReopenTag") : t("app.fbUserFollowupTag")}
                                    </span>
                                    {entry.fu.app_version && (
                                      <code style={{ fontSize: 10.5 }}>v{entry.fu.app_version}</code>
                                    )}
                                    {entry.fu.rating && (
                                      <span style={{ fontSize: 11, color: "#fbbf24", fontWeight: 700 }}>
                                        {t("app.fbRatingBadge", { rating: entry.fu.rating })}
                                      </span>
                                    )}
                                    {entry.fu.has_diagnostic_log && (
                                      <span style={{ fontSize: 10.5, color: "var(--accent-text)" }}>
                                        · {t("app.fbFollowupLogAttached")}
                                      </span>
                                    )}
                                    {(entry.fu.screenshot_count ?? 0) > 0 && (
                                      <span style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                                        · {t("app.fbFollowupShotsAttached", { count: entry.fu.screenshot_count ?? 0 })}
                                      </span>
                                    )}
                                    <span style={{ fontSize: 10.5, color: "var(--text-muted)", marginLeft: "auto" }}>
                                      {new Date(entry.fu.created_at_ms).toLocaleString()}
                                    </span>
                                  </div>
                                  <div style={{ whiteSpace: "pre-wrap" }}>{entry.fu.body_text}</div>
                                </div>
                              )
                            )}
                          </div>
                        ) : (
                          <div style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
                            {t("app.fbWaitingReplyHint")}
                          </div>
                        )}

                        <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap", paddingTop: 2 }}>
                          {isClosed ? (
                            <>
                              <Button
                                type="button"
                                variant="outline" size="sm"
                                style={{ height: 26, minHeight: 26, fontSize: 11.5, padding: "0 10px" }}
                                onClick={() => openFollowupComposer(item, "comment")}
                              >
                                {t("app.fbReviewBtn")}
                              </Button>
                              <Button
                                type="button"
                                size="sm"
                                style={{ height: 26, minHeight: 26, fontSize: 11.5, padding: "0 10px" }}
                                onClick={() => openFollowupComposer(item, "reopen")}
                              >
                                {t("app.fbReopenWithLogsBtn")}
                              </Button>
                            </>
                          ) : (
                            <Button
                              type="button"
                              variant="outline" size="sm"
                              style={{ height: 26, minHeight: 26, fontSize: 11.5, padding: "0 10px" }}
                              onClick={() => openFollowupComposer(item, "comment")}
                            >
                              {t("app.fbAddCommentBtn")}
                            </Button>
                          )}
                        </div>

                        {isComposingThis && activeFollowup && (
                          <form
                            onSubmit={(e) => void handleFollowupSubmit(e, item)}
                            onPaste={(e) => {
                              const pastedImages = extractClipboardImageFiles(e.clipboardData);
                              if (pastedImages.length > 0) {
                                e.preventDefault();
                                appendFollowupImageFiles(pastedImages);
                              }
                            }}
                            style={{
                              marginTop: 4,
                              padding: "10px",
                              borderRadius: 8,
                              background: "var(--bg-surface, rgba(0,0,0,0.22))",
                              border:
                                activeFollowup.mode === "reopen"
                                  ? "1px solid rgba(244,63,94,0.35)"
                                  : "1px solid var(--accent-border)",
                              display: "flex",
                              flexDirection: "column",
                              gap: 8,
                            }}
                          >
                            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
                              <span style={{ fontSize: 12, fontWeight: 700 }}>
                                {activeFollowup.mode === "reopen"
                                  ? t("app.fbComposerTitleReopen")
                                  : t("app.fbComposerTitleComment")}
                              </span>
                              {prevVer && (
                                <code style={{ fontSize: 10.5, color: "var(--accent-text)" }}>
                                  {t("app.fbComposerVersionJump", { next: appVersion, prev: prevVer })}
                                </code>
                              )}
                            </div>

                            {activeFollowup.mode === "comment" && isClosed && (
                              <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                                <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                                  {t("app.fbComposerRatingLabel")}:
                                </span>
                                {[1, 2, 3, 4, 5].map((star) => (
                                  <Button
                                    key={star}
                                    type="button"
                                    aria-pressed={fuRating === star} variant={fuRating === star ? "default" : "outline"} size="sm"
                                    onClick={() => setFuRating((prev) => (prev === star ? null : star))}
                                  >
                                    ★ {star}
                                  </Button>
                                ))}
                              </div>
                            )}

                            <Textarea
                              ref={fuTextareaRef}
                              rows={3}
                              required
                              value={fuText}
                              onChange={(e) => setFuText(e.target.value)}
                              placeholder={
                                activeFollowup.mode === "reopen"
                                  ? t("app.fbComposerPlaceholderReopen", { version: appVersion })
                                  : t("app.fbComposerPlaceholderComment")
                              }
                              style={{ resize: "vertical", minHeight: 72, padding: "7px 9px", lineHeight: 1.5 }}
                            />

                            {/* Optional Follow-up Screenshots */}
                            <div
                              onDragOver={(e) => {
                                e.preventDefault();
                                if (!fuDropActive) setFuDropActive(true);
                              }}
                              onDragLeave={(e) => {
                                if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
                                  setFuDropActive(false);
                                }
                              }}
                              onDrop={(e) => {
                                e.preventDefault();
                                e.stopPropagation();
                                setFuDropActive(false);
                                const files = Array.from(e.dataTransfer?.files ?? []);
                                appendFollowupImageFiles(files);
                              }}
                              style={{
                                padding: "8px 10px",
                                borderRadius: 8,
                                background: "var(--bg-elevated)",
                                border: fuDropActive
                                  ? "1px dashed var(--accent, var(--primary))"
                                  : "1px solid var(--border-subtle)",
                                display: "flex",
                                flexDirection: "column",
                                gap: 8,
                              }}
                            >
                              <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
                                <span style={{ fontSize: 11.5, color: "var(--text-secondary)", display: "inline-flex", alignItems: "center", gap: 6 }}>
                                  <span>{t("app.fbScreenshotsLabel")}</span>
                                  <code style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                                    {fuScreenshots.length}/{MAX_FEEDBACK_SCREENSHOTS}
                                  </code>
                                </span>
                                {fuScreenshots.length < MAX_FEEDBACK_SCREENSHOTS && (
                                  <Button
                                    type="button"
                                    variant="outline" size="sm"
                                    style={{ height: 24, minHeight: 24, fontSize: 11, padding: "0 8px" }}
                                    onClick={() => fuFileInputRef.current?.click()}
                                  >
                                    {t("app.fbAddScreenshotBtn")}
                                  </Button>
                                )}
                                <input
                                  ref={fuFileInputRef}
                                  type="file"
                                  accept="image/png,image/jpeg,image/webp,image/bmp,image/gif"
                                  multiple
                                  tabIndex={-1}
                                  aria-hidden="true"
                                  style={{
                                    position: "fixed",
                                    left: "50%",
                                    top: "50%",
                                    width: 1,
                                    height: 1,
                                    opacity: 0,
                                    pointerEvents: "none",
                                  }}
                                  onChange={(e) => {
                                    const files = Array.from(e.target.files ?? []);
                                    appendFollowupImageFiles(files);
                                    e.target.value = "";
                                  }}
                                />
                              </div>
                              {fuScreenshots.length > 0 && (
                                <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                                  {fuScreenshots.map((shot, idx) => (
                                    <div
                                      key={idx}
                                      style={{
                                        position: "relative",
                                        width: 84,
                                        height: 64,
                                        borderRadius: 7,
                                        overflow: "hidden",
                                        border: "1px solid var(--border-subtle)",
                                        background: "#000",
                                      }}
                                    >
                                      <img
                                        src={shot.data_base64}
                                        alt={shot.file_name}
                                        style={{ width: "100%", height: "100%", objectFit: "cover" }}
                                      />
                                      <Button
                                        type="button"
                                        aria-label={t("desk.removeScreenshot") + " " + (idx + 1)}
                                        size="icon-xs"
                                        variant="default"
                                        className="absolute top-0.5 right-0.5"
                                        onClick={() => setFuScreenshots((prev) => prev.filter((_, i) => i !== idx))}
                                      >
                                        ×
                                      </Button>
                                    </div>
                                  ))}
                                </div>
                              )}
                            </div>

                            <div style={{ display: "flex", flexDirection: "column", gap: 6, fontSize: 11.5 }}>
                              <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, cursor: "pointer" }}>
                                <span style={{ display: "flex", alignItems: "center", gap: 6 }}>
                                  <Checkbox
                                    checked={fuConsentVersion}
                                    onCheckedChange={(checked) => setFuConsentVersion(checked === true)}
                                  />
                                  <span>{t("app.fbConsentVersion")}</span>
                                </span>
                                <code style={{ fontSize: 10.5, color: "var(--text-muted)" }}>v{appVersion}</code>
                              </label>

                              <label style={{ display: "flex", alignItems: "center", gap: 6, cursor: "pointer" }}>
                                <Checkbox
                                  checked={fuConsentSystem}
                                  onCheckedChange={(checked) => setFuConsentSystem(checked === true)}
                                />
                                <span>{t("app.fbConsentSystem")}</span>
                              </label>

                              <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                                <label style={{ display: "flex", alignItems: "center", gap: 6, cursor: "pointer" }}>
                                  <Checkbox
                                    checked={fuConsentLogs}
                                    onCheckedChange={(checked) => setFuConsentLogs(checked === true)}
                                  />
                                  <span>{t("app.fbConsentLogs")}</span>
                                </label>
                                <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap", paddingLeft: 20 }}>
                                  <code style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                                    {t("app.fbConsentLogsMeta", {
                                      lines: logSnapshot?.total_lines ?? 0,
                                      alerts: logSnapshot?.warn_error_count ?? 0,
                                    })}
                                  </code>
                                  <Button
                                    type="button"
                                    variant="outline" size="sm"
                                    style={{ height: 22, minHeight: 22, fontSize: 10.5, padding: "0 7px" }}
                                    onClick={() => {
                                      if (!logSnapshot) void refreshDiagSnapshot(false);
                                      setFuShowLogPreview((v) => !v);
                                    }}
                                  >
                                    {fuShowLogPreview ? t("app.fbHideLogsBtn") : t("app.fbPreviewLogsBtn")}
                                  </Button>
                                </div>
                                {fuShowLogPreview && (
                                  <pre
                                    style={{
                                      margin: "2px 0 0 20px",
                                      padding: "6px 8px",
                                      maxHeight: 120,
                                      overflow: "auto",
                                      borderRadius: 6,
                                      background: "var(--bg-elevated)",
                                      border: "1px solid var(--border-subtle)",
                                      fontSize: 10,
                                      lineHeight: 1.4,
                                      whiteSpace: "pre-wrap",
                                      wordBreak: "break-all",
                                    }}
                                  >
                                    {logSnapshot?.log_text || "—"}
                                  </pre>
                                )}
                              </div>

                              {connectedHosts.length > 0 && (
                                <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                                  <label style={{ display: "flex", alignItems: "flex-start", gap: 6, cursor: "pointer" }}>
                                    <Checkbox
                                      style={{ marginTop: 2 }}
                                      checked={fuConsentRemoteHostLogs}
                                      onCheckedChange={(checked) => {
                                        const next = checked === true;
                                        setFuConsentRemoteHostLogs(next);
                                        if (next && selectedRemoteHostId) {
                                          void loadRemoteHostLogSummary(selectedRemoteHostId);
                                        }
                                      }}
                                    />
                                    <span style={{ flex: 1, lineHeight: 1.4 }}>
                                      {t("app.fbRemoteHostConsentLabel")}
                                    </span>
                                  </label>
                                  <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap", paddingLeft: 20 }}>
                                    {connectedHosts.length > 1 ? (
                                      <KrSelect
                                        className="kr-input"
                                        ariaLabel={t("app.fbRemoteHostSelectLabel")}
                                        style={{ minWidth: 150, maxWidth: 240, height: 22, fontSize: 10.5 }}
                                        value={selectedRemoteHostId}
                                        onChange={(nextId) => {
                                          setSelectedRemoteHostId(nextId);
                                          setRemoteLogError(null);
                                          if (fuConsentRemoteHostLogs) {
                                            void loadRemoteHostLogSummary(nextId);
                                          }
                                        }}
                                        options={connectedHosts.map((h) => ({
                                          value: h.host_id,
                                          label: `${h.host_name} (${h.host_platform})`,
                                        }))}
                                      />
                                    ) : (
                                      selectedRemoteHost && (
                                        <code style={{ fontSize: 10, color: "var(--text-secondary)" }}>
                                          {selectedRemoteHost.host_name} · {selectedRemoteHost.host_platform}
                                        </code>
                                      )
                                    )}
                                    {fuConsentRemoteHostLogs && activeRemoteSummary && (
                                      <code style={{ fontSize: 10, color: "var(--text-muted)" }}>
                                        {t("app.fbRemoteHostMeta", {
                                          env: `${activeRemoteSummary.host_os}/${activeRemoteSummary.host_arch} v${activeRemoteSummary.host_version}`,
                                          lines: activeRemoteSummary.total_lines,
                                          alerts: activeRemoteSummary.warn_error_count,
                                        })}
                                      </code>
                                    )}
                                    {fuConsentRemoteHostLogs && (
                                      <>
                                        <Button
                                          type="button"
                                          variant="outline"
                                          size="sm"
                                          disabled={!activeRemoteSummary}
                                          style={{ height: 22, minHeight: 22, fontSize: 10.5, padding: "0 7px" }}
                                          onClick={() => setFuShowRemoteLogPreview((v) => !v)}
                                        >
                                          {fuShowRemoteLogPreview
                                            ? t("app.fbHideLogsBtn")
                                            : t("app.fbPreviewLogsBtn")}
                                        </Button>
                                        <Button
                                          type="button"
                                          variant="outline"
                                          size="sm"
                                          disabled={remoteLogLoading}
                                          style={{ height: 22, minHeight: 22, fontSize: 10.5, padding: "0 7px" }}
                                          onClick={() =>
                                            void loadRemoteHostLogSummary(selectedRemoteHostId, true)
                                          }
                                        >
                                          {t("app.fbRemoteHostRefreshBtn")}
                                        </Button>
                                      </>
                                    )}
                                  </div>
                                  {fuConsentRemoteHostLogs && remoteLogLoading && (
                                    <span style={{ fontSize: 10, color: "var(--text-muted)", paddingLeft: 20 }}>
                                      {t("app.fbRemoteHostLoading")}
                                    </span>
                                  )}
                                  {fuConsentRemoteHostLogs && remoteLogError && (
                                    <span style={{ fontSize: 10, color: "#fb7185", paddingLeft: 20 }}>
                                      {remoteLogError}
                                    </span>
                                  )}
                                  {fuConsentRemoteHostLogs && fuShowRemoteLogPreview && activeRemoteSummary && (
                                    <pre
                                      style={{
                                        margin: "2px 0 0 20px",
                                        padding: "6px 8px",
                                        maxHeight: 120,
                                        overflow: "auto",
                                        borderRadius: 6,
                                        background: "var(--bg-elevated)",
                                        border: "1px solid var(--border-subtle)",
                                        fontSize: 10,
                                        lineHeight: 1.4,
                                        whiteSpace: "pre-wrap",
                                        wordBreak: "break-all",
                                      }}
                                    >
                                      {activeRemoteSummary.log_text || "—"}
                                    </pre>
                                  )}
                                </div>
                              )}

                            </div>

                            <div style={{ display: "flex", justifyContent: "flex-end", gap: 6 }}>
                              <Button
                                type="button"
                                variant="outline" size="sm"
                                style={{ height: 28, minHeight: 28, fontSize: 11.5 }}
                                onClick={() => setActiveFollowup(null)}
                              >
                                {t("app.cancel")}
                              </Button>
                              <Button
                                type="submit"
                                size="sm"
                                style={{ height: 28, minHeight: 28, fontSize: 11.5 }}
                                disabled={fuSubmitting || fuText.trim().length < 2}
                              >
                                {fuSubmitting
                                  ? t("app.fbComposerSubmitting")
                                  : activeFollowup.mode === "reopen"
                                  ? t("app.fbComposerSubmitReopen")
                                  : t("app.fbComposerSubmitComment")}
                              </Button>
                            </div>
                          </form>
                        )}
                        </div>
                      </CollapsibleContent>
                    </Collapsible>
                  );
                })
              )}
            </div>
          )}
          </TabsContent>
          {tab === "feedback" && (
            <div className="shrink-0" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              {submitError && (
                <div
                  role="alert"
                  style={{
                    margin: "0 14px",
                    padding: "7px 10px",
                    borderRadius: 7,
                    background: "rgba(239, 68, 68, 0.12)",
                    border: "1px solid rgba(239, 68, 68, 0.35)",
                    color: "#f87171",
                    fontSize: 12,
                    lineHeight: 1.4,
                    wordBreak: "break-word",
                  }}
                >
                  {submitError}
                </div>
              )}
              <div className="ku-feedback-footer">
                <Button type="button" variant="outline" size="sm" onClick={onClose}>
                  {t("app.cancel")}
                </Button>
                <Button
                  type="submit"
                  form={feedbackFormId}
                  size="sm"
                  disabled={submitting || description.trim().length < 4}
                >
                  {submitting ? t("app.fbSubmittingBtn") : t("app.fbSubmitBtn")}
                </Button>
              </div>
            </div>
          )}
        </Tabs>
      </Card>
    </div>
  );
}
