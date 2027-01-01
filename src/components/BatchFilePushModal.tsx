import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  FolderOpen,
  HardDriveUpload,
  Loader2,
  Plus,
  RotateCcw,
  Send,
  ShieldAlert,
  Trash2,
  Wifi,
  XCircle,
} from "lucide-react";

import { remoteApi } from "../api/remote";
import {
  isRelayTransportKind,
  type ConnectedHostView,
  type FileTransferConflictPolicy,
  type LocalDropExpandedFile,
  type MeshNodeSummary,
  type SavedHostBookmark,
  type TransportPathKind,
} from "../types/remote";
import { localizeRemoteError } from "../utils/errorLocalizer";
import { useCustomDeviceGroups, useDeviceLocalMeta } from "../utils/deviceGroups";
import {
  cancelBatchTransfers,
  enqueueFileTransferTasks,
  getBatchTransferSummary,
  makeTransferId,
  registerBatchDispatch,
  registerBatchHostCleanup,
  retryFailedBatchTransfers,
  summarizeTransferJobs,
  useFileTransferJobs,
  type FileTransferRunnerHooks,
  type FileTransferTaskSpec,
} from "../utils/fileTransferStore";
import { buildFolderUploadTasks } from "../utils/transferPaths";
import {
  formatBatchBytes,
  isDesktopBatchTarget,
  pickDefaultTransferTargetId,
  resolveBatchDestDir,
  type BatchDestPreset,
} from "../utils/batchFilePush";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";

type TranslateFn = (key: string, params?: Record<string, string | number>) => string;

export interface BatchSourceItem {
  id: string;
  kind: "local" | "web";
  name: string;
  sizeBytes: number;
  isDir?: boolean;
  localPath?: string;
  file?: File;
}

export interface BatchFilePushModalProps {
  open: boolean;
  onClose: () => void;
  onBatchStart?: () => void;
  t: TranslateFn;
  initialItems: BatchSourceItem[];
  connectedHosts: ConnectedHostView[];
  cloudNodes: MeshNodeSummary[];
  bookmarks: SavedHostBookmark[];
  localDeviceId: string;
  fileTransferHooks: FileTransferRunnerHooks;
  selectedSelfHostedId?: string | null;
  selectedOfficialNodeId?: string | null;
  onShowToast?: (msg: string) => void;
}

type HostConnectPhase =
  | "idle"
  | "connecting"
  | "enqueued"
  | "skipped_auth"
  | "connect_error"
  | "cancelled";

interface HostRunState {
  phase: HostConnectPhase;
  resolvedHostId: string | null;
  resolvedTargetId: string | null;
  isDesktop: boolean;
  error: string;
}

interface TargetHostCandidate {
  deviceId: string;
  displayName: string;
  platform: string;
  isDesktop: boolean;
  online: boolean;
  preConnected: boolean;
  connectedHost: ConnectedHostView | null;
  node: MeshNodeSummary | null;
  savedPin: string | null;
  transportKind: TransportPathKind | null;
  isLan: boolean;
  requiresAuthLikely: boolean;
  groupIds: string[];
}

interface PreparedTransferEntry {
  localPath: string;
  fileName: string;
  sizeBytes: number;
  expanded?: LocalDropExpandedFile[];
  staged?: boolean;
}

function isAuthOrApprovalError(err: unknown): boolean {
  const msg = String(err ?? "");
  return /\b(pin|auth|totp|password|approval|pending_auth|unauthorized|forbidden|permission|401|403)\b/i.test(
    msg
  );
}

function findSavedPin(bookmarks: SavedHostBookmark[], deviceId: string): string | null {
  const cleanId = deviceId.trim();
  if (!cleanId) return null;
  const hit = bookmarks.find(
    (b) => b.host_id?.trim() === cleanId || b.peer_code?.trim() === cleanId
  );
  const pin = hit?.security_pin?.trim();
  return pin ? pin : null;
}

async function runWithConcurrency<T>(
  items: T[],
  concurrency: number,
  worker: (item: T) => Promise<void>,
  isCancelled: () => boolean
): Promise<void> {
  let cursor = 0;
  const workers = Array.from({ length: Math.min(concurrency, items.length) }, async () => {
    while (cursor < items.length && !isCancelled()) {
      const idx = cursor;
      cursor += 1;
      await worker(items[idx]);
    }
  });
  await Promise.all(workers);
}

export function BatchFilePushModal({
  open,
  onClose,
  onBatchStart,
  t,
  initialItems,
  connectedHosts,
  cloudNodes,
  bookmarks,
  localDeviceId,
  fileTransferHooks,
  selectedSelfHostedId = null,
  selectedOfficialNodeId = null,
  onShowToast,
}: BatchFilePushModalProps) {
  const { groups, assignments } = useCustomDeviceGroups();
  const { aliases } = useDeviceLocalMeta();
  const allJobs = useFileTransferJobs();

  const [sourceItems, setSourceItems] = useState<BatchSourceItem[]>([]);
  const [selectedDeviceIds, setSelectedDeviceIds] = useState<Set<string>>(() => new Set());
  const [destPreset, setDestPreset] = useState<BatchDestPreset>("default");
  const [customSubpath, setCustomSubpath] = useState("KukuShare/deploy");
  const [conflictPolicy, setConflictPolicy] = useState<FileTransferConflictPolicy>("overwrite");

  const [activeBatchId, setActiveBatchId] = useState<string | null>(null);
  const [dispatching, setDispatching] = useState(false);
  const [stagingFiles, setStagingFiles] = useState(false);
  const [hostRunStates, setHostRunStates] = useState<Record<string, HostRunState>>({});

  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const runIdRef = useRef(0);
  const stagedWebPathCacheRef = useRef<Map<string, string>>(new Map());
  const preparedEntriesRef = useRef<PreparedTransferEntry[]>([]);
  const connectedHostsRef = useRef(connectedHosts);
  const hooksRef = useRef(fileTransferHooks);
  const tRef = useRef(t);
  connectedHostsRef.current = connectedHosts;
  hooksRef.current = fileTransferHooks;
  tRef.current = t;

  const isCurrentlyUserConnected = useCallback(
    (hid: string) =>
      connectedHostsRef.current.some((h) => h.host_id === hid && h.connected),
    []
  );

  const safeDisconnectEphemeral = useCallback(
    (hid: string) => {
      if (isCurrentlyUserConnected(hid)) return;
      void remoteApi.disconnectRemoteHost(hid).catch(() => {});
    },
    [isCurrentlyUserConnected]
  );

  const { onlineCandidates, offlineCandidates } = useMemo(() => {
    const selfId = localDeviceId.trim();
    const connectedById = new Map<string, ConnectedHostView>();
    for (const h of connectedHosts) {
      if (h.connected && h.host_id && h.host_id !== selfId) {
        connectedById.set(h.host_id, h);
      }
    }

    const online: TargetHostCandidate[] = [];
    const offline: TargetHostCandidate[] = [];
    const seen = new Set<string>();

    for (const h of connectedHosts) {
      const id = h.host_id?.trim();
      if (!h.connected || !id || id === selfId || seen.has(id)) continue;
      seen.add(id);
      const node = cloudNodes.find((n) => n.device_id === id) ?? null;
      const savedPin = findSavedPin(bookmarks, id);
      const isDesktop = isDesktopBatchTarget({
        hostPlatform: h.host_platform || node?.os_platform,
        nodeKind: node?.node_kind,
        targets: h.targets,
      });
      online.push({
        deviceId: id,
        displayName: aliases[id] || h.host_name || node?.display_name || id,
        platform: h.host_platform || node?.os_platform || "",
        isDesktop,
        online: true,
        preConnected: true,
        connectedHost: h,
        node,
        savedPin,
        transportKind: h.transport_kind,
        isLan: Boolean(h.is_lan),
        requiresAuthLikely: false,
        groupIds: assignments[id] ?? [],
      });
    }

    for (const node of cloudNodes) {
      const id = node.device_id?.trim();
      if (!id || id === selfId || seen.has(id)) continue;
      seen.add(id);
      const savedPin = findSavedPin(bookmarks, id);
      const isDesktop = isDesktopBatchTarget({
        hostPlatform: node.os_platform,
        nodeKind: node.node_kind,
        targets: node.targets,
      });
      const candidate: TargetHostCandidate = {
        deviceId: id,
        displayName: aliases[id] || node.display_name || id,
        platform: node.os_platform || "",
        isDesktop,
        online: Boolean(node.online),
        preConnected: false,
        connectedHost: null,
        node,
        savedPin,
        transportKind: null,
        isLan: false,
        requiresAuthLikely: Boolean(node.requires_pin) && !savedPin,
        groupIds: assignments[id] ?? [],
      };
      if (node.online) {
        online.push(candidate);
      } else {
        offline.push(candidate);
      }
    }

    online.sort((a, b) => {
      if (a.preConnected !== b.preConnected) return a.preConnected ? -1 : 1;
      if (a.requiresAuthLikely !== b.requiresAuthLikely) return a.requiresAuthLikely ? 1 : -1;
      return a.displayName.localeCompare(b.displayName);
    });
    offline.sort((a, b) => a.displayName.localeCompare(b.displayName));

    return { onlineCandidates: online, offlineCandidates: offline };
  }, [aliases, assignments, bookmarks, cloudNodes, connectedHosts, localDeviceId]);

  useEffect(() => {
    if (!open) {
      runIdRef.current += 1;
      setDispatching(false);
      setStagingFiles(false);
      return;
    }
    setSourceItems(initialItems);
    setActiveBatchId(null);
    setHostRunStates({});
    setDispatching(false);
    setStagingFiles(false);
    stagedWebPathCacheRef.current = new Map();
    preparedEntriesRef.current = [];
    // Pre-select currently connected hosts by default so 1→N is 1 click away.
    const defaultSel = new Set<string>();
    for (const c of onlineCandidates) {
      if (c.preConnected) defaultSel.add(c.deviceId);
    }
    setSelectedDeviceIds(defaultSel);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  const batchSummary = useMemo(
    () => (activeBatchId ? getBatchTransferSummary(activeBatchId, allJobs) : null),
    [activeBatchId, allJobs]
  );

  const jobsByHostId = useMemo(() => {
    const map = new Map<string, typeof allJobs>();
    if (!activeBatchId) return map;
    for (const job of allJobs) {
      if (job.batchId !== activeBatchId || !job.hostId) continue;
      let list = map.get(job.hostId);
      if (!list) {
        list = [];
        map.set(job.hostId, list);
      }
      list.push(job);
    }
    return map;
  }, [activeBatchId, allJobs]);

  const isBatchActive = dispatching || Boolean(batchSummary && !batchSummary.allFinished);

  const selectedOnlineCandidates = useMemo(
    () => onlineCandidates.filter((c) => selectedDeviceIds.has(c.deviceId)),
    [onlineCandidates, selectedDeviceIds]
  );

  const totalSourceBytes = useMemo(
    () => sourceItems.reduce((acc, it) => acc + Math.max(0, it.sizeBytes), 0),
    [sourceItems]
  );

  const relayOrCloudSelectedCount = useMemo(
    () =>
      selectedOnlineCandidates.filter(
        (c) =>
          !c.preConnected ||
          (c.transportKind !== null && isRelayTransportKind(c.transportKind))
      ).length,
    [selectedOnlineCandidates]
  );

  const groupPills = useMemo(() => {
    return groups.map((g) => {
      const memberOnlineIds = onlineCandidates
        .filter((c) => c.groupIds.includes(g.id))
        .map((c) => c.deviceId);
      const allInGroupSelected =
        memberOnlineIds.length > 0 &&
        memberOnlineIds.every((id) => selectedDeviceIds.has(id));
      return {
        group: g,
        memberOnlineIds,
        allInGroupSelected,
      };
    });
  }, [groups, onlineCandidates, selectedDeviceIds]);

  const failedHostIds = useMemo(() => {
    const failed = new Set<string>();
    for (const [devId, st] of Object.entries(hostRunStates)) {
      if (st.phase === "connect_error" || st.phase === "cancelled") {
        failed.add(devId);
      }
      const hostJobs = jobsByHostId.get(st.resolvedHostId ?? devId) ?? [];
      if (hostJobs.some((j) => j.status === "error" || j.status === "cancelled")) {
        failed.add(devId);
      }
    }
    return Array.from(failed);
  }, [hostRunStates, jobsByHostId]);

  const toggleDevice = (deviceId: string) => {
    if (isBatchActive) return;
    setSelectedDeviceIds((prev) => {
      const next = new Set(prev);
      if (next.has(deviceId)) next.delete(deviceId);
      else next.add(deviceId);
      return next;
    });
  };

  const toggleGroupSelection = (memberOnlineIds: string[], allSelected: boolean) => {
    if (isBatchActive || memberOnlineIds.length === 0) return;
    setSelectedDeviceIds((prev) => {
      const next = new Set(prev);
      if (allSelected) {
        for (const id of memberOnlineIds) next.delete(id);
      } else {
        for (const id of memberOnlineIds) next.add(id);
      }
      return next;
    });
  };

  const handleAddFilesFromInput = (files: File[]) => {
    if (files.length === 0) return;
    setSourceItems((prev) => {
      const next = [...prev];
      for (const file of files) {
        const id = `web-${file.name}-${file.size}-${file.lastModified}-${Math.random().toString(36).slice(2, 6)}`;
        next.push({
          id,
          kind: "web",
          name: file.name,
          sizeBytes: file.size,
          isDir: false,
          file,
        });
      }
      return next;
    });
  };

  const handleRemoveSourceItem = (id: string) => {
    if (isBatchActive) return;
    setSourceItems((prev) => prev.filter((it) => it.id !== id));
  };

  const updateHostState = useCallback((deviceId: string, patch: Partial<HostRunState>) => {
    setHostRunStates((prev) => {
      const cur: HostRunState = prev[deviceId] ?? {
        phase: "idle",
        resolvedHostId: null,
        resolvedTargetId: null,
        isDesktop: true,
        error: "",
      };
      return {
        ...prev,
        [deviceId]: { ...cur, ...patch },
      };
    });
  }, []);

  const prepareSourceEntriesOnce = useCallback(async (
    isCancelled: () => boolean
  ): Promise<PreparedTransferEntry[]> => {
    const entries: PreparedTransferEntry[] = [];
    const cache = stagedWebPathCacheRef.current;
    for (const item of sourceItems) {
      if (isCancelled()) return [];
      if (item.kind === "web" && item.file) {
        let stagedPath = cache.get(item.id);
        if (!stagedPath) {
          // Shared paths remain usable by every target and by explicit retries.
          stagedPath = await remoteApi.stageLocalPackageFile(item.file);
          cache.set(item.id, stagedPath);
        }
        entries.push({
          staged: true,
          localPath: stagedPath,
          fileName: item.name,
          sizeBytes: item.sizeBytes,
        });
      } else if (item.kind === "local" && item.localPath) {
        entries.push({
          localPath: item.localPath,
          fileName: item.name,
          sizeBytes: item.sizeBytes,
          expanded: item.isDir ? await remoteApi.expandLocalDropPaths([item.localPath]) : undefined,
        });
      }
    }
    return entries;
  }, [sourceItems]);

  const buildSpecsForHost = useCallback(
    (params: {
      hostId: string;
      hostName: string;
      targetId: string;
      isDesktop: boolean;
      entries: PreparedTransferEntry[];
    }): FileTransferTaskSpec[] => {
      const { hostId, hostName, targetId, isDesktop, entries } = params;
      const destDir = resolveBatchDestDir(destPreset, customSubpath, isDesktop);
      return entries.flatMap<FileTransferTaskSpec>((entry) => {
        const source = { hostId, hostName, targetId, destDir };
        if (entry.expanded) {
          return buildFolderUploadTasks({
            ...source,
            folderName: entry.fileName,
            folderPath: entry.localPath,
          }, entry.expanded);
        }
        return [{
          ...source,
          kind: "upload_local",
          localPath: entry.localPath,
          fileName: entry.fileName,
          sizeBytes: entry.sizeBytes,
          staged: entry.staged,
          batchDestDir: destDir,
        }];
      });
    },
    [customSubpath, destPreset]
  );

  const connectAndEnqueueHost = useCallback(
    async (
      candidate: TargetHostCandidate,
      batchId: string,
      batchLabel: string,
      entries: PreparedTransferEntry[],
      isCancelled: () => boolean,
      report: typeof updateHostState,
      retryHostId?: string
    ): Promise<void> => {
      if (isCancelled()) return;
      if (!candidate.preConnected && candidate.requiresAuthLikely) {
        report(candidate.deviceId, {
          phase: "skipped_auth",
          resolvedHostId: null,
          resolvedTargetId: null,
          isDesktop: candidate.isDesktop,
          error: "",
        });
        return;
      }

      let hostView: ConnectedHostView | null = candidate.connectedHost;
      let openedEphemeral = false;

      if (!hostView && candidate.node) {
        report(candidate.deviceId, {
          phase: "connecting",
          isDesktop: candidate.isDesktop,
          error: "",
        });
        try {
          const view = await remoteApi.smartConnectMeshNode(
            candidate.node,
            candidate.savedPin,
            selectedSelfHostedId || null,
            selectedOfficialNodeId || null
          );
          const alreadyLive = isCurrentlyUserConnected(view.host_id);
          if (isCancelled()) {
            if (!alreadyLive) {
              registerBatchHostCleanup(batchId, view.host_id, () => safeDisconnectEphemeral(view.host_id));
            }
            return;
          }
          hostView = view;
          if (!alreadyLive) {
            openedEphemeral = true;
          }
        } catch (err) {
          if (isCancelled()) return;
          if (isAuthOrApprovalError(err)) {
            if (!candidate.preConnected) {
              void remoteApi.cancelPendingConnectAuth({ hostId: candidate.deviceId });
            }
            report(candidate.deviceId, {
              phase: "skipped_auth",
              resolvedHostId: null,
              error: "",
            });
          } else {
            report(candidate.deviceId, {
              phase: "connect_error",
              resolvedHostId: null,
              error: localizeRemoteError(err, tRef.current),
            });
          }
          return;
        }
      }

      if (!hostView) {
        report(candidate.deviceId, {
          phase: "skipped_auth",
          resolvedHostId: null,
          error: "",
        });
        return;
      }

      const targetId = pickDefaultTransferTargetId(hostView, candidate.node);
      const isDesktop = isDesktopBatchTarget({
        hostPlatform: hostView.host_platform || candidate.platform,
        nodeKind: candidate.node?.node_kind,
        targets: hostView.targets,
      });

      const specs = retryHostId ? [] : buildSpecsForHost({
        hostId: hostView.host_id,
        hostName: candidate.displayName,
        targetId,
        isDesktop,
        entries,
      });

      if (!retryHostId && specs.length === 0) {
        if (openedEphemeral) {
          const id = hostView.host_id;
          registerBatchHostCleanup(batchId, id, () => safeDisconnectEphemeral(id));
        }
        return;
      }

      report(candidate.deviceId, {
        phase: "enqueued",
        resolvedHostId: hostView.host_id,
        resolvedTargetId: targetId,
        isDesktop,
        error: "",
      });

      if (retryHostId) {
        retryFailedBatchTransfers(batchId, hooksRef.current, [retryHostId]);
      } else {
        enqueueFileTransferTasks(specs, hooksRef.current, { batchId, batchLabel, conflictPolicy });
      }

      if (openedEphemeral) {
        const ephemeralId = hostView.host_id;
        registerBatchHostCleanup(batchId, ephemeralId, () => {
          safeDisconnectEphemeral(ephemeralId);
        });
      }
    },
    [
      buildSpecsForHost,
      isCurrentlyUserConnected,
      safeDisconnectEphemeral,
      selectedOfficialNodeId,
      selectedSelfHostedId,
      conflictPolicy,
    ]
  );

  const dispatchBatch = async (
    batchId: string,
    batchLabel: string,
    candidates: TargetHostCandidate[],
    retry: boolean
  ) => {
    const runId = ++runIdRef.current;
    let cancelled = false;
    const isCancelled = () => cancelled;
    // Closing the dialog detaches its controls. The queue still owns this dispatch.
    const isCurrent = () => runIdRef.current === runId && !cancelled;
    const report: typeof updateHostState = (deviceId, patch) => {
      if (isCurrent()) updateHostState(deviceId, patch);
    };
    const unregister = registerBatchDispatch(batchId, () => {
      cancelled = true;
      if (runIdRef.current !== runId) return;
      setDispatching(false);
      setStagingFiles(false);
      setHostRunStates((prev) => {
        const next = { ...prev };
        for (const [id, state] of Object.entries(next)) {
          if (state.phase === "idle" || state.phase === "connecting") {
            next[id] = { ...state, phase: "cancelled" };
          }
        }
        return next;
      });
    });
    setDispatching(true);
    setStagingFiles(true);
    onBatchStart?.();
    try {
      const entries = retry && preparedEntriesRef.current.length > 0
        ? preparedEntriesRef.current
        : await prepareSourceEntriesOnce(isCancelled);
      if (isCancelled() || !entries.length) return;
      if (isCurrent()) {
        preparedEntriesRef.current = entries;
        setStagingFiles(false);
      }
      await runWithConcurrency(candidates, 3, async (candidate) => {
        const state = hostRunStates[candidate.deviceId];
        const hostId = state?.resolvedHostId ?? candidate.deviceId;
        const retryHost = retry && jobsByHostId.get(hostId)?.some(
          (job) => job.status === "error" || job.status === "cancelled"
        );
        await connectAndEnqueueHost(
          candidate,
          batchId,
          batchLabel,
          entries,
          isCancelled,
          report,
          retryHost ? hostId : undefined
        );
      }, isCancelled);
    } catch (err) {
      if (!isCancelled()) onShowToast?.(localizeRemoteError(err, t));
    } finally {
      unregister();
      if (isCurrent()) {
        setDispatching(false);
        setStagingFiles(false);
      }
    }
  };

  const handleStartPush = async () => {
    if (isBatchActive || sourceItems.length === 0 || selectedOnlineCandidates.length === 0) return;
    const batchId = makeTransferId("batch-push");
    const batchLabel = t("batchPush.batchLabel", { count: selectedOnlineCandidates.length });
    setActiveBatchId(batchId);
    preparedEntriesRef.current = [];
    const initStates: Record<string, HostRunState> = {};
    for (const c of selectedOnlineCandidates) {
      initStates[c.deviceId] = {
        phase: "idle",
        resolvedHostId: c.connectedHost?.host_id ?? null,
        resolvedTargetId: null,
        isDesktop: c.isDesktop,
        error: "",
      };
    }
    setHostRunStates(initStates);
    await dispatchBatch(batchId, batchLabel, selectedOnlineCandidates, false);
  };

  const handleCancelRemaining = () => {
    if (activeBatchId) cancelBatchTransfers(activeBatchId);
  };

  const handleRetryFailedHosts = async () => {
    if (!activeBatchId || failedHostIds.length === 0 || isBatchActive) return;
    const batchLabel =
      batchSummary?.batchLabel || t("batchPush.batchLabel", { count: selectedOnlineCandidates.length });

    const targetsToRetry = onlineCandidates.filter((c) => failedHostIds.includes(c.deviceId));
    await dispatchBatch(activeBatchId, batchLabel, targetsToRetry, true);
  };

  const desktopDestPreview = resolveBatchDestDir(destPreset, customSubpath, true);
  const mobileDestPreview = resolveBatchDestDir(destPreset, customSubpath, false);

  const allOnlineSelected =
    onlineCandidates.length > 0 &&
    onlineCandidates.every((c) => selectedDeviceIds.has(c.deviceId));

  const renderHostStatusBadge = (candidate: TargetHostCandidate) => {
    const runState = hostRunStates[candidate.deviceId];
    const hostJobs = runState
      ? jobsByHostId.get(runState.resolvedHostId ?? candidate.deviceId) ?? []
      : [];

    if (runState) {
      if (runState.phase === "connecting") {
        return (
          <Badge variant="outline" className="gap-1">
            <Loader2 className="size-3 animate-spin" />
            {t("batchPush.statusConnecting")}
          </Badge>
        );
      }
      if (runState.phase === "skipped_auth") {
        return (
          <Badge variant="outline" className="gap-1 text-amber-600 dark:text-amber-400">
            <ShieldAlert className="size-3" />
            {t("batchPush.statusNeedsUnlock")}
          </Badge>
        );
      }
      if (runState.phase === "connect_error") {
        return (
          <Badge variant="destructive" className="gap-1">
            <XCircle className="size-3" />
            {t("batchPush.statusError")}
          </Badge>
        );
      }
      if (runState.phase === "cancelled" && hostJobs.length === 0) {
        return <Badge variant="secondary">{t("batchPush.statusCancelled")}</Badge>;
      }
      if (hostJobs.length > 0) {
        const {
          doneJobs: done,
          skippedJobs: skipped,
          failedJobs: failed,
          cancelledJobs: cancelled,
          activeJobs: active,
          percent: pct,
        } = summarizeTransferJobs(hostJobs);
        const dedup = hostJobs.filter((j) => j.dedupHit).length;
        if (active > 0) {
          return (
            <Badge className="gap-1 tabular-nums">
              <Loader2 className="size-3 animate-spin" />
              {`${pct}% (${done}/${hostJobs.length})`}
            </Badge>
          );
        }
        if (failed > 0) {
          return (
            <Badge variant="destructive" className="gap-1 tabular-nums">
              <XCircle className="size-3" />
              {t("batchPush.statusFailedCount", { failed, total: hostJobs.length })}
            </Badge>
          );
        }
        if (cancelled > 0 && done === 0) {
          return <Badge variant="secondary">{t("batchPush.statusCancelled")}</Badge>;
        }
        return (
          <Badge variant="secondary" className="gap-1 text-emerald-600 dark:text-emerald-400">
            <CheckCircle2 className="size-3" />
            {skipped > 0
              ? t("batchPush.statusDoneSkipped", { done, skipped })
              : dedup > 0
                ? t("batchPush.statusDoneDedup", { done })
                : t("batchPush.statusDone")}
          </Badge>
        );
      }
    }

    return (
      <div className="flex flex-wrap items-center justify-end gap-1.5">
        {candidate.preConnected ? (
          <>
            <Badge variant="secondary" className="gap-1 text-emerald-600 dark:text-emerald-400">
              <CheckCircle2 className="size-3" />
              {t("batchPush.badgeConnected")}
            </Badge>
            <Badge variant="outline" className="gap-1 text-[11px]">
              <Wifi className="size-2.5" />
              {candidate.transportKind && isRelayTransportKind(candidate.transportKind)
                ? t("batchPush.badgeRelay")
                : t("batchPush.badgeDirect")}
            </Badge>
          </>
        ) : candidate.requiresAuthLikely ? (
          <Badge variant="outline" className="gap-1 text-amber-600 dark:text-amber-400">
            <ShieldAlert className="size-3" />
            {t("batchPush.badgeNeedsUnlock")}
          </Badge>
        ) : (
          <Badge variant="outline">{t("batchPush.badgeAutoConnect")}</Badge>
        )}
      </div>
    );
  };

  return (
    <Dialog
      open={open}
      onOpenChange={(nextOpen) => {
        if (!nextOpen) onClose();
      }}
    >
      <DialogContent className="sm:max-w-2xl max-h-[88vh] flex flex-col">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <HardDriveUpload className="size-5 text-primary" />
            <span>{t("batchPush.title")}</span>
          </DialogTitle>
          <DialogDescription>{t("batchPush.desc")}</DialogDescription>
        </DialogHeader>

        <input
          ref={fileInputRef}
          type="file"
          multiple
          className="hidden"
          onChange={(e) => {
            const files = Array.from(e.target.files ?? []);
            e.target.value = "";
            handleAddFilesFromInput(files);
          }}
        />

        <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto pr-1">
          {/* 1. Source Files */}
          <div className="rounded-lg border border-border p-3">
            <div className="mb-2 flex items-center justify-between gap-2">
              <div className="flex items-center gap-2 text-xs font-semibold">
                <FolderOpen className="size-3.5 text-muted-foreground" />
                <span>
                  {t("batchPush.filesSectionTitle", {
                    count: sourceItems.length,
                    size: formatBatchBytes(totalSourceBytes),
                  })}
                </span>
              </div>
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="h-7 px-2 text-xs"
                disabled={isBatchActive}
                onClick={() => fileInputRef.current?.click()}
              >
                <Plus className="size-3.5" />
                <span>{t("batchPush.addFilesBtn")}</span>
              </Button>
            </div>

            {sourceItems.length === 0 ? (
              <div className="rounded-md border border-dashed border-border py-4 text-center text-xs text-muted-foreground">
                {t("batchPush.filesEmptyHint")}
              </div>
            ) : (
              <ul className="max-h-28 divide-y divide-border overflow-y-auto rounded-md border border-border/70 bg-muted/20">
                {sourceItems.map((item) => (
                  <li
                    key={item.id}
                    className="flex items-center justify-between gap-2 px-2.5 py-1.5 text-xs"
                  >
                    <div className="flex min-w-0 items-center gap-2">
                      <span>{item.isDir ? "📁" : "📄"}</span>
                      <span className="truncate font-medium" title={item.localPath || item.name}>
                        {item.name}
                      </span>
                    </div>
                    <div className="flex shrink-0 items-center gap-2">
                      <span className="text-muted-foreground tabular-nums">
                        {item.isDir ? t("batchPush.folderTag") : formatBatchBytes(item.sizeBytes)}
                      </span>
                      {!isBatchActive && (
                        <button
                          type="button"
                          className="rounded p-0.5 text-muted-foreground hover:bg-muted hover:text-foreground"
                          onClick={() => handleRemoveSourceItem(item.id)}
                          aria-label={t("batchPush.removeFileBtn")}
                        >
                          <Trash2 className="size-3.5" />
                        </button>
                      )}
                    </div>
                  </li>
                ))}
              </ul>
            )}
          </div>

          {/* 2. Target Hosts + Device Group Quick-Select */}
          <div className="rounded-lg border border-border p-3">
            <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
              <span className="text-xs font-semibold">
                {t("batchPush.targetsSectionTitle", {
                  selected: selectedOnlineCandidates.length,
                  online: onlineCandidates.length,
                })}
              </span>
              <div className="flex items-center gap-1.5">
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="h-6 px-2 text-xs"
                  disabled={isBatchActive || onlineCandidates.length === 0}
                  onClick={() =>
                    setSelectedDeviceIds(
                      allOnlineSelected
                        ? new Set()
                        : new Set(onlineCandidates.map((c) => c.deviceId))
                    )
                  }
                >
                  {t("batchPush.selectAllOnlineBtn")}
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="h-6 px-2 text-xs"
                  disabled={isBatchActive || selectedDeviceIds.size === 0}
                  onClick={() => setSelectedDeviceIds(new Set())}
                >
                  {t("batchPush.clearSelectionBtn")}
                </Button>
              </div>
            </div>

            {groupPills.length > 0 && (
              <div className="mb-2 flex flex-wrap items-center gap-1.5">
                <span className="text-[11px] text-muted-foreground">
                  {t("batchPush.groupsQuickLabel")}
                </span>
                {groupPills.map(({ group, memberOnlineIds, allInGroupSelected }) => (
                  <button
                    key={group.id}
                    type="button"
                    disabled={isBatchActive || memberOnlineIds.length === 0}
                    onClick={() => toggleGroupSelection(memberOnlineIds, allInGroupSelected)}
                    className={`rounded-full border px-2.5 py-0.5 text-[11px] font-medium transition-colors ${
                      allInGroupSelected
                        ? "border-primary bg-primary/15 text-primary"
                        : "border-border bg-background text-muted-foreground hover:text-foreground"
                    } disabled:opacity-45`}
                  >
                    {group.name} ({memberOnlineIds.length})
                  </button>
                ))}
              </div>
            )}

            <div className="max-h-52 overflow-y-auto rounded-md border border-border">
              {onlineCandidates.length === 0 && offlineCandidates.length === 0 ? (
                <div className="p-6 text-center text-xs text-muted-foreground">
                  {t("batchPush.emptyHosts")}
                </div>
              ) : (
                <>
                  <ul className="divide-y divide-border">
                    {onlineCandidates.map((candidate) => {
                      const checked = selectedDeviceIds.has(candidate.deviceId);
                      const runState = hostRunStates[candidate.deviceId];
                      const hostJobs = runState
                        ? jobsByHostId.get(runState.resolvedHostId ?? candidate.deviceId) ?? []
                        : [];
                      const firstErr =
                        runState?.error ||
                        hostJobs.find((j) => j.status === "error")?.detail ||
                        "";
                      const activeRunningJob = hostJobs.find(
                        (j) => j.status === "running" && typeof j.percent === "number"
                      );

                      return (
                        <li
                          key={candidate.deviceId}
                          className="flex flex-col gap-1 px-3 py-2 text-sm"
                        >
                          <div className="flex items-center gap-3">
                            <input
                              type="checkbox"
                              className="size-4 shrink-0 rounded border-input accent-primary"
                              checked={checked}
                              disabled={isBatchActive}
                              onChange={() => toggleDevice(candidate.deviceId)}
                            />
                            <div className="min-w-0 flex-1">
                              <div className="flex items-center gap-2">
                                <span className="truncate font-medium">
                                  {candidate.displayName}
                                </span>
                                {candidate.platform && (
                                  <span className="shrink-0 text-xs text-muted-foreground">
                                    {candidate.platform}
                                  </span>
                                )}
                              </div>
                              {firstErr && (
                                <div
                                  className="mt-0.5 truncate text-xs text-destructive"
                                  title={firstErr}
                                >
                                  {firstErr}
                                </div>
                              )}
                            </div>
                            <div className="shrink-0">{renderHostStatusBadge(candidate)}</div>
                          </div>
                          {activeRunningJob && (
                            <div className="ml-7 h-1.5 overflow-hidden rounded-full bg-muted">
                              <div
                                className="h-full bg-primary transition-all duration-150"
                                style={{
                                  width: `${Math.min(100, Math.max(3, activeRunningJob.percent ?? 0))}%`,
                                }}
                              />
                            </div>
                          )}
                        </li>
                      );
                    })}
                  </ul>

                  {offlineCandidates.length > 0 && (
                    <div className="border-t border-border bg-muted/30">
                      <div className="px-3 py-1.5 text-[11px] font-medium text-muted-foreground">
                        {t("batchPush.offlineSectionHeader", { count: offlineCandidates.length })}
                      </div>
                      <ul className="divide-y divide-border/60">
                        {offlineCandidates.map((candidate) => (
                          <li
                            key={candidate.deviceId}
                            className="flex items-center gap-3 px-3 py-1.5 text-xs text-muted-foreground opacity-65"
                          >
                            <input
                              type="checkbox"
                              className="size-3.5 shrink-0 rounded border-input"
                              checked={false}
                              disabled
                            />
                            <span className="min-w-0 flex-1 truncate">{candidate.displayName}</span>
                            {candidate.platform && (
                              <span className="shrink-0 text-[11px]">{candidate.platform}</span>
                            )}
                            <Badge variant="outline" className="text-[10px]">
                              {t("batchPush.badgeOffline")}
                            </Badge>
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}
                </>
              )}
            </div>
          </div>

          {/* 3. Destination & Conflict Options */}
          <div className="grid grid-cols-1 gap-3 rounded-lg border border-border p-3 sm:grid-cols-2">
            <div className="flex flex-col gap-1.5">
              <label className="text-xs font-semibold">{t("batchPush.destLabel")}</label>
              <select
                className="kr-input h-8 rounded-md px-2 text-xs"
                value={destPreset}
                disabled={isBatchActive}
                onChange={(e) => setDestPreset(e.target.value as BatchDestPreset)}
              >
                <option value="default">{t("batchPush.destPresetDefault")}</option>
                <option value="downloads">{t("batchPush.destPresetDownloads")}</option>
                <option value="desktop">{t("batchPush.destPresetDesktop")}</option>
                <option value="custom">{t("batchPush.destPresetCustom")}</option>
              </select>
              {destPreset === "custom" && (
                <input
                  className="kr-input h-8 rounded-md px-2 text-xs"
                  value={customSubpath}
                  disabled={isBatchActive}
                  onChange={(e) => setCustomSubpath(e.target.value)}
                  placeholder={t("batchPush.destCustomPlaceholder")}
                />
              )}
              <div className="text-[11px] text-muted-foreground leading-relaxed">
                {t("batchPush.destPreview", {
                  desktop: desktopDestPreview,
                  mobile: mobileDestPreview,
                })}
              </div>
            </div>

            <div className="flex flex-col gap-1.5">
              <label className="text-xs font-semibold">{t("batchPush.conflictLabel")}</label>
              <select
                className="kr-input h-8 rounded-md px-2 text-xs"
                value={conflictPolicy}
                disabled={isBatchActive}
                onChange={(e) => setConflictPolicy(e.target.value as FileTransferConflictPolicy)}
              >
                <option value="overwrite">{t("batchPush.conflictOverwrite")}</option>
                <option value="rename">{t("batchPush.conflictRename")}</option>
                <option value="skip">{t("batchPush.conflictSkip")}</option>
              </select>
              <div className="text-[11px] text-muted-foreground leading-relaxed">
                {conflictPolicy === "overwrite"
                  ? t("batchPush.conflictOverwriteHint")
                  : conflictPolicy === "rename"
                    ? t("batchPush.conflictRenameHint")
                    : t("batchPush.conflictSkipHint")}
              </div>
            </div>
          </div>

          {/* 4. Relay BPU Traffic Notice */}
          {relayOrCloudSelectedCount > 0 && sourceItems.length > 0 && (
            <div className="flex items-start gap-2.5 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-xs text-amber-800 dark:text-amber-300">
              <AlertTriangle className="mt-0.5 size-4 shrink-0" />
              <div className="leading-relaxed">
                {t("batchPush.relayTrafficWarning", {
                  count: relayOrCloudSelectedCount,
                  estimated: formatBatchBytes(totalSourceBytes * relayOrCloudSelectedCount),
                })}
              </div>
            </div>
          )}

          {/* 5. Live Batch Aggregate Bar */}
          {batchSummary && (
            <div className="flex flex-col gap-1.5 rounded-lg border border-border bg-muted/30 px-3 py-2 text-xs">
              <div className="flex items-center justify-between gap-2">
                <span className="font-semibold">
                  {t("batchPush.progressSummary", {
                    done: batchSummary.doneJobs,
                    total: batchSummary.totalJobs,
                    hosts: batchSummary.hostCount,
                  })}
                </span>
                <span className="tabular-nums text-muted-foreground">
                  {batchSummary.percent}%
                </span>
              </div>
              <div className="h-1.5 overflow-hidden rounded-full bg-muted">
                <div
                  className="h-full bg-primary transition-all duration-150"
                  style={{ width: `${Math.min(100, Math.max(2, batchSummary.percent))}%` }}
                />
              </div>
            </div>
          )}
        </div>

        <DialogFooter className="gap-2 sm:gap-2">
          {isBatchActive && (
            <Button
              type="button"
              variant="destructive"
              onClick={handleCancelRemaining}
            >
              <XCircle className="size-4" />
              <span>{t("batchPush.cancelRemainingBtn")}</span>
            </Button>
          )}
          {!isBatchActive && failedHostIds.length > 0 && activeBatchId && (
            <Button
              type="button"
              variant="outline"
              onClick={() => void handleRetryFailedHosts()}
            >
              <RotateCcw className="size-4" />
              <span>{t("batchPush.retryFailedBtn", { count: failedHostIds.length })}</span>
            </Button>
          )}
          <Button type="button" variant="outline" onClick={onClose}>
            {isBatchActive ? t("batchPush.runInBackgroundBtn") : t("common.cancel")}
          </Button>
          <Button
            type="button"
            disabled={
              isBatchActive ||
              sourceItems.length === 0 ||
              selectedOnlineCandidates.length === 0
            }
            onClick={() => void handleStartPush()}
          >
            {isBatchActive ? (
              <Loader2 className="size-4 animate-spin" />
            ) : (
              <Send className="size-4" />
            )}
            <span>
              {stagingFiles
                ? t("batchPush.stagingBtn")
                : t("batchPush.startBtn", {
                    hosts: selectedOnlineCandidates.length,
                    files: sourceItems.length,
                  })}
            </span>
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
