import { memo, useCallback, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import {
  ArrowDownToLine, ArrowUpFromLine, ChevronDown, ChevronRight, ChevronUp, CircleCheck,
  Folder, FolderOpen, ListChecks, Maximize2, Minimize2, Pause, Play, RotateCcw, Trash2, X,
  type LucideIcon,
} from "lucide-react";
import type { FileTransferJob } from "../types/remote";
import { formatBatchBytes as formatBytes } from "../utils/batchFilePush";
import {
  cancelBatchTransfers,
  canControlFileTransferJob,
  controlFileTransferJobs,
  summarizeTransferJobs,
  useFileTransferJobs,
  usePendingBatchDispatches,
  type FileTransferJobAction,
} from "../utils/fileTransferStore";
import {
  canRevealLocalTransferLocation,
  getTransferLocation,
  revealTransferLocation,
} from "../utils/transferLocation";
import { DecisionDialog } from "./DecisionDialog";
import { Button } from "./ui/button";

export type QueueMode = "split" | "collapsed" | "expanded";
export type QueueScope = "current" | "all";
type Translate = (key: string, params?: Record<string, string | number>) => string;

interface TransferQueueProps {
  t: Translate;
  hostId?: string;
  mode: QueueMode;
  onChangeMode: (mode: QueueMode) => void;
  scope: QueueScope;
  onChangeScope: (scope: QueueScope) => void;
  onShowToast: (text: string) => void;
}

/** Keep the extension and a short suffix visible for similarly named files. */
export function TransferFileName({ name }: { name: string }) {
  const chars = Array.from(name);
  const split = chars.length > 15 ? chars.length - 10 : chars.length;
  return (
    <span className="kr-fm-filename" title={name}>
      <span>{chars.slice(0, split).join("")}</span>
      <span><bdi dir="ltr">{chars.slice(split).join("")}</bdi></span>
    </span>
  );
}

const TRANSFER_SPLIT_KEY = "kuku_transfer_browser_ratio";

export function TransferSplitter({ label }: { label: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const dragOffset = useRef(0);
  const [percent, setPercent] = useState(0);

  useLayoutEffect(() => {
    const handle = ref.current;
    const browser = handle?.previousElementSibling;
    const shell = handle?.parentElement;
    if (!browser || !shell) return;
    try {
      const ratio = Number(window.localStorage.getItem(TRANSFER_SPLIT_KEY));
      if (ratio > 0 && ratio < 1) shell.style.setProperty("--kr-browser-height", ratio * 100 + "%");
    } catch {
      // Storage can be disabled in embedded browsers.
    }
    const measure = () => {
      const height = shell.clientHeight;
      if (height && browser.clientHeight) setPercent(Math.round(100 * browser.clientHeight / height));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(browser);
    return () => observer.disconnect();
  }, []);

  // CSS clamps both sections to their usable minimum, including when the window shrinks.
  const setHeight = (value: number) => {
    ref.current?.parentElement?.style.setProperty("--kr-browser-height", Math.min(100, Math.max(0, value)) + "%");
  };
  const rememberHeight = () => {
    const shell = ref.current?.parentElement;
    const browser = ref.current?.previousElementSibling;
    if (shell?.dataset.mode !== "split" || !shell.clientHeight || !browser?.clientHeight) return;
    const ratio = browser.clientHeight / shell.clientHeight;
    setHeight(ratio * 100);
    try {
      window.localStorage.setItem(TRANSFER_SPLIT_KEY, String(ratio));
    } catch {
      // The in-memory split is still usable without persistence.
    }
  };

  return (
    <div
      ref={ref}
      role="separator"
      tabIndex={0}
      aria-label={label}
      aria-orientation="horizontal"
      aria-valuenow={percent}
      className="kr-fm-splitter"
      title={label}
      onPointerDown={(e) => {
        if (e.button !== 0 || !e.isPrimary) return;
        dragOffset.current = e.clientY - e.currentTarget.getBoundingClientRect().top;
        e.currentTarget.setPointerCapture(e.pointerId);
      }}
      onPointerMove={(e) => {
        if (!e.currentTarget.hasPointerCapture(e.pointerId)) return;
        const parent = e.currentTarget.parentElement;
        if (!parent) return;
        const bounds = parent.getBoundingClientRect();
        if (!bounds.height) return;
        setHeight(100 * (e.clientY - bounds.top - dragOffset.current) / bounds.height);
      }}
      onLostPointerCapture={rememberHeight}
      onKeyDown={(e) => {
        if (e.key === "ArrowUp") setHeight(percent - 5);
        else if (e.key === "ArrowDown") setHeight(percent + 5);
        else if (e.key === "Home") setHeight(0);
        else if (e.key === "End") setHeight(100);
        else return;
        e.preventDefault();
        rememberHeight();
      }}
    />
  );
}

interface QueueGroup {
  key: string;
  batchId?: string;
  jobs: FileTransferJob[];
}

/** Preserve the store's order and keep per-host folders inside their distribution batch. */
function groupJobs(jobs: FileTransferJob[], insideBatch = false) {
  const entries: (FileTransferJob | QueueGroup)[] = [];
  const groups = new Map<string, QueueGroup>();
  for (const job of jobs) {
    const batchId = insideBatch ? undefined : job.batchId;
    if (!batchId && !job.folderId) {
      entries.push(job);
      continue;
    }
    const key = batchId ? "batch:" + batchId : "folder:" + job.hostId + ":" + job.folderId;
    let group = groups.get(key);
    if (!group) {
      group = { key, batchId, jobs: [] };
      entries.push(group);
      groups.set(key, group);
    }
    group.jobs.push(job);
  }
  return entries;
}

function statusLabel(job: FileTransferJob, t: Translate): string {
  switch (job.status) {
    case "cancelled": return t("drawer.fmStatusCancelled");
    case "queued": return t("drawer.fmStatusQueued");
    case "reconnecting": return t("drawer.fmStatusReconnecting");
    case "pausing": return t("transferQueue.pausing");
    case "paused": return t("transferQueue.paused");
    case "cancelling": return t("transferQueue.cancelling");
    case "error": return t("drawer.fmStatusError");
    case "done":
      if (job.skippedReason === "existing_skipped") return t("drawer.fmStatusSkipped");
      return job.dedupHit ? t("drawer.fmDedupBadge") : t("drawer.fmStatusDone");
    case "running":
      return job.phase === "preparing" ? t("drawer.fmStatusPreparing") : t("drawer.fmStatusRunning");
  }
}

function QueueButton({ icon: Icon, label, onClick, disabled, showLabel, tone, hint }: {
  icon: LucideIcon;
  label: string;
  onClick: () => void;
  disabled?: boolean;
  showLabel?: boolean;
  tone?: "main" | "danger";
  hint?: string;
}) {
  return (
    <button type="button" aria-label={label} title={hint ?? label} data-tone={tone}
      disabled={disabled} onClick={onClick}>
      <Icon size={16} aria-hidden />
      {showLabel && label}
    </button>
  );
}

function TransferProgress({ percent, label }: { percent: number; label: string }) {
  return (
    <div className="kr-tq-progress" role="progressbar" aria-label={label} aria-valuenow={percent}>
      <div style={{ width: percent + "%" }} />
    </div>
  );
}

function DownloadContents({ job, t }: { job: FileTransferJob; t: Translate }) {
  const done = job.folderDone ?? 0;
  return (
    <ul className="kr-tq-children">
      {job.folderFiles?.map((path, index) => {
        const complete = job.status === "done" || index < done;
        const waiting = index > done && (job.status === "running" || job.status === "reconnecting");
        return (
          <li key={path}>
            <TransferFileName name={path} />
            <span>{complete ? t("drawer.fmStatusDone") : waiting ? t("drawer.fmStatusQueued") : statusLabel(job, t)}</span>
          </li>
        );
      })}
    </ul>
  );
}

interface RowProps {
  t: Translate;
  showLocalLocation: boolean;
  onLocate: (job: FileTransferJob) => void;
}

function LocationButton({ job, directory = getTransferLocation(job), onLocate, t }: {
  t: Translate;
  onLocate: (job: FileTransferJob) => void;
  job: FileTransferJob;
  directory?: string;
}) {
  return (
    <QueueButton
      icon={FolderOpen}
      label={t("transferQueue.locate")}
      hint={directory ? t("transferQueue.locate") + " · " + directory : t("transferQueue.noLocation")}
      disabled={!directory}
      onClick={() => onLocate(job)}
    />
  );
}

function TransferDetails({ job, size, t, onClose }: {
  job: FileTransferJob;
  size: string;
  t: Translate;
  onClose: () => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    ref.current?.scrollIntoView({ block: "nearest" });
  }, []);
  const upload = job.direction === "upload";
  const localPath = job.localPath || (upload ? job.fromPath : job.toPath);
  const remotePath = upload ? job.toPath : job.fromPath;
  return (
    <div className="kr-tq-inspect" ref={ref}>
      <div className="kr-tq-inspect-body">
        <div>
          <strong>{job.fileName}</strong> · {size}
        </div>
        {localPath && (
          <div className="kr-tq-detail-row">
            <span className="kr-tq-detail-label">{t("transferQueue.local")}</span>
            <span className="kr-tq-detail-value">{localPath}</span>
          </div>
        )}
        {remotePath && (
          <div className="kr-tq-detail-row">
            <span className="kr-tq-detail-label">{job.hostName || job.hostId || t("transferQueue.remote")}</span>
            <span className="kr-tq-detail-value">{remotePath}</span>
          </div>
        )}
        {job.detail && job.detail !== localPath && job.detail !== remotePath && (
          <div className="kr-tq-detail-note" data-status={job.status}>{job.detail}</div>
        )}
      </div>
      <QueueButton icon={X} label={t("common.close")} onClick={onClose} />
    </div>
  );
}

const TransferRow = memo(function TransferRow({ job, t, showLocalLocation, onLocate, onDetails, selected }: RowProps & {
  job: FileTransferJob;
  onDetails: (id?: string) => void;
  selected: boolean;
}) {
  const [open, setOpen] = useState(false);
  const upload = job.direction === "upload";
  const device = job.hostName || job.hostId || t("transferQueue.remote");
  const local = t("transferQueue.local");
  const Icon = job.isDirectory ? Folder : upload ? ArrowUpFromLine : ArrowDownToLine;
  const label = statusLabel(job, t);
  const finished = job.status === "done" || job.status === "error" || job.status === "cancelled";
  const pending = job.status === "pausing" || job.status === "cancelling";
  const paused = job.status === "paused";
  const percent = Math.max(0, Math.min(100, Math.round(job.percent ?? 0)));
  const directory = showLocalLocation ? getTransferLocation(job) : "";
  const size = job.isDirectory && !job.totalBytes ? "—" : formatBytes(job.totalBytes || job.sizeBytes);
  const available = (action: FileTransferJobAction) => canControlFileTransferJob(job, action);
  const control = (action: FileTransferJobAction) => controlFileTransferJobs([job.id], action);
  const totalFiles = job.folderFiles?.length ?? 0;
  const displayName = job.folderPath && job.localPath?.startsWith(job.folderPath)
    ? job.localPath.slice(job.folderPath.length).replace(/^[\\/]+/, "") || job.fileName
    : job.fileName;

  return (
    <div className="kr-tq-line">
      <div className="kr-tq-grid" data-selected={selected}>
        <div className="kr-tq-file">
          {totalFiles > 0 && (
            <button type="button" aria-expanded={open} aria-label={job.fileName} onClick={() => setOpen(!open)}>
              {open ? <ChevronDown size={16} /> : <ChevronRight size={16} />}
            </button>
          )}
          <button type="button" className="kr-tq-name" onClick={() => onDetails(selected ? undefined : job.id)} aria-expanded={selected}
            aria-label={t("transferQueue.details") + " · " + job.fileName}>
            <Icon size={16} aria-hidden />
            <span className="kr-tq-names">
              <TransferFileName name={displayName} />
              <span className="kr-tq-subtitle">
                <span>{upload ? t("transferQueue.upload") : t("transferQueue.download")} · {upload ? local : device} → {upload ? device : local}</span>
                <span className="kr-tq-compact-size"> · {size}</span>
              </span>
            </span>
          </button>
        </div>
        <div className="kr-tq-status" data-status={job.status} title={job.detail}>
          <div className="kr-tq-metrics">
            <span>
              {job.status === "done" && <CircleCheck size={14} aria-hidden />}
              {label}{!finished && percent > 0 && " " + percent + "%"}
            </span>
            {job.status === "running" && job.speedBps && job.speedBps > 0 ? <small>{formatBytes(job.speedBps)}/s</small> : null}
          </div>
          {!finished && <TransferProgress percent={percent} label={job.fileName} />}
          {job.status === "error" && job.detail && (
            <small className="kr-tq-error-detail" title={job.detail}>{job.detail}</small>
          )}
          {totalFiles > 0 && (
            <small>{t("transferQueue.folderProgress", {
              done: job.status === "done" ? totalFiles : job.folderDone ?? 0,
              total: totalFiles,
            })}</small>
          )}
        </div>
        <span className="kr-tq-size">{size}</span>
        {showLocalLocation && (
          <span className="kr-tq-local" title={directory || t("transferQueue.noLocation")}>{directory || "—"}</span>
        )}
        <div className="kr-tq-actions">
          {finished && job.status !== "done" && (
            <QueueButton icon={RotateCcw} label={t("transferQueue.retry")} tone="main"
              disabled={!available("retry")} onClick={() => control("retry")} />
          )}
          {!finished && !pending && (paused ? (
            <QueueButton icon={Play} label={percent ? t("transferQueue.resume") : t("transferQueue.start")} tone="main"
              disabled={!available("resume")} onClick={() => control("resume")} />
          ) : (
            <QueueButton icon={Pause} label={job.status === "queued" ? t("transferQueue.pauseQueued") : t("transferQueue.pause")} tone="main"
              disabled={!available("pause")} onClick={() => control("pause")}
              hint={job.pauseUnsupported ? t("transferQueue.unsupported") : undefined} />
          ))}
          {showLocalLocation && <LocationButton t={t} job={job} directory={directory} onLocate={onLocate} />}
          {finished ? (
            <QueueButton icon={Trash2} label={t("transferQueue.remove")} tone="danger"
              disabled={!available("remove")} onClick={() => control("remove")} />
          ) : (
            <QueueButton icon={X} label={t("transferQueue.cancel")} tone="danger"
              disabled={!available("cancel")} onClick={() => control("cancel")}
              hint={job.cancelUnsupported ? t("transferQueue.unsupported") : undefined} />
          )}
        </div>
      </div>
      {selected && <TransferDetails job={job} t={t} size={size} onClose={() => onDetails()} />}
      {open && totalFiles > 0 && <DownloadContents job={job} t={t} />}
    </div>
  );
});

function controllable(jobs: FileTransferJob[], action: FileTransferJobAction) {
  return jobs.filter((job) => canControlFileTransferJob(job, action)).map((job) => job.id);
}

interface CancelRequest {
  batchId?: string;
  folderId?: string;
  hostId?: string;
}

function GroupRow({ group, t, showLocalLocation, onLocate, onCancel, allHosts, children }: RowProps & {
  group: QueueGroup;
  onCancel: (target: CancelRequest) => void;
  allHosts: boolean;
  children: () => ReactNode;
}) {
  const [open, setOpen] = useState(Boolean(group.batchId));
  const { jobs, batchId } = group;
  const dispatches = usePendingBatchDispatches(batchId);
  const preparing = Boolean(allHosts && batchId && dispatches > 0);
  const sample = jobs[0];
  const summary = summarizeTransferJobs(jobs);
  const name = batchId
    ? summary.batchLabel || t("batchPush.batchLabel", { count: summary.hostCount })
    : sample.folderName || sample.fileName;
  const pauseIds = controllable(jobs, "pause");
  const resumeIds = controllable(jobs, "resume");
  const canCancel = preparing || jobs.some((job) => canControlFileTransferJob(job, "cancel"));
  const retryIds = controllable(jobs, "retry");
  const meta = t("batchPush.queueBatchMeta", {
    hosts: summary.hostCount, failed: summary.failedJobs, skipped: summary.skippedJobs,
  });
  const status = jobs.find((job) => job.status === "error")
    ?? jobs.find((job) => job.status === "running" || job.status === "reconnecting" || job.status === "pausing" || job.status === "cancelling")
    ?? jobs.find((job) => job.status === "queued")
    ?? jobs.find((job) => job.status === "paused" || job.status === "cancelled");
  return (
    <div className="kr-tq-group">
      <div className="kr-tq-group-head">
        <button type="button" aria-expanded={open} className="kr-tq-group-name" onClick={() => setOpen(!open)}>
          {open ? <ChevronDown size={16} /> : <ChevronRight size={16} />}
          {!batchId && <Folder size={16} aria-hidden />}
          <span className="kr-tq-names">
            <TransferFileName name={name} />
            <span className="kr-tq-subtitle"><span>{batchId ? meta : sample.hostName || sample.hostId}</span></span>
          </span>
        </button>
        <div className="kr-tq-status" data-status={status?.status ?? (preparing ? "running" : "done")}>
          {status && statusLabel(status, t) + " · "}
          {!status && preparing && t("drawer.fmStatusPreparing") + " · "}
          {t("batchPush.queueBatchProgress", { done: summary.doneJobs, total: summary.totalJobs })}
          {!summary.allFinished && <TransferProgress label={name} percent={summary.percent} />}
        </div>
        <div className="kr-tq-actions">
          {pauseIds.length > 0 && <QueueButton icon={Pause} label={t("transferQueue.pause")} tone="main"
            onClick={() => controlFileTransferJobs(pauseIds, "pause")} />}
          {resumeIds.length > 0 && <QueueButton icon={Play} label={t("transferQueue.resume")} tone="main"
            onClick={() => controlFileTransferJobs(resumeIds, "resume")} />}
          {retryIds.length > 0 && <QueueButton icon={RotateCcw} label={t("batchPush.queueRetryBtn")} tone="main"
            onClick={() => controlFileTransferJobs(retryIds, "retry")} />}
          {showLocalLocation && !batchId && sample.folderPath && (
            <LocationButton job={{ ...sample, localPath: sample.folderPath, isDirectory: true }} t={t} onLocate={onLocate} />
          )}
          {canCancel && <QueueButton icon={X} label={t("batchPush.queueCancelBtn")} tone="danger"
            onClick={() => onCancel(batchId ? { batchId } : { folderId: sample.folderId, hostId: sample.hostId })} />}
          {summary.allFinished && !preparing && <QueueButton icon={Trash2} label={t("transferQueue.remove")} tone="danger"
            onClick={() => controlFileTransferJobs(controllable(jobs, "remove"), "remove")} />}
        </div>
      </div>
      {open && <div className="kr-tq-group-body">{children()}</div>}
    </div>
  );
}

function CancelDialog({ request, jobs, allHosts, onClose, t }: {
  request: CancelRequest;
  jobs: FileTransferJob[];
  allHosts: boolean;
  onClose: () => void;
  t: Translate;
}) {
  // A pending distribution can enqueue more hosts while the confirmation is visible.
  const dispatches = usePendingBatchDispatches(request.batchId);
  const pending = allHosts && !request.folderId ? dispatches : 0;
  const selected = jobs.filter((job) => {
    if (request.batchId) return job.batchId === request.batchId;
    if (request.folderId) return job.hostId === request.hostId && job.folderId === request.folderId;
    return true;
  });
  const cancelling = selected.filter((job) => canControlFileTransferJob(job, "cancel"));
  const restricted = selected.filter((job) => job.cancelUnsupported && !canControlFileTransferJob(job, "remove")).length;
  const nothingLeft = !cancelling.length && !pending;
  useLayoutEffect(() => {
    if (nothingLeft) onClose();
  }, [nothingLeft, onClose]);
  if (nothingLeft) return null;

  const description = [];
  if (cancelling.length) {
    description.push(t("transferQueue.confirmText", {
      devices: new Set(cancelling.map((job) => job.hostId)).size,
      count: cancelling.length,
    }));
  }
  if (pending) {
    description.push(t(cancelling.length ? "transferQueue.confirmPending" : "transferQueue.pending", { count: pending }));
  }
  if (restricted) description.push(t("transferQueue.confirmRestricted", { count: restricted }));

  const confirm = () => {
    if (allHosts && request.batchId) cancelBatchTransfers(request.batchId);
    else controlFileTransferJobs(cancelling.map((job) => job.id), "cancel", { allHosts: allHosts && !request.folderId });
    onClose();
  };
  return (
    <DecisionDialog
      icon={X}
      warning
      title={t("transferQueue.cancel")}
      description={description.join(" ")}
      onCancel={onClose}
      actions={<>
        <Button type="button" variant="outline" data-initial-focus="" onClick={onClose}>
          {t("transferQueue.back")}
        </Button>
        <Button type="button" variant="destructive" onClick={confirm}>
          {t("transferQueue.confirm")}
        </Button>
      </>}
    />
  );
}

export function TransferQueue({ t, hostId, mode, scope, onChangeMode, onChangeScope, onShowToast }: TransferQueueProps) {
  const jobs = useFileTransferJobs();
  const showLocalLocation = canRevealLocalTransferLocation();
  const activeScope = hostId ? scope : "all";
  const dispatches = usePendingBatchDispatches();
  const preparing = activeScope === "all" && dispatches > 0;
  const filteredJobs = activeScope === "current" ? jobs.filter((job) => job.hostId === hostId) : jobs;
  const collapsed = mode === "collapsed";
  const expanded = mode === "expanded";
  const listId = useId();
  const listRef = useRef<HTMLDivElement>(null);
  const [detailsId, setDetailsId] = useState<string>();
  const [cancelRequest, setCancelRequest] = useState<CancelRequest>();
  const pauseIds = controllable(filteredJobs, "pause");
  const resumeIds = controllable(filteredJobs, "resume");
  const canCancel = preparing || filteredJobs.some((job) => canControlFileTransferJob(job, "cancel"));
  const completedIds = filteredJobs.filter((job) => job.status === "done").map((job) => job.id);
  const pendingCount = filteredJobs.filter((job) =>
    job.status === "running" || job.status === "queued" || job.status === "reconnecting" || job.status === "pausing"
  ).length;
  const pausedCount = filteredJobs.filter((job) => job.status === "paused").length;

  useLayoutEffect(() => {
    setCancelRequest(undefined);
    setDetailsId(undefined);
    if (listRef.current) listRef.current.scrollTop = 0;
  }, [activeScope, hostId]);

  const locate = useCallback((job: FileTransferJob) => {
    void revealTransferLocation(job).catch(() => onShowToast(t("transferQueue.locateFailed")));
  }, [onShowToast, t]);

  const renderEntries = (entries: (FileTransferJob | QueueGroup)[]): ReactNode => entries.map((entry) => {
    if ("jobs" in entry) {
      return (
        <GroupRow key={entry.key} group={entry} t={t} showLocalLocation={showLocalLocation} onLocate={locate}
          allHosts={activeScope === "all"} onCancel={setCancelRequest}>
          {() => renderEntries(entry.batchId ? groupJobs(entry.jobs, true) : entry.jobs)}
        </GroupRow>
      );
    }
    return (
      <TransferRow key={entry.id} job={entry} t={t} showLocalLocation={showLocalLocation} onLocate={locate}
        selected={entry.id === detailsId} onDetails={setDetailsId} />
    );
  });

  return (
    <section className={showLocalLocation ? "kr-tq" : "kr-tq kr-tq-no-local"} aria-label={t("drawer.fmQueueTitle")}>
      <div className="kr-tq-toolbar">
        <div className="kr-tq-headline">
          <button type="button" className="kr-tq-toggle" aria-expanded={!collapsed} aria-controls={listId}
            onClick={() => onChangeMode(collapsed ? "split" : "collapsed")}>
            {collapsed ? <ChevronUp size={16} aria-hidden /> : <ChevronDown size={16} aria-hidden />}
            {t("drawer.fmQueueTitle")}
          </button>
          <span className="kr-tq-count" aria-live="polite">
            {collapsed ? t("transferQueue.summary", { active: pendingCount, paused: pausedCount })
              : t("transferQueue.count", { count: filteredJobs.length })}
          </span>
          <select
            aria-label={t("transferQueue.scope")}
            disabled={!hostId}
            value={activeScope}
            onChange={(event) => onChangeScope(event.target.value === "all" ? "all" : "current")}
          >
            <option value="current">{t("transferQueue.current")}</option>
            <option value="all">{t("transferQueue.all")}</option>
          </select>
          <QueueButton icon={expanded ? Minimize2 : Maximize2}
            label={expanded ? t("transferQueue.restore") : t("transferQueue.focus")}
            onClick={() => onChangeMode(expanded ? "split" : "expanded")} />
        </div>
        {!collapsed && (
          <div className="kr-tq-bulk">
            <QueueButton icon={Pause} label={t("transferQueue.pauseAll")} showLabel disabled={!pauseIds.length}
              onClick={() => controlFileTransferJobs(pauseIds, "pause")} />
            <QueueButton icon={Play} label={t("transferQueue.startAll")} tone="main" showLabel disabled={!resumeIds.length}
              onClick={() => controlFileTransferJobs(resumeIds, "resume")} />
            <QueueButton icon={X} label={t("transferQueue.cancelAll")} tone="danger" showLabel disabled={!canCancel}
              onClick={() => setCancelRequest({})} />
            <QueueButton icon={ListChecks} label={t("transferQueue.clearDone")} showLabel disabled={!completedIds.length}
              onClick={() => controlFileTransferJobs(completedIds, "remove")} />
          </div>
        )}
      </div>
      <div className="kr-tq-body" id={listId} hidden={collapsed} ref={listRef}>
        <div className="kr-tq-grid kr-tq-labels">
          <span>{t("transferQueue.filename")}</span>
          <span>{t("transferQueue.status")}</span>
          <span className="kr-tq-size">{t("drawer.fmColSize")}</span>
          {showLocalLocation && <span className="kr-tq-local">{t("transferQueue.localDir")}</span>}
          <span className="kr-tq-actions">{t("transferQueue.actions")}</span>
        </div>
        {preparing && <div className="kr-tq-preparing" role="status">{t("transferQueue.pending", { count: dispatches })}</div>}
        {filteredJobs.length === 0 && !preparing
          ? <div className="kr-tq-empty">{t("drawer.fmQueueEmpty")}</div>
          : renderEntries(groupJobs(filteredJobs))}
      </div>
      {cancelRequest && (
        <CancelDialog request={cancelRequest} jobs={filteredJobs} t={t}
          allHosts={activeScope === "all"} onClose={() => setCancelRequest(undefined)} />
      )}
    </section>
  );
}
