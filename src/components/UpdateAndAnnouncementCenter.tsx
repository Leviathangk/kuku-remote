import { DecisionDialog } from "./DecisionDialog";
import { ManualRollbackDialog } from "./OtaRollbackFeedbackDialog";
import { Bell, Download, ExternalLink, History, RotateCcw } from "lucide-react";
import { getAnnouncementContent } from "../utils/announcement";
import { FORCE_OFFICIAL_UPDATE_EVENT, isForceOfficialUpdateError } from "../utils/errorLocalizer";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Switch } from "@/components/ui/switch";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  fetchPublicReleaseHistory,
  getOtaRollbackStatus,
  isAndroidClient,
  isIosClient,
  listenHostEvent,
  remoteApi,
  type PublicReleaseHistoryItem,
} from "../api/remote";
import {
  beginAppUpdateRun,
  failAppUpdateRun,
  finishAppUpdateRun,
  hydrateAppUpdateProgressStore,
  useAppUpdateProgressStore,
} from "../utils/appUpdateProgressStore";
import {
  clearLastStartupUpdatePrompt,
  clearSkippedUpdateVersion,
  isUpdateVersionSkipped,
  loadLastStartupUpdatePromptAtMs,
  loadSkippedUpdateVersion,
  normalizeUpdateVersionTag,
  recordStartupUpdatePromptShown,
  saveSkippedUpdateVersion,
  shouldSuppressStartupUpdatePrompt,
  SKIPPED_UPDATE_VERSION_EVENT,
} from "../utils/skippedUpdateVersion";
import { isStorePluginChannel } from "../plugins/pluginRegistry";
import type {
  AppUpdateCheckView,
  AppUpdateProgressEvent,
  BuildFlavorInfo,
  ClientAnnouncementItem,
  OtaRollbackStatusView,
  PersistedOtaFailure,
  PublicChangelogEntry,
  UiPreferencesView,
} from "../types/remote";

const READ_IDS_STORAGE_KEY = "kuku_remote_read_announcements_v1";
const READ_SYNC_EVENT = "kuku-announcements-read-changed";

export function loadReadAnnouncementIds(): Set<string> {
  try {
    const raw = window.localStorage.getItem(READ_IDS_STORAGE_KEY);
    if (!raw) return new Set();
    const arr = JSON.parse(raw);
    if (!Array.isArray(arr)) return new Set();
    return new Set(arr.filter((v): v is string => typeof v === "string"));
  } catch {
    return new Set();
  }
}

export function markAnnouncementIdsRead(ids: string[]) {
  if (ids.length === 0) return;
  const cur = loadReadAnnouncementIds();
  for (const id of ids) {
    cur.add(id);
  }
  try {
    window.localStorage.setItem(READ_IDS_STORAGE_KEY, JSON.stringify(Array.from(cur).slice(-300)));
  } catch {
    // ignore storage errors
  }
  window.dispatchEvent(new CustomEvent(READ_SYNC_EVENT));
}

function normalizeVersionTag(v: string | undefined | null): string {
  return normalizeUpdateVersionTag(v);
}

function isIosExternalUpdateInfo(info: AppUpdateCheckView | null | undefined): boolean {
  return Boolean(
    info &&
      info.update_mode !== "ui_hot" &&
      info.update_mode !== "core_silent" &&
      (info.platform_slot === "ios" || isIosClient())
  );
}

function isNativeCoreCatchupUpdate(
  info: AppUpdateCheckView | null | undefined,
  displayVersion?: string
): boolean {
  if (!info?.has_update || info.update_mode === "ui_hot") return false;
  const nat = normalizeVersionTag(info.native_version || "");
  const lat = normalizeVersionTag(info.latest_version || "");
  const ui = normalizeVersionTag(
    info.active_ui_version || displayVersion || info.current_version || ""
  );
  return Boolean(nat && lat && nat !== lat && ui === lat);
}

function formatBytesSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0.0 MB";
  if (bytes < 1024 * 1024) {
    return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function formatSpeedPerSec(bps: number): string {
  if (!Number.isFinite(bps) || bps <= 0) return "";
  if (bps >= 1024 * 1024) {
    return `${(bps / (1024 * 1024)).toFixed(2)} MB/s`;
  }
  return `${Math.max(1, Math.round(bps / 1024))} KB/s`;
}

export function useAppUpdateProgress(targetVersion?: string | null) {
  const { progress } = useAppUpdateProgressStore(targetVersion);
  return [progress] as const;
}

export function useResolvedTargetChangelog(updateInfo: AppUpdateCheckView | null) {
  const [fallbackEntry, setFallbackEntry] = useState<PublicChangelogEntry | null>(null);

  useEffect(() => {
    if (!updateInfo?.has_update) {
      setFallbackEntry(null);
      return;
    }
    if (updateInfo.target_changelog) {
      setFallbackEntry(null);
      return;
    }
    let cancelled = false;
    const targetNorm = normalizeVersionTag(updateInfo.latest_version);
    void remoteApi
      .fetchAppChangelogs()
      .then((list) => {
        if (cancelled || !Array.isArray(list)) return;
        const matched =
          list.find((item) => normalizeVersionTag(item.version) === targetNorm) ?? null;
        setFallbackEntry(matched);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [updateInfo?.has_update, updateInfo?.latest_version, updateInfo?.target_changelog]);

  return updateInfo?.target_changelog ?? fallbackEntry;
}

function PersistedOtaFailureBox({
  failure,
  detailFallback,
  t,
}: {
  failure: PersistedOtaFailure | null;
  detailFallback?: string | null;
  t: (key: string, params?: Record<string, string | number>) => string;
}) {
  const primaryError =
    failure?.error?.trim() || detailFallback?.trim() || t("proHome.updStageError");
  const mirrorErrors = failure?.mirror_errors ?? [];
  return (
    <div
      style={{
        padding: "10px 12px",
        borderRadius: 9,
        background: "var(--bg-elevated)",
        border: "1px solid var(--danger-border)",
        display: "flex",
        flexDirection: "column",
        gap: 6,
      }}
    >
      {failure?.version && (
        <div style={{ fontSize: 12, fontWeight: 700, color: "var(--danger-text)" }}>
          {t("proHome.updPersistedFailureTitle", { version: failure.version })}
        </div>
      )}
      <div style={{ fontSize: 12, color: "var(--danger-text)", wordBreak: "break-word" }}>
        {primaryError}
      </div>
      {mirrorErrors.length > 0 && (
        <div
          style={{
            fontSize: 11,
            color: "var(--text-secondary)",
            lineHeight: 1.45,
            display: "flex",
            flexDirection: "column",
            gap: 2,
          }}
        >
          <span style={{ fontWeight: 600 }}>
            {t("proHome.updMirrorFailuresLabel", { count: mirrorErrors.length })}
          </span>
          <ul style={{ margin: 0, paddingLeft: 16 }}>
            {mirrorErrors.slice(0, 4).map((mErr, idx) => (
              <li key={idx} style={{ wordBreak: "break-word" }}>
                {mErr}
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}

function UpdateReleaseNotesAndProgress({
  updateInfo,
  changelog,
  progress,
  lastFailure = null,
  installing,
  isZh,
  t,
}: {
  updateInfo: AppUpdateCheckView;
  changelog: PublicChangelogEntry | null;
  progress: AppUpdateProgressEvent | null;
  lastFailure?: PersistedOtaFailure | null;
  installing: boolean;
  isZh: boolean;
  t: (key: string, params?: Record<string, string | number>) => string;
}) {
  const notesTitle = changelog
    ? (isZh ? changelog.title_zh || changelog.title_en : changelog.title_en || changelog.title_zh)
    : "";
  const notesItems = changelog
    ? isZh
      ? changelog.items_zh && changelog.items_zh.length > 0
        ? changelog.items_zh
        : changelog.items_en
      : changelog.items_en && changelog.items_en.length > 0
      ? changelog.items_en
      : changelog.items_zh
    : [];

  const hasError =
    progress?.stage === "error" ||
    (!installing && lastFailure != null && progress?.stage !== "done");

  const showProgress =
    installing ||
    hasError ||
    (progress != null &&
      (progress.stage === "downloading" ||
        progress.stage === "verifying" ||
        progress.stage === "applying" ||
        progress.stage === "error"));

  const pct = progress
    ? Math.min(
        100,
        Math.max(
          0,
          Math.round(
            progress.percent > 0
              ? progress.percent
              : progress.total_bytes > 0
              ? (progress.downloaded_bytes / progress.total_bytes) * 100
              : progress.stage === "verifying"
              ? 96
              : progress.stage === "applying" || progress.stage === "done"
              ? 100
              : 0
          )
        )
      )
    : 0;

  const stageLabel = hasError
    ? lastFailure?.error?.trim() || progress?.detail?.trim() || t("proHome.updStageError")
    : !progress
    ? t("proHome.updStageDownloading")
    : progress.stage === "verifying"
    ? t("proHome.updStageVerifying")
    : progress.stage === "applying"
    ? t("proHome.updStageApplying")
    : progress.stage === "done"
    ? t("proHome.updStageDone")
    : t("proHome.updStageDownloading");

  const totalBytes = progress?.total_bytes || updateInfo.file_size_bytes || 0;
  const dlBytes = progress?.downloaded_bytes || 0;
  const speedStr = progress ? formatSpeedPerSec(progress.speed_bps) : "";
  const mirrorErrors = hasError ? lastFailure?.mirror_errors ?? [] : [];

  return (
    <>
      {changelog && (notesTitle || (notesItems && notesItems.length > 0)) && (
        <div
          style={{
            padding: "10px 12px",
            borderRadius: 9,
            background: "var(--bg-elevated)",
            border: "1px solid var(--border-subtle)",
            display: "flex",
            flexDirection: "column",
            gap: 5,
            maxHeight: 180,
            overflowY: "auto",
          }}
        >
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
            <span style={{ fontSize: 12, fontWeight: 700, color: "var(--text-strong)" }}>
              {t("proHome.updReleaseNotesHeading")}
              {notesTitle ? ` · ${notesTitle}` : ""}
            </span>
            {changelog.date && (
              <span style={{ fontSize: 11, color: "var(--text-muted)", flexShrink: 0 }}>
                {changelog.date}
              </span>
            )}
          </div>
          {notesItems && notesItems.length > 0 && (
            <ul
              style={{
                margin: 0,
                paddingLeft: 18,
                fontSize: 12,
                color: "var(--text-secondary)",
                lineHeight: 1.55,
              }}
            >
              {notesItems.map((line, idx) => (
                <li key={idx}>{line}</li>
              ))}
            </ul>
          )}
        </div>
      )}

      {showProgress && (
          <div
            style={{
              padding: "10px 12px",
              borderRadius: 9,
              background: "var(--bg-elevated)",
              border: `1px solid ${
                hasError ? "var(--danger-border)" : "var(--accent-border)"
              }`,
              display: "flex",
              flexDirection: "column",
              gap: 6,
            }}
          >
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 8,
                fontSize: 12,
              }}
            >
              <span
                style={{
                  fontWeight: 600,
                  color: hasError ? "var(--danger-text)" : "var(--text-strong)",
                  wordBreak: "break-word",
                }}
              >
                {stageLabel}
              </span>
              <span
                style={{
                  fontWeight: 700,
                  color: "var(--accent-text)",
                  fontVariantNumeric: "tabular-nums",
                  flexShrink: 0,
                }}
              >
                {pct}%
              </span>
            </div>

            <div
              role="progressbar"
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={pct}
              style={{
                width: "100%",
                height: 7,
                borderRadius: 999,
                background: "rgba(148, 163, 184, 0.2)",
                overflow: "hidden",
              }}
            >
              <div
                style={{
                  width: `${Math.max(progress ? pct : 8, pct)}%`,
                  height: "100%",
                  borderRadius: 999,
                  background: hasError ? "#ef4444" : "var(--accent-btn-grad)",
                  transition: "width 0.16s ease",
                }}
              />
            </div>

            {mirrorErrors.length > 0 && (
              <div
                style={{
                  fontSize: 11,
                  color: "var(--text-secondary)",
                  lineHeight: 1.45,
                  display: "flex",
                  flexDirection: "column",
                  gap: 2,
                }}
              >
                <span style={{ fontWeight: 600 }}>
                  {t("proHome.updMirrorFailuresLabel", { count: mirrorErrors.length })}
                </span>
                <ul style={{ margin: 0, paddingLeft: 16 }}>
                  {mirrorErrors.slice(0, 4).map((mErr, idx) => (
                    <li key={idx} style={{ wordBreak: "break-word" }}>
                      {mErr}
                    </li>
                  ))}
                </ul>
              </div>
            )}

            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 8,
                fontSize: 11,
                color: "var(--text-muted)",
                fontVariantNumeric: "tabular-nums",
              }}
            >
              <span>
                {totalBytes > 0
                  ? `${formatBytesSize(dlBytes)} / ${formatBytesSize(totalBytes)}`
                  : dlBytes > 0
                  ? formatBytesSize(dlBytes)
                  : ""}
              </span>
              <span style={{ display: "flex", alignItems: "center", gap: 8 }}>
                {speedStr && <span>{speedStr}</span>}
                {updateInfo.download_url &&
                  updateInfo.update_mode !== "ui_hot" &&
                  updateInfo.update_mode !== "core_silent" &&
                  (hasError || (installing && dlBytes === 0)) && (
                    <Button variant="outline" size="sm"
                      type="button"
                      className="kr-btn"
                      style={{ height: 22, minHeight: 22, padding: "0 8px", fontSize: 11 }}
                      onClick={() => void remoteApi.openExternalUrl(updateInfo.download_url)}
                    >
                      {t("proHome.updBrowserDownloadBtn")}
                    </Button>
                  )}
              </span>
            </div>
          </div>
      )}
    </>
  );
}

let sharedAnnouncementsCache: ClientAnnouncementItem[] | null = null;
let sharedAnnouncementsFetchedAt = 0;
let sharedAnnouncementsInflight: Promise<ClientAnnouncementItem[]> | null = null;
const ANNOUNCEMENTS_SYNC_EVENT = "kuku-official-announcements-data";

async function fetchAnnouncementsShared(force = false): Promise<ClientAnnouncementItem[]> {
  const now = Date.now();
  if (!force && sharedAnnouncementsCache && now - sharedAnnouncementsFetchedAt < 30_000) {
    return sharedAnnouncementsCache;
  }
  if (!sharedAnnouncementsInflight) {
    sharedAnnouncementsInflight = remoteApi
      .fetchOfficialAnnouncements()
      .then((list) => {
        sharedAnnouncementsCache = list;
        sharedAnnouncementsFetchedAt = Date.now();
        if (typeof window !== "undefined") {
          window.dispatchEvent(new CustomEvent(ANNOUNCEMENTS_SYNC_EVENT));
        }
        return list;
      })
      .finally(() => {
        sharedAnnouncementsInflight = null;
      });
  }
  return sharedAnnouncementsInflight;
}

export function useOfficialAnnouncementsState(enabled = true) {
  const [items, setItems] = useState<ClientAnnouncementItem[]>(() => sharedAnnouncementsCache ?? []);
  const [readIds, setReadIds] = useState<Set<string>>(() => loadReadAnnouncementIds());
  const [loading, setLoading] = useState(false);
  const [failed, setFailed] = useState(false);

  const refresh = useCallback(async (force = true) => {
    setLoading(true);
    setFailed(false);
    try {
      const list = await fetchAnnouncementsShared(force);
      setItems(list);
    } catch {
      // Keep the old list visible but retry on the next open, even within its TTL.
      sharedAnnouncementsFetchedAt = 0;
      setFailed(true);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (!enabled) return;
    void refresh(false);
    const onSync = () => setReadIds(loadReadAnnouncementIds());
    const onDataSync = () => {
      if (sharedAnnouncementsCache) setItems(sharedAnnouncementsCache);
    };
    window.addEventListener(READ_SYNC_EVENT, onSync);
    window.addEventListener(ANNOUNCEMENTS_SYNC_EVENT, onDataSync);
    window.addEventListener("storage", onSync);
    return () => {
      window.removeEventListener(READ_SYNC_EVENT, onSync);
      window.removeEventListener(ANNOUNCEMENTS_SYNC_EVENT, onDataSync);
      window.removeEventListener("storage", onSync);
    };
  }, [enabled, refresh]);

  const unreadCount = items.filter((a) => !readIds.has(a.id)).length;

  return {
    items,
    readIds,
    unreadCount,
    loading,
    failed,
    refresh,
    markRead: (id: string) => markAnnouncementIdsRead([id]),
    markAllRead: () => markAnnouncementIdsRead(items.map((a) => a.id)),
  };
}

const PENDING_UI_HOT_TOAST_VER_KEY = "kuku_pending_ui_hot_toast_ver";

function triggerUiHotReload(version: string) {
  try {
    window.localStorage.setItem(PENDING_UI_HOT_TOAST_VER_KEY, version);
  } catch {
    // ignore storage errors
  }
  window.location.reload();
}

async function checkSessionActiveForUiHot(hasActiveRemoteSession?: boolean): Promise<boolean> {
  if (hasActiveRemoteSession) return true;
  try {
    const [hosts, agentStatus] = await Promise.all([
      remoteApi.listConnectedHosts(),
      remoteApi.getAgentHostStatus(),
    ]);
    return (
      hosts.some((h) => h.connected) ||
      (agentStatus?.active_controllers?.length ?? 0) > 0
    );
  } catch {
    return true;
  }
}

function UiHotReadyReloadBanner({
  version,
  t,
  onLater,
  onReloadNow,
}: {
  version: string;
  t: (key: string, params?: Record<string, string | number>) => string;
  onLater: () => void;
  onReloadNow: () => void;
}) {
  return (
    <div
      style={{
        padding: "10px 12px",
        borderRadius: 9,
        background: "rgba(34, 197, 94, 0.12)",
        border: "1px solid rgba(34, 197, 94, 0.38)",
        display: "flex",
        alignItems: "center",
        justifyContent: "space-between",
        gap: 10,
        flexWrap: "wrap",
      }}
    >
      <div style={{ display: "flex", flexDirection: "column", gap: 2, minWidth: 0 }}>
        <span style={{ fontSize: 12.5, fontWeight: 700, color: "var(--online-text)" }}>
          {t("proHome.updUiHotReadyTitle", { version })}
        </span>
        <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
          {t("proHome.updUiHotReadyDesc")}
        </span>
      </div>
      <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
        <Button variant="outline" size="sm"
          type="button"
          className="kr-btn"
          style={{ height: 28, minHeight: 28, fontSize: 11.5, padding: "0 10px" }}
          onClick={onLater}
        >
          {t("proHome.updReloadLaterBtn")}
        </Button>
        <Button variant="default" size="sm"
          type="button"
          className="kr-btn primary"
          style={{ height: 28, minHeight: 28, fontSize: 11.5, padding: "0 10px" }}
          onClick={onReloadNow}
        >
          {t("proHome.updReloadNowBtn")}
        </Button>
      </div>
    </div>
  );
}

export function StartupUpdateAndAnnouncementPopups({
  enabled,
  centerOpen,
  language,
  t,
  onShowToast,
  hasActiveRemoteSession = false,
  cloudError = null,
}: {
  enabled: boolean;
  centerOpen: boolean;
  language: string;
  t: (key: string, params?: Record<string, string | number>) => string;
  onShowToast: (msg: string) => void;
  hasActiveRemoteSession?: boolean;
  cloudError?: string | null;
}) {
  const isZh = language.toLowerCase().startsWith("zh");
  const [updatePrompt, setUpdatePrompt] = useState<AppUpdateCheckView | null>(null);
  const [forcedOfficialUpdate, setForcedOfficialUpdate] = useState(false);
  const [installingUpdate, setInstallingUpdate] = useState(false);
  const [dismissedUpdateVer, setDismissedUpdateVer] = useState<string | null>(null);
  const [pendingUiHotVersion, setPendingUiHotVersion] = useState<string | null>(null);
  const {
    inFlight: storeInFlight,
    progress,
    lastFailure,
  } = useAppUpdateProgressStore(updatePrompt?.latest_version);
  const effectiveInstallingUpdate = installingUpdate || storeInFlight;
  const resolvedChangelog = useResolvedTargetChangelog(updatePrompt);

  const [popupItem, setPopupItem] = useState<ClientAnnouncementItem | null>(null);
  const [sessionDismissedIds, setSessionDismissedIds] = useState<Set<string>>(() => new Set());
  const [visitedCenter, setVisitedCenter] = useState(false);
  const [autoUpdateEnabled, setAutoUpdateEnabled] = useState(false);
  const autoUpdateAttemptedRef = useRef<Set<string>>(new Set());

  useEffect(() => {
    let active = true;
    void remoteApi
      .getUiPreferences()
      .then((prefs) => {
        if (active && typeof prefs?.auto_update_enabled === "boolean") {
          setAutoUpdateEnabled(prefs.auto_update_enabled);
        }
      })
      .catch(() => {});
    let unlisten: (() => void) | undefined;
    void listenHostEvent<UiPreferencesView>("kuku-ui-preferences-updated", (ev) => {
      if (typeof ev.payload?.auto_update_enabled === "boolean") {
        setAutoUpdateEnabled(ev.payload.auto_update_enabled);
      }
    }).then((fn) => {
      if (active) unlisten = fn;
      else fn();
    });
    return () => {
      active = false;
      unlisten?.();
    };
  }, []);

  const hasActiveRemoteSessionRef = useRef(hasActiveRemoteSession);
  hasActiveRemoteSessionRef.current = hasActiveRemoteSession;

  const triggerUpdateInstall = useCallback(
    (target: AppUpdateCheckView, isAuto = false) => {
      beginAppUpdateRun();
      setInstallingUpdate(true);
      void remoteApi
        .downloadAndInstallAppUpdate()
        .then((res) => {
          finishAppUpdateRun();
          void hydrateAppUpdateProgressStore();
          if (res.startsWith("ui_hot_applied:")) {
            const ver = res.slice("ui_hot_applied:".length);
            setDismissedUpdateVer(target.latest_version);
            void checkSessionActiveForUiHot(hasActiveRemoteSessionRef.current).then(
              (sessionActive) => {
                if (sessionActive) {
                  setPendingUiHotVersion(ver);
                  onShowToast(t("proHome.updUiHotReadyToast", { version: ver }));
                } else {
                  onShowToast(t("updateCenter.uiHotStagingReloading", { version: ver }));
                  window.setTimeout(() => triggerUiHotReload(ver), 350);
                }
              }
            );
            return;
          }
          if (res.startsWith("core_restarting:")) {
            const ver = res.slice("core_restarting:".length);
            onShowToast(t("proHome.updCoreRestartToast", { version: ver }));
            setDismissedUpdateVer(target.latest_version);
            return;
          }
          if (res.startsWith("external_opened:") || res.startsWith("external:")) {
            if (!isAuto) {
              onShowToast(t("proHome.updExternalOpenedToast"));
            }
            setDismissedUpdateVer(target.latest_version);
            return;
          }
          onShowToast(
            t("proHome.updLaunchedToast", {
              info: res.replace(/^(?:external(?:_opened)?|installer_silent):/, ""),
            })
          );
          setDismissedUpdateVer(target.latest_version);
        })
        .catch((e) => {
          const msg = String(e);
          failAppUpdateRun(target.latest_version, msg);
          void hydrateAppUpdateProgressStore();
          if (!isAuto) {
            onShowToast(msg);
          }
        })
        .finally(() => {
          setInstallingUpdate(false);
        });
    },
    [onShowToast, t]
  );

  const openForcedOfficialUpdatePrompt = useCallback(() => {
    void remoteApi
      .forceOfficialUpdateCheck()
      .catch(() => remoteApi.checkAppUpdate().catch(() => null))
      .then((info) => {
        if (!info || !info.has_update || !info.download_url) return;
        setForcedOfficialUpdate(true);
        setDismissedUpdateVer(null);
        setUpdatePrompt(info);
      });
  }, []);

  useEffect(() => {
    if (typeof window === "undefined") return;
    const onForce = () => openForcedOfficialUpdatePrompt();
    window.addEventListener(FORCE_OFFICIAL_UPDATE_EVENT, onForce);
    return () => window.removeEventListener(FORCE_OFFICIAL_UPDATE_EVENT, onForce);
  }, [openForcedOfficialUpdatePrompt]);

  useEffect(() => {
    if (cloudError && isForceOfficialUpdateError(cloudError)) {
      openForcedOfficialUpdatePrompt();
    }
  }, [cloudError, openForcedOfficialUpdatePrompt]);

  // A late startup response must not reopen a notice on top of the reader
  // or immediately after it closes. Only explicit acknowledgement persists.
  useEffect(() => {
    if (centerOpen) setVisitedCenter(true);
  }, [centerOpen]);

  useEffect(() => {
    if (!enabled) return;
    let cancelled = false;

    void Promise.all([
      remoteApi.checkAppUpdate().catch(() => null),
      getOtaRollbackStatus().catch(() => null),
      remoteApi.getUiPreferences().catch(() => null),
    ]).then(([info, rb, prefs]) => {
      if (cancelled || !info) return;
      const skippedVersion = loadSkippedUpdateVersion();
      if (!info.has_update) {
        if (isUpdateVersionSkipped(info.current_version, skippedVersion)) {
          clearSkippedUpdateVersion();
        }
        return;
      }
      const suppressed = shouldSuppressStartupUpdatePrompt({
        latestVersion: info.latest_version,
        skippedVersion,
        rollbackSuppressedVersions: rb?.suppressedVersions,
        forcedOfficialUpdate: false,
        updateChannel: isStorePluginChannel() ? "stable" : (prefs?.update_channel ?? "stable"),
        updatePromptMode: prefs?.update_prompt_mode ?? "normal",
        isMajorBaselineUpdate: Boolean(info.is_major_baseline_update),
        lastPromptShownAtMs: loadLastStartupUpdatePromptAtMs(),
      });
      if (!suppressed) {
        recordStartupUpdatePromptShown(info.latest_version);
        setUpdatePrompt(info);
      }
    });

    void fetchAnnouncementsShared()
      .then((list) => {
        if (cancelled) return;
        const readSet = loadReadAnnouncementIds();
        const candidate = list.find((a) => a.popup_on_launch && !readSet.has(a.id));
        if (candidate) {
          setPopupItem(candidate);
        }
      })
      .catch(() => {});

    return () => {
      cancelled = true;
    };
  }, [enabled]);

  useEffect(() => {
    if (
      !enabled ||
      !autoUpdateEnabled ||
      forcedOfficialUpdate ||
      hasActiveRemoteSession ||
      effectiveInstallingUpdate ||
      !updatePrompt?.has_update ||
      isIosExternalUpdateInfo(updatePrompt)
    ) {
      return;
    }
    const normVer = normalizeVersionTag(updatePrompt.latest_version);
    if (!normVer || autoUpdateAttemptedRef.current.has(normVer)) return;
    const guardKey = `kuku_auto_update_attempted:${normVer}`;
    try {
      if (window.sessionStorage.getItem(guardKey) === "1") {
        autoUpdateAttemptedRef.current.add(normVer);
        return;
      }
      window.sessionStorage.setItem(guardKey, "1");
    } catch {
      // ignore sessionStorage errors
    }
    autoUpdateAttemptedRef.current.add(normVer);
    setDismissedUpdateVer(updatePrompt.latest_version);
    onShowToast(t("proHome.updAutoStartedToast", { version: updatePrompt.latest_version }));
    triggerUpdateInstall(updatePrompt, true);
  }, [
    autoUpdateEnabled,
    effectiveInstallingUpdate,
    enabled,
    forcedOfficialUpdate,
    hasActiveRemoteSession,
    onShowToast,
    t,
    triggerUpdateInstall,
    updatePrompt,
  ]);

  if ((centerOpen && !forcedOfficialUpdate) || (!enabled && !pendingUiHotVersion && !forcedOfficialUpdate)) return null;

  if (pendingUiHotVersion) {
    return (
      <div
        className="kr-card"
        style={{
          position: "fixed",
          right: 16,
          bottom: 16,
          width: "min(380px, calc(100vw - 32px))",
          zIndex: 119,
          padding: 10,
          boxShadow: "0 14px 36px rgba(0, 0, 0, 0.42)",
        }}
      >
        <UiHotReadyReloadBanner
          version={pendingUiHotVersion}
          t={t}
          onLater={() => setPendingUiHotVersion(null)}
          onReloadNow={() => triggerUiHotReload(pendingUiHotVersion)}
        />
      </div>
    );
  }

  const showUpdateModal =
    updatePrompt && updatePrompt.has_update && dismissedUpdateVer !== updatePrompt.latest_version;
  const showAnnouncementModal =
    !visitedCenter &&
    !showUpdateModal &&
    popupItem != null &&
    !sessionDismissedIds.has(popupItem.id) &&
    !loadReadAnnouncementIds().has(popupItem.id);

  const dismissPopupUnread = (id: string) => {
    setSessionDismissedIds((prev) => {
      const next = new Set(prev);
      next.add(id);
      return next;
    });
    setPopupItem(null);
  };

  const confirmPopupRead = (id: string) => {
    markAnnouncementIdsRead([id]);
    dismissPopupUnread(id);
  };

  if (showUpdateModal && updatePrompt) {
    const isIosExternalUpdate = isIosExternalUpdateInfo(updatePrompt);
    const isNativeCatchup = isNativeCoreCatchupUpdate(updatePrompt);
    const catchupNativeVer = updatePrompt.native_version || updatePrompt.current_version;
    const catchupUiVer = updatePrompt.active_ui_version || updatePrompt.latest_version;
    return (
      <DecisionDialog
        title={
          isNativeCatchup
            ? t("proHome.updNativeCatchupTitle", { version: updatePrompt.latest_version })
            : t("proHome.updAvailableTitle", { version: updatePrompt.latest_version })
        }
        description={updatePrompt.update_mode === "ui_hot"
              ? t("proHome.updUiHotDesc")
              : updatePrompt.update_mode === "core_silent"
                ? isNativeCatchup
                  ? t("proHome.updNativeCatchupDesc", {
                      nativeVersion: catchupNativeVer,
                      uiVersion: catchupUiVer,
                    })
                  : t("proHome.updCoreSilentDesc")
                : isIosExternalUpdate
                  ? t("proHome.updIosAvailableDesc")
                  : isNativeCatchup
                    ? t("proHome.updNativeCatchupDesc", {
                        nativeVersion: catchupNativeVer,
                        uiVersion: catchupUiVer,
                      })
                    : t("proHome.updAvailableDesc")}
        icon={Download}
        closeLabel={t("common.close")}
        onCancel={() => setDismissedUpdateVer(updatePrompt.latest_version)}
        busy={effectiveInstallingUpdate}
        actions={
          <>
            {!forcedOfficialUpdate && (
              <Button
                type="button"
                variant="ghost"
                disabled={effectiveInstallingUpdate}
                style={{ marginRight: "auto" }}
                onClick={() => {
                  saveSkippedUpdateVersion(updatePrompt.latest_version);
                  setInstallingUpdate(false);
                  setDismissedUpdateVer(updatePrompt.latest_version);
                  onShowToast(
                    t("proHome.updSkippedVersionToast", {
                      version: updatePrompt.latest_version,
                    })
                  );
                }}
              >
                {t("proHome.updSkipVersionBtn")}
              </Button>
            )}
            <Button
              type="button"
              variant="outline"
              data-initial-focus
              onClick={() => {
                setInstallingUpdate(false);
                setDismissedUpdateVer(updatePrompt.latest_version);
              }}
            >
              {t("proHome.updLaterBtn")}
            </Button>
            <Button
              type="button"
              disabled={effectiveInstallingUpdate}
              onClick={() => triggerUpdateInstall(updatePrompt, false)}
            >
              {effectiveInstallingUpdate
                ? isIosExternalUpdate
                  ? t("proHome.updOpeningBrowserBtn")
                  : t("proHome.updInstallingBtn")
                : updatePrompt.update_mode === "ui_hot"
                  ? t("proHome.updUiHotBtn")
                  : updatePrompt.update_mode === "core_silent"
                    ? t("proHome.updCoreSilentBtn")
                    : isIosExternalUpdate
                      ? t("proHome.updIosDownloadBtn")
                      : t("proHome.updInstallNowBtn")}
            </Button>
          </>
        }
      >
        <div style={{ fontSize: 12, color: "var(--text-muted)" }}>
          {isNativeCatchup ? (
            t("proHome.updNativeCatchupVersionLine", {
              nativeVersion: catchupNativeVer,
              latestVersion: updatePrompt.latest_version,
              uiVersion: catchupUiVer,
            })
          ) : (
            <>
              {updatePrompt.current_version} → <strong>{updatePrompt.latest_version}</strong>
            </>
          )}
          {updatePrompt.file_size_bytes > 0
            ? updatePrompt.file_size_bytes < 1024 * 1024
              ? ` · ${Math.max(1, Math.round(updatePrompt.file_size_bytes / 1024))} KB`
              : ` · ${(updatePrompt.file_size_bytes / (1024 * 1024)).toFixed(1)} MB`
            : ""}
        </div>

        <UpdateReleaseNotesAndProgress
          updateInfo={updatePrompt}
          changelog={resolvedChangelog}
          progress={progress}
          lastFailure={lastFailure}
          installing={effectiveInstallingUpdate}
          isZh={isZh}
          t={t}
        />
      </DecisionDialog>
    );
  }

  if (showAnnouncementModal && popupItem) {
    const { webUrl, title, body: bodyText, posterUrl, date } = getAnnouncementContent(popupItem, language);
    const poster = popupItem.kind === "image_poster" && posterUrl;
    const dismiss = () => dismissPopupUnread(popupItem.id);
    return (
      <DecisionDialog
        title={title}
        description={date}
        icon={Bell}
        closeLabel={t("common.close")}
        onCancel={dismiss}
        actions={
          <>
            <Button type="button" variant="outline" data-initial-focus onClick={dismiss}>
              {t("proHome.annPopupCloseLater")}
            </Button>
            <Button type="button" onClick={() => confirmPopupRead(popupItem.id)}>
              {t("proHome.annPopupGotIt")}
            </Button>
          </>
        }
      >
        {poster ? (
          <Button type="button" variant="outline" className="h-auto w-full overflow-hidden p-0"
            aria-label={webUrl ? t("proHome.annOpenWebBtn") : t("common.close")}
            onClick={() => {
              if (webUrl) void remoteApi.openExternalUrl(webUrl);
              dismiss();
            }}>
            <img className="max-h-[60dvh] w-full object-contain" src={poster} alt={title} />
          </Button>
        ) : (
          <>
            <div className="whitespace-pre-wrap break-words text-sm leading-6">{bodyText}</div>
            {webUrl && (
              <Button type="button" variant="link" size="sm" className="h-auto max-w-full justify-self-start whitespace-normal p-0"
                onClick={() => void remoteApi.openExternalUrl(webUrl)}>
                <ExternalLink aria-hidden="true" />{t("proHome.annOpenWebBtn")}
              </Button>
            )}
          </>
        )}
      </DecisionDialog>
    );
  }

  return null;
}

const GITHUB_RELEASES_URL = "https://github.com/kukuvm/kuku-remote/releases";

const MAX_U32 = 0xffffffff;

interface ParsedVersionQuad {
  quad: [number, number, number, number];
  isPrerelease: boolean;
}

function parseVersionQuadTuple(
  v: string | null | undefined
): ParsedVersionQuad | null {
  const clean = normalizeVersionTag(v).trim().replace(/^[vV]+/, "").trim();
  if (!clean) return null;
  const dashIdx = clean.indexOf("-");
  const plusIdx = clean.indexOf("+");
  const isPrerelease =
    dashIdx !== -1 && (plusIdx === -1 || dashIdx < plusIdx);
  const core = clean.split(/[-+]/)[0]?.trim() ?? "";
  if (!core) return null;
  const parts = core.split(".");
  if (parts.length < 2 || parts.length > 4) return null;
  if (parts.some((p) => !/^\d+$/.test(p))) return null;
  const nums = parts.map((p) => Number(p));
  if (nums.some((n) => !Number.isFinite(n) || n > MAX_U32)) return null;
  const major = nums[0] ?? 0;
  const minor = nums[1] ?? 0;
  const patch = nums[2] ?? 0;
  const build =
    parts.length === 4
      ? Math.min(nums[3] ?? 0, MAX_U32 - 1)
      : isPrerelease
        ? 0
        : MAX_U32;
  return {
    quad: [major, minor, patch, build],
    isPrerelease,
  };
}

function compareVersionTags(a: string, b: string): number {
  const pa = parseVersionQuadTuple(a);
  const pb = parseVersionQuadTuple(b);
  if (!pa || !pb) return 0;
  for (let i = 0; i < 4; i += 1) {
    if (pa.quad[i] !== pb.quad[i]) return pa.quad[i] - pb.quad[i];
  }
  if (pa.isPrerelease !== pb.isPrerelease) {
    return pa.isPrerelease ? -1 : 1;
  }
  return 0;
}

function normalizePlatformSlotName(raw: string | null | undefined): string {
  const clean = (raw ?? "").trim().toLowerCase();
  switch (clean) {
    case "windows-x64":
    case "windows-x86_64":
    case "windows-amd64":
    case "win-x86_64":
    case "win-amd64":
    case "win64":
    case "windows":
    case "win_x64":
      return "win-x64";
    case "windows-x64-lite":
    case "win-x64-lite":
    case "win_x64_lite":
      return "win-x64-lite";
    case "windows-x64-msi":
    case "win-x64-msi":
    case "win-msi":
      return "win-x64-msi";
    case "macos-arm64":
    case "macos-aarch64":
    case "mac-arm64":
    case "mac-aarch64":
    case "darwin-aarch64":
    case "darwin_arm64":
    case "darwin-arm64":
      return "darwin-arm64";
    case "darwin-arm64-lite":
    case "macos-arm64-lite":
      return "darwin-arm64-lite";
    case "macos-x64":
    case "macos-x86_64":
    case "macos-amd64":
    case "darwin-x86_64":
    case "darwin_x64":
    case "darwin-x64":
      return "darwin-x64";
    case "darwin-x64-lite":
    case "macos-x64-lite":
      return "darwin-x64-lite";
    case "linux-amd64":
    case "linux-x86_64":
    case "linux64":
    case "linux-appimage":
    case "linux_x64":
    case "linux-x64":
      return "linux-x64";
    case "linux-amd64-deb":
    case "linux-x64-deb":
    case "linux-deb":
      return "linux-deb";
    case "linux-arm64":
    case "linux-aarch64":
    case "linux_arm64":
    case "linux-arm64-appimage":
    case "linux-aarch64-appimage":
      return "linux-arm64";
    case "linux-arm64-deb":
    case "linux-aarch64-deb":
      return "linux-arm64-deb";
    case "android_full":
    case "android":
    case "apk":
    case "android-full":
      return "android-full";
    case "android_controller":
    case "android-controller":
      return "android-controller";
    case "android_agent":
    case "android-agent":
      return "android-agent";
    case "ios":
    case "ios-arm64":
    case "ipados":
      return "ios";
    default:
      return clean;
  }
}

function detectPreferredPlatformSlots(
  flavorInfo: BuildFlavorInfo | null,
  updateInfoSlot?: string | null
): string[] {
  const slots: string[] = [];
  const push = (raw: string | null | undefined) => {
    const norm = normalizePlatformSlotName(raw);
    if (!norm || norm === "web" || slots.includes(norm)) return;
    slots.push(norm);
  };
  push(updateInfoSlot);

  const osPlat = (flavorInfo?.os_platform ?? "").toLowerCase();
  const cpuArch = (flavorInfo?.cpu_arch ?? "").toLowerCase();
  const flavor = (flavorInfo?.flavor ?? "").toLowerCase();
  const ua = typeof navigator !== "undefined" ? (navigator.userAgent || "").toLowerCase() : "";

  if (isAndroidClient() || osPlat.includes("android")) {
    if (flavor === "controller") {
      push("android-controller");
      push("android-full");
    } else if (flavor === "agent") {
      push("android-agent");
      push("android-full");
    } else {
      push("android-full");
      push("android-controller");
    }
    return slots;
  }
  if (isIosClient() || osPlat.includes("ios")) {
    push("ios");
    return slots;
  }
  const isArm =
    cpuArch.includes("arm") || cpuArch.includes("aarch64") || ua.includes("arm64") || ua.includes("aarch64");
  if (osPlat.includes("mac") || osPlat.includes("darwin") || ua.includes("mac os x")) {
    if (isArm || (!cpuArch && !ua.includes("intel"))) {
      push("darwin-arm64");
      push("darwin-arm64-lite");
    } else {
      push("darwin-x64");
      push("darwin-x64-lite");
    }
    return slots;
  }
  if (osPlat.includes("win") || ua.includes("windows")) {
    push("win-x64");
    push("win-x64-lite");
    push("win-x64-msi");
    return slots;
  }
  if (osPlat.includes("linux") || ua.includes("linux")) {
    if (isArm) {
      push("linux-arm64-deb");
      push("linux-arm64");
      push("linux-arm64-lite");
    } else {
      push("linux-deb");
      push("linux-x64");
      push("linux-x64-lite");
    }
    return slots;
  }
  return slots;
}

function parseSafeHttpsUrl(raw: unknown): URL | null {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  try {
    const parsed = new URL(trimmed);
    return parsed.protocol === "https:" ? parsed : null;
  } catch {
    return null;
  }
}

function buildGithubReleaseTagUrl(version: string): string {
  const safe = version.replace(/[^0-9A-Za-z._+-]/g, "");
  if (!safe || safe.includes("..")) {
    return GITHUB_RELEASES_URL;
  }
  return `${GITHUB_RELEASES_URL}/tag/v${safe}`;
}

function pickCdnMirrorUrl(item: PublicReleaseHistoryItem | null): string | null {
  if (!item || !Array.isArray(item.mirrors)) return null;
  let fallbackUrl: string | null = null;
  for (const m of item.mirrors) {
    const parsed = parseSafeHttpsUrl(m?.url);
    if (!parsed) continue;
    const host = parsed.hostname.toLowerCase();
    if (host === "downloads.kukuvm.com" || host.endsWith(".kukuvm.com")) {
      return parsed.toString();
    }
    if (!fallbackUrl && host !== "github.com" && !host.endsWith(".github.com")) {
      fallbackUrl = parsed.toString();
    }
  }
  return fallbackUrl;
}

function formatDateFromMs(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "";
  try {
    return new Date(ms).toISOString().slice(0, 10);
  } catch {
    return "";
  }
}

interface HistoricalVersionRow {
  version: string;
  date: string;
  platform: string | null;
  fileSizeBytes: number;
  cdnUrl: string | null;
  githubUrl: string;
  title?: string;
}

function HistoricalVersionsDialog({
  currentVersion,
  updateInfoPlatformSlot,
  isZh,
  onClose,
  t,
}: {
  currentVersion: string;
  updateInfoPlatformSlot?: string | null;
  isZh: boolean;
  onClose: () => void;
  t: (key: string, params?: Record<string, string | number>) => string;
}) {
  const [loading, setLoading] = useState(true);
  const [rows, setRows] = useState<HistoricalVersionRow[]>([]);
  const [preferredSlot, setPreferredSlot] = useState<string | null>(null);
  const androidClient = isAndroidClient();

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    void (async () => {
      try {
        const flavorInfo = await remoteApi.getBuildFlavorInfo().catch(() => null);
        const preferredSlots = detectPreferredPlatformSlots(flavorInfo, updateInfoPlatformSlot);
        if (!cancelled) {
          setPreferredSlot(preferredSlots[0] ?? null);
        }
        const history = await fetchPublicReleaseHistory({
          product: "kuku-remote",
          limit: 8,
        });
        if (cancelled) return;

        const olderArtifacts = history.filter(
          (item) => item?.version && compareVersionTags(item.version, currentVersion) < 0
        );
        const byVersion = new Map<string, PublicReleaseHistoryItem[]>();
        for (const item of olderArtifacts) {
          const key = normalizeVersionTag(item.version);
          if (!key) continue;
          const bucket = byVersion.get(key) ?? [];
          bucket.push(item);
          byVersion.set(key, bucket);
        }

        const builtRows: HistoricalVersionRow[] = [];
        for (const [ver, bucket] of byVersion.entries()) {
          let chosen: PublicReleaseHistoryItem | null = null;
          for (const slot of preferredSlots) {
            const match = bucket.find(
              (b) => normalizePlatformSlotName(b.platform) === slot
            );
            if (match) {
              chosen = match;
              break;
            }
          }
          if (!chosen && preferredSlots.length === 0) {
            chosen = bucket[0] ?? null;
          }
          const refItem = chosen ?? bucket[0] ?? null;
          builtRows.push({
            version: ver,
            date: refItem ? formatDateFromMs(refItem.published_at_ms) : "",
            platform: chosen?.platform ?? null,
            fileSizeBytes: chosen?.file_size_bytes ?? 0,
            cdnUrl: pickCdnMirrorUrl(chosen),
            githubUrl: buildGithubReleaseTagUrl(ver),
          });
        }

        if (builtRows.length > 0) {
          builtRows.sort((a, b) => compareVersionTags(b.version, a.version));
          if (!cancelled) {
            setRows(builtRows.slice(0, 6));
          }
          return;
        }

        const changelogs = await remoteApi.fetchAppChangelogs().catch(() => []);
        if (cancelled) return;
        const seen = new Set<string>();
        const fallbackRows: HistoricalVersionRow[] = [];
        for (const cl of changelogs) {
          const ver = normalizeVersionTag(cl?.version);
          if (!ver || seen.has(ver)) continue;
          if (compareVersionTags(ver, currentVersion) >= 0) continue;
          seen.add(ver);
          const title = (isZh ? cl.title_zh || cl.title_en : cl.title_en || cl.title_zh)?.trim();
          fallbackRows.push({
            version: ver,
            date: cl.date || "",
            platform: null,
            fileSizeBytes: 0,
            cdnUrl: null,
            githubUrl: buildGithubReleaseTagUrl(ver),
            title: title || undefined,
          });
        }
        fallbackRows.sort((a, b) => compareVersionTags(b.version, a.version));
        setRows(fallbackRows.slice(0, 6));
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [currentVersion, isZh, updateInfoPlatformSlot]);

  return (
    <DecisionDialog
      title={t("otaRollback.historyTitle")}
      description={t("otaRollback.historyDesc")}
      icon={History}
      closeLabel={t("common.close")}
      onCancel={onClose}
      actions={
        <>
          <Button
            type="button"
            variant="outline"
            size="sm"
            onClick={() => void remoteApi.openExternalUrl(GITHUB_RELEASES_URL)}
          >
            <ExternalLink className="size-3.5" aria-hidden="true" />
            {t("otaRollback.historyAllReleasesBtn")}
          </Button>
          <Button type="button" size="sm" data-initial-focus onClick={onClose}>
            {t("common.close")}
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-2.5 text-xs">
        {androidClient && (
          <div className="rounded-lg border border-amber-500/40 bg-amber-500/10 p-2.5 leading-relaxed text-amber-900 dark:text-amber-200">
            {t("otaRollback.historyAndroidHint")}
          </div>
        )}
        <div className="rounded-lg border border-border bg-muted/40 p-2.5 leading-relaxed text-muted-foreground">
          {t("otaRollback.historySkipTip")}
          {preferredSlot ? (
            <span className="ml-1 font-medium text-foreground">
              ({t("otaRollback.historyPlatformLabel", { platform: preferredSlot })})
            </span>
          ) : null}
        </div>
        {loading ? (
          <div className="py-5 text-center text-muted-foreground">
            {t("otaRollback.historyLoading")}
          </div>
        ) : rows.length === 0 ? (
          <div className="py-5 text-center text-muted-foreground">
            {t("otaRollback.historyEmpty")}
          </div>
        ) : (
          <div className="flex flex-col gap-2">
            {rows.map((row) => (
              <div
                key={row.version}
                className="flex flex-col gap-2 rounded-lg border border-border bg-card p-3 sm:flex-row sm:items-center sm:justify-between"
              >
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2 font-semibold text-foreground">
                    <span>v{row.version}</span>
                    {row.date ? (
                      <span className="text-[11px] font-normal text-muted-foreground">
                        {row.date}
                      </span>
                    ) : null}
                    {row.fileSizeBytes > 0 ? (
                      <span className="text-[11px] font-normal text-muted-foreground">
                        {formatBytesSize(row.fileSizeBytes)}
                      </span>
                    ) : null}
                  </div>
                  {row.title ? (
                    <div className="mt-0.5 truncate text-[11.5px] text-muted-foreground">
                      {row.title}
                    </div>
                  ) : null}
                </div>
                <div className="flex shrink-0 flex-wrap gap-1.5">
                  {row.cdnUrl && (
                    <Button
                      type="button"
                      size="sm"
                      className="h-7 px-2.5 text-xs"
                      onClick={() => void remoteApi.openExternalUrl(row.cdnUrl!)}
                    >
                      <Download className="size-3.5" aria-hidden="true" />
                      {t("otaRollback.historyCdnBtn")}
                    </Button>
                  )}
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    className="h-7 px-2.5 text-xs"
                    onClick={() => void remoteApi.openExternalUrl(row.githubUrl)}
                  >
                    <ExternalLink className="size-3.5" aria-hidden="true" />
                    {t("otaRollback.historyGithubBtn")}
                  </Button>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    </DecisionDialog>
  );
}

export function AppUpdateCard({
  currentVersion,
  language = "en",
  t,
  onShowToast,
  hasActiveRemoteSession = false,
}: {
  currentVersion: string;
  language?: string;
  t: (key: string, params?: Record<string, string | number>) => string;
  onShowToast?: (msg: string) => void;
  hasActiveRemoteSession?: boolean;
}) {
  const isZh = language.toLowerCase().startsWith("zh");
  const isStoreChannel = isStorePluginChannel();
  const [checking, setChecking] = useState(false);
  const [triggeringInstall, setTriggeringInstall] = useState(false);
  const [updateInfo, setUpdateInfo] = useState<AppUpdateCheckView | null>(null);
  const [pendingUiHotVersion, setPendingUiHotVersion] = useState<string | null>(null);
  const [updateChannel, setUpdateChannel] = useState<"stable" | "dev">("stable");
  const [updatePromptMode, setUpdatePromptMode] = useState<"normal" | "quiet">("normal");
  const [savingPrefs, setSavingPrefs] = useState(false);
  const {
    inFlight: storeInFlight,
    progress,
    lastFailure,
    hydrated: storeHydrated,
  } = useAppUpdateProgressStore(updateInfo?.latest_version);
  const installing = triggeringInstall || storeInFlight;
  const resolvedChangelog = useResolvedTargetChangelog(updateInfo);
  const [rollbackStatus, setRollbackStatus] = useState<OtaRollbackStatusView | null>(null);
  const [rollbackDialogOpen, setRollbackDialogOpen] = useState(false);
  const [historyDialogOpen, setHistoryDialogOpen] = useState(false);
  const [skippedVersion, setSkippedVersion] = useState<string | null>(() =>
    loadSkippedUpdateVersion()
  );
  const [autoUpdateEnabled, setAutoUpdateEnabled] = useState(false);
  const [savingAutoUpdate, setSavingAutoUpdate] = useState(false);

  useEffect(() => {
    let active = true;
    void remoteApi
      .getUiPreferences()
      .then((prefs) => {
        if (active && typeof prefs?.auto_update_enabled === "boolean") {
          setAutoUpdateEnabled(prefs.auto_update_enabled);
        }
      })
      .catch(() => {});
    let unlisten: (() => void) | undefined;
    void listenHostEvent<UiPreferencesView>("kuku-ui-preferences-updated", (ev) => {
      if (typeof ev.payload?.auto_update_enabled === "boolean") {
        setAutoUpdateEnabled(ev.payload.auto_update_enabled);
      }
    }).then((fn) => {
      if (active) unlisten = fn;
      else fn();
    });
    return () => {
      active = false;
      unlisten?.();
    };
  }, []);

  const handleToggleAutoUpdate = (next: boolean) => {
    setAutoUpdateEnabled(next);
    setSavingAutoUpdate(true);
    void remoteApi
      .syncUiPreferences({ autoUpdateEnabled: next })
      .then((saved) => {
        if (typeof saved?.auto_update_enabled === "boolean") {
          setAutoUpdateEnabled(saved.auto_update_enabled);
        }
      })
      .catch((e) => {
        setAutoUpdateEnabled(!next);
        onShowToast?.(String(e));
      })
      .finally(() => {
        setSavingAutoUpdate(false);
      });
  };

  useEffect(() => {
    if (typeof window === "undefined") return;
    const onSkipSync = () => setSkippedVersion(loadSkippedUpdateVersion());
    window.addEventListener(SKIPPED_UPDATE_VERSION_EVENT, onSkipSync);
    window.addEventListener("storage", onSkipSync);
    return () => {
      window.removeEventListener(SKIPPED_UPDATE_VERSION_EVENT, onSkipSync);
      window.removeEventListener("storage", onSkipSync);
    };
  }, []);

  const sawActiveRunRef = useRef(false);
  if (installing) {
    sawActiveRunRef.current = true;
  }
  const failureToastKey =
    progress?.stage === "error"
      ? `prog:${progress.run_id ?? 0}:${progress.version}:${progress.detail ?? ""}`
      : !installing && lastFailure != null && progress?.stage !== "done"
      ? `persisted:${lastFailure.timestamp_ms}:${lastFailure.version}:${lastFailure.error}`
      : "";
  const seenFailureKeyRef = useRef<string | null>(null);
  useEffect(() => {
    if (!failureToastKey) return;
    if (!sawActiveRunRef.current) {
      if (storeHydrated && seenFailureKeyRef.current === null) {
        seenFailureKeyRef.current = failureToastKey;
      }
      return;
    }
    if (seenFailureKeyRef.current === failureToastKey) return;
    seenFailureKeyRef.current = failureToastKey;
    const msg =
      lastFailure?.error?.trim() ||
      progress?.detail?.trim() ||
      t("proHome.updStageError");
    onShowToast?.(msg);
  }, [
    failureToastKey,
    lastFailure?.error,
    onShowToast,
    progress?.detail,
    storeHydrated,
    t,
  ]);

  const refreshRollbackStatus = useCallback(() => {
    void getOtaRollbackStatus()
      .then((rb) => setRollbackStatus(rb))
      .catch(() => {});
  }, []);

  const handleCheck = async (silent = false) => {
    setChecking(true);
    try {
      const info = await remoteApi.checkAppUpdate();
      setUpdateInfo(info);
      refreshRollbackStatus();
      if (!info.has_update) {
        if (isUpdateVersionSkipped(info.current_version, loadSkippedUpdateVersion())) {
          clearSkippedUpdateVersion();
        }
        if (!silent) {
          onShowToast?.(t("proHome.updLatestToast", { version: info.current_version }));
        }
      }
    } catch (e) {
      if (!silent) onShowToast?.(String(e));
    } finally {
      setChecking(false);
    }
  };

  useEffect(() => {
    void handleCheck(true);
    refreshRollbackStatus();
    void remoteApi
      .getUiPreferences()
      .then((prefs) => {
        setUpdateChannel(prefs?.update_channel === "dev" && !isStoreChannel ? "dev" : "stable");
        setUpdatePromptMode(prefs?.update_prompt_mode === "quiet" ? "quiet" : "normal");
      })
      .catch(() => {});
  }, [refreshRollbackStatus, isStoreChannel]);

  const handleSelectChannel = async (next: "stable" | "dev") => {
    if (isStoreChannel || next === updateChannel || savingPrefs) return;
    setSavingPrefs(true);
    try {
      await remoteApi.syncUiPreferences({ updateChannel: next });
      setUpdateChannel(next);
      clearLastStartupUpdatePrompt();
      onShowToast?.(
        t("proHome.updChannelSwitchedToast", {
          channel: t(next === "dev" ? "proHome.updChannelDev" : "proHome.updChannelStable"),
        })
      );
      await handleCheck(false);
    } catch (e) {
      onShowToast?.(String(e));
    } finally {
      setSavingPrefs(false);
    }
  };

  const handleSelectPromptMode = async (next: "normal" | "quiet") => {
    if (next === updatePromptMode || savingPrefs) return;
    setSavingPrefs(true);
    try {
      await remoteApi.syncUiPreferences({ updatePromptMode: next });
      setUpdatePromptMode(next);
      onShowToast?.(t("proHome.updPromptModeSavedToast"));
    } catch (e) {
      onShowToast?.(String(e));
    } finally {
      setSavingPrefs(false);
    }
  };

  const isSuppressedTarget = Boolean(
    updateInfo?.has_update &&
      rollbackStatus?.suppressedVersions?.some(
        (v) => normalizeVersionTag(v) === normalizeVersionTag(updateInfo.latest_version)
      )
  );
  const isUserSkippedTarget = Boolean(
    updateInfo?.has_update && isUpdateVersionSkipped(updateInfo.latest_version, skippedVersion)
  );
  const canLocalRollback = Boolean(
    rollbackStatus?.canRollback &&
      rollbackStatus.allowRollback &&
      rollbackStatus.fromVersion &&
      rollbackStatus.toVersion
  );
  const isIosExternalUpdate = isIosExternalUpdateInfo(updateInfo);
  const isNativeCatchup = isNativeCoreCatchupUpdate(updateInfo, currentVersion);
  const catchupNativeVer = updateInfo?.native_version || updateInfo?.current_version || currentVersion;
  const catchupUiVer = updateInfo?.active_ui_version || currentVersion;

  return (
    <Card className="overflow-visible p-5 shadow-none" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10, flexWrap: "wrap" }}>
        <div>
          <div style={{ fontSize: 14.5, fontWeight: 700 }}>{t("proHome.updCardTitle")}</div>
          <div style={{ fontSize: 12, color: "var(--text-secondary)", marginTop: 3 }}>
            {isNativeCatchup && updateInfo
              ? t("proHome.updNativeCatchupVersionLine", {
                  nativeVersion: catchupNativeVer,
                  latestVersion: updateInfo.latest_version,
                  uiVersion: catchupUiVer,
                })
              : (
                <>
                  v{currentVersion}
                  {updateInfo?.has_update ? ` → v${updateInfo.latest_version}` : ""}
                </>
              )}
            {updateInfo?.has_update && updateInfo.file_size_bytes > 0
              ? ` · ${formatBytesSize(updateInfo.file_size_bytes)}`
              : ""}
            {rollbackStatus?.canRollback && rollbackStatus.fromVersion
              ? ` · ${t("otaRollback.updatedFromBadge", { version: rollbackStatus.fromVersion })}`
              : ""}
          </div>
        </div>
        <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
          {canLocalRollback && rollbackStatus?.fromVersion && (
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={checking || installing}
                onClick={() => setRollbackDialogOpen(true)}
              >
                <RotateCcw className="size-3.5" aria-hidden="true" />
                {t("otaRollback.rollbackBtn", { version: rollbackStatus.fromVersion })}
              </Button>
            )}
          {!isStoreChannel && !canLocalRollback && (
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={checking || installing}
              onClick={() => setHistoryDialogOpen(true)}
            >
              <History className="size-3.5" aria-hidden="true" />
              {t("otaRollback.historyBtn")}
            </Button>
          )}
          <Button
            type="button"
            variant="outline" size="sm"
            disabled={checking || installing}
            onClick={() => void handleCheck(false)}
          >
            {checking ? t("proHome.updCheckingBtn") : t("proHome.updCheckBtn")}
          </Button>
          {updateInfo?.has_update && !isUserSkippedTarget && !installing && (
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={checking || installing}
              onClick={() => {
                saveSkippedUpdateVersion(updateInfo.latest_version);
                onShowToast?.(
                  t("proHome.updSkippedVersionToast", {
                    version: updateInfo.latest_version,
                  })
                );
              }}
            >
              {t("proHome.updSkipVersionBtn")}
            </Button>
          )}
      {updateInfo?.has_update && (
            <Button
              type="button"
              size="sm"
              disabled={installing}
              onClick={() => {
                if (isUserSkippedTarget) {
                  clearSkippedUpdateVersion();
                }
                beginAppUpdateRun();
                setTriggeringInstall(true);
                void remoteApi
                  .downloadAndInstallAppUpdate()
                  .then((res) => {
                    finishAppUpdateRun();
                    void hydrateAppUpdateProgressStore();
                    if (res.startsWith("ui_hot_applied:")) {
                      const ver = res.slice("ui_hot_applied:".length);
                      void checkSessionActiveForUiHot(hasActiveRemoteSession).then((sessionActive) => {
                        if (sessionActive) {
                          setPendingUiHotVersion(ver);
                          onShowToast?.(t("proHome.updUiHotReadyToast", { version: ver }));
                        } else {
                          onShowToast?.(t("updateCenter.uiHotStagingReloading", { version: ver }));
                          window.setTimeout(() => triggerUiHotReload(ver), 350);
                        }
                      });
                      return;
                    }
                    if (res.startsWith("core_restarting:")) {
                      const ver = res.slice("core_restarting:".length);
                      onShowToast?.(t("proHome.updCoreRestartToast", { version: ver }));
                      return;
                    }
                    if (res.startsWith("external_opened:") || res.startsWith("external:")) {
                      onShowToast?.(t("proHome.updExternalOpenedToast"));
                      return;
                    }
                    onShowToast?.(
                      t("proHome.updLaunchedToast", {
                        info: res.replace(/^(?:external(?:_opened)?|installer_silent):/, ""),
                      })
                    );
                  })
                  .catch((e) => {
                    const msg = String(e);
                    sawActiveRunRef.current = true;
                    failAppUpdateRun(updateInfo.latest_version, msg);
                    void hydrateAppUpdateProgressStore();
                  })
                  .finally(() => {
                    setTriggeringInstall(false);
                  });
              }}
            >
              {installing
                ? isIosExternalUpdate
                  ? t("proHome.updOpeningBrowserBtn")
                  : t("proHome.updInstallingBtn")
                : updateInfo.update_mode === "ui_hot"
                  ? t("proHome.updUiHotBtn")
                  : updateInfo.update_mode === "core_silent"
                    ? t("proHome.updCoreSilentBtn")
                    : isIosExternalUpdate
                      ? t("proHome.updIosDownloadBtn")
                      : t("proHome.updInstallNowBtn")}
            </Button>
          )}
        </div>
      </div>
      <div
        style={{
          display: "flex",
          flexDirection: "column",
          gap: 8,
          paddingTop: 10,
          borderTop: "1px solid var(--border)",
        }}
      >
        {!isStoreChannel && !isIosClient() && (() => {
          const activeVer = normalizeVersionTag(
            updateInfo?.current_version || currentVersion || ""
          );
          const segs = activeVer.split(".").filter(Boolean);
          const isRunningDevBuildOnStable =
            updateChannel === "stable" &&
            segs.length === 4 &&
            segs.every((s) => /^\d+$/.test(s));
          const pendingStableBase = isRunningDevBuildOnStable
            ? segs.slice(0, 3).join(".")
            : "";
          return (
            <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 10,
                  flexWrap: "wrap",
                }}
              >
                <div style={{ minWidth: 0, flex: 1 }}>
                  <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                    {t("proHome.updReceiveDevLabel")}
                  </div>
                  <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 2 }}>
                    {t(
                      updateChannel === "dev"
                        ? "proHome.updChannelDevHint"
                        : "proHome.updChannelStableHint"
                    )}
                  </div>
                </div>
                <button
                  type="button"
                  role="switch"
                  aria-checked={updateChannel === "dev"}
                  aria-label={t("proHome.updReceiveDevLabel")}
                  disabled={savingPrefs || checking}
                  onClick={() =>
                    void handleSelectChannel(updateChannel === "dev" ? "stable" : "dev")
                  }
                  style={{
                    width: 40,
                    height: 22,
                    borderRadius: 999,
                    border: "1px solid var(--border)",
                    background:
                      updateChannel === "dev" ? "var(--accent)" : "var(--bg-elevated)",
                    padding: 2,
                    display: "inline-flex",
                    alignItems: "center",
                    justifyContent: updateChannel === "dev" ? "flex-end" : "flex-start",
                    cursor: savingPrefs || checking ? "not-allowed" : "pointer",
                    opacity: savingPrefs || checking ? 0.6 : 1,
                    transition: "background 0.15s ease",
                    flexShrink: 0,
                  }}
                >
                  <span
                    style={{
                      width: 16,
                      height: 16,
                      borderRadius: "50%",
                      background:
                        updateChannel === "dev" ? "#ffffff" : "var(--text-muted)",
                      display: "block",
                    }}
                  />
                </button>
              </div>
              {isRunningDevBuildOnStable && (
                <div style={{ fontSize: 11.5, color: "var(--accent)" }}>
                  {t("proHome.updDevToStablePendingHint", {
                    version: pendingStableBase,
                  })}
                </div>
              )}
              <div style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
                {t("proHome.updPluginManualOnlyHint")}
              </div>
            </div>
          );
        })()}
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 10,
            flexWrap: "wrap",
          }}
        >
          <div style={{ minWidth: 0 }}>
            <div style={{ fontSize: 12.5, fontWeight: 600 }}>
              {t("proHome.updPromptModeLabel")}
            </div>
            <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 2 }}>
              {t("proHome.updPromptModeHint")}
            </div>
          </div>
          <div style={{ display: "inline-flex", gap: 4 }}>
            <Button
              type="button"
              size="sm"
              variant={updatePromptMode === "normal" ? "secondary" : "ghost"}
              className="h-7 px-2.5 text-xs"
              disabled={savingPrefs}
              onClick={() => void handleSelectPromptMode("normal")}
            >
              {t("proHome.updPromptModeNormal")}
            </Button>
            <Button
              type="button"
              size="sm"
              variant={updatePromptMode === "quiet" ? "secondary" : "ghost"}
              className="h-7 px-2.5 text-xs"
              disabled={savingPrefs}
              onClick={() => void handleSelectPromptMode("quiet")}
            >
              {t("proHome.updPromptModeQuiet")}
            </Button>
          </div>
        </div>
      </div>
      {pendingUiHotVersion && (
        <UiHotReadyReloadBanner
          version={pendingUiHotVersion}
          t={t}
          onLater={() => setPendingUiHotVersion(null)}
          onReloadNow={() => triggerUiHotReload(pendingUiHotVersion)}
        />
      )}
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 12,
          paddingTop: 8,
          borderTop: "1px solid var(--border-subtle)",
        }}
      >
        <div style={{ minWidth: 0 }}>
          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
            {t("proHome.updAutoUpdateLabel")}
          </div>
          <div style={{ fontSize: 11.5, color: "var(--text-secondary)", marginTop: 2 }}>
            {t("proHome.updAutoUpdateDesc")}
          </div>
        </div>
        <Switch
          checked={autoUpdateEnabled}
          disabled={savingAutoUpdate}
          aria-label={t("proHome.updAutoUpdateLabel")}
          onCheckedChange={handleToggleAutoUpdate}
        />
      </div>
      {!updateInfo?.has_update &&
        !installing &&
        lastFailure != null &&
        progress?.stage !== "done" && (
          <PersistedOtaFailureBox
            failure={lastFailure}
            detailFallback={progress?.stage === "error" ? progress.detail : null}
            t={t}
          />
        )}
      {updateInfo?.has_update && (
        <>
          {isSuppressedTarget && (
            <div style={{ fontSize: 12, color: "var(--text-muted)" }}>
              {t("otaRollback.suppressedHint", { version: updateInfo.latest_version })}
            </div>
          )}
          {isUserSkippedTarget && (
            <div
              style={{
                display: "flex",
                alignItems: "center",
                gap: 6,
                flexWrap: "wrap",
                fontSize: 12,
                color: "var(--text-muted)",
              }}
            >
              <span>
                {t("proHome.updSkippedVersionHint", { version: updateInfo.latest_version })}
              </span>
              <Button
                type="button"
                variant="link"
                size="sm"
                style={{ height: "auto", minHeight: 0, padding: 0, fontSize: 12 }}
                onClick={() => clearSkippedUpdateVersion()}
              >
                {t("proHome.updRestoreReminderBtn")}
              </Button>
            </div>
          )}
          <div style={{ fontSize: 12, color: "var(--online-text)" }}>
            {updateInfo.update_mode === "ui_hot"
              ? t("proHome.updUiHotDesc")
              : updateInfo.update_mode === "core_silent"
                ? isNativeCatchup
                  ? t("proHome.updNativeCatchupDesc", {
                      nativeVersion: catchupNativeVer,
                      uiVersion: catchupUiVer,
                    })
                  : t("proHome.updCoreSilentDesc")
                : isIosExternalUpdate
                  ? t("proHome.updIosAvailableDesc")
                  : isNativeCatchup
                    ? t("proHome.updNativeCatchupDesc", {
                        nativeVersion: catchupNativeVer,
                        uiVersion: catchupUiVer,
                      })
                    : t("proHome.updAvailableDesc")}
          </div>
          <UpdateReleaseNotesAndProgress
            updateInfo={updateInfo}
            changelog={resolvedChangelog}
            progress={progress}
            lastFailure={lastFailure}
            installing={installing}
            isZh={isZh}
            t={t}
          />
        </>
      )}
      {rollbackDialogOpen &&
        rollbackStatus?.canRollback &&
        rollbackStatus.fromVersion &&
        rollbackStatus.toVersion && (
          <ManualRollbackDialog
            fromVersion={rollbackStatus.fromVersion}
            toVersion={rollbackStatus.toVersion}
            track={rollbackStatus.track ?? "ui_hot"}
            onClose={() => setRollbackDialogOpen(false)}
            onShowToast={onShowToast}
            t={t}
          />
        )}
      {historyDialogOpen && !isStoreChannel && (
        <HistoricalVersionsDialog
          currentVersion={currentVersion}
          updateInfoPlatformSlot={updateInfo?.platform_slot ?? null}
          isZh={isZh}
          onClose={() => setHistoryDialogOpen(false)}
          t={t}
        />
      )}
    </Card>
  );
}
