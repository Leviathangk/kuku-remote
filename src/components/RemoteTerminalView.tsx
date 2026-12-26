import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent as ReactClipboardEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
} from "react";
import { copyTextSafe, pasteTextSafe, remoteApi } from "../api/remote";
import type {
  ConnectedHostView,
  DeviceSshFallbackSummary,
  RemoteSystemTelemetry,
  RemoteTargetSummary,
  RemoteTerminalSummary,
  TerminalEnvironmentView,
} from "../types/remote";
import { localizeRemoteError } from "../utils/errorLocalizer";
import { resolveHostTransportSummary } from "../utils/lanTransport";
import {
  parseSshHostKeyError,
  type ParsedSshHostKeyPrompt,
} from "../utils/sshFallbackError";
import { terminalMouseAction } from "../utils/terminalMouse";
import { terminalGridSize } from "../utils/terminalGrid";
import { encodeTerminalKeyEvent, VtClientEngine } from "../utils/vtClientEngine";
import { AlertCircle, ClipboardPaste, Pencil, X, Ellipsis, FolderOpen, KeyRound, Keyboard, Loader2, LockKeyhole, Maximize2, Menu, Minimize2, Monitor, Plus, RefreshCw, ShieldAlert, SquareTerminal, Terminal } from "lucide-react";
import {
  buildTermuxExtraKeyRows,
  clampTerminalFontSize,
  defaultTerminalFontSizePx,
  loadTerminalFontSizePref,
  saveTerminalFontSizePref,
  shouldOpenTermuxDrawerSwipe,
  terminalLineHeightPx,
} from "../utils/terminalFullscreen";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardDescription, CardTitle } from "@/components/ui/card";
import { DecisionDialog } from "./DecisionDialog";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";

export interface RemoteTerminalViewProps {
  clientPlatform?: string;
  t: (key: string, params?: Record<string, string | number>) => string;
  isMobile: boolean;
  host: ConnectedHostView;
  target: RemoteTargetSummary;
  fullscreen?: boolean;
  onToggleFullscreen?: (next: boolean) => void;
  keyboardInsetPx?: number;
  softKeyboardVisible?: boolean;
  onBack: () => void;
  onSwitchToDesktopStage?: () => void;
  onAllTerminalsClosed?: (hostId: string) => void;
  onOpenFileTransfer?: () => void;
  onOpenPortMapping?: (prefill?: { targetPort?: number; name?: string }) => void;
  portMappingActiveCount?: number;
  initialTransportMode?: "krp" | "ssh_fallback";
  sshFallbackDeviceId?: string;
  sshFallbackSummary?: DeviceSshFallbackSummary | null;
  onOpenSshFallbackConfig?: () => void;
  krpConnectError?: string | null;
  onRetryKrpConnect?: () => void;
  onShowToast: (msg: string) => void;
}

type TerminalLifecycleStage =
  | "system"
  | "unlock"
  | "connection"
  | "ready"
  | "resume"
  | "hint";

interface AttachedPaneRuntime {
  termId: string;
  termNum: number;
  engine: VtClientEngine;
  knownOffset: number | null;
  scrollOffset: number;
  exitedCode: number | null;
  exitedReason: string | null;
  detectedAuthUrl: string | null;
  detectedOauthPort: number | null;
}

function formatBytesCompact(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const gib = bytes / (1024 * 1024 * 1024);
  if (gib >= 1) return `${gib.toFixed(1)} GB`;
  const mib = bytes / (1024 * 1024);
  return `${mib.toFixed(0)} MB`;
}

function shellEscapePath(p: string, isWindowsHost = false): string {
  if (isWindowsHost) {
    if (/^[A-Za-z0-9_.\\%:-]+$/.test(p)) return p;
    return `"${p.replace(/"/g, '\\"')}"`;
  }
  if (/^[A-Za-z0-9_./:~-]+$/.test(p)) return p;
  return `'${p.replace(/'/g, "'\\''")}'`;
}

const TERM_FONT_STACK =
  "'JetBrains Mono', 'Cascadia Mono', 'SF Mono', Consolas, Menlo, Monaco, 'DejaVu Sans Mono', 'Noto Sans Mono CJK SC', 'Liberation Mono', monospace";

const COMMON_LISTEN_PORTS = new Set([
  80, 443, 3000, 5173, 8000, 8080, 3306, 5432, 6379, 11434,
]);
const LISTEN_PORT_RE = /(?:127\.0\.0\.1|localhost|0\.0\.0\.0):(\d{2,5})\b/g;

const ANSI_ESC = String.fromCharCode(0x1b);
const ANSI_BEL = String.fromCharCode(0x07);
const ANSI_OSC_RE = new RegExp(
  `${ANSI_ESC}\\][^${ANSI_BEL}${ANSI_ESC}]*(?:${ANSI_BEL}|${ANSI_ESC}\\\\)`,
  "g"
);
const ANSI_CSI_RE = new RegExp(`${ANSI_ESC}\\[[0-?]*[ -/]*[@-~]`, "g");
const ANSI_SINGLE_RE = new RegExp(`${ANSI_ESC}[@-Z\\\\-_]`, "g");

function stripAnsiForPortScan(raw: string): string {
  return raw
    .replace(ANSI_OSC_RE, "")
    .replace(ANSI_CSI_RE, "")
    .replace(ANSI_SINGLE_RE, "");
}

function decodeBase64PlainChunk(b64: string): string {
  try {
    const bin = atob(b64);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i += 1) {
      bytes[i] = bin.charCodeAt(i);
    }
    return stripAnsiForPortScan(new TextDecoder("utf-8", { fatal: false }).decode(bytes));
  } catch {
    return "";
  }
}

function detectNewlyPrintedListenPort(prevTail: string, chunk: string): number | null {
  if (!chunk) return null;
  const overlap = prevTail.slice(-32);
  const combined = overlap + chunk;
  LISTEN_PORT_RE.lastIndex = 0;
  let match: RegExpExecArray | null = null;
  let detected: number | null = null;
  while ((match = LISTEN_PORT_RE.exec(combined)) !== null) {
    if (match.index + match[0].length <= overlap.length) continue;
    const port = Number(match[1]);
    if (
      Number.isInteger(port) &&
      ((port >= 1024 && port <= 65535) || COMMON_LISTEN_PORTS.has(port))
    ) {
      detected = port;
    }
  }
  return detected;
}

function measureMonoCharWidth(fontSizePx: number): number {
  try {
    const c = document.createElement("canvas");
    const ctx = c.getContext("2d");
    if (ctx) {
      ctx.font = `${fontSizePx}px ${TERM_FONT_STACK}`;
      const m = ctx.measureText("MMMMMMMMMM");
      if (m.width > 0) {
        return Math.max(5.5, m.width / 10);
      }
    }
  } catch {
    // Fallback to heuristic glyph width
  }
  return fontSizePx * 0.61;
}

export function RemoteTerminalView(props: RemoteTerminalViewProps) {
  const {
    clientPlatform,
    t,
    isMobile,
    host,
    target,
    fullscreen: fullscreenProp,
    onToggleFullscreen,
    keyboardInsetPx = 0,
    onBack,
    onSwitchToDesktopStage,
    onAllTerminalsClosed,
    onOpenFileTransfer,
    onOpenPortMapping,
    portMappingActiveCount = 0,
    initialTransportMode = "krp",
    sshFallbackDeviceId,
    sshFallbackSummary = null,
    onOpenSshFallbackConfig,
    krpConnectError = null,
    onRetryKrpConnect,
    onShowToast,
  } = props;

  const isMacDesktop = clientPlatform === "macos";
  const effectiveSshDeviceId = sshFallbackDeviceId || host.host_id;
  const [transportMode, setTransportMode] = useState<"krp" | "ssh_fallback">(
    initialTransportMode
  );
  const isSshMode = transportMode === "ssh_fallback";
  const [sshHostKeyPrompt, setSshHostKeyPrompt] =
    useState<ParsedSshHostKeyPrompt | null>(null);
  const pendingSshAcceptFpRef = useRef<string | null>(null);
  const autoFallbackAttemptedRef = useRef<boolean>(false);

  useEffect(() => {
    setTransportMode(initialTransportMode);
    setSshHostKeyPrompt(null);
    pendingSshAcceptFpRef.current = null;
    autoFallbackAttemptedRef.current = false;
  }, [initialTransportMode, effectiveSshDeviceId]);

  const [lifecycleStage, setLifecycleStage] = useState<TerminalLifecycleStage>("system");
  const [envInfo, setEnvInfo] = useState<TerminalEnvironmentView | null>(null);
  const [connectAttempt, setConnectAttempt] = useState<{ cur: number; max: number }>({
    cur: 1,
    max: 3,
  });
  const [hintErrorMsg, setHintErrorMsg] = useState<string>("");
  const [unlockPassword, setUnlockPassword] = useState<string>("");
  const [unlockBusy, setUnlockBusy] = useState(false);
  const unlockAutoTrying = false;
  const [unlockAttempts, setUnlockAttempts] = useState<{ used: number; max: number }>({
    used: 0,
    max: 5,
  });
  const [unlockErrorMsg, setUnlockErrorMsg] = useState<string>("");
  const [closePromptSession, setClosePromptSession] =
    useState<RemoteTerminalSummary | null>(null);
  const [coViewBusy, setCoViewBusy] = useState(false);

  const [sessions, setSessions] = useState<RemoteTerminalSummary[]>([]);
  const [activeTermId, setActiveTermId] = useState<string | null>(null);
  const [splitTermId, setSplitTermId] = useState<string | null>(null);
  const [focusedPane, setFocusedPane] = useState<"primary" | "split">("primary");
  const [telemetry, setTelemetry] = useState<RemoteSystemTelemetry | null>(null);
  const [busyOpening, setBusyOpening] = useState(false);
  const [selectedShell, setSelectedShell] = useState<string>("");
  const [renamingTermId, setRenamingTermId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState<string>("");
  const [oauthBridgeOpen, setOauthBridgeOpen] = useState(false);
  const [oauthCallbackInput, setOauthCallbackInput] = useState("");
  const [oauthBridgeBusy, setOauthBridgeBusy] = useState(false);
  const [ctrlArmed, setCtrlArmed] = useState(false);
  const [altArmed, setAltArmed] = useState(false);
  const [pendingMultilinePaste, setPendingMultilinePaste] = useState<{
    pane: "primary" | "split";
    text: string;
  } | null>(null);
  const [skipMultilinePastePrompt, setSkipMultilinePastePrompt] = useState(false);
  const [bootNonce, setBootNonce] = useState(0);
  const [detectedListenPort, setDetectedListenPort] = useState<number | null>(null);
  const [localFullscreen, setLocalFullscreen] = useState<boolean>(false);
  const [termuxDrawerOpen, setTermuxDrawerOpen] = useState<boolean>(false);
  const [termuxKeysHidden, setTermuxKeysHidden] = useState<boolean>(false);
  const [termFontSizePx, setTermFontSizePx] = useState<number>(() =>
    loadTerminalFontSizePref(isMobile)
  );
  const [, setRenderTick] = useState(0);

  const isFullscreen = fullscreenProp ?? localFullscreen;
  const setFullscreen = useCallback(
    (next: boolean) => {
      if (onToggleFullscreen) {
        onToggleFullscreen(next);
      } else {
        setLocalFullscreen(next);
      }
      if (!next) {
        setTermuxDrawerOpen(false);
      }
    },
    [onToggleFullscreen]
  );
  const adjustTermFontSize = useCallback(
    (delta: number | null) => {
      setTermFontSizePx((prev) => {
        const next =
          delta === null
            ? defaultTerminalFontSizePx(isMobile)
            : clampTerminalFontSize(prev + delta, isMobile);
        saveTerminalFontSizePref(next);
        return next;
      });
    },
    [isMobile]
  );
  const lineHeightPx = terminalLineHeightPx(termFontSizePx);
  const drawerSwipeRef = useRef<{ x: number; y: number } | null>(null);

  const runtimesRef = useRef<Map<string, AttachedPaneRuntime>>(new Map());
  const plainTailByTermRef = useRef<Map<string, string>>(new Map());
  const primaryGridRef = useRef<HTMLDivElement | null>(null);
  const splitGridRef = useRef<HTMLDivElement | null>(null);
  const primaryInputRef = useRef<HTMLTextAreaElement | null>(null);
  const splitInputRef = useRef<HTMLTextAreaElement | null>(null);
  const busyOpeningRef = useRef<boolean>(false);
  const tRef = useRef(t);
  tRef.current = t;
  const prevHostConnectedRef = useRef<boolean>(host.connected);
  const reattachingRef = useRef<boolean>(false);
  const lastPasteAtRef = useRef<number>(0);

  const availableShells = useMemo(() => {
    if (envInfo && envInfo.available_shells.length > 0) {
      return envInfo.available_shells;
    }
    const list = target.capabilities.terminal?.available_shells ?? [];
    return list.length > 0 ? list : ["zsh", "bash", "sh"];
  }, [envInfo, target.capabilities.terminal]);

  const isLinuxHost = useMemo(
    () =>
      /linux/i.test(host.host_platform || "") ||
      target.capabilities.node_kind === "linux_desktop" ||
      target.capabilities.node_kind === "linux_server",
    [host.host_platform, target.capabilities.node_kind]
  );
  const isLinuxHostRef = useRef(isLinuxHost);
  isLinuxHostRef.current = isLinuxHost;

  const supportsScreenStage = useMemo(
    () =>
      !isSshMode &&
      host.connected &&
      target.capabilities.node_kind !== "linux_server" &&
      (target.resolution[0] > 0 || target.capabilities.media.codecs.length > 0) &&
      Boolean(onSwitchToDesktopStage),
    [host.connected, isSshMode, target.capabilities.node_kind, target.capabilities.media.codecs.length, target.resolution, onSwitchToDesktopStage]
  );

  const switchToSshFallback = useCallback((acceptFp?: string | null) => {
    pendingSshAcceptFpRef.current = acceptFp ?? null;
    setSshHostKeyPrompt(null);
    setHintErrorMsg("");
    runtimesRef.current.clear();
    plainTailByTermRef.current.clear();
    setSessions([]);
    setActiveTermId(null);
    setSplitTermId(null);
    setTelemetry(null);
    setTransportMode("ssh_fallback");
    setBootNonce((n) => n + 1);
  }, []);

  const switchToKrp = useCallback(() => {
    pendingSshAcceptFpRef.current = null;
    setSshHostKeyPrompt(null);
    setHintErrorMsg("");
    if (!host.connected && onRetryKrpConnect) {
      onRetryKrpConnect();
      return;
    }
    runtimesRef.current.clear();
    plainTailByTermRef.current.clear();
    setSessions([]);
    setActiveTermId(null);
    setSplitTermId(null);
    setTransportMode("krp");
    setBootNonce((n) => n + 1);
  }, [host.connected, onRetryKrpConnect]);

  const measureGrid = useCallback((grid: HTMLDivElement | null) => {
    if (!grid) return null;
    const style = getComputedStyle(grid);
    return terminalGridSize(grid.getBoundingClientRect(), style, measureMonoCharWidth(parseFloat(style.fontSize)));
  }, []);

  const computeGridDimensions = useCallback(
    (intoSplit: boolean) =>
      measureGrid((intoSplit && splitGridRef.current) || primaryGridRef.current) ??
      (isMobile ? { cols: 56, rows: 22 } : { cols: 110, rows: 32 }),
    [isMobile, measureGrid]
  );

  const hydrateAttachedSession = useCallback(
    (
      attached: {
        summary: RemoteTerminalSummary;
        term_num: number;
        hydrate_mode: string;
        payload_base64: string;
      },
      cols: number,
      rows: number
    ) => {
      let rt = runtimesRef.current.get(attached.summary.term_id);
      if (!rt) {
        rt = {
          termId: attached.summary.term_id,
          termNum: attached.term_num,
          engine: new VtClientEngine(cols, rows),
          knownOffset: attached.summary.current_offset,
          scrollOffset: 0,
          exitedCode: attached.summary.exit_code ?? null,
          exitedReason: attached.summary.state === "exited" ? "exited" : null,
          detectedAuthUrl: null,
          detectedOauthPort: null,
        };
        runtimesRef.current.set(attached.summary.term_id, rt);
      } else {
        rt.termNum = attached.term_num;
        rt.engine.resize(cols, rows);
        if (attached.hydrate_mode === "vt_snapshot") {
          rt.engine.resetAll();
          rt.engine.resize(cols, rows);
        }
      }
      if (attached.payload_base64) {
        const ev = rt.engine.feedBase64(attached.payload_base64);
        if (ev.oscClipboard && document.hasFocus() && navigator.clipboard?.writeText) {
          void navigator.clipboard.writeText(ev.oscClipboard).catch(() => {});
        }
        if (ev.detectedAuthUrl) rt.detectedAuthUrl = ev.detectedAuthUrl;
        if (ev.detectedLocalhostPort) rt.detectedOauthPort = ev.detectedLocalhostPort;
        const plain = decodeBase64PlainChunk(attached.payload_base64);
        if (plain) {
          const prevTail = plainTailByTermRef.current.get(attached.summary.term_id) ?? "";
          const foundPort = detectNewlyPrintedListenPort(prevTail, plain);
          plainTailByTermRef.current.set(
            attached.summary.term_id,
            (prevTail + plain).slice(-512)
          );
          if (foundPort !== null) {
            setDetectedListenPort(foundPort);
          }
        }
      }
      rt.knownOffset = attached.summary.current_offset;
      rt.exitedCode = attached.summary.exit_code ?? rt.exitedCode;
      setSessions((prev) => {
        const idx = prev.findIndex((s) => s.term_id === attached.summary.term_id);
        if (idx < 0) return [...prev, attached.summary];
        const copy = [...prev];
        copy[idx] = attached.summary;
        return copy;
      });
      setRenderTick((n) => (n + 1) & 0xfffffff);
    },
    []
  );

  const handleOpenNewSession = useCallback(
    async (shellOverride?: string, intoSplit = false, silentError = false): Promise<boolean> => {
      if (busyOpeningRef.current) return false;
      busyOpeningRef.current = true;
      setBusyOpening(true);
      try {
        const { cols, rows } = computeGridDimensions(intoSplit);
        const res = isSshMode
          ? await remoteApi.openSshFallbackTerminal({
              deviceId: effectiveSshDeviceId,
              cols,
              rows,
              acceptHostKeyFingerprint: pendingSshAcceptFpRef.current,
            })
          : await remoteApi.openRemoteTerminal({
              hostId: host.host_id,
              targetId: target.id,
              shell: (shellOverride ?? selectedShell) || null,
              cols,
              rows,
              persistent: true,
            });
        if (isSshMode) {
          pendingSshAcceptFpRef.current = null;
          setSshHostKeyPrompt(null);
        }
        hydrateAttachedSession(res, cols, rows);
        if (intoSplit) {
          setSplitTermId(res.summary.term_id);
          setFocusedPane("split");
        } else {
          setActiveTermId(res.summary.term_id);
          setFocusedPane("primary");
        }
        return true;
      } catch (err) {
        if (isSshMode) {
          const tofu = parseSshHostKeyError(err);
          if (tofu) {
            setSshHostKeyPrompt(tofu);
            setLifecycleStage("hint");
            return false;
          }
        }
        const localized = localizeRemoteError(err, t);
        if (!isSshMode && String(err).includes("HOST_SCREEN_LOCKED")) {
          setLifecycleStage("unlock");
        } else if (!silentError) {
          onShowToast(`${t("terminal.openFailed")}: ${localized}`);
        }
        if (isSshMode && silentError) {
          setHintErrorMsg(localized);
        }
        return false;
      } finally {
        busyOpeningRef.current = false;
        setBusyOpening(false);
      }
    },
    [
      computeGridDimensions,
      effectiveSshDeviceId,
      host.host_id,
      hydrateAttachedSession,
      isSshMode,
      onShowToast,
      selectedShell,
      t,
      target.id,
    ]
  );

  const handleAttachExisting = useCallback(
    async (termId: string, intoSplit = false, silentError = false): Promise<boolean> => {
      try {
        const { cols, rows } = computeGridDimensions(intoSplit);
        const existingRt = runtimesRef.current.get(termId);
        const res = isSshMode
          ? await remoteApi.attachSshFallbackTerminal({
              deviceId: effectiveSshDeviceId,
              termId,
              cols,
              rows,
              knownOffset: existingRt?.knownOffset ?? null,
            })
          : await remoteApi.attachRemoteTerminal({
              hostId: host.host_id,
              targetId: target.id,
              termId,
              cols,
              rows,
              knownOffset: existingRt?.knownOffset ?? null,
            });
        hydrateAttachedSession(res, cols, rows);
        if (intoSplit) {
          setSplitTermId(termId);
          setFocusedPane("split");
        } else {
          setActiveTermId(termId);
          setFocusedPane("primary");
        }
        return true;
      } catch (err) {
        const localized = localizeRemoteError(err, t);
        if (!isSshMode && String(err).includes("HOST_SCREEN_LOCKED")) {
          setLifecycleStage("unlock");
        } else if (!silentError) {
          onShowToast(`${t("terminal.attachFailed")}: ${localized}`);
        }
        return false;
      }
    },
    [
      computeGridDimensions,
      effectiveSshDeviceId,
      host.host_id,
      hydrateAttachedSession,
      isSshMode,
      onShowToast,
      t,
      target.id,
    ]
  );

  const connectOrAttachSessions = useCallback(
    async (isCancelled?: () => boolean) => {
      const MAX_TRIES = isSshMode ? 1 : 3;
      if (isCancelled?.()) return;
      setLifecycleStage("connection");
      let lastErr: unknown = null;
      for (let attempt = 1; attempt <= MAX_TRIES; attempt++) {
        if (isCancelled?.()) return;
        setConnectAttempt({ cur: attempt, max: MAX_TRIES });
        try {
          const existing = isSshMode
            ? await remoteApi.listSshFallbackTerminals(effectiveSshDeviceId)
            : await remoteApi.listRemoteTerminals(host.host_id, target.id);
          if (isCancelled?.()) return;
          setSessions(existing);
          const prefer = isSshMode
            ? existing.find((s) => s.state !== "exited") ?? null
            : existing.find((s) => s.state !== "exited") ?? existing[0] ?? null;
          const ok = prefer
            ? await handleAttachExisting(prefer.term_id, false, true)
            : await handleOpenNewSession(undefined, false, true);
          if (isCancelled?.()) return;
          if (ok) {
            setHintErrorMsg("");
            setSshHostKeyPrompt(null);
            setLifecycleStage("ready");
            return;
          }
          if (isSshMode) {
            setLifecycleStage("hint");
            return;
          }
        } catch (err) {
          if (isCancelled?.()) return;
          if (isSshMode) {
            const tofu = parseSshHostKeyError(err);
            if (tofu) {
              setSshHostKeyPrompt(tofu);
              setLifecycleStage("hint");
              return;
            }
          }
          lastErr = err;
          if (!isSshMode && String(err).includes("HOST_SCREEN_LOCKED")) {
            setLifecycleStage("unlock");
            return;
          }
          if (attempt < MAX_TRIES) {
            await new Promise((r) => window.setTimeout(r, 320 * attempt));
          }
        }
      }
      if (isCancelled?.()) return;
      if (
        !isSshMode &&
        !autoFallbackAttemptedRef.current &&
        sshFallbackSummary?.enabled &&
        sshFallbackSummary.auto_fallback
      ) {
        autoFallbackAttemptedRef.current = true;
        onShowToast(tRef.current("sshFallback.autoFallbackTriggeredToast"));
        switchToSshFallback(null);
        return;
      }
      setHintErrorMsg(
        lastErr
          ? isLinuxHostRef.current && String(lastErr).includes("HOST_SCREEN_LOCKED")
            ? tRef.current("terminal.errHostScreenLockedLinux")
            : localizeRemoteError(lastErr, tRef.current)
          : tRef.current("terminal.openFailed")
      );
      setLifecycleStage("hint");
    },
    [
      effectiveSshDeviceId,
      handleAttachExisting,
      handleOpenNewSession,
      host.host_id,
      isSshMode,
      onShowToast,
      sshFallbackSummary,
      switchToSshFallback,
      target.id,
    ]
  );

  const connectOrAttachSessionsRef = useRef(connectOrAttachSessions);
  connectOrAttachSessionsRef.current = connectOrAttachSessions;

  // 5-Stage Lifecycle Orchestration: Stage 1 (system) -> Stage 2 (unlock) -> Stage 3 (connection) -> ready / hint
  useEffect(() => {
    let cancelled = false;
    void (async () => {
      setLifecycleStage("system");
      setHintErrorMsg("");
      setUnlockErrorMsg("");
      if (isSshMode) {
        await connectOrAttachSessionsRef.current(() => cancelled);
        return;
      }
      if (krpConnectError && !host.connected) {
        setHintErrorMsg(localizeRemoteError(krpConnectError, tRef.current));
        setLifecycleStage("hint");
        return;
      }
      try {
        let env: TerminalEnvironmentView | null = null;
        try {
          env = await remoteApi.checkRemoteTerminalEnvironment(host.host_id, target.id);
        } catch (probeErr) {
          // Older hosts pre-0.1.8.0018 may not implement CheckTerminalEnvironment: proceed directly to Stage 3
          const rawMsg = String(probeErr);
          if (
            rawMsg.includes("PERM_TERMINAL_DISABLED") ||
            rawMsg.includes("PLATFORM_CAP_UNSUPPORTED")
          ) {
            throw probeErr;
          }
        }
        if (cancelled) return;
        if (env) {
          setEnvInfo(env);
          if (!env.user_logged_in) {
            setHintErrorMsg(tRef.current("terminal.errHostUserNotLoggedIn"));
            setLifecycleStage("hint");
            return;
          }
          if (!env.ready) {
            setHintErrorMsg(
              env.hint
                ? isLinuxHostRef.current && String(env.hint).includes("HOST_SCREEN_LOCKED")
                  ? tRef.current("terminal.errHostScreenLockedLinux")
                  : localizeRemoteError(env.hint, tRef.current)
                : tRef.current("terminal.errTerminalDisabled")
            );
            setLifecycleStage("hint");
            return;
          }
          if (env.screen_locked && !env.access_verified) {
            setLifecycleStage("unlock");
            return;
          }
        }
        await connectOrAttachSessionsRef.current(() => cancelled);
      } catch (err) {
        if (!cancelled) {
          setHintErrorMsg(
            isLinuxHostRef.current && String(err).includes("HOST_SCREEN_LOCKED")
              ? tRef.current("terminal.errHostScreenLockedLinux")
              : localizeRemoteError(err, tRef.current)
          );
          setLifecycleStage("hint");
        }
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [bootNonce, host.connected, host.host_id, isSshMode, krpConnectError, target.id]);

  // Stage 4 (`resume`): Automatic silent session re-hydration across network reconnects
  useEffect(() => {
    if (isSshMode) return;
    const wasConnected = prevHostConnectedRef.current;
    prevHostConnectedRef.current = host.connected;

    if (!host.connected && lifecycleStage === "ready") {
      setLifecycleStage("resume");
      return;
    }
    if (host.connected && (!wasConnected || lifecycleStage === "resume") && !reattachingRef.current) {
      reattachingRef.current = true;
      void (async () => {
        try {
          if (activeTermId) {
            const ok = await handleAttachExisting(activeTermId, false, true);
            if (ok) {
              if (splitTermId) {
                await handleAttachExisting(splitTermId, true, true);
              }
              setLifecycleStage("ready");
              return;
            }
          }
          setBootNonce((n) => n + 1);
        } finally {
          reattachingRef.current = false;
        }
      })();
    }
  }, [activeTermId, handleAttachExisting, host.connected, lifecycleStage, splitTermId]);

  const handleSubmitUnlockVerify = useCallback(async () => {
    const cred = unlockPassword.trim();
    if (!cred || unlockBusy) return;
    setUnlockBusy(true);
    setUnlockErrorMsg("");
    try {
      const res = await remoteApi.verifyRemoteTerminalAccess(
        host.host_id,
        target.id,
        cred,
        false
      );
      setUnlockAttempts({ used: res.attempts_used, max: res.max_attempts });
      if (res.verified) {
        setUnlockPassword("");
        setEnvInfo((prev) => (prev ? { ...prev, access_verified: true } : prev));
        await connectOrAttachSessions();
      } else {
        setUnlockErrorMsg(
          isLinuxHost && String(res.message).includes("TERM_VERIFY_FAILED")
            ? t("terminal.errVerifyFailedLinux")
            : localizeRemoteError(res.message, t)
        );
      }
    } catch (err) {
      setUnlockErrorMsg(
        isLinuxHost && String(err).includes("TERM_VERIFY_FAILED")
          ? t("terminal.errVerifyFailedLinux")
          : localizeRemoteError(err, t)
      );
    } finally {
      setUnlockBusy(false);
    }
  }, [connectOrAttachSessions, host.host_id, isLinuxHost, t, target.id, unlockBusy, unlockPassword]);

  const handleOpenLocalCoView = useCallback(async () => {
    if (!activeTermId || coViewBusy) return;
    setCoViewBusy(true);
    try {
      const appName = await remoteApi.openRemoteLocalTerminalCoView(
        host.host_id,
        target.id,
        activeTermId
      );
      onShowToast(t("terminal.localCoViewOpenedToast", { app: appName }));
    } catch (err) {
      onShowToast(localizeRemoteError(err, t));
    } finally {
      setCoViewBusy(false);
    }
  }, [activeTermId, coViewBusy, host.host_id, onShowToast, t, target.id]);

  // Periodic metadata & system telemetry sync (every 2.5s; 0 video frames!)
  useEffect(() => {
    if (lifecycleStage !== "ready") return;
    let cancelled = false;
    const syncMeta = async () => {
      try {
        const [list, sys] = isSshMode
          ? [await remoteApi.listSshFallbackTerminals(effectiveSshDeviceId), null]
          : await Promise.all([
              remoteApi.listRemoteTerminals(host.host_id, target.id),
              remoteApi.getRemoteSystemTelemetry(host.host_id, target.id).catch(() => null),
            ]);
        if (cancelled) return;
        setSessions(list);
        if (sys) setTelemetry(sys);
      } catch {
        // Reconnect loop in App handles transient disconnects while PTY stays alive on host
      }
    };
    void syncMeta();
    const timer = window.setInterval(() => void syncMeta(), 2500);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [effectiveSshDeviceId, host.host_id, isSshMode, lifecycleStage, target.id]);

  // Fast output drain loop for visible panes (`primary` + optional `split`)
  useEffect(() => {
    if (lifecycleStage !== "ready") return;
    let cancelled = false;
    let timer = 0;

    const pump = async () => {
      if (cancelled) return;
      const visibleIds = [activeTermId, splitTermId].filter(
        (id, idx, arr): id is string => Boolean(id) && arr.indexOf(id) === idx
      );
      let anyData = false;
      for (const tid of visibleIds) {
        const rt = runtimesRef.current.get(tid);
        if (!rt) continue;
        try {
          const poll = isSshMode
            ? await remoteApi.pollSshFallbackTerminalOutput(effectiveSshDeviceId, rt.termNum)
            : await remoteApi.pollRemoteTerminalOutput(host.host_id, rt.termNum);
          if (poll.data_base64) {
            anyData = true;
            const ev = rt.engine.feedBase64(poll.data_base64);
            if (ev.oscClipboard && document.hasFocus() && navigator.clipboard?.writeText) {
              void navigator.clipboard.writeText(ev.oscClipboard).catch(() => {});
            }
            if (ev.detectedAuthUrl) {
              rt.detectedAuthUrl = ev.detectedAuthUrl;
            }
            if (ev.detectedLocalhostPort) {
              rt.detectedOauthPort = ev.detectedLocalhostPort;
            }
            const plain = decodeBase64PlainChunk(poll.data_base64);
            if (plain) {
              const prevTail = plainTailByTermRef.current.get(tid) ?? "";
              const foundPort = detectNewlyPrintedListenPort(prevTail, plain);
              plainTailByTermRef.current.set(tid, (prevTail + plain).slice(-512));
              if (foundPort !== null) {
                setDetectedListenPort(foundPort);
              }
            }
          }
          if (typeof poll.latest_offset === "number") {
            rt.knownOffset = poll.latest_offset;
          }
          if (poll.exit_reason || typeof poll.exit_code === "number") {
            anyData = true;
            rt.exitedCode = poll.exit_code ?? rt.exitedCode;
            rt.exitedReason = poll.exit_reason ?? "exited";
          }
        } catch (pollErr) {
          // If silent Relay -> Direct P2P upgrade swapped the underlying KRP socket, re-attach seamlessly at knownOffset
          if (
            !isSshMode &&
            !cancelled &&
            host.connected &&
            !reattachingRef.current &&
            String(pollErr).toLowerCase().includes("no attached terminal")
          ) {
            reattachingRef.current = true;
            void handleAttachExisting(tid, tid === splitTermId, true).finally(() => {
              reattachingRef.current = false;
            });
          }
        }
      }
      if (anyData && !cancelled) {
        setRenderTick((n) => (n + 1) & 0xfffffff);
      }
      if (!cancelled) {
        timer = window.setTimeout(() => void pump(), anyData ? 12 : 28);
      }
    };

    timer = window.setTimeout(() => void pump(), 12);
    return () => {
      cancelled = true;
      if (timer) window.clearTimeout(timer);
    };
  }, [effectiveSshDeviceId, host.connected, host.host_id, isSshMode, activeTermId, splitTermId, lifecycleStage, handleAttachExisting]);

  // The PTY requires at least six rows. On shorter screens, keep the prompt
  // visible even when the grid cannot shrink any further.
  const followCompactCursor = useCallback((grid: HTMLDivElement, rt: AttachedPaneRuntime) => {
    if (rt.engine.rows !== 6 && !grid.scrollTop) return;
    grid.scrollTop = rt.scrollOffset ? 0 : Math.max(0, (rt.engine.cursorRow + 1) * lineHeightPx + 16 - grid.clientHeight);
  }, [lineHeightPx]);

  useLayoutEffect(() => {
    for (const [tid, grid] of [[activeTermId, primaryGridRef.current], [splitTermId, splitGridRef.current]] as const) {
      const rt = tid && runtimesRef.current.get(tid);
      if (grid && rt && rt.engine.rows === 6) followCompactCursor(grid, rt);
    }
  });

  // Each pane can have a different header height, even when their outer boxes match.
  useEffect(() => {
    if (lifecycleStage !== "ready") return;
    const panes = [
      [activeTermId, primaryGridRef.current],
      [splitTermId, splitGridRef.current],
    ] as const;
    let debounce = 0;
    const syncPtySize = () => {
      for (const [tid, grid] of panes) {
        if (!tid || !grid) continue;
        const rt = runtimesRef.current.get(tid);
        const size = measureGrid(grid);
        if (!rt || !size) continue;
        const { cols, rows, pxW, pxH } = size;
        const resized = rt.engine.resize(cols, rows);
        followCompactCursor(grid, rt);
        if (resized) {
          void (isSshMode
            ? remoteApi.resizeSshFallbackTerminal(effectiveSshDeviceId, rt.termNum, cols, rows, pxW, pxH)
            : remoteApi.resizeRemoteTerminal(host.host_id, rt.termNum, cols, rows, pxW, pxH)
          ).catch(() => {});
          setRenderTick((n) => (n + 1) & 0xfffffff);
        }
      }
    };
    syncPtySize();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => {
      if (debounce) window.clearTimeout(debounce);
      debounce = window.setTimeout(syncPtySize, 80);
    });
    for (const [, grid] of panes) {
      if (grid) ro.observe(grid);
    }
    return () => {
      if (debounce) window.clearTimeout(debounce);
      ro.disconnect();
    };
  }, [lifecycleStage, activeTermId, splitTermId, measureGrid, effectiveSshDeviceId, host.host_id, isSshMode, isMobile, isFullscreen, termuxKeysHidden, termFontSizePx, keyboardInsetPx, followCompactCursor]);

  const sendTextToPane = useCallback(
    (pane: "primary" | "split", rawText: string) => {
      const tid = pane === "split" ? splitTermId : activeTermId;
      if (!tid || !rawText) return;
      const rt = runtimesRef.current.get(tid);
      if (!rt) return;
      rt.scrollOffset = 0;
      void (isSshMode
        ? remoteApi.writeSshFallbackTerminal(effectiveSshDeviceId, rt.termNum, { text: rawText })
        : remoteApi.writeRemoteTerminal(host.host_id, rt.termNum, { text: rawText })
      ).catch((err) => onShowToast(localizeRemoteError(err, t)));
    },
    [activeTermId, splitTermId, effectiveSshDeviceId, host.host_id, isSshMode, onShowToast, t]
  );

  const paneImeRef = useRef<{
    primary: { composing: boolean; drainQueued: boolean; justEndedAt: number };
    split: { composing: boolean; drainQueued: boolean; justEndedAt: number };
  }>({
    primary: { composing: false, drainQueued: false, justEndedAt: 0 },
    split: { composing: false, drainQueued: false, justEndedAt: 0 },
  });

  const drainPaneInput = useCallback(
    (pane: "primary" | "split") => {
      const st = paneImeRef.current[pane];
      if (st.drainQueued) return;
      st.drainQueued = true;
      queueMicrotask(() => {
        st.drainQueued = false;
        if (st.composing) return;
        const el = pane === "split" ? splitInputRef.current : primaryInputRef.current;
        if (!el) return;
        const val = el.value;
        if (val) {
          el.value = "";
          sendTextToPane(pane, val);
        }
      });
    },
    [sendTextToPane]
  );

  const deliverPasteText = useCallback(
    (pane: "primary" | "split", rawText: string) => {
      if (!rawText) return;
      const tid = pane === "split" ? splitTermId : activeTermId;
      const rt = tid ? runtimesRef.current.get(tid) : undefined;
      if (!rt) return;
      if (!skipMultilinePastePrompt && (rawText.includes("\n") || rawText.includes("\r"))) {
        setPendingMultilinePaste({ pane, text: rawText });
        return;
      }
      sendTextToPane(pane, rt.engine.encodePastePayload(rawText));
    },
    [activeTermId, sendTextToPane, skipMultilinePastePrompt, splitTermId]
  );

  const handlePaneKeyDown = useCallback(
    (pane: "primary" | "split", e: ReactKeyboardEvent<HTMLTextAreaElement>) => {
      const imeSt = paneImeRef.current[pane];
      if (
        imeSt.composing ||
        e.nativeEvent.isComposing ||
        e.keyCode === 229 ||
        e.key === "Process" ||
        e.key === "Unidentified"
      ) {
        return;
      }
      if (
        performance.now() - imeSt.justEndedAt < 40 &&
        (e.key === "Enter" || e.key === "Escape" || e.key === "Backspace" || e.key === " ")
      ) {
        return;
      }

      const isPlainCtrlC =
        e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey && (e.key === "c" || e.key === "C");
      if (
        (e.metaKey && (e.key === "c" || e.key === "C")) ||
        (e.ctrlKey && e.shiftKey && (e.key === "c" || e.key === "C")) ||
        isPlainCtrlC
      ) {
        const sel = window.getSelection()?.toString() ?? "";
        if (sel) {
          e.preventDefault();
          void copyTextSafe(sel);
          if (isPlainCtrlC) {
            window.getSelection()?.removeAllRanges();
          }
          onShowToast(t("terminal.copiedSelection"));
          return;
        }
        if (!isPlainCtrlC) {
          return;
        }
      }

      const tid = pane === "split" ? splitTermId : activeTermId;
      const rt = tid ? runtimesRef.current.get(tid) : undefined;
      if (!rt) return;

      // Local scrollback shortcuts: Shift+PageUp / Shift+PageDown
      if (e.shiftKey && !e.ctrlKey && !e.altKey && !e.metaKey && (e.key === "PageUp" || e.key === "PageDown")) {
        if (!rt.engine.isAlternateScreen()) {
          e.preventDefault();
          const pageLines = Math.max(4, Math.floor(rt.engine.rows * 0.75));
          const delta = e.key === "PageUp" ? pageLines : -pageLines;
          const next = Math.max(0, Math.min(rt.engine.scrollbackLength(), rt.scrollOffset + delta));
          if (next !== rt.scrollOffset) {
            rt.scrollOffset = next;
            setRenderTick((n) => (n + 1) & 0xfffffff);
          }
          return;
        }
      }

      // Explicit Ctrl+Shift+V & Shift+Insert paste (Windows WebView2 & Linux WebKitGTK do not fire native onPaste)
      const isCtrlShiftV =
        e.ctrlKey && e.shiftKey && !e.metaKey && !e.altKey && (e.key === "v" || e.key === "V");
      const isShiftInsert =
        e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey && e.key === "Insert";
      if (isCtrlShiftV || isShiftInsert) {
        e.preventDefault();
        lastPasteAtRef.current = Date.now();
        void pasteTextSafe()
          .then((txt) => {
            if (txt) {
              deliverPasteText(pane, txt);
            }
          })
          .catch(() => {});
        return;
      }

      // macOS Cmd+V fallback when native WebView menu does not dispatch onPaste
      if (e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey && (e.key === "v" || e.key === "V")) {
        const keyAt = Date.now();
        window.setTimeout(() => {
          if (lastPasteAtRef.current >= keyAt) return;
          lastPasteAtRef.current = Date.now();
          void pasteTextSafe()
            .then((txt) => {
              if (txt) {
                deliverPasteText(pane, txt);
              }
            })
            .catch(() => {});
        }, 45);
        return;
      }

      const effectiveCtrl = e.ctrlKey || ctrlArmed;
      const effectiveAlt = e.altKey || altArmed;
      const seq = encodeTerminalKeyEvent(
        {
          key: e.key,
          code: e.code,
          ctrlKey: effectiveCtrl,
          altKey: effectiveAlt,
          shiftKey: e.shiftKey,
          metaKey: e.metaKey,
        },
        rt.engine.appCursorKeys
      );
      if (seq !== null) {
        e.preventDefault();
        if (ctrlArmed) setCtrlArmed(false);
        if (altArmed) setAltArmed(false);
        sendTextToPane(pane, seq);
      }
    },
    [activeTermId, altArmed, ctrlArmed, deliverPasteText, onShowToast, sendTextToPane, splitTermId, t]
  );

  const handlePanePaste = useCallback(
    async (pane: "primary" | "split", e: ReactClipboardEvent<HTMLTextAreaElement>) => {
      if (Date.now() - lastPasteAtRef.current < 40) {
        e.preventDefault();
        return;
      }
      lastPasteAtRef.current = Date.now();
      const tid = pane === "split" ? splitTermId : activeTermId;
      const rt = tid ? runtimesRef.current.get(tid) : undefined;
      if (!rt) return;

      const items = Array.from(e.clipboardData?.items ?? []);
      const imgItem = items.find((it) => it.type.startsWith("image/"));
      if (imgItem) {
        const file = imgItem.getAsFile();
        if (file) {
          e.preventDefault();
          try {
            const buf = new Uint8Array(await file.arrayBuffer());
            let bin = "";
            for (let i = 0; i < buf.length; i++) {
              bin += String.fromCharCode(buf[i]);
            }
            const remotePath = await remoteApi.pasteImageToRemoteTerminal(
              host.host_id,
              target.id,
              btoa(bin),
              file.name || "clipboard.png"
            );
            const injected = `${shellEscapePath(
              remotePath,
              /win/i.test(host.host_platform || "")
            )} `;
            sendTextToPane(pane, rt.engine.encodePastePayload(injected));
            onShowToast(t("terminal.imageUploadedAndInserted", { path: remotePath }));
          } catch (err) {
            onShowToast(`${t("terminal.imagePasteFailed")}: ${localizeRemoteError(err, t)}`);
          }
          return;
        }
      }

      const txt = e.clipboardData?.getData("text/plain") ?? "";
      if (txt) {
        e.preventDefault();
        deliverPasteText(pane, txt);
      }
    },
    [activeTermId, deliverPasteText, host.host_id, host.host_platform, onShowToast, sendTextToPane, splitTermId, t, target.id]
  );

  const handleCloseSession = useCallback(
    async (termId: string) => {
      try {
        const remaining = isSshMode
          ? await remoteApi.closeSshFallbackTerminal(effectiveSshDeviceId, termId)
          : await remoteApi.closeRemoteTerminal(host.host_id, target.id, termId, true);
        runtimesRef.current.delete(termId);
        setSessions(remaining);
        if (splitTermId === termId) {
          setSplitTermId(null);
          setFocusedPane("primary");
        }
        if (activeTermId === termId) {
          const next = remaining.find((s) => s.term_id !== splitTermId) ?? remaining[0];
          if (next) {
            await handleAttachExisting(next.term_id, false);
          } else {
            setActiveTermId(null);
          }
        }
        if (remaining.length === 0 && !isSshMode) {
          onAllTerminalsClosed?.(host.host_id);
        }
      } catch (err) {
        onShowToast(localizeRemoteError(err, t));
      }
    },
    [activeTermId, effectiveSshDeviceId, handleAttachExisting, host.host_id, isSshMode, onAllTerminalsClosed, onShowToast, splitTermId, t, target.id]
  );

  const handleDetachSingleSession = useCallback(
    async (termId: string) => {
      if (isSshMode) {
        onShowToast(t("terminal.detachedKeepAliveToast"));
        const other = sessions.find((s) => s.term_id !== termId && s.term_id !== splitTermId);
        if (splitTermId === termId) {
          setSplitTermId(null);
          setFocusedPane("primary");
        } else if (other) {
          await handleAttachExisting(other.term_id, false);
        } else {
          onBack();
        }
        return;
      }
      try {
        const updated = await remoteApi.detachRemoteTerminal(host.host_id, target.id, termId);
        setSessions(updated);
        onShowToast(t("terminal.detachedKeepAliveToast"));
        const other = updated.find((s) => s.term_id !== termId && s.term_id !== splitTermId);
        if (splitTermId === termId) {
          setSplitTermId(null);
          setFocusedPane("primary");
        } else if (other) {
          await handleAttachExisting(other.term_id, false);
        } else {
          onBack();
        }
      } catch {
        onBack();
      }
    },
    [handleAttachExisting, host.host_id, isSshMode, onBack, onShowToast, sessions, splitTermId, t, target.id]
  );

  const handleDetachBackground = useCallback(
    async (termId: string) => {
      if (isSshMode) {
        onShowToast(t("terminal.detachedKeepAliveToast"));
        onBack();
        return;
      }
      try {
        const updated = await remoteApi.detachRemoteTerminal(host.host_id, target.id, termId);
        setSessions(updated);
        onShowToast(t("terminal.detachedKeepAliveToast"));
        onBack();
      } catch {
        onBack();
      }
    },
    [host.host_id, isSshMode, onBack, onShowToast, t, target.id]
  );

  const handleSubmitRename = useCallback(
    async (termId: string) => {
      const clean = renameDraft.trim();
      setRenamingTermId(null);
      try {
        const updated = isSshMode
          ? await remoteApi.renameSshFallbackTerminal(effectiveSshDeviceId, termId, clean || null)
          : await remoteApi.renameRemoteTerminal(host.host_id, target.id, termId, clean || null);
        setSessions(updated);
      } catch (err) {
        onShowToast(localizeRemoteError(err, t));
      }
    },
    [effectiveSshDeviceId, host.host_id, isSshMode, onShowToast, renameDraft, t, target.id]
  );

  const handleOauthCallbackSubmit = useCallback(async () => {
    const url = oauthCallbackInput.trim();
    if (!url || oauthBridgeBusy) return;
    setOauthBridgeBusy(true);
    try {
      await remoteApi.bridgeRemoteOauthCallback(host.host_id, target.id, url);
      setOauthCallbackInput("");
      setOauthBridgeOpen(false);
      onShowToast(t("terminal.oauthBridgeSuccess"));
    } catch (err) {
      onShowToast(`${t("terminal.oauthBridgeFailed")}: ${localizeRemoteError(err, t)}`);
    } finally {
      setOauthBridgeBusy(false);
    }
  }, [host.host_id, oauthBridgeBusy, oauthCallbackInput, onShowToast, t, target.id]);

  const activeRuntime = activeTermId ? runtimesRef.current.get(activeTermId) : undefined;
  const splitRuntime = splitTermId ? runtimesRef.current.get(splitTermId) : undefined;
  const focusedRuntime = focusedPane === "split" && splitRuntime ? splitRuntime : activeRuntime;

  const focusTerminalInput = useCallback((pane: "primary" | "split", force = false) => {
    setFocusedPane(pane);
    if (!force) {
      const sel = window.getSelection();
      if (sel && !sel.isCollapsed && sel.toString().length > 0) {
        return;
      }
    }
    const ref = pane === "split" ? splitInputRef.current : primaryInputRef.current;
    ref?.focus({ preventScroll: true });
  }, []);

  // Auto-focus active terminal input when entering ready state or switching tabs (never clobber an active selection)
  useEffect(() => {
    if (lifecycleStage !== "ready" || !activeTermId) return;
    const timer = window.setTimeout(() => {
      focusTerminalInput(focusedPane, false);
    }, 30);
    return () => window.clearTimeout(timer);
  }, [lifecycleStage, activeTermId, focusedPane, focusTerminalInput]);

  // Window-level Copy/Paste fallback when drag-selection blurs the hidden capture textarea
  useEffect(() => {
    if (lifecycleStage !== "ready" || pendingMultilinePaste || closePromptSession || renamingTermId) {
      return;
    }
    const onWindowKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "F11" && !ev.ctrlKey && !ev.metaKey && !ev.altKey) {
        ev.preventDefault();
        setFullscreen(!isFullscreen);
        return;
      }
      if (termuxDrawerOpen && ev.key === "Escape") {
        ev.preventDefault();
        setTermuxDrawerOpen(false);
        focusTerminalInput(focusedPane, false);
        return;
      }
      if (ev.target === primaryInputRef.current || ev.target === splitInputRef.current) {
        return;
      }
      if (
        ev.target instanceof HTMLElement &&
        ev.target.closest('input, textarea, select, [contenteditable="true"]')
      ) {
        return;
      }
      const isPlainCtrlC =
        ev.ctrlKey && !ev.metaKey && !ev.altKey && !ev.shiftKey && (ev.key === "c" || ev.key === "C");
      const isCopyShortcut =
        (ev.metaKey && !ev.ctrlKey && !ev.altKey && (ev.key === "c" || ev.key === "C")) ||
        (ev.ctrlKey && ev.shiftKey && !ev.metaKey && !ev.altKey && (ev.key === "c" || ev.key === "C")) ||
        isPlainCtrlC;
      if (isCopyShortcut) {
        const sel = window.getSelection();
        const selText = sel?.toString() ?? "";
        const anchor = sel?.anchorNode ?? null;
        const inTerminalGrid =
          Boolean(selText) &&
          Boolean(anchor) &&
          Boolean(
            primaryGridRef.current?.contains(anchor) || splitGridRef.current?.contains(anchor)
          );
        if (inTerminalGrid) {
          ev.preventDefault();
          void copyTextSafe(selText);
          if (isPlainCtrlC) {
            sel?.removeAllRanges();
          }
          onShowToast(t("terminal.copiedSelection"));
        }
        return;
      }

      const isMacCmdV =
        isMacDesktop &&
        ev.metaKey &&
        !ev.ctrlKey &&
        !ev.altKey &&
        !ev.shiftKey &&
        (ev.key === "v" || ev.key === "V");
      const isCtrlShiftV =
        ev.ctrlKey && ev.shiftKey && !ev.metaKey && !ev.altKey && (ev.key === "v" || ev.key === "V");
      const isShiftInsert =
        ev.shiftKey && !ev.ctrlKey && !ev.metaKey && !ev.altKey && ev.key === "Insert";
      if (isMacCmdV || isCtrlShiftV || isShiftInsert) {
        ev.preventDefault();
        if (Date.now() - lastPasteAtRef.current < 40) return;
        lastPasteAtRef.current = Date.now();
        void pasteTextSafe()
          .then((txt) => {
            if (txt) {
              deliverPasteText(focusedPane, txt);
            }
          })
          .catch(() => {});
        focusTerminalInput(focusedPane, true);
      }
    };
    window.addEventListener("keydown", onWindowKeyDown);
    return () => window.removeEventListener("keydown", onWindowKeyDown);
  }, [
    lifecycleStage,
    pendingMultilinePaste,
    closePromptSession,
    renamingTermId,
    isMacDesktop,
    isFullscreen,
    termuxDrawerOpen,
    setFullscreen,
    focusedPane,
    deliverPasteText,
    focusTerminalInput,
    onShowToast,
    t,
  ]);

  // Cleanly detach active panes on unmount so unpolled term_nums never stall host PTY flow control
  useEffect(() => {
    if (isSshMode) return;
    const hostId = host.host_id;
    const targetId = target.id;
    const runtimes = runtimesRef.current;
    return () => {
      for (const tid of Array.from(runtimes.keys())) {
        void remoteApi.detachRemoteTerminal(hostId, targetId, tid).catch(() => {});
      }
    };
  }, [host.host_id, isSshMode, target.id]);

  const renderLifecycleGate = () => {
    if (lifecycleStage === "system" || lifecycleStage === "connection") {
      return (
        <div className="ku-terminal-gate" role="status">
          <div className="grid justify-items-center gap-2 text-center text-sm">
            <Loader2 aria-hidden="true" className="mb-1 size-6 animate-spin text-muted-foreground" />
            <span className="font-medium">
              {lifecycleStage === "system"
                ? t("terminal.stageSystemPreparing")
                : t("terminal.stageConnectingAttempt", { attempt: connectAttempt.cur, max: connectAttempt.max })}
            </span>
            <span className="text-xs text-muted-foreground">
              {isSshMode
                ? t("sshFallback.connectingBadge", {
                    target: `${sshFallbackSummary?.username || ""}@${sshFallbackSummary?.host || ""}:${sshFallbackSummary?.port || 22}`,
                  })
                : envInfo?.mux_version ?? t("terminal.e2eeZeroVideoBadge")}
            </span>
          </div>
        </div>
      );
    }
    if (lifecycleStage !== "unlock" && lifecycleStage !== "hint") return null;

    if (sshHostKeyPrompt && isSshMode) {
      const isChanged = sshHostKeyPrompt.kind === "changed";
      const acceptFp = isChanged ? sshHostKeyPrompt.actual : sshHostKeyPrompt.fingerprint;
      return (
        <div className="ku-terminal-gate">
          <Card className="ku-terminal-panel">
            <div className="flex flex-wrap items-center gap-3">
              <ShieldAlert
                aria-hidden="true"
                className={isChanged ? "size-5 text-destructive" : "size-5 text-amber-500"}
              />
              <CardTitle className="flex-1 text-base">
                {isChanged
                  ? t("sshFallback.hostKeyChangedTitle")
                  : t("sshFallback.hostKeyUntrustedTitle")}
              </CardTitle>
            </div>
            <CardDescription role="alert" className="break-all leading-relaxed">
              {isChanged
                ? t("sshFallback.hostKeyChangedDesc", {
                    algo: sshHostKeyPrompt.algo,
                    expected: sshHostKeyPrompt.expected,
                    actual: sshHostKeyPrompt.actual,
                  })
                : t("sshFallback.hostKeyUntrustedDesc", {
                    algo: sshHostKeyPrompt.algo,
                    fingerprint: sshHostKeyPrompt.fingerprint,
                  })}
            </CardDescription>
            <div className="mt-1 flex flex-wrap justify-end gap-2">
              <Button variant="outline" type="button" onClick={onBack}>
                {t("sshFallback.cancelBtn")}
              </Button>
              <Button
                type="button"
                variant={isChanged ? "destructive" : "default"}
                onClick={() => switchToSshFallback(acceptFp)}
              >
                {t("sshFallback.trustAndConnectBtn")}
              </Button>
            </div>
          </Card>
        </div>
      );
    }

    const verifying = lifecycleStage === "unlock";
    const GateIcon = verifying ? LockKeyhole : AlertCircle;
    return (
      <div className="ku-terminal-gate">
        <Card className="ku-terminal-panel">
          <div className="flex flex-wrap items-center gap-3">
            <GateIcon aria-hidden="true" className={verifying ? "size-5" : "size-5 text-destructive"} />
            <CardTitle className="flex-1 text-base">{verifying ? t("terminal.unlockCardTitle") : t("terminal.openFailed")}</CardTitle>
            {verifying && unlockAttempts.used > 0 && (
              <Badge variant="secondary">
                {t("terminal.unlockAttemptsBadge", { used: unlockAttempts.used, max: unlockAttempts.max })}
              </Badge>
            )}
          </div>
          <CardDescription id="ku-terminal-gate-hint" role={verifying ? "status" : "alert"} className="leading-relaxed">
            {verifying
              ? (unlockAutoTrying
                  ? t("terminal.unlockAutoTrying")
                  : t(isLinuxHost ? "terminal.unlockCardDescLinux" : "terminal.unlockCardDesc"))
              : (hintErrorMsg || t("terminal.openFailed"))}
          </CardDescription>
          {verifying && !unlockAutoTrying && (
            <>
              <Input
                type="password"
                autoFocus
                value={unlockPassword}
                onChange={(ev) => setUnlockPassword(ev.target.value)}
                onKeyDown={(ev) => {
                  if (ev.key === "Enter") void handleSubmitUnlockVerify();
                }}
                placeholder={t(isLinuxHost ? "terminal.unlockInputPlaceholderLinux" : "terminal.unlockInputPlaceholder")}
                aria-label={t(isLinuxHost ? "terminal.unlockInputPlaceholderLinux" : "terminal.unlockInputPlaceholder")}
                aria-describedby="ku-terminal-gate-hint"
                aria-invalid={Boolean(unlockErrorMsg)}
              />
              {unlockErrorMsg && <p role="alert" className="text-sm text-destructive">{unlockErrorMsg}</p>}
            </>
          )}
          {(!verifying || !unlockAutoTrying) && (
            <div className="mt-1 flex flex-wrap justify-end gap-2">
              {onOpenSshFallbackConfig && !verifying && (
                <Button variant="outline" type="button" onClick={onOpenSshFallbackConfig}>
                  <Terminal />{t("sshFallback.configBtn")}
                </Button>
              )}
              {!isSshMode && !verifying && sshFallbackSummary?.enabled && (
                <Button variant="secondary" type="button" onClick={() => switchToSshFallback(null)}>
                  <Terminal />{t("sshFallback.useFallbackBtn")}
                </Button>
              )}
              {isSshMode && !verifying && (host.connected || onRetryKrpConnect) && (
                <Button variant="outline" type="button" onClick={switchToKrp}>
                  <RefreshCw />{t("sshFallback.retryKrpBtn")}
                </Button>
              )}
              {supportsScreenStage && (
                <Button variant="outline" type="button" onClick={onSwitchToDesktopStage}>
                  <Monitor />{t("terminal.switchToDesktop")}
                </Button>
              )}
              {verifying ? (
                <Button type="button" disabled={unlockBusy || !unlockPassword.trim()} onClick={() => void handleSubmitUnlockVerify()}>
                  {unlockBusy ? t("terminal.unlockVerifyingBtn") : t("terminal.unlockSubmitBtn")}
                </Button>
              ) : (
                <Button
                  type="button"
                  onClick={() => {
                    if (!isSshMode && !host.connected && onRetryKrpConnect) {
                      onRetryKrpConnect();
                      return;
                    }
                    setBootNonce((n) => n + 1);
                  }}
                >
                  <RefreshCw />{t("terminal.retryConnectBtn")}
                </Button>
              )}
            </div>
          )}
        </Card>
      </div>
    );
  };

  const renderTerminalPane = (
    pane: "primary" | "split",
    termId: string | null,
    rt: AttachedPaneRuntime | undefined
  ) => {
    const summary = sessions.find((s) => s.term_id === termId) ?? null;
    const isFocused = focusedPane === pane;
    const rows = rt ? rt.engine.getViewportSpans(rt.scrollOffset, isFocused) : [];

    const forwardMouse = (ev: ReactMouseEvent<HTMLDivElement>) => {
      if (!rt || !rt.engine.isMouseTrackingEnabled()) return;
      const selection = ev.type === "click" ? window.getSelection() : null;
      const hasSelection =
        !!selection && !selection.isCollapsed && ev.currentTarget.contains(selection.anchorNode);
      const action = terminalMouseAction(clientPlatform, ev, hasSelection);
      if (!action) return;

      const rect = ev.currentTarget.getBoundingClientRect();
      const charW = measureMonoCharWidth(termFontSizePx);
      const col = Math.floor((ev.clientX - rect.left - 12) / charW) + 1;
      const row =
        Math.floor((ev.clientY - rect.top + ev.currentTarget.scrollTop - 8) / lineHeightPx) + 1;
      const pressed = action !== "release";
      const seq = rt.engine.encodeMouseEvent(ev.button, col, row, pressed);
      if (!seq) return;
      ev.preventDefault();
      if (pressed) focusTerminalInput(pane, true);
      const release = action === "click" ? rt.engine.encodeMouseEvent(ev.button, col, row, false) : "";
      sendTextToPane(pane, seq + (release ?? ""));
    };

    return (
      <div
        key={pane}
        onClick={() => focusTerminalInput(pane)}
        onContextMenu={(ev) => {
          ev.preventDefault();
          const sel = window.getSelection()?.toString() ?? "";
          if (sel) {
            void copyTextSafe(sel);
            window.getSelection()?.removeAllRanges();
            onShowToast(t("terminal.copiedSelection"));
            return;
          }
          if (rt) {
            void pasteTextSafe()
              .then((txt) => {
                if (txt) {
                  deliverPasteText(pane, txt);
                }
              })
              .catch(() => {});
          }
        }}
        style={{
          flex: 1,
          minWidth: 0,
          minHeight: 0,
          display: "flex",
          flexDirection: "column",
          background: "#0b1120",
          borderRadius: effectiveFullscreen ? 0 : 8,
          border: effectiveFullscreen
            ? "none"
            : isFocused
            ? "1px solid var(--foreground)"
            : "1px solid var(--border)",
          overflow: "hidden",
          position: "relative",
        }}
      >
        {/* Compact pane header (hidden in Termux fullscreen) */}
        {!effectiveFullscreen && (
        <div className="ku-session-head">
          <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
            <span
              style={{
                width: 7,
                height: 7,
                borderRadius: "50%",
                background:
                  summary?.state === "exited"
                    ? "#ef4444"
                    : summary?.bell_pending
                    ? "#f59e0b"
                    : "#22c55e",
                flexShrink: 0,
              }}
            />
            <span className="truncate font-semibold text-foreground">
              {summary?.custom_title ||
                summary?.osc_title ||
                summary?.foreground_cmd ||
                summary?.shell ||
                t("terminal.untitledSession")}
            </span>
            {rt?.engine.cwd || summary?.cwd ? (
              <span
                title={rt?.engine.cwd || summary?.cwd}
                className="max-w-64 truncate rounded-sm bg-muted px-2 py-0.5 font-mono text-xs text-muted-foreground"
              >
                {rt?.engine.cwd || summary?.cwd}
              </span>
            ) : null}
            {rt && rt.engine.lastExitCode !== null ? (
              <span
                style={{
                  padding: "1px 6px",
                  borderRadius: 999,
                  fontSize: 10.5,
                  fontWeight: 700,
                  fontFamily: "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace",
                  background:
                    rt.engine.lastExitCode === 0
                      ? "rgba(16, 185, 129, 0.16)"
                      : "rgba(239, 68, 68, 0.18)",
                  border:
                    rt.engine.lastExitCode === 0
                      ? "1px solid rgba(16, 185, 129, 0.35)"
                      : "1px solid rgba(248, 113, 113, 0.4)",
                  color: rt.engine.lastExitCode === 0 ? "#34d399" : "#fca5a5",
                  flexShrink: 0,
                }}
              >
                exit {rt.engine.lastExitCode}
              </span>
            ) : null}
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            {rt && rt.scrollOffset > 0 ? (
              <Button size="xs" variant="outline"
                type="button"
                onClick={(ev) => {
                  ev.stopPropagation();
                  rt.scrollOffset = 0;
                  setRenderTick((n) => (n + 1) & 0xfffffff);
                }}
              >
                {t("terminal.jumpToBottom")}
              </Button>
            ) : null}
            {rt?.detectedAuthUrl ? (
              <Button size="xs" variant="outline"
                type="button"
                onClick={(ev) => {
                  ev.stopPropagation();
                  void remoteApi.openExternalUrl(rt.detectedAuthUrl!);
                  setOauthBridgeOpen(true);
                }}
              >
                {t("terminal.openAuthLink")}
              </Button>
            ) : null}
            {onOpenPortMapping && detectedListenPort !== null ? (
              <span className="inline-flex items-center rounded-md border border-border bg-muted">
                <Button size="xs" variant="ghost"
                  type="button"
                  onClick={(ev) => {
                    ev.stopPropagation();
                    onOpenPortMapping({ targetPort: detectedListenPort });
                  }}
                >
                  {t("portMapping.terminalDetectedChip", { port: detectedListenPort })}
                </Button>
                <Button size="icon-xs" variant="ghost"
                  type="button"
                  aria-label={t("common.close")}
                  onClick={(ev) => {
                    ev.stopPropagation();
                    setDetectedListenPort(null);
                  }}
                >
                  ×
                </Button>
              </span>
            ) : null}
            {onOpenPortMapping ? (
              <Button size="xs" variant="outline"
                type="button"
                onClick={(ev) => {
                  ev.stopPropagation();
                  onOpenPortMapping();
                }}
              >
                <span>{t("portMapping.entryBtn")}</span>
                {portMappingActiveCount > 0 ? (
                  <Badge variant="secondary">{portMappingActiveCount}</Badge>
                ) : null}
              </Button>
            ) : null}
            {pane === "split" ? (
              <Button size="xs" variant="outline"
                type="button"
                onClick={(ev) => {
                  ev.stopPropagation();
                  setSplitTermId(null);
                  setFocusedPane("primary");
                }}
              >
                {t("terminal.unsplit")}
              </Button>
            ) : null}
          </div>
        </div>
        )}

        {/* Hidden IME / hardware keyboard capture textarea (uncontrolled so React never resets mid-IME preedit) */}
        <textarea
          ref={pane === "split" ? splitInputRef : primaryInputRef}
          aria-label={t("terminal.inputAriaLabel")}
          autoCapitalize="off"
          autoComplete="off"
          autoCorrect="off"
          spellCheck={false}
          defaultValue=""
          onCompositionStart={() => {
            paneImeRef.current[pane].composing = true;
          }}
          onCompositionUpdate={() => {
            paneImeRef.current[pane].composing = true;
          }}
          onCompositionEnd={() => {
            const st = paneImeRef.current[pane];
            st.composing = false;
            st.justEndedAt = performance.now();
            drainPaneInput(pane);
          }}
          onChange={(ev) => {
            const nativeEv = ev.nativeEvent as InputEvent | undefined;
            if (paneImeRef.current[pane].composing || nativeEv?.isComposing) {
              return;
            }
            drainPaneInput(pane);
          }}
          onKeyDown={(ev) => handlePaneKeyDown(pane, ev)}
          onPaste={(ev) => void handlePanePaste(pane, ev)}
          style={{
            position: "absolute",
            opacity: 0,
            width: 1,
            height: 1,
            left: Math.max(8, 12 + (rt ? rt.engine.cursorCol * measureMonoCharWidth(termFontSizePx) : 0)),
            top: Math.max(36, 40 + (rt ? rt.engine.cursorRow * lineHeightPx : 0)),
            pointerEvents: "none",
          }}
        />

        {/* VT Grid with SGR mouse forwarding, proportional scroll & Alternate-Screen wheel forwarding */}
        <div
          ref={pane === "split" ? splitGridRef : primaryGridRef}
          onMouseDown={forwardMouse}
          onMouseUp={forwardMouse}
          onClick={isMacDesktop ? forwardMouse : undefined}
          onWheel={(ev) => {
            if (!rt) return;
            const rawLines = Math.max(1, Math.min(6, Math.round(Math.abs(ev.deltaY) / 36)));
            if (rt.engine.isMouseTrackingEnabled() && !ev.shiftKey && !ev.altKey) {
              const rect = ev.currentTarget.getBoundingClientRect();
              const charW = measureMonoCharWidth(termFontSizePx);
              const col = Math.floor((ev.clientX - rect.left - 12) / charW) + 1;
              const row = Math.floor((ev.clientY - rect.top + ev.currentTarget.scrollTop - 8) / lineHeightPx) + 1;
              const wheelDir = ev.deltaY < 0 ? "up" : "down";
              const seq = rt.engine.encodeMouseEvent(0, col, row, true, wheelDir);
              if (seq) {
                ev.preventDefault();
                sendTextToPane(pane, seq.repeat(Math.min(3, rawLines)));
                return;
              }
            }
            if (rt.engine.isAlternateScreen()) {
              const seq = ev.deltaY < 0
                ? (rt.engine.appCursorKeys ? "\x1bOA" : "\x1b[A")
                : (rt.engine.appCursorKeys ? "\x1bOB" : "\x1b[B");
              sendTextToPane(pane, seq.repeat(Math.min(3, rawLines)));
              return;
            }
            const deltaLines = ev.deltaY < 0 ? rawLines : -rawLines;
            const next = Math.max(
              0,
              Math.min(rt.engine.scrollbackLength(), rt.scrollOffset + deltaLines)
            );
            if (next !== rt.scrollOffset) {
              rt.scrollOffset = next;
              setRenderTick((n) => (n + 1) & 0xfffffff);
            }
          }}
          style={{
            flex: 1,
            minHeight: 0,
            padding: "8px 12px",
            overflow: "hidden",
            fontFamily: TERM_FONT_STACK,
            fontSize: termFontSizePx,
            lineHeight: `${lineHeightPx}px`,
            color: "#e2e8f0",
            WebkitUserSelect: "text",
            userSelect: "text",
            cursor: "text",
          }}
        >
          {rows.map((spans, rIdx) => (
            <div
              key={rIdx}
              style={{
                whiteSpace: "pre",
                height: lineHeightPx,
                overflow: "hidden",
              }}
            >
              {spans.map((sp, sIdx) => {
                const fg = sp.style.inverse
                  ? sp.style.bg ?? "#0b1120"
                  : sp.style.fg ?? "#e2e8f0";
                const bg = sp.style.inverse
                  ? sp.style.fg ?? "#e2e8f0"
                  : sp.style.bg ?? "transparent";
                return (
                  <span
                    key={sIdx}
                    style={{
                      color: sp.isCursor ? "#0b1120" : fg,
                      background: sp.isCursor ? "#38bdf8" : bg,
                      fontWeight: sp.style.bold ? 700 : 400,
                      opacity: sp.style.dim ? 0.68 : 1,
                      fontStyle: sp.style.italic ? "italic" : "normal",
                      textDecoration: sp.style.underline ? "underline" : "none",
                    }}
                  >
                    {sp.text}
                  </span>
                );
              })}
            </div>
          ))}
        </div>

        {/* Tombstone Banner when session exited */}
        {summary?.state === "exited" || rt?.exitedReason ? (
          <div role="status" className="ku-session-exit">
            <span>
              {t("terminal.exitedBanner", {
                code: String(summary?.exit_code ?? rt?.exitedCode ?? 0),
              })}
            </span>
            <div style={{ display: "flex", gap: 8 }}>
              <Button size="xs" variant="outline"
                type="button"
                onClick={(ev) => {
                  ev.stopPropagation();
                  void handleOpenNewSession(summary?.shell, pane === "split");
                }}
              >
                {t("terminal.reopenShell")}
              </Button>
              {termId ? (
                <Button size="sm" variant="outline" className="text-destructive"
                  type="button"
                  onClick={(ev) => {
                    ev.stopPropagation();
                    void handleCloseSession(termId);
                  }}
                >
                  {t("terminal.clearTombstone")}
                </Button>
              ) : null}
            </div>
          </div>
        ) : null}
      </div>
    );
  };

  const gateView = renderLifecycleGate();
  const effectiveFullscreen = Boolean(isFullscreen && !gateView);
  const transport = resolveHostTransportSummary(t, host, { compact: false, includeRtt: false });
  const termuxKeyRows = buildTermuxExtraKeyRows(Boolean(focusedRuntime?.engine.appCursorKeys));

  return (
    <div className="ku-terminal" data-fullscreen={effectiveFullscreen ? "true" : undefined}>
      {!effectiveFullscreen && (
      <div className="ku-terminal-toolbar">
        <div className="ku-terminal-id">
          <Button size="sm" variant="ghost" type="button"
            onClick={() => activeTermId ? void handleDetachBackground(activeTermId) : onBack()}>
            {t("terminal.backKeepAlive")}
          </Button>
          <strong title={host.host_name} className="max-w-48 truncate text-sm font-semibold text-foreground">{host.host_name}</strong>
          {isSshMode ? (
            <Badge variant="secondary" className="gap-1 font-mono text-[11px]">
              <Terminal className="size-3" aria-hidden="true" />
              {t("sshFallback.toolbarBadge", {
                target: sshFallbackSummary
                  ? `${sshFallbackSummary.username}@${sshFallbackSummary.host}:${sshFallbackSummary.port}`
                  : "ssh",
              })}
            </Badge>
          ) : (
            <>
              <span>{transport.label}</span>
              <span>{t("terminal.e2eeZeroVideoBadge")} · {Math.max(1, host.rtt_ms)} ms</span>
              {envInfo?.mux_version && <code>{envInfo.mux_version}</code>}
            </>
          )}
          {focusedRuntime?.engine.cwd && (
            <code title={focusedRuntime.engine.cwd} className="max-w-52 truncate">{focusedRuntime.engine.cwd}</code>
          )}
          {focusedRuntime && focusedRuntime.engine.lastExitCode !== null && (
            <code className={focusedRuntime.engine.lastExitCode === 0 ? "" : "text-destructive"}>
              exit {focusedRuntime.engine.lastExitCode}
            </code>
          )}
          {telemetry && (
            <span>CPU {telemetry.cpu_usage_pct.toFixed(0)}% · RAM{" "}
              {formatBytesCompact(telemetry.mem_used_bytes)}/{formatBytesCompact(telemetry.mem_total_bytes)}
            </span>
          )}
        </div>
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          {!isSshMode && (
            <Select value={"shell:" + selectedShell} onValueChange={(value) => setSelectedShell(value.slice(6))}>
              <SelectTrigger size="sm" className="max-w-52" aria-label={t("terminal.defaultShell")}><SelectValue /></SelectTrigger>
              <SelectContent>
                <SelectItem value="shell:">{t("terminal.defaultShell")}</SelectItem>
                {availableShells.map((sh) => <SelectItem key={sh} value={"shell:" + sh}>{sh}</SelectItem>)}
              </SelectContent>
            </Select>
          )}
          <Button type="button" size="sm" disabled={busyOpening || Boolean(gateView)}
            onClick={() => void handleOpenNewSession(undefined, false)}>
            <Plus />{t("terminal.newTab")}
          </Button>
          {!gateView ? (
            <Button
              type="button"
              size="sm"
              variant="outline"
              aria-pressed={effectiveFullscreen}
              title={t("terminal.fullscreenEnter")}
              onClick={() => setFullscreen(true)}
            >
              <Maximize2 />
              {t("terminal.fullscreenEnter")}
            </Button>
          ) : null}
          {!isMobile && !gateView ? (
            <Button type="button" size="sm" variant="outline" aria-pressed={Boolean(splitTermId)} disabled={busyOpening}
              onClick={() => {
                if (splitTermId) {
                  setSplitTermId(null);
                  setFocusedPane("primary");
                } else {
                  const other = sessions.find(
                    (s) => s.term_id !== activeTermId && s.state !== "exited"
                  );
                  if (other) {
                    void handleAttachExisting(other.term_id, true);
                  } else {
                    void handleOpenNewSession(undefined, true);
                  }
                }
              }}
            >
              {splitTermId ? t("terminal.unsplit") : t("terminal.splitView")}
            </Button>
          ) : null}
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button type="button" variant="outline" size="icon-sm" aria-label={t("desk.more")} title={t("desk.more")}>
                <Ellipsis />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="min-w-52">
              {!isSshMode && onOpenFileTransfer && (
                <DropdownMenuItem onSelect={onOpenFileTransfer}><FolderOpen />{t("terminal.filesBtn")}</DropdownMenuItem>
              )}
              {supportsScreenStage && (
                <DropdownMenuItem onSelect={onSwitchToDesktopStage}><Monitor />{t("terminal.switchToDesktop")}</DropdownMenuItem>
              )}
              {!isSshMode && envInfo?.supports_local_co_view && activeTermId && !gateView && (
                <DropdownMenuItem disabled={coViewBusy} onSelect={() => void handleOpenLocalCoView()}
                  title={t("terminal.localCoViewHint")}><SquareTerminal />{t("terminal.localCoViewBtn")}</DropdownMenuItem>
              )}
              <DropdownMenuItem onSelect={() => setFullscreen(true)}>
                <Maximize2 />{t("terminal.fullscreenEnter")}
              </DropdownMenuItem>
              {!isSshMode && (
                <DropdownMenuItem onSelect={() => setOauthBridgeOpen((v) => !v)}>
                  <KeyRound />{t("terminal.oauthBridgeBtn")}
                </DropdownMenuItem>
              )}
              {onOpenSshFallbackConfig && (
                <DropdownMenuItem onSelect={onOpenSshFallbackConfig}>
                  <Terminal />{t("sshFallback.configBtn")}
                </DropdownMenuItem>
              )}
              {!isSshMode && sshFallbackSummary?.enabled && (
                <DropdownMenuItem onSelect={() => switchToSshFallback(null)}>
                  <Terminal />{t("sshFallback.useFallbackBtn")}
                </DropdownMenuItem>
              )}
              {isSshMode && (host.connected || onRetryKrpConnect) && (
                <DropdownMenuItem onSelect={switchToKrp}>
                  <RefreshCw />{t("sshFallback.retryKrpBtn")}
                </DropdownMenuItem>
              )}
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
      </div>
      )}
      {lifecycleStage === "resume" && (
        <div role="status" className="flex flex-wrap items-center justify-between gap-2 border-b border-border bg-muted px-4 py-2 text-sm text-foreground">
          <span>{t("terminal.stageResumingBanner")}</span>
          <Button type="button" size="sm" variant="outline" onClick={() => setBootNonce((n) => n + 1)}>
            {t("terminal.retryConnect", { defaultValue: "Reconnect Now" })}
          </Button>
        </div>
      )}
      {oauthBridgeOpen && (
        <div className="flex flex-wrap items-center gap-2 border-b border-border bg-background px-4 py-2 text-sm text-foreground">
          <label htmlFor="ku-terminal-callback">{t("terminal.oauthBridgeLabel")}</label>
          <Input
            id="ku-terminal-callback"
            type="text"
            value={oauthCallbackInput}
            onChange={(ev) => setOauthCallbackInput(ev.target.value)}
            placeholder="http://localhost:54545/callback?code=..."
            className="min-w-32 flex-1"
          />
          <Button type="button" size="sm" disabled={oauthBridgeBusy || !oauthCallbackInput.trim()}
            onClick={() => void handleOauthCallbackSubmit()}>
            {t("terminal.oauthBridgeSend")}
          </Button>
        </div>
      )}

      {gateView ? (
        gateView
      ) : (
        <>
          {/* Persistent Multi-Session Tab Strip (hidden in Termux fullscreen; accessible via slide-out drawer) */}
          {!effectiveFullscreen && (
          <div className="ku-session-strip">
            {sessions.map((sess, idx) => {
              const isPrimary = sess.term_id === activeTermId;
              const isSplit = sess.term_id === splitTermId;
              const label =
                sess.custom_title ||
                sess.osc_title ||
                `${sess.foreground_cmd || sess.shell} #${idx + 1}`;
              return (
                <div key={sess.term_id} className="ku-session-pill" data-active={isPrimary ? "primary" : isSplit ? "split" : undefined}>
                  {renamingTermId === sess.term_id ? (
                    <Input aria-label={t("desk.sessionRename")} className="h-7 w-36 px-2 text-xs"
                      type="text"
                      autoFocus
                      value={renameDraft}
                      onClick={(ev) => ev.stopPropagation()}
                      onChange={(ev) => setRenameDraft(ev.target.value)}
                      onBlur={() => void handleSubmitRename(sess.term_id)}
                      onKeyDown={(ev) => {
                        if (ev.key === "Enter") void handleSubmitRename(sess.term_id);
                        if (ev.key === "Escape") setRenamingTermId(null);
                      }}
                    />
                  ) : (
                    <Button size="sm" variant="ghost" className="h-7 min-w-0 gap-2 px-2"
                      aria-pressed={isPrimary || isSplit}
                      title={label + " · " + t("desk.sessionTitleHint")}
                      type="button"
                      onClick={() => {
                        if (activeTermId && activeTermId !== sess.term_id && activeTermId !== splitTermId) {
                          void remoteApi.detachRemoteTerminal(host.host_id, target.id, activeTermId).catch(() => {});
                        }
                        void handleAttachExisting(sess.term_id, false);
                      }}
                      onDoubleClick={() => {
                        setRenamingTermId(sess.term_id);
                        setRenameDraft(sess.custom_title ?? label);
                      }}
                    >
                      <span className="max-w-44 truncate">{label}</span>
                      {sess.bell_pending && !isPrimary ? (
                        <Badge variant="secondary">{t("terminal.bellPendingBadge")}</Badge>
                      ) : null}
                      {sess.state === "exited" ? (
                        <span className="text-xs text-destructive">[{sess.exit_code ?? 0}]</span>
                      ) : null}
                    </Button>
                  )}
                  {renamingTermId !== sess.term_id && (
                    <Button type="button" variant="ghost" size="icon-xs" title={t("desk.sessionRename")}
                      aria-label={t("desk.sessionRename") + ": " + label}
                      onClick={() => {
                        setRenamingTermId(sess.term_id);
                        setRenameDraft(sess.custom_title ?? label);
                      }}>
                      <Pencil aria-hidden="true" />
                    </Button>
                  )}
                  <Button variant="ghost" size="icon-xs" aria-label={t("terminal.closeSessionTitle") + ": " + label}
                    type="button"
                    title={t("terminal.closeSessionTitle")}
                    onClick={(ev) => {
                      ev.stopPropagation();
                      if (sess.state === "exited") {
                        void handleCloseSession(sess.term_id);
                      } else {
                        setClosePromptSession(sess);
                      }
                    }}
                  >
                    <X aria-hidden="true" />
                  </Button>
                </div>
              );
            })}
          </div>
          )}

          {/* Termux floating top-right minimal control capsule */}
          {effectiveFullscreen && (
            <div className="ku-termux-fab" role="toolbar" aria-label={t("terminal.termuxDrawerTitle")}>
              <Button
                type="button"
                variant="ghost"
                size="icon-xs"
                aria-label={t("terminal.termuxDrawerOpen")}
                title={t("terminal.termuxDrawerOpen")}
                onMouseDown={(ev) => ev.preventDefault()}
                onClick={() => setTermuxDrawerOpen(true)}
              >
                <Menu className="size-4" />
              </Button>
              {termuxKeysHidden && (
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-xs"
                  aria-label={t("terminal.termuxShowKeys")}
                  title={t("terminal.termuxShowKeys")}
                  onMouseDown={(ev) => ev.preventDefault()}
                  onClick={() => setTermuxKeysHidden(false)}
                >
                  <Keyboard className="size-4" />
                </Button>
              )}
              <Button
                type="button"
                variant="ghost"
                size="icon-xs"
                aria-label={t("terminal.fullscreenExit")}
                title={t("terminal.fullscreenExit")}
                onMouseDown={(ev) => ev.preventDefault()}
                onClick={() => setFullscreen(false)}
              >
                <Minimize2 className="size-4" />
              </Button>
            </div>
          )}

          {/* Main Terminal Viewport (Single or Split; edge-to-edge in Termux fullscreen) */}
          <div
            className={effectiveFullscreen ? "ku-termux-viewport" : undefined}
            onTouchStart={
              effectiveFullscreen
                ? (ev) => {
                    const touch = ev.touches[0];
                    if (touch) {
                      drawerSwipeRef.current = { x: touch.clientX, y: touch.clientY };
                    }
                  }
                : undefined
            }
            onTouchEnd={
              effectiveFullscreen
                ? (ev) => {
                    const start = drawerSwipeRef.current;
                    drawerSwipeRef.current = null;
                    const touch = ev.changedTouches[0];
                    if (!start || !touch) return;
                    if (
                      shouldOpenTermuxDrawerSwipe(
                        start.x,
                        touch.clientX - start.x,
                        touch.clientY - start.y
                      )
                    ) {
                      setTermuxDrawerOpen(true);
                    }
                  }
                : undefined
            }
            style={
              effectiveFullscreen
                ? { flex: 1, minHeight: 0, display: "flex", gap: 0 }
                : { flex: 1, minHeight: 0, display: "flex", gap: 8, padding: 8 }
            }
          >
            {renderTerminalPane("primary", activeTermId, activeRuntime)}
            {splitTermId ? renderTerminalPane("split", splitTermId, splitRuntime) : null}
          </div>

          {/* Bottom Keys Dock: Termux compact 2-row dock in Fullscreen, or standard bar otherwise */}
          {effectiveFullscreen ? (
            !termuxKeysHidden ? (
              <div
                className="ku-termux-keys"
                style={keyboardInsetPx > 0 ? { marginBottom: keyboardInsetPx } : undefined}
              >
                {termuxKeyRows.map((row, rowIdx) => (
                  <div key={rowIdx} className="ku-termux-key-row">
                    {row.map((item) => {
                      const pressed =
                        item.modifier === "ctrl"
                          ? ctrlArmed
                          : item.modifier === "alt"
                          ? altArmed
                          : false;
                      return (
                        <button
                          key={item.id}
                          type="button"
                          className="ku-termux-key"
                          data-mobile={isMobile}
                          aria-pressed={item.modifier ? pressed : undefined}
                          onMouseDown={(ev) => ev.preventDefault()}
                          onClick={() => {
                            if (item.modifier === "ctrl") {
                              setCtrlArmed((v) => !v);
                            } else if (item.modifier === "alt") {
                              setAltArmed((v) => !v);
                            } else if (item.seq) {
                              sendTextToPane(focusedPane, item.seq);
                            }
                            focusTerminalInput(focusedPane);
                          }}
                        >
                          {item.label}
                        </button>
                      );
                    })}
                    {rowIdx === 0 ? (
                      <button
                        key="termux-ctrl-c"
                        type="button"
                        className="ku-termux-key ku-termux-key-util"
                        data-mobile={isMobile}
                        onMouseDown={(ev) => ev.preventDefault()}
                        onClick={() => {
                          if (focusedRuntime) {
                            void remoteApi
                              .signalRemoteTerminal(host.host_id, focusedRuntime.termNum, "sigint")
                              .catch(() => sendTextToPane(focusedPane, "\x03"));
                          }
                          focusTerminalInput(focusedPane);
                        }}
                      >
                        ^C
                      </button>
                    ) : (
                      <button
                        key="termux-hide-keys"
                        type="button"
                        className="ku-termux-key ku-termux-key-util"
                        data-mobile={isMobile}
                        aria-label={t("terminal.termuxHideKeys")}
                        title={t("terminal.termuxHideKeys")}
                        onMouseDown={(ev) => ev.preventDefault()}
                        onClick={() => setTermuxKeysHidden(true)}
                      >
                        ▾
                      </button>
                    )}
                  </div>
                ))}
              </div>
            ) : null
          ) : (
          <div className="ku-terminal-keys" data-mobile={isMobile}>
            <div className="flex gap-1.5">
              {[
                { label: "Esc", action: () => sendTextToPane(focusedPane, "\x1b") },
                { label: "Tab", action: () => sendTextToPane(focusedPane, "\t") },
                { label: "Shift+Tab", action: () => sendTextToPane(focusedPane, "\x1b[Z") },
                {
                  label: "Shift+Enter",
                  action: () => sendTextToPane(focusedPane, "\x1b[13;2u"),
                },
                {
                  label: "Ctrl+C",
                  action: () => {
                    if (focusedRuntime) {
                      void remoteApi
                        .signalRemoteTerminal(host.host_id, focusedRuntime.termNum, "sigint")
                        .catch(() => sendTextToPane(focusedPane, "\x03"));
                    }
                  },
                },
                { label: "Ctrl+D", action: () => sendTextToPane(focusedPane, "\x04") },
                { label: "Ctrl+Z", action: () => sendTextToPane(focusedPane, "\x1a") },
                { label: "y + Enter", action: () => sendTextToPane(focusedPane, "y\r") },
              ].map((btn) => (
                <Button size="sm" variant="outline" className="font-mono"
                  key={btn.label}
                  type="button"
                  onClick={() => {
                    btn.action();
                    focusTerminalInput(focusedPane);
                  }}
                >
                  {btn.label}
                </Button>
              ))}

              <Button size="sm" aria-pressed={ctrlArmed} variant={ctrlArmed ? "default" : "outline"}
                type="button"
                onClick={() => {
                  setCtrlArmed((v) => !v);
                  focusTerminalInput(focusedPane);
                }}
              >
                Ctrl
              </Button>

              <Button size="sm" aria-pressed={altArmed} variant={altArmed ? "default" : "outline"}
                type="button"
                onClick={() => {
                  setAltArmed((v) => !v);
                  focusTerminalInput(focusedPane);
                }}
              >
                Alt
              </Button>

              {[
                { label: "↑", seq: focusedRuntime?.engine.appCursorKeys ? "\x1bOA" : "\x1b[A" },
                { label: "↓", seq: focusedRuntime?.engine.appCursorKeys ? "\x1bOB" : "\x1b[B" },
                { label: "←", seq: focusedRuntime?.engine.appCursorKeys ? "\x1bOD" : "\x1b[D" },
                { label: "→", seq: focusedRuntime?.engine.appCursorKeys ? "\x1bOC" : "\x1b[C" },
                { label: "/", seq: "/" },
                { label: "-", seq: "-" },
                { label: "|", seq: "|" },
              ].map((k) => (
                <Button size="sm" variant="outline" className="font-mono"
                  key={k.label}
                  type="button"
                  onClick={() => {
                    sendTextToPane(focusedPane, k.seq);
                    focusTerminalInput(focusedPane);
                  }}
                >
                  {k.label}
                </Button>
              ))}

              <Button
                size="sm"
                variant="secondary"
                type="button"
                onMouseDown={(ev) => ev.preventDefault()}
                onClick={() => {
                  const sel = window.getSelection()?.toString() ?? "";
                  if (!sel) {
                    onShowToast(t("terminal.copySelectFirstHint"));
                    return;
                  }
                  void copyTextSafe(sel);
                  onShowToast(t("terminal.copiedSelection"));
                }}
              >
                {t("terminal.copyBtn")}
              </Button>

              <Button size="sm" variant="secondary"
                type="button"
                onClick={async () => {
                  if (!focusedRuntime) return;
                  try {
                    const txt = await pasteTextSafe();
                    if (txt) {
                      deliverPasteText(focusedPane, txt);
                    }
                  } catch {
                    // ignore permission error
                  }
                  focusTerminalInput(focusedPane);
                }}
              >
                {t("terminal.pasteBtn")}
              </Button>
            </div>
          </div>
          )}

          {/* Termux slide-out session & display drawer */}
          {effectiveFullscreen && termuxDrawerOpen ? (
            <div
              className="ku-termux-drawer-backdrop"
              role="presentation"
              onClick={() => {
                setTermuxDrawerOpen(false);
                focusTerminalInput(focusedPane, false);
              }}
            >
              <aside
                className="ku-termux-drawer"
                aria-label={t("terminal.termuxDrawerTitle")}
                onClick={(ev) => ev.stopPropagation()}
              >
                <div className="flex items-start justify-between gap-2 border-b border-border pb-3">
                  <div className="min-w-0">
                    <div className="truncate text-sm font-semibold">{host.host_name}</div>
                    <div className="mt-0.5 text-xs text-muted-foreground">
                      {transport.label} · {Math.max(1, host.rtt_ms)} ms
                      {telemetry ? ` · CPU ${telemetry.cpu_usage_pct.toFixed(0)}%` : ""}
                    </div>
                  </div>
                  <Button
                    type="button"
                    size="icon-xs"
                    variant="ghost"
                    aria-label={t("terminal.closeCancelBtn")}
                    onClick={() => {
                      setTermuxDrawerOpen(false);
                      focusTerminalInput(focusedPane, false);
                    }}
                  >
                    <X />
                  </Button>
                </div>

                <div className="flex flex-col gap-2">
                  <div className="flex items-center justify-between text-xs font-medium text-muted-foreground">
                    <span>{t("terminal.termuxActiveSessions")}</span>
                    <span>{sessions.length}</span>
                  </div>
                  <div className="flex flex-col gap-1.5">
                    {sessions.map((sess, idx) => {
                      const isPrimary = sess.term_id === activeTermId;
                      const label =
                        sess.custom_title ||
                        sess.osc_title ||
                        `${sess.foreground_cmd || sess.shell} #${idx + 1}`;
                      return (
                        <div
                          key={sess.term_id}
                          className="ku-session-pill justify-between"
                          data-active={isPrimary ? "primary" : undefined}
                        >
                          <Button
                            size="sm"
                            variant="ghost"
                            className="h-8 min-w-0 flex-1 justify-start gap-2 px-2"
                            type="button"
                            onClick={() => {
                              if (activeTermId && activeTermId !== sess.term_id && activeTermId !== splitTermId) {
                                void remoteApi.detachRemoteTerminal(host.host_id, target.id, activeTermId).catch(() => {});
                              }
                              void handleAttachExisting(sess.term_id, false);
                              setTermuxDrawerOpen(false);
                            }}
                          >
                            <span className="truncate">{label}</span>
                            {sess.state === "exited" ? (
                              <span className="text-xs text-destructive">[{sess.exit_code ?? 0}]</span>
                            ) : null}
                          </Button>
                          <Button
                            variant="ghost"
                            size="icon-xs"
                            aria-label={`${t("terminal.closeSessionTitle")}: ${label}`}
                            type="button"
                            onClick={(ev) => {
                              ev.stopPropagation();
                              setTermuxDrawerOpen(false);
                              if (sess.state === "exited") {
                                void handleCloseSession(sess.term_id);
                              } else {
                                setClosePromptSession(sess);
                              }
                            }}
                          >
                            <X aria-hidden="true" />
                          </Button>
                        </div>
                      );
                    })}
                  </div>
                  <div className="flex items-center gap-2 pt-1">
                    <Select value={"shell:" + selectedShell} onValueChange={(value) => setSelectedShell(value.slice(6))}>
                      <SelectTrigger size="sm" className="min-w-0 flex-1" aria-label={t("terminal.defaultShell")}>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="shell:">{t("terminal.defaultShell")}</SelectItem>
                        {availableShells.map((sh) => (
                          <SelectItem key={sh} value={"shell:" + sh}>{sh}</SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                    <Button
                      type="button"
                      size="sm"
                      disabled={busyOpening}
                      onClick={() => {
                        void handleOpenNewSession(undefined, false);
                        setTermuxDrawerOpen(false);
                      }}
                    >
                      <Plus />{t("terminal.newTab")}
                    </Button>
                  </div>
                </div>

                <div className="flex flex-col gap-2 border-t border-border pt-3">
                  <div className="flex items-center justify-between text-xs font-medium text-muted-foreground">
                    <span>{t("terminal.termuxFontSizeLabel")}</span>
                    <span className="font-mono text-foreground">{termFontSizePx}px</span>
                  </div>
                  <div className="grid grid-cols-3 gap-2">
                    <Button type="button" size="sm" variant="outline" onClick={() => adjustTermFontSize(-1)}>
                      A-
                    </Button>
                    <Button type="button" size="sm" variant="outline" onClick={() => adjustTermFontSize(null)}>
                      {defaultTerminalFontSizePx(isMobile)}px
                    </Button>
                    <Button type="button" size="sm" variant="outline" onClick={() => adjustTermFontSize(1)}>
                      A+
                    </Button>
                  </div>
                </div>

                <div className="flex flex-col gap-2 border-t border-border pt-3">
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    onClick={() => setTermuxKeysHidden((v) => !v)}
                  >
                    <Keyboard />
                    {termuxKeysHidden ? t("terminal.termuxShowKeys") : t("terminal.termuxHideKeys")}
                  </Button>
                  <div className="grid grid-cols-2 gap-2">
                    <Button
                      type="button"
                      size="sm"
                      variant="secondary"
                      onClick={() => {
                        const sel = window.getSelection()?.toString() ?? "";
                        if (!sel) {
                          onShowToast(t("terminal.copySelectFirstHint"));
                          return;
                        }
                        void copyTextSafe(sel);
                        onShowToast(t("terminal.copiedSelection"));
                      }}
                    >
                      {t("terminal.copyBtn")}
                    </Button>
                    <Button
                      type="button"
                      size="sm"
                      variant="secondary"
                      onClick={async () => {
                        if (!focusedRuntime) return;
                        setTermuxDrawerOpen(false);
                        try {
                          const txt = await pasteTextSafe();
                          if (txt) {
                            deliverPasteText(focusedPane, txt);
                          }
                        } catch {
                          // ignore permission error
                        }
                        focusTerminalInput(focusedPane);
                      }}
                    >
                      <ClipboardPaste />{t("terminal.pasteBtn")}
                    </Button>
                  </div>
                  {onOpenFileTransfer && (
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      onClick={() => {
                        setTermuxDrawerOpen(false);
                        onOpenFileTransfer();
                      }}
                    >
                      <FolderOpen />{t("terminal.filesBtn")}
                    </Button>
                  )}
                  {supportsScreenStage && (
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      onClick={() => {
                        setTermuxDrawerOpen(false);
                        onSwitchToDesktopStage?.();
                      }}
                    >
                      <Monitor />{t("terminal.switchToDesktop")}
                    </Button>
                  )}
                </div>

                <div className="mt-auto flex flex-col gap-2 border-t border-border pt-3">
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    onClick={() => setFullscreen(false)}
                  >
                    <Minimize2 />{t("terminal.fullscreenExit")}
                  </Button>
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    onClick={() => {
                      setTermuxDrawerOpen(false);
                      if (activeTermId) {
                        void handleDetachBackground(activeTermId);
                      } else {
                        onBack();
                      }
                    }}
                  >
                    {t("terminal.backKeepAlive")}
                  </Button>
                </div>
              </aside>
            </div>
          ) : null}
        </>
      )}

      {/* Multiline Paste Confirmation Guard (`docs/11` §7) */}
      {pendingMultilinePaste ? (
        <DecisionDialog
          icon={ClipboardPaste}
          warning
          title={t("terminal.multilinePasteTitle", { lines: pendingMultilinePaste.text.split(/\r?\n/).length })}
          description={t("terminal.multilinePasteDesc")}
          onCancel={() => setPendingMultilinePaste(null)}
          actions={<>
            <Button type="button" data-initial-focus variant="outline" onClick={() => {
              setPendingMultilinePaste(null);
              requestAnimationFrame(() => focusTerminalInput(focusedPane));
            }}>
              {t("terminal.closeCancelBtn")}
            </Button>
            <Button type="button" onClick={() => {
              const req = pendingMultilinePaste;
              setPendingMultilinePaste(null);
              const tid = req.pane === "split" ? splitTermId : activeTermId;
              const rt = tid ? runtimesRef.current.get(tid) : undefined;
              if (rt) {
                sendTextToPane(req.pane, rt.engine.encodePastePayload(req.text));
              }
              requestAnimationFrame(() => focusTerminalInput(req.pane));
            }}>
              {t("terminal.multilinePasteConfirm")}
            </Button>
          </>}
        >
          <pre className="m-0 max-h-44 min-w-0 overflow-auto rounded-md border border-border bg-muted p-3 text-xs whitespace-pre-wrap break-all"
            style={{ fontFamily: TERM_FONT_STACK }}>
            {pendingMultilinePaste.text.slice(0, 4000)}
          </pre>
          <label className="flex cursor-pointer items-center gap-2 text-sm">
            <Checkbox checked={skipMultilinePastePrompt} onCheckedChange={value => setSkipMultilinePastePrompt(value === true)} />
            {t("terminal.multilinePasteSkipSession")}
          </label>
        </DecisionDialog>
      ) : null}

      {/* Keep running, terminate, or cancel are intentionally distinct. */}
      {closePromptSession ? (
        <DecisionDialog
          icon={SquareTerminal}
          title={t("terminal.closeModalTitle")}
          description={t("terminal.closeModalDesc")}
          onCancel={() => setClosePromptSession(null)}
          actions={<div className="grid w-full gap-2">
            <Button type="button" onClick={() => {
              const tid = closePromptSession.term_id;
              setClosePromptSession(null);
              void handleDetachSingleSession(tid);
            }}>
              {t("terminal.closeKeepRunningBtn")}
            </Button>
            <Button type="button" variant="outline" className="text-destructive hover:text-destructive"
              onClick={() => {
                const tid = closePromptSession.term_id;
                setClosePromptSession(null);
                void handleCloseSession(tid);
              }}>
              {t("terminal.closeKillProcessBtn")}
            </Button>
            <Button type="button" variant="ghost" data-initial-focus onClick={() => setClosePromptSession(null)}>
              {t("terminal.closeCancelBtn")}
            </Button>
          </div>}
        >
          <code className="block truncate rounded-md bg-muted px-3 py-2 text-sm">
            {closePromptSession.custom_title || closePromptSession.osc_title || closePromptSession.foreground_cmd || closePromptSession.shell}
          </code>
        </DecisionDialog>
      ) : null}
    </div>
  );
}
