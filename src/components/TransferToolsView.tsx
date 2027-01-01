import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { DragEvent as ReactDragEvent } from "react";
import {
  ArrowLeft, ArrowRight, ArrowUp, Check, File as FileIcon, FileUp, Folder, FolderDown,
  FolderPlus, HardDrive, House, Lock, Monitor, Package, Pencil, RefreshCw, Share2, Trash2, X,
} from "lucide-react";
import { formatBatchBytes as formatBytes } from "../utils/batchFilePush";
import { buildFolderUploadTasks } from "../utils/transferPaths";
import {
  TransferFileName, TransferQueue, TransferSplitter, type QueueMode, type QueueScope,
} from "./TransferQueue";
import { listenHostEvent, remoteApi } from "../api/remote";
import { isPermissionDeniedError, localizeRemoteError } from "../utils/errorLocalizer";
import {
  enqueueFileTransferTasks,
  ensureFileTransferProgressListener,
  getRememberedLocalDir,
  getRememberedRemoteDir,
  setRememberedLocalDir,
  setRememberedRemoteDir,
  updateFileTransferRunnerHooks,
  type FileTransferRunnerHooks,
  type FileTransferTaskSpec,
} from "../utils/fileTransferStore";
import { BatchFilePushModal, type BatchSourceItem } from "./BatchFilePushModal";
import {
  buildTransferDevicePickerGroups,
  formatTransferTargetDisplayName,
} from "../utils/transferDevicePicker";
import type {
  ConnectedHostView,
  DiscoveredPeer,
  MeshNodeSummary,
  RemoteFileEntry,
  RemoteFilesListing,
  RemoteTargetSummary,
  SavedHostBookmark,
} from "../types/remote";

export interface TransferToolsViewProps {
  t: (key: string, params?: Record<string, string | number>) => string;
  hosts: ConnectedHostView[];
  cloudNodes: MeshNodeSummary[];
  discovered: DiscoveredPeer[];
  smartConnectAvailable: boolean;
  connecting: boolean;
  bookmarks?: SavedHostBookmark[];
  localDeviceId?: string;
  selectedSelfHostedId?: string | null;
  selectedOfficialNodeId?: string | null;
  activeHost: ConnectedHostView | null;
  transferHostId?: string;
  activeTarget: RemoteTargetSummary | null;
  fileTransferHooks: FileTransferRunnerHooks;
  installingApk?: boolean;
  allFilesAccessGranted?: boolean;
  isAndroidControllerOnly?: boolean;
  onSelectTransferTarget: (hostId: string, targetId: string) => void;
  onConnectCloudHostForTransfer: (node: MeshNodeSummary, targetId?: string) => void;
  onConnectForTransfer: (addressOrId: string, pin?: string | null, label?: string) => void;
  onRefreshTransferTargets: (hostId: string) => void;
  onReconnectHost?: (hostId: string) => Promise<boolean>;
  onRequestAllFilesPermission?: () => Promise<void>;
  onQuickInstallApkPath?: (localPath: string) => Promise<void>;
  onGoDevices: () => void;
  onShowToast: (msg: string) => void;
}

type SortField = "name" | "modified" | "size";
type SortDir = "asc" | "desc";

const CROSS_PANE_MIME = "application/x-kuku-fm-entries";

interface CrossPaneDragPayload {
  side: "local" | "remote";
  entries: Array<{
    path: string;
    name: string;
    isDir: boolean;
    sizeBytes: number;
  }>;
}

interface PathBreadcrumbItem {
  label: string;
  targetPath: string;
}

function isVirtualDrivesRoot(path: string | undefined | null): boolean {
  return path === "@drives" || path === "/@drives";
}

function isApkPackageName(name: string): boolean {
  const lower = name.trim().toLowerCase();
  return lower.endsWith(".apk") || lower.endsWith(".apks");
}

function buildPathBreadcrumbs(currentPath: string, drivesLabel: string): PathBreadcrumbItem[] {
  const raw = currentPath.trim();
  if (!raw) return [{ label: "/", targetPath: "/" }];

  if (raw === "/@drives" || /^\/[A-Za-z]:(?:\/|$)/.test(raw)) {
    const items: PathBreadcrumbItem[] = [{ label: drivesLabel, targetPath: "/@drives" }];
    if (raw !== "/@drives") {
      const parts = raw.slice(1).split("/").filter(Boolean);
      for (let i = 0; i < parts.length; i++) {
        items.push({
          label: parts[i],
          targetPath: `/${parts.slice(0, i + 1).join("/")}`,
        });
      }
    }
    return items;
  }

  if (raw === "@drives" || /^[A-Za-z]:(?:[\\/]|$)/.test(raw)) {
    const items: PathBreadcrumbItem[] = [{ label: drivesLabel, targetPath: "@drives" }];
    if (raw !== "@drives") {
      const drive = raw.slice(0, 2);
      items.push({ label: drive, targetPath: `${drive}\\` });
      const rest = raw.slice(2).split(/[\\/]+/).filter(Boolean);
      for (let i = 0; i < rest.length; i++) {
        items.push({
          label: rest[i],
          targetPath: `${drive}\\${rest.slice(0, i + 1).join("\\")}`,
        });
      }
    }
    return items;
  }

  const items: PathBreadcrumbItem[] = [{ label: "/", targetPath: "/" }];
  const segs = raw.split("/").filter(Boolean);
  for (let i = 0; i < segs.length; i++) {
    items.push({
      label: segs[i],
      targetPath: `/${segs.slice(0, i + 1).join("/")}`,
    });
  }
  return items;
}

function formatModifiedTime(ms: number): string {
  if (!ms) return "—";
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function joinChildPath(dir: string, name: string): string {
  if (dir === "/" || dir === "") return `/${name}`;
  const sep = dir.includes("\\") && !dir.includes("/") ? "\\" : "/";
  const trimmed = dir.endsWith(sep) ? dir.slice(0, -1) : dir;
  return `${trimmed}${sep}${name}`;
}

interface FileBrowserPaneProps {
  t: (key: string, params?: Record<string, string | number>) => string;
  side: "local" | "remote";
  title: string;
  subtitle?: string;
  listing: RemoteFilesListing | null;
  loading: boolean;
  error: string | null;
  errorPermissionDenied?: boolean;
  disabled?: boolean;
  disabledHint?: string;
  isAndroidControllerOnly?: boolean;
  isAndroidRemoteTarget?: boolean;
  canQuickInstallApk?: boolean;
  installingApk?: boolean;
  canBack: boolean;
  selectedPaths: Set<string>;
  transferDisabled: boolean;
  transferLabel: string;
  quickLabel: string;
  dropDestFallback?: string;
  onBack: () => void;
  onUp: () => void;
  onHome: () => void;
  onQuickDir: () => void;
  onRefresh: () => void;
  onNavigate: (path: string) => void;
  onToggleSelect: (entry: RemoteFileEntry, multi: boolean) => void;
  onSelectAll: (entries: RemoteFileEntry[]) => void;
  onCreateDir: (folderName: string) => Promise<void>;
  onDeleteSelected: () => Promise<void>;
  onTransferSelected: () => void;
  onQuickUploadClick?: () => void;
  onMultiSendClick?: () => void;
  onDropUploadFiles?: (files: File[]) => void;
  onDropCrossPaneEntries?: (entries: CrossPaneDragPayload["entries"]) => void;
  onInstallSelectedApk?: (localPath: string) => void;
}

/** Dual-pane symmetric local/remote file browser with breadcrumbs, sorting, and drag-drop transfer. */
function FileBrowserPane(props: FileBrowserPaneProps) {
  const {
    t,
    side,
    title,
    subtitle,
    listing,
    loading,
    error,
    errorPermissionDenied = false,
    disabled,
    disabledHint,
    isAndroidControllerOnly = false,
    isAndroidRemoteTarget = false,
    canQuickInstallApk = false,
    installingApk = false,
    canBack,
    selectedPaths,
    transferDisabled,
    transferLabel,
    quickLabel,
    dropDestFallback,
    onBack,
    onUp,
    onHome,
    onQuickDir,
    onRefresh,
    onNavigate,
    onToggleSelect,
    onSelectAll,
    onCreateDir,
    onDeleteSelected,
    onTransferSelected,
    onQuickUploadClick,
    onMultiSendClick,
    onDropUploadFiles,
    onDropCrossPaneEntries,
    onInstallSelectedApk,
  } = props;

  const [pathDraft, setPathDraft] = useState("");
  const [editingPath, setEditingPath] = useState(false);
  const [filterText, setFilterText] = useState("");
  const [sortField, setSortField] = useState<SortField>("name");
  const [sortDir, setSortDir] = useState<SortDir>("asc");
  const [creatingFolder, setCreatingFolder] = useState(false);
  const [newFolderName, setNewFolderName] = useState("");
  const [confirmingDelete, setConfirmingDelete] = useState(false);
  const [dragOver, setDragOver] = useState(false);
  const dragDepthRef = useRef(0);

  useEffect(() => {
    setPathDraft(listing?.current_path ?? "");
    setEditingPath(false);
    setCreatingFolder(false);
    setConfirmingDelete(false);
  }, [listing?.current_path]);

  const atDrivesRoot = isVirtualDrivesRoot(listing?.current_path);
  const breadcrumbs = useMemo(
    () => buildPathBreadcrumbs(listing?.current_path ?? "", t("drawer.fmDrivesRoot")),
    [listing?.current_path, t]
  );

  const sortedFilteredEntries = useMemo(() => {
    const all = listing?.entries ?? [];
    const q = filterText.trim().toLowerCase();
    const filtered = q ? all.filter((e) => e.name.toLowerCase().includes(q)) : [...all];
    filtered.sort((a, b) => {
      if (a.is_dir !== b.is_dir) return a.is_dir ? -1 : 1;
      let cmp = 0;
      if (sortField === "modified") {
        cmp = (a.modified_ms || 0) - (b.modified_ms || 0);
      } else if (sortField === "size") {
        cmp = (a.size_bytes || 0) - (b.size_bytes || 0);
      } else {
        cmp = a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" });
      }
      return sortDir === "asc" ? cmp : -cmp;
    });
    return filtered;
  }, [listing?.entries, filterText, sortField, sortDir]);

  const selectedCount = selectedPaths.size;
  const singleSelectedApkPath = useMemo(() => {
    if (side !== "local" || !canQuickInstallApk || selectedPaths.size !== 1) return null;
    const onlyPath = Array.from(selectedPaths)[0];
    const entry = listing?.entries.find((e) => e.path === onlyPath);
    if (!entry || entry.is_dir || !isApkPackageName(entry.name)) return null;
    return entry.path;
  }, [canQuickInstallApk, listing?.entries, selectedPaths, side]);

  const remoteDirsOnlyHint = useMemo(() => {
    if (side !== "remote" || !isAndroidRemoteTarget || !listing) return false;
    return listing.entries.length > 0 && listing.entries.every((e) => e.is_dir);
  }, [isAndroidRemoteTarget, listing, side]);

  const canAcceptOsFiles = Boolean(onDropUploadFiles && !disabled && !atDrivesRoot);
  const canAcceptCrossPane = Boolean(onDropCrossPaneEntries && !disabled && !atDrivesRoot);

  const toggleSort = (field: SortField) => {
    if (sortField === field) {
      setSortDir((d) => (d === "asc" ? "desc" : "asc"));
    } else {
      setSortField(field);
      setSortDir(field === "name" ? "asc" : "desc");
    }
  };

  const acceptsDragEvent = (e: ReactDragEvent<HTMLElement>): boolean => {
    const types = Array.from(e.dataTransfer?.types ?? []);
    if (canAcceptCrossPane && types.includes(CROSS_PANE_MIME)) return true;
    if (canAcceptOsFiles && types.includes("Files")) return true;
    return false;
  };

  const handleDragEnter = (e: ReactDragEvent<HTMLDivElement>) => {
    if (!acceptsDragEvent(e)) return;
    e.preventDefault();
    e.stopPropagation();
    dragDepthRef.current += 1;
    setDragOver(true);
  };

  const handleDragOver = (e: ReactDragEvent<HTMLDivElement>) => {
    if (!acceptsDragEvent(e)) return;
    e.preventDefault();
    e.stopPropagation();
    e.dataTransfer.dropEffect = "copy";
    if (!dragOver) setDragOver(true);
  };

  const handleDragLeave = (e: ReactDragEvent<HTMLDivElement>) => {
    if (!canAcceptOsFiles && !canAcceptCrossPane) return;
    e.preventDefault();
    e.stopPropagation();
    dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
    if (dragDepthRef.current === 0) {
      setDragOver(false);
    }
  };

  const handleDrop = (e: ReactDragEvent<HTMLDivElement>) => {
    if (!canAcceptOsFiles && !canAcceptCrossPane) return;
    e.preventDefault();
    e.stopPropagation();
    dragDepthRef.current = 0;
    setDragOver(false);

    if (canAcceptCrossPane && onDropCrossPaneEntries) {
      const rawPayload = e.dataTransfer?.getData(CROSS_PANE_MIME);
      if (rawPayload) {
        try {
          const parsed = JSON.parse(rawPayload) as CrossPaneDragPayload;
          if (parsed && parsed.side !== side && Array.isArray(parsed.entries) && parsed.entries.length > 0) {
            onDropCrossPaneEntries(parsed.entries);
            return;
          }
        } catch {
          // fall through
        }
      }
    }

    if (canAcceptOsFiles && onDropUploadFiles) {
      const files = Array.from(e.dataTransfer?.files ?? []);
      if (files.length > 0) {
        onDropUploadFiles(files);
      }
    }
  };

  return (
    <div
      className="kr-fm-pane"
      data-side={side}
      onDragEnter={handleDragEnter}
      onDragOver={handleDragOver}
      onDragLeave={handleDragLeave}
      onDrop={handleDrop}
    >
      {dragOver && (canAcceptOsFiles || canAcceptCrossPane) && (
        <div
          style={{
            position: "absolute",
            inset: 6,
            zIndex: 25,
            borderRadius: 10,
            border: "2px dashed var(--accent)",
            background: "rgba(15, 23, 42, 0.84)",
            backdropFilter: "blur(6px)",
            WebkitBackdropFilter: "blur(6px)",
            color: "#f8fafc",
            display: "flex",
            flexDirection: "column",
            alignItems: "center",
            justifyContent: "center",
            gap: 6,
            padding: 16,
            textAlign: "center",
            pointerEvents: "none",
          }}
        >
          <FolderDown size={22} aria-hidden />
          <div style={{ fontSize: 13.5, fontWeight: 700 }}>
            {side === "local" ? t("drawer.fmDropReceiveTitle") : t("drawer.fmDropOverlayTitle")}
          </div>
          <div
            style={{
              fontSize: 11.5,
              color: "rgba(226, 232, 240, 0.85)",
              maxWidth: "90%",
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
            }}
          >
            {t("drawer.fmDropOverlaySub", {
              dir: listing?.current_path || dropDestFallback || "/",
            })}
          </div>
        </div>
      )}

      <div className="kr-fm-pane-head">
        <div className="kr-fm-heading">
          {side === "local" ? <HardDrive size={16} aria-hidden /> : <Monitor size={16} aria-hidden />}
          <div className="kr-fm-heading-name">
            <strong title={title}>{title}</strong>
            {subtitle && <span title={subtitle}>{subtitle}</span>}
          </div>
          {singleSelectedApkPath && onInstallSelectedApk && (
            <button
              type="button"
              className="kr-fm-icon-btn"
              disabled={installingApk}
              onClick={() => onInstallSelectedApk(singleSelectedApkPath)}
              title={installingApk ? t("drawer.installingApk") : t("proHome.toolInstallApk")}
              aria-label={t("proHome.toolInstallApk")}
            >
              <Package size={16} aria-hidden />
            </button>
          )}
          {onQuickUploadClick && (
            <button
              type="button"
              className="kr-fm-icon-btn"
              onClick={onQuickUploadClick}
              title={t("drawer.fmUploadPickerBtn")}
              aria-label={t("drawer.fmUploadPickerBtn")}
            >
              <FileUp size={16} aria-hidden />
              <span className="kr-fm-optional-label">{t("drawer.fmUploadPickerBtn")}</span>
            </button>
          )}
          {onMultiSendClick && (
            <button
              type="button"
              className="kr-fm-icon-btn"
              onClick={onMultiSendClick}
              title={t("drawer.fmMultiSendTooltip")}
              aria-label={t("drawer.fmMultiSendBtn")}
            >
              <Share2 size={16} aria-hidden />
              <span className="kr-fm-optional-label">{t("drawer.fmMultiSendBtn")}</span>
            </button>
          )}
          <button
            type="button"
            className="kr-fm-icon-btn kr-fm-transfer-btn"
            disabled={transferDisabled}
            onClick={onTransferSelected}
          >
            {side === "local" ? <ArrowRight size={15} aria-hidden /> : <ArrowLeft size={15} aria-hidden />}
            {transferLabel}
          </button>
        </div>

        <div className="kr-fm-toolbar">
          <button
            type="button"
            className="kr-fm-icon-btn"
            disabled={disabled || !canBack}
            onClick={onBack}
            title={t("drawer.fmBackBtn")}
            aria-label={t("drawer.fmBackBtn")}
          >
            <ArrowLeft size={15} aria-hidden />
          </button>
          <button
            type="button"
            className="kr-fm-icon-btn"
            disabled={disabled || !listing?.parent_path}
            onClick={onUp}
            title={t("drawer.fmUpBtn")}
            aria-label={t("drawer.fmUpBtn")}
          >
            <ArrowUp size={15} aria-hidden />
          </button>
          {editingPath ? (
            <form
              className="kr-fm-path-editor"
              onSubmit={(e) => {
                e.preventDefault();
                setEditingPath(false);
                if (!disabled && pathDraft.trim()) onNavigate(pathDraft.trim());
              }}
            >
              <input
                className="kr-input"
                style={{ height: 28, fontSize: 12, padding: "0 8px", borderRadius: 7, flex: 1 }}
                aria-label={t("drawer.fmEditPathTitle")}
                value={pathDraft}
                disabled={disabled}
                autoFocus
                onChange={(e) => setPathDraft(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Escape") {
                    setPathDraft(listing?.current_path ?? "");
                    setEditingPath(false);
                  }
                }}
                onBlur={() => setEditingPath(false)}
              />
            </form>
          ) : (
            <div
              style={{
                flex: 1,
                minWidth: 0,
                height: 28,
                padding: "0 6px",
                borderRadius: 7,
                border: "1px solid var(--border-subtle)",
                background: "var(--bg-subbox)",
                display: "flex",
                alignItems: "center",
                gap: 2,
                overflowX: "auto",
                scrollbarWidth: "none",
              }}
              onDoubleClick={() => {
                if (!disabled) setEditingPath(true);
              }}
            >
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: 2,
                  flex: 1,
                  minWidth: 0,
                  overflowX: "auto",
                  scrollbarWidth: "none",
                }}
              >
                {breadcrumbs.map((crumb, idx) => {
                  const isLast = idx === breadcrumbs.length - 1;
                  return (
                    <span
                      key={`${crumb.targetPath}-${idx}`}
                      style={{ display: "inline-flex", alignItems: "center", gap: 2, flexShrink: 0 }}
                    >
                      {idx > 0 && (
                        <span style={{ fontSize: 10.5, color: "var(--text-muted)", opacity: 0.65 }}>
                          /
                        </span>
                      )}
                      <button
                        type="button"
                        disabled={disabled}
                        onClick={() => onNavigate(crumb.targetPath)}
                        style={{
                          border: "none",
                          background: isLast ? "var(--accent-soft)" : "transparent",
                          color: isLast ? "var(--accent-text)" : "var(--text-secondary)",
                          fontWeight: isLast ? 600 : 500,
                          fontSize: 11.5,
                          padding: "2px 5px",
                          borderRadius: 5,
                          cursor: disabled ? "default" : "pointer",
                          maxWidth: 140,
                          overflow: "hidden",
                          textOverflow: "ellipsis",
                          whiteSpace: "nowrap",
                        }}
                        title={crumb.targetPath}
                      >
                        {crumb.label}
                      </button>
                    </span>
                  );
                })}
              </div>
              <button
                type="button"
                disabled={disabled}
                title={t("drawer.fmEditPathTitle")}
                aria-label={t("drawer.fmEditPathTitle")}
                onClick={() => setEditingPath(true)}
                style={{
                  border: "none",
                  background: "transparent",
                  color: "var(--text-muted)",
                  fontSize: 11,
                  padding: "2px 4px",
                  borderRadius: 4,
                  cursor: disabled ? "default" : "pointer",
                  flexShrink: 0,
                }}
              >
                <Pencil size={13} aria-hidden />
              </button>
            </div>
          )}
          <button
            type="button"
            className="kr-fm-icon-btn"
            disabled={disabled || loading}
            onClick={onRefresh}
            title={t("drawer.fmRefreshBtn")}
            aria-label={t("drawer.fmRefreshBtn")}
          >
            <RefreshCw size={15} aria-hidden />
          </button>
        </div>

        <div className="kr-fm-toolbar">
          <input
            type="search"
            className="kr-input"
            value={filterText}
            disabled={disabled}
            onChange={(e) => setFilterText(e.target.value)}
            placeholder={t("drawer.fmFilterPlaceholder")}
            aria-label={t("drawer.fmFilterPlaceholder")}
          />
          <button
            type="button"
            className="kr-fm-icon-btn"
            disabled={disabled}
            onClick={onHome}
            title={t("drawer.fmHomeBtn")}
            aria-label={t("drawer.fmHomeBtn")}
          >
            <House size={15} aria-hidden />
          </button>
          <button
            type="button"
            className="kr-fm-icon-btn"
            disabled={disabled}
            onClick={onQuickDir}
            title={quickLabel}
            aria-label={quickLabel}
          >
            <FolderDown size={15} aria-hidden />
          </button>
          <button
            type="button"
            className="kr-fm-icon-btn"
            disabled={disabled || atDrivesRoot}
            onClick={() => {
              setConfirmingDelete(false);
              setCreatingFolder((v) => !v);
            }}
            title={t("drawer.fmNewFolderBtn")}
            aria-label={t("drawer.fmNewFolderBtn")}
          >
            <FolderPlus size={15} aria-hidden />
          </button>
          <button
            type="button"
            className="kr-fm-icon-btn"
            disabled={disabled || selectedCount === 0}
            onClick={() => {
              setCreatingFolder(false);
              setConfirmingDelete((v) => !v);
            }}
            title={t("drawer.fmDeleteBtn")}
            aria-label={t("drawer.fmDeleteBtn")}
          >
            <Trash2 size={15} aria-hidden />
          </button>
        </div>

        {creatingFolder && (
          <form
            style={{ display: "flex", gap: 6, alignItems: "center" }}
            onSubmit={(e) => {
              e.preventDefault();
              const clean = newFolderName.trim();
              if (!clean) return;
              void onCreateDir(clean).then(() => {
                setNewFolderName("");
                setCreatingFolder(false);
              });
            }}
          >
            <input
              className="kr-input"
              style={{ height: 28, fontSize: 12, padding: "0 8px", flex: 1 }}
              value={newFolderName}
              onChange={(e) => setNewFolderName(e.target.value)}
              placeholder={t("drawer.fmNewFolderPrompt")}
              autoFocus
            />
            <button type="submit" className="kr-btn primary" aria-label={t("drawer.fmNewFolderBtn")}>
              <Check size={15} aria-hidden />
            </button>
            <button
              type="button"
              className="kr-btn"
              aria-label={t("common.cancel")}
              onClick={() => setCreatingFolder(false)}
            >
              <X size={15} aria-hidden />
            </button>
          </form>
        )}

        {confirmingDelete && selectedCount > 0 && (
          <div
            style={{
              display: "flex",
              alignItems: "center",
              flexWrap: "wrap",
              justifyContent: "space-between",
              gap: 8,
              padding: "6px 8px",
              borderRadius: 8,
              background: "var(--danger-soft)",
              border: "1px solid var(--danger-border)",
              fontSize: 11.5,
            }}
          >
            <span style={{ color: "var(--danger-text)" }}>
              {t("drawer.fmDeleteConfirm", { count: selectedCount })}
            </span>
            <div style={{ display: "flex", gap: 6, flexShrink: 0 }}>
              <button
                type="button"
                className="kr-btn danger"
                style={{ height: 24, fontSize: 11, padding: "0 8px" }}
                onClick={() => {
                  void onDeleteSelected().then(() => setConfirmingDelete(false));
                }}
              >
                {t("drawer.fmDeleteBtn")}
              </button>
              <button
                type="button"
                className="kr-btn"
                style={{ height: 24, fontSize: 11, padding: "0 8px" }}
                aria-label={t("common.cancel")}
                onClick={() => setConfirmingDelete(false)}
              >
                <X size={15} aria-hidden />
              </button>
            </div>
          </div>
        )}

        {remoteDirsOnlyHint && (
          <div style={{ fontSize: 11, color: "var(--text-muted)", lineHeight: 1.4 }}>
            {t("drawer.fmRemoteAndroidDirsOnlyHint")}
          </div>
        )}
      </div>

      <div className="kr-fm-table-head">
        <div className="kr-fm-name">
          <input
            type="checkbox"
            aria-label={t("drawer.fmSelectAll")}
            title={t("drawer.fmSelectAll")}
            disabled={disabled || atDrivesRoot || !sortedFilteredEntries.length}
            checked={sortedFilteredEntries.length > 0 && sortedFilteredEntries.every((entry) => selectedPaths.has(entry.path))}
            onChange={(event) => onSelectAll(event.target.checked ? sortedFilteredEntries : [])}
          />
          <button type="button" onClick={() => toggleSort("name")}>
            {t("drawer.fmColName")} {sortField === "name" ? (sortDir === "asc" ? "↑" : "↓") : ""}
          </button>
          {selectedCount > 0 && (
            <span className="kr-fm-selected-count">{t("drawer.fmSelectedCount", { count: selectedCount })}</span>
          )}
        </div>
        <button type="button" onClick={() => toggleSort("modified")}>
          {t("drawer.fmColModified")} {sortField === "modified" ? (sortDir === "asc" ? "↑" : "↓") : ""}
        </button>
        <button type="button" onClick={() => toggleSort("size")}>
          {t("drawer.fmColSize")} {sortField === "size" ? (sortDir === "asc" ? "↑" : "↓") : ""}
        </button>
      </div>

      <div className="kr-fm-list" title={canAcceptCrossPane ? t("drawer.fmDragTip") : undefined}>
        {side === "local" && isAndroidControllerOnly ? (
          <div
            style={{
              padding: 24,
              display: "flex",
              flexDirection: "column",
              alignItems: "center",
              gap: 10,
              textAlign: "center",
              fontSize: 12.5,
              color: "var(--text-secondary)",
            }}
          >
            <div style={{ fontWeight: 700, color: "var(--text-strong)" }}>
              {t("drawer.fmAndroidControllerScopedTitle")}
            </div>
            <div>{t("drawer.fmAndroidControllerScopedDesc")}</div>
            {onQuickUploadClick && (
              <button
                type="button"
                className="kr-btn primary"
                style={{ height: 30, padding: "0 14px", fontSize: 12 }}
                onClick={onQuickUploadClick}
              >
                {t("drawer.fmAndroidControllerScopedBtn")}
              </button>
            )}
          </div>
        ) : disabled ? (
          <div style={{ padding: 24, textAlign: "center", fontSize: 12.5, color: "var(--text-secondary)", lineHeight: 1.6 }}>
            {disabledHint}
          </div>
        ) : loading && !listing ? (
          <div style={{ padding: 24, textAlign: "center", fontSize: 12.5, color: "var(--text-muted)" }}>
            {t("desk.loading")}
          </div>
        ) : error ? (
          <div
            style={{
              padding: 18,
              fontSize: 12,
              color: "var(--danger-text)",
              lineHeight: 1.5,
              display: "flex",
              flexDirection: "column",
              alignItems: "flex-start",
              gap: 10,
            }}
          >
            {errorPermissionDenied && (
              <div style={{ fontSize: 12.5, fontWeight: 700, color: "var(--text-strong)" }}>
                <Lock size={14} aria-hidden /> {t("drawer.fmPermDeniedTitle")}
              </div>
            )}
            <span>{error}</span>
            <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
              {(listing?.parent_path || canBack) && (
                <button
                  type="button"
                  className="kr-btn"
                  style={{ height: 28, fontSize: 12, padding: "0 12px" }}
                  onClick={() => {
                    if (listing?.parent_path) {
                      onUp();
                    } else {
                      onBack();
                    }
                  }}
                >
                  ↑ {t("drawer.fmUpBtn")}
                </button>
              )}
              <button
                type="button"
                className="kr-btn primary"
                style={{ height: 28, fontSize: 12, padding: "0 12px" }}
                onClick={onRefresh}
              >
                ↻ {t("drawer.fmRetryBtn")}
              </button>
            </div>
          </div>
        ) : sortedFilteredEntries.length === 0 ? (
          <div
            style={{
              padding: 24,
              textAlign: "center",
              fontSize: 12.5,
              color: "var(--text-muted)",
              display: "flex",
              flexDirection: "column",
              alignItems: "center",
              gap: 8,
            }}
          >
            {filterText.trim() && (listing?.entries.length ?? 0) > 0 ? (
              <>
                <span>{t("drawer.fmFilterEmpty", { query: filterText.trim() })}</span>
                <button
                  type="button"
                  className="kr-btn"
                  style={{ height: 26, fontSize: 11.5, padding: "0 10px" }}
                  onClick={() => setFilterText("")}
                >
                  {t("drawer.fmClearFilterBtn")}
                </button>
              </>
            ) : (
              <>
                <span>{t("drawer.fmEmptyDir")}</span>
                {(canAcceptOsFiles || canAcceptCrossPane) && (
                  <span style={{ fontSize: 11.5, opacity: 0.8 }}>{t("drawer.fmDropHintEmpty")}</span>
                )}
              </>
            )}
          </div>
        ) : (
          sortedFilteredEntries.map((entry) => {
            const isSel = selectedPaths.has(entry.path);
            return (
              <div
                key={entry.path}
                className={`kr-fm-row ${isSel ? "selected" : ""}`}
                draggable={!atDrivesRoot}
                onDragStart={(e) => {
                  if (atDrivesRoot) return;
                  const dragEntries =
                    isSel && listing
                      ? listing.entries.filter((it) => selectedPaths.has(it.path))
                      : [entry];
                  const payload: CrossPaneDragPayload = {
                    side,
                    entries: dragEntries.map((it) => ({
                      path: it.path,
                      name: it.name,
                      isDir: it.is_dir,
                      sizeBytes: it.size_bytes,
                    })),
                  };
                  e.dataTransfer.effectAllowed = "copy";
                  e.dataTransfer.setData(CROSS_PANE_MIME, JSON.stringify(payload));
                }}
                onClick={(e) => onToggleSelect(entry, e.metaKey || e.ctrlKey || e.shiftKey)}
                onDoubleClick={() => {
                  if (entry.is_dir) {
                    onNavigate(entry.path);
                  }
                }}
              >
                <div className="kr-fm-name">
                  <input
                    type="checkbox"
                    aria-label={entry.name}
                    checked={isSel}
                    onChange={() => onToggleSelect(entry, true)}
                    onClick={(event) => event.stopPropagation()}
                  />
                  {entry.is_dir ? <Folder size={16} aria-hidden /> : <FileIcon size={16} aria-hidden />}
                  {entry.is_dir ? (
                    <button
                      type="button"
                      className="kr-fm-dir"
                      onClick={(event) => {
                        event.stopPropagation();
                        onNavigate(entry.path);
                      }}
                    >
                      <TransferFileName name={entry.name} />
                    </button>
                  ) : <TransferFileName name={entry.name} />}
                </div>
                <span className="kr-fm-meta kr-fm-modified">{formatModifiedTime(entry.modified_ms)}</span>
                <span className="kr-fm-meta kr-fm-size">
                  {entry.is_dir ? t("batchPush.folderTag") : formatBytes(entry.size_bytes)}
                </span>
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}

/**
 * Native core dual-pane bidirectional file manager and background transfer queue.
 */
export function TransferToolsView(props: TransferToolsViewProps) {
  const {
    t,
    hosts,
    cloudNodes,
    discovered,
    smartConnectAvailable,
    connecting,
    bookmarks = [],
    localDeviceId = "",
    selectedSelfHostedId = null,
    selectedOfficialNodeId = null,
    activeHost,
    transferHostId = activeHost?.host_id,
    activeTarget,
    fileTransferHooks,
    installingApk = false,
    allFilesAccessGranted = true,
    isAndroidControllerOnly = false,
    onSelectTransferTarget,
    onConnectCloudHostForTransfer,
    onConnectForTransfer,
    onRefreshTransferTargets,
    onReconnectHost,
    onRequestAllFilesPermission,
    onQuickInstallApkPath,
    onGoDevices,
    onShowToast,
  } = props;

  const [addressOrId, setAddressOrId] = useState("");
  const [queueMode, setQueueMode] = useState<QueueMode>("split");
  const [queueScope, setQueueScope] = useState<QueueScope>("current");
  const [browserSide, setBrowserSide] = useState<"local" | "remote">("local");
  const [batchPushOpen, setBatchPushOpen] = useState(false);
  const [batchPushInitialItems, setBatchPushInitialItems] = useState<BatchSourceItem[]>([]);
  const quickUploadInputRef = useRef<HTMLInputElement | null>(null);
  const quickApkInputRef = useRef<HTMLInputElement | null>(null);

  const [localListing, setLocalListing] = useState<RemoteFilesListing | null>(null);
  const [localLoading, setLocalLoading] = useState(false);
  const [localError, setLocalError] = useState<string | null>(null);
  const [localPermDenied, setLocalPermDenied] = useState(false);
  const [localHistory, setLocalHistory] = useState<string[]>([]);
  const [localSelected, setLocalSelected] = useState<Set<string>>(new Set());

  const [remoteListing, setRemoteListing] = useState<RemoteFilesListing | null>(null);
  const [remoteLoading, setRemoteLoading] = useState(false);
  const [remoteError, setRemoteError] = useState<string | null>(null);
  const [remotePermDenied, setRemotePermDenied] = useState(false);
  const [remoteHistory, setRemoteHistory] = useState<string[]>([]);
  const [remoteSelected, setRemoteSelected] = useState<Set<string>>(new Set());
  const activeDirectoryTargetRef = useRef("");
  const pendingRemoteLoadRef = useRef<symbol | null>(null);

  const remoteRememberKey =
    activeHost && activeTarget ? `${activeHost.host_id}:${activeTarget.id}` : "";

  const pickerGroups = useMemo(
    () =>
      buildTransferDevicePickerGroups(hosts, cloudNodes, activeHost, activeTarget, {
        discovered,
        bookmarks,
        localDeviceId,
        smartConnectAvailable,
      }),
    [activeHost, activeTarget, bookmarks, cloudNodes, discovered, hosts, localDeviceId, smartConnectAvailable]
  );

  const hasDeviceOptions =
    pickerGroups.connected.length > 0 || pickerGroups.online.length > 0 || pickerGroups.direct.length > 0;
  const selectedPairValue = pickerGroups.connected.find((entry) => entry.isSelected)?.key ?? "";
  const selectDevice = (key: string) => {
    const connected = pickerGroups.connected.find((entry) => entry.key === key);
    if (connected) {
      onSelectTransferTarget(connected.host.host_id, connected.target.id);
      return;
    }
    const online = pickerGroups.online.find((entry) => entry.key === key);
    if (online) {
      onConnectCloudHostForTransfer(online.node, online.targetId);
      return;
    }
    const direct = pickerGroups.direct.find((entry) => entry.key === key);
    if (direct) {
      const { action, name } = direct;
      const address = action.mode === "peer" ? `peer:${action.peerId}` : action.addr;
      onConnectForTransfer(address, action.pin, name);
    }
  };

  const isTargetLive = Boolean(
    activeHost &&
      activeTarget &&
      (activeTarget.status === "running" || activeTarget.status === "online")
  );

  const isAndroidOrVmTarget = Boolean(
    activeTarget &&
      (activeTarget.capabilities.node_kind === "android_device" ||
        activeTarget.capabilities.node_kind === "kuku_vm_instance" ||
        Boolean(activeTarget.capabilities.android))
  );

  const loadLocalDir = useCallback(
    async (path?: string | null, pushHistory = true) => {
      if (isAndroidControllerOnly) return;
      setLocalLoading(true);
      setLocalError(null);
      setLocalPermDenied(false);
      try {
        const res = await remoteApi.listLocalFiles(path ?? null);
        if (
          pushHistory &&
          localListing?.current_path &&
          localListing.current_path !== res.current_path
        ) {
          setLocalHistory((prev) => [...prev.slice(-24), localListing.current_path]);
        }
        setLocalListing(res);
        setRememberedLocalDir(res.current_path);
        setLocalSelected(new Set());
      } catch (err) {
        setLocalPermDenied(isPermissionDeniedError(err));
        setLocalError(localizeRemoteError(err, t));
      } finally {
        setLocalLoading(false);
      }
    },
    [isAndroidControllerOnly, localListing?.current_path, t]
  );

  const loadRemoteDir = useCallback(
    async (path?: string | null, pushHistory = true) => {
      if (!activeHost || !activeTarget || activeDirectoryTargetRef.current !== remoteRememberKey) return;
      const request = Symbol();
      pendingRemoteLoadRef.current = request;
      const isCurrent = () => pendingRemoteLoadRef.current === request;
      setRemoteLoading(true);
      setRemoteError(null);
      setRemotePermDenied(false);
      try {
        if (!activeHost.connected && onReconnectHost) {
          await onReconnectHost(activeHost.host_id);
          if (!isCurrent()) return;
        }
        let res: RemoteFilesListing;
        try {
          res = await remoteApi.listRemoteFiles(activeHost.host_id, activeTarget.id, path ?? null);
        } catch (firstErr) {
          if (!isCurrent()) return;
          const msg = String(firstErr).toLowerCase();
          const shouldReconnect =
            Boolean(onReconnectHost) &&
            (msg.includes("closed") ||
              msg.includes("disconnected") ||
              msg.includes("not connected") ||
              msg.includes("timed out"));
          if (shouldReconnect && onReconnectHost && (await onReconnectHost(activeHost.host_id))) {
            if (!isCurrent()) return;
            res = await remoteApi.listRemoteFiles(
              activeHost.host_id,
              activeTarget.id,
              path ?? null
            );
          } else {
            throw firstErr;
          }
        }
        if (!isCurrent()) return;
        if (
          pushHistory &&
          remoteListing?.current_path &&
          remoteListing.current_path !== res.current_path
        ) {
          setRemoteHistory((prev) => [...prev.slice(-24), remoteListing.current_path]);
        }
        setRemoteListing(res);
        setRememberedRemoteDir(remoteRememberKey, res.current_path);
        setRemoteSelected(new Set());
      } catch (err) {
        if (!isCurrent()) return;
        setRemotePermDenied(isPermissionDeniedError(err));
        setRemoteError(localizeRemoteError(err, t));
      } finally {
        if (isCurrent()) {
          pendingRemoteLoadRef.current = null;
          setRemoteLoading(false);
        }
      }
    },
    [activeHost, activeTarget, onReconnectHost, remoteListing?.current_path, remoteRememberKey, t]
  );

  const mergedHooks = useMemo<FileTransferRunnerHooks>(
    () => ({
      ...fileTransferHooks,
      onBatchFinished: (info) => {
        fileTransferHooks.onBatchFinished?.(info);
        if (activeDirectoryTargetRef.current !== `${info.hostId}:${info.targetId}`) return;
        if (info.side === "remote") {
          if (pendingRemoteLoadRef.current) return;
          void loadRemoteDir(remoteListing?.current_path ?? info.destDir ?? null, false);
        } else {
          void loadLocalDir(localListing?.current_path ?? info.destDir ?? null, false);
        }
      },
    }),
    [fileTransferHooks, loadLocalDir, loadRemoteDir, localListing?.current_path, remoteListing?.current_path]
  );

  useEffect(() => {
    ensureFileTransferProgressListener(listenHostEvent);
    updateFileTransferRunnerHooks(mergedHooks);
  }, [mergedHooks]);

  useEffect(() => {
    const remembered = getRememberedLocalDir();
    void loadLocalDir(remembered ?? null, false);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isAndroidControllerOnly]);

  useLayoutEffect(() => {
    activeDirectoryTargetRef.current = isTargetLive ? remoteRememberKey : "";
    setRemoteListing(null);
    setRemoteLoading(false);
    setRemoteHistory([]);
    setRemoteSelected(new Set());
    setRemoteError(null);
    setRemotePermDenied(false);
    if (isTargetLive && activeHost && activeTarget) {
      const remembered = remoteRememberKey ? getRememberedRemoteDir(remoteRememberKey) : null;
      void loadRemoteDir(remembered ?? null, false);
    }
    return () => {
      activeDirectoryTargetRef.current = "";
      pendingRemoteLoadRef.current = null;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeHost?.host_id, activeHost?.connected, activeTarget?.id, isTargetLive]);

  const toggleSelection = (
    setter: React.Dispatch<React.SetStateAction<Set<string>>>,
    entry: RemoteFileEntry,
    multi: boolean
  ) => {
    setter((prev) => {
      const next = new Set(multi ? prev : []);
      if (prev.has(entry.path) && multi) {
        next.delete(entry.path);
      } else {
        next.add(entry.path);
      }
      return next;
    });
  };

  const enqueuePushEntries = useCallback(
    async (
      entries: Array<{ path: string; name: string; isDir: boolean; sizeBytes: number }>
    ) => {
      if (!activeHost || !activeTarget || entries.length === 0) return;
      const destDir =
        remoteListing && !isVirtualDrivesRoot(remoteListing.current_path)
          ? remoteListing.current_path
          : "/";
      const specs: FileTransferTaskSpec[] = [];
      for (const item of entries) {
        if (item.isDir) {
          try {
            const expanded = await remoteApi.expandLocalDropPaths([item.path]);
            const folderTasks = buildFolderUploadTasks({
              hostId: activeHost.host_id,
              targetId: activeTarget.id,
              hostName: activeHost.host_name,
              folderName: item.name,
              folderPath: item.path,
              destDir,
            }, expanded);
            specs.push(...folderTasks);
          } catch (err) {
            onShowToast(localizeRemoteError(err, t));
          }
        } else {
          specs.push({
            kind: "upload_local",
            hostId: activeHost.host_id,
            hostName: activeHost.host_name,
            targetId: activeTarget.id,
            localPath: item.path,
            fileName: item.name,
            sizeBytes: item.sizeBytes,
            destDir,
            batchDestDir: destDir,
          });
        }
      }
      if (specs.length > 0) {
        setQueueMode("split");
        enqueueFileTransferTasks(specs, mergedHooks);
      }
    },
    [activeHost, activeTarget, mergedHooks, remoteListing, onShowToast, t]
  );

  const enqueuePullEntries = useCallback(
    (entries: Array<{ path: string; name: string; isDir: boolean; sizeBytes: number }>) => {
      if (!activeHost || !activeTarget || !localListing || entries.length === 0) return;
      if (isVirtualDrivesRoot(localListing.current_path)) return;
      const localDest = localListing.current_path;
      const specs: FileTransferTaskSpec[] = entries.map((item) => ({
        kind: item.isDir ? "download_dir" : "download_file",
        hostId: activeHost.host_id,
        hostName: activeHost.host_name,
        targetId: activeTarget.id,
        remotePath: item.path,
        fileName: item.name,
        sizeBytes: item.sizeBytes,
        localDest,
      }));
      setQueueMode("split");
      enqueueFileTransferTasks(specs, mergedHooks);
    },
    [activeHost, activeTarget, localListing, mergedHooks]
  );

  const handleDropWebFiles = useCallback(
    (files: File[]) => {
      if (!activeHost || !activeTarget || files.length === 0) return;
      const rawDest = remoteListing?.current_path ?? null;
      const destDir = rawDest && !isVirtualDrivesRoot(rawDest) ? rawDest : null;
      const specs: FileTransferTaskSpec[] = files.map((file) => ({
        kind: "upload_web_file",
        hostId: activeHost.host_id,
        hostName: activeHost.host_name,
        targetId: activeTarget.id,
        file,
        fileName: file.name,
        sizeBytes: file.size,
        destDir,
        batchDestDir: destDir,
      }));
      setQueueMode("split");
      enqueueFileTransferTasks(specs, mergedHooks);
    },
    [activeHost, activeTarget, mergedHooks, remoteListing?.current_path]
  );

  const handleOpenBatchPush = useCallback(() => {
    const items: BatchSourceItem[] = [];
    if (localListing && localSelected.size > 0) {
      for (const entry of localListing.entries) {
        if (!localSelected.has(entry.path)) continue;
        items.push({
          id: `local-${entry.path}`,
          kind: "local",
          name: entry.name,
          sizeBytes: entry.size_bytes,
          isDir: entry.is_dir,
          localPath: entry.path,
        });
      }
    }
    setBatchPushInitialItems(items);
    setBatchPushOpen(true);
  }, [localListing, localSelected]);

  const handleSendSelectedToRemote = () => {
    if (!localListing) return;
    const picked = localListing.entries
      .filter((e) => localSelected.has(e.path))
      .map((e) => ({
        path: e.path,
        name: e.name,
        isDir: e.is_dir,
        sizeBytes: e.size_bytes,
      }));
    void enqueuePushEntries(picked);
  };

  const handleReceiveSelectedFromRemote = () => {
    if (!remoteListing) return;
    const picked = remoteListing.entries
      .filter((e) => remoteSelected.has(e.path))
      .map((e) => ({
        path: e.path,
        name: e.name,
        isDir: e.is_dir,
        sizeBytes: e.size_bytes,
      }));
    enqueuePullEntries(picked);
  };

  const remoteQuickPath =
    activeTarget?.capabilities.node_kind === "kuku_vm_instance" ||
    activeTarget?.capabilities.node_kind === "android_device"
      ? "/sdcard/Download/KukuShare"
      : "/";

  return (
    <div className="kr-fm-workspace kr-scroll">
      <input
        ref={quickUploadInputRef}
        type="file"
        multiple
        style={{ display: "none" }}
        onChange={(e) => {
          const files = Array.from(e.target.files ?? []);
          e.target.value = "";
          if (files.length > 0) handleDropWebFiles(files);
        }}
      />
      <input
        ref={quickApkInputRef}
        type="file"
        accept=".apk,.apks"
        style={{ display: "none" }}
        onChange={(e) => {
          const file = e.target.files?.[0];
          e.target.value = "";
          if (!file || !onQuickInstallApkPath) return;
          void remoteApi
            .stageLocalPackageFile(file)
            .then((staged) => onQuickInstallApkPath(staged))
            .catch((err) => onShowToast(localizeRemoteError(err, t)));
        }}
      />

      {!allFilesAccessGranted && onRequestAllFilesPermission && (
        <div
          className="kr-card"
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 12,
            padding: "10px 14px",
            flexWrap: "wrap",
          }}
        >
          <div style={{ display: "flex", flexDirection: "column", gap: 2, minWidth: 220, flex: 1 }}>
            <span style={{ fontSize: 13, fontWeight: 700 }}>
              {t("drawer.fmAndroidAllFilesBannerTitle")}
            </span>
            <span style={{ fontSize: 12, color: "var(--text-secondary)" }}>
              {t("drawer.fmAndroidAllFilesBannerDesc")}
            </span>
          </div>
          <button
            type="button"
            className="kr-btn primary"
            style={{ height: 30, padding: "0 12px", fontSize: 12 }}
            onClick={() => void onRequestAllFilesPermission()}
          >
            {t("drawer.fmAndroidAllFilesBannerBtn")}
          </button>
        </div>
      )}

      <div className="kr-fm-connections">
        <div className="kr-fm-device-bar">
          <div className="kr-fm-device-picker">
            <span style={{ fontSize: 13.5, fontWeight: 700, whiteSpace: "nowrap" }}>
              {t("drawer.targetDeviceLabel")}
            </span>
            {hasDeviceOptions ? (
              <select
                className="kr-input"
                style={{ flex: 1, minWidth: 0 }}
                aria-label={t("drawer.targetDeviceLabel")}
                disabled={connecting}
                value={selectedPairValue}
                onChange={(e) => selectDevice(e.target.value)}
              >
                <option value="" disabled>{t("desk.targetPrompt")}</option>
                {pickerGroups.connected.length > 0 && (
                  <optgroup label={t("desk.deviceGroupConnected")}>
                    {pickerGroups.connected.map(({ key, host, target }) => (
                      <option key={key} value={key}>
                        {formatTransferTargetDisplayName(host.host_name, target.name)}
                      </option>
                    ))}
                  </optgroup>
                )}
                {pickerGroups.online.length > 0 && (
                  <optgroup label={t("desk.deviceGroupOnline")}>
                    {pickerGroups.online.map(({ key, node, targetName }) => (
                      <option key={key} value={key}>
                        {formatTransferTargetDisplayName(node.display_name, targetName)}
                      </option>
                    ))}
                  </optgroup>
                )}
                {pickerGroups.direct.length > 0 && (
                  <optgroup label={t("desk.nearby")}>
                    {pickerGroups.direct.map(({ key, name, addressLabel }) => (
                      <option key={key} value={key}>
                        {formatTransferTargetDisplayName(name, addressLabel)}
                      </option>
                    ))}
                  </optgroup>
                )}
              </select>
            ) : (
              <button type="button" className="kr-btn" style={{ height: 30 }} onClick={onGoDevices}>
                {t("mobile.toolsGoDevicesBtn")}
              </button>
            )}
          </div>

          <form
            className="kr-fm-connect-form"
            onSubmit={(e) => {
              e.preventDefault();
              const address = addressOrId.trim();
              if (address && !connecting) onConnectForTransfer(address);
            }}
          >
            <input
              className="kr-input"
              style={{ flex: 1, minWidth: 0 }}
              aria-label={t("hosts.manualAddrPlaceholder")}
              placeholder={t("desk.peerHint")}
              spellCheck={false}
              autoCapitalize="none"
              value={addressOrId}
              onChange={(e) => setAddressOrId(e.target.value)}
            />
            <button type="submit" className="kr-btn primary" disabled={connecting || !addressOrId.trim()}>
              {connecting ? t("desk.connecting") : t("hosts.connectBtn")}
            </button>
          </form>

          {isTargetLive && isAndroidOrVmTarget && onQuickInstallApkPath && (
            <button
              type="button"
              className="kr-btn"
              disabled={installingApk}
              onClick={() => quickApkInputRef.current?.click()}
            >
              {installingApk ? t("drawer.installingApk") : t("proHome.toolInstallApk")}
            </button>
          )}
        </div>

        {pickerGroups.withoutTargets.length > 0 && (
          <div style={{ display: "flex", flexWrap: "wrap", gap: 8, alignItems: "center" }}>
            {pickerGroups.withoutTargets.map((host) => (
              <button
                key={host.host_id}
                type="button"
                className="kr-btn"
                disabled={connecting}
                onClick={() => onRefreshTransferTargets(host.host_id)}
              >
                {host.host_name} · {t("hosts.refreshBtn")}
              </button>
            ))}
          </div>
        )}
      </div>

      <div className="kr-fm-shell" data-mode={queueMode}>
        <div className="kr-fm-browser" data-side={browserSide}>
          <div className="kr-fm-tabs">
            <button
              type="button"
              aria-pressed={browserSide === "local"}
              title={t("transferQueue.local")}
              onClick={() => setBrowserSide("local")}
            >
              <span>{t("transferQueue.local")}</span>
            </button>
            <button
              type="button"
              aria-pressed={browserSide === "remote"}
              title={activeHost ? `${t("transferQueue.remote")} · ${activeHost.host_name}` : t("transferQueue.remote")}
              onClick={() => setBrowserSide("remote")}
            >
              <span>{t("transferQueue.remote")}{activeHost && " · " + activeHost.host_name}</span>
            </button>
          </div>
          <FileBrowserPane
            t={t}
            side="local"
            title={t("drawer.fmLocalTitle")}
            subtitle={localListing?.current_path}
            listing={localListing}
            loading={localLoading}
            error={localError}
            errorPermissionDenied={localPermDenied}
            isAndroidControllerOnly={isAndroidControllerOnly}
            canQuickInstallApk={Boolean(
              isTargetLive && isAndroidOrVmTarget && onQuickInstallApkPath
            )}
            installingApk={installingApk}
            canBack={localHistory.length > 0}
            selectedPaths={localSelected}
            transferDisabled={
              !isTargetLive ||
              !remoteListing ||
              isVirtualDrivesRoot(remoteListing.current_path) ||
              localSelected.size === 0
            }
            transferLabel={t("transferQueue.upload")}
            quickLabel={t("drawer.fmDownloadsBtn")}
            onBack={() => {
              const prev = localHistory[localHistory.length - 1];
              if (!prev) return;
              setLocalHistory((h) => h.slice(0, -1));
              void loadLocalDir(prev, false);
            }}
            onUp={() => {
              if (localListing?.parent_path) void loadLocalDir(localListing.parent_path, true);
            }}
            onHome={() => void loadLocalDir("@home", true)}
            onQuickDir={() => void loadLocalDir("@downloads", true)}
            onRefresh={() => void loadLocalDir(localListing?.current_path ?? null, false)}
            onNavigate={(p) => void loadLocalDir(p, true)}
            onToggleSelect={(entry, multi) => toggleSelection(setLocalSelected, entry, multi)}
            onSelectAll={(entries) => setLocalSelected(new Set(entries.map((e) => e.path)))}
            onCreateDir={async (name) => {
              if (!localListing) return;
              try {
                await remoteApi.createLocalDir(joinChildPath(localListing.current_path, name));
                await loadLocalDir(localListing.current_path, false);
              } catch (err) {
                onShowToast(localizeRemoteError(err, t));
              }
            }}
            onDeleteSelected={async () => {
              if (!localListing) return;
              for (const p of Array.from(localSelected)) {
                try {
                  await remoteApi.deleteLocalFile(p);
                } catch (err) {
                  onShowToast(localizeRemoteError(err, t));
                }
              }
              await loadLocalDir(localListing.current_path, false);
            }}
            onTransferSelected={handleSendSelectedToRemote}
            onQuickUploadClick={
              isTargetLive ? () => quickUploadInputRef.current?.click() : undefined
            }
            onMultiSendClick={handleOpenBatchPush}
            onDropCrossPaneEntries={
              isTargetLive && localListing && !isVirtualDrivesRoot(localListing.current_path)
                ? (entries) => enqueuePullEntries(entries)
                : undefined
            }
            onInstallSelectedApk={
              onQuickInstallApkPath ? (path) => void onQuickInstallApkPath(path) : undefined
            }
          />

          <FileBrowserPane
            t={t}
            side="remote"
            title={
              activeTarget
                ? `${t("drawer.fmRemoteTitle")} · ${activeTarget.name}`
                : t("drawer.fmRemoteTitle")
            }
            subtitle={activeHost ? activeHost.host_name : undefined}
            listing={remoteListing}
            loading={remoteLoading}
            error={remoteError}
            errorPermissionDenied={remotePermDenied}
            disabled={!isTargetLive}
            disabledHint={t("drawer.fmSelectTargetHint")}
            isAndroidRemoteTarget={isAndroidOrVmTarget}
            canBack={remoteHistory.length > 0}
            selectedPaths={remoteSelected}
            transferDisabled={
              !isTargetLive ||
              !localListing ||
              isVirtualDrivesRoot(localListing.current_path) ||
              remoteSelected.size === 0
            }
            transferLabel={t("transferQueue.download")}
            quickLabel={t("drawer.fmShareDirBtn")}
            dropDestFallback={remoteQuickPath}
            onBack={() => {
              const prev = remoteHistory[remoteHistory.length - 1];
              if (!prev) return;
              setRemoteHistory((h) => h.slice(0, -1));
              void loadRemoteDir(prev, false);
            }}
            onUp={() => {
              if (remoteListing?.parent_path) void loadRemoteDir(remoteListing.parent_path, true);
            }}
            onHome={() => void loadRemoteDir(null, true)}
            onQuickDir={() => void loadRemoteDir(remoteQuickPath, true)}
            onRefresh={() => void loadRemoteDir(remoteListing?.current_path ?? null, false)}
            onNavigate={(p) => void loadRemoteDir(p, true)}
            onToggleSelect={(entry, multi) => toggleSelection(setRemoteSelected, entry, multi)}
            onSelectAll={(entries) => setRemoteSelected(new Set(entries.map((e) => e.path)))}
            onCreateDir={async (name) => {
              if (!activeHost || !activeTarget || !remoteListing) return;
              try {
                await remoteApi.createRemoteDir(
                  activeHost.host_id,
                  activeTarget.id,
                  joinChildPath(remoteListing.current_path, name)
                );
                await loadRemoteDir(remoteListing.current_path, false);
              } catch (err) {
                onShowToast(localizeRemoteError(err, t));
              }
            }}
            onDeleteSelected={async () => {
              if (!activeHost || !activeTarget || !remoteListing) return;
              for (const p of Array.from(remoteSelected)) {
                try {
                  await remoteApi.deleteRemoteFile(activeHost.host_id, activeTarget.id, p);
                } catch (err) {
                  onShowToast(localizeRemoteError(err, t));
                }
              }
              await loadRemoteDir(remoteListing.current_path, false);
            }}
            onTransferSelected={handleReceiveSelectedFromRemote}
            onDropUploadFiles={isTargetLive ? handleDropWebFiles : undefined}
            onDropCrossPaneEntries={
              isTargetLive && remoteListing && !isVirtualDrivesRoot(remoteListing.current_path)
                ? (entries) => void enqueuePushEntries(entries)
                : undefined
            }
          />
        </div>

        <TransferSplitter label={t("transferQueue.resize")} />
        <TransferQueue
          t={t}
          hostId={transferHostId}
          mode={queueMode}
          onChangeMode={setQueueMode}
          scope={queueScope}
          onChangeScope={setQueueScope}
          onShowToast={onShowToast}
        />
      </div>

      <BatchFilePushModal
        open={batchPushOpen}
        onClose={() => setBatchPushOpen(false)}
        onBatchStart={() => {
          setQueueScope("all");
          setQueueMode("split");
        }}
        t={t}
        initialItems={batchPushInitialItems}
        connectedHosts={hosts}
        cloudNodes={cloudNodes}
        bookmarks={bookmarks}
        localDeviceId={localDeviceId}
        fileTransferHooks={mergedHooks}
        selectedSelfHostedId={selectedSelfHostedId}
        selectedOfficialNodeId={selectedOfficialNodeId}
        onShowToast={onShowToast}
      />
    </div>
  );
}
