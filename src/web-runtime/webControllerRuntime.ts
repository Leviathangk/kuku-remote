/**
 * Pure Browser Controller Runtime for `https://web-remote.kukuvm.com`
 * (`docs/19-KUKU-WEB-REMOTE-CONTROLLER-ARCHITECTURE.md`).
 *
 * Implements the full `remoteApi` controller command & event contract in pure browser TypeScript
 * backed by `krpTransport.worker.ts` + `kuku_web_wasm.wasm` and 100% browser-local persistence.
 */
import { extractRemoteDiagSummaryFromZipBytes } from "../utils/feedbackRemoteDiag.ts";
import type {
  AccountSessionView,
  AgentHostStatusView,
  AnonymousCrashReportResponse,
  AppSsoChallengeView,
  AppUpdateCheckView,
  BuildFlavorInfo,
  BuiltinKeymapSummary,
  ClientAnnouncementItem,
  CloudFeedbackFollowUpRequest,
  CloudFeedbackFollowUpResponse,
  CloudKeymapImportResponse,
  CloudKeymapPlanDetail,
  CloudKeymapPlanSummary,
  CloudKeymapPlanUpsertRequest,
  CloudKeymapShareRequest,
  CloudKeymapShareResponse,
  CloudFeedbackLookupTicket,
  CloudFeedbackStatusItem,
  CloudFeedbackSubmitRequest,
  CloudFeedbackSubmitResponse,
  ConnectedHostView,
  DesktopPermissionStatus,
  DesktopQrLoginChallengeView,
  DiagnosticLogSnapshot,
  DynamicNetworkProfile,
  EntitlementPolicy,
  ExecCommandOutcome,
  ExportedDiagnosticZip,
  RemoteHostDiagnosticLogSummary,
  HostTotpStatusView,
  HotUiBootDescriptor,
  InputDomainEvent,
  KeepAwakeStatus,
  KeymapProfile,
  LinuxPreloginStatus,
  MacosPreloginStatus,
  MeshNodeSummary,
  OAuthBindStartResult,
  OAuthBindStatusResult,
  OAuthIdentitiesSnapshot,
  OAuthIdentityBinding,
  OfficialRelayNodeCert,
  PortMappingSyncSnapshot,
  PrivateCloudStatusView,
  PublicChangelogEntry,
  PublicOAuthProviderBrief,
  RelayConnectionMode,
  RelayLinkMode,
  RemoteAppEntry,
  RemoteDisplayModesView,
  RemoteFilesListing,
  RemoteInstallOutcome,
  RemoteMcpControlState,
  RemoteMcpGatewayStatus,
  RemoteSessionLiveMeta,
  RemoteSystemTelemetry,
  RemoteTargetSummary,
  RemoteTerminalAttachedView,
  RemoteTerminalPollView,
  RemoteTerminalSummary,
  SelfHostedRelayNode,
  SelfHostedRelayProbeResult,
  TerminalAccessVerifyView,
  TerminalEnvironmentView,
  TransportPathKind,
  WindowsPreloginStatus,
} from "../types/remote";
import {
  resolveStreamQualityWire,
  SELF_HOSTED_FALLBACK_CONSENT_PREFIX,
} from "../types/remote.ts";
import {
  buildSelfHostedBridgeHostRelayUrl,
  deriveDeterministicPeerCode,
  isDeterministicBridgeRejectionError,
  resolveActiveWebSelfHostedRelayFromParts,
  resolveWebPeerConnectPlan,
  WEB_OFFICIAL_RELAY_OVERRIDE_ID,
} from "./webRelayRouting.ts";
import { logDiag } from "../utils/diagLogger.ts";
import {
  decodeRelayBundleCode,
  encodeRelayBundleCode,
  sanitizeRelayNodeForBundle,
  upsertImportedRelayNodes,
} from "../utils/relayNodeCode.ts";
import { CLOUD_COMPILED_IN, CLOUD_DISABLED_ERROR } from "../config/cloudFeature.ts";
import type { KukuWebWasmKernel } from "./wasmCryptoBridge.ts";
import {
  buildWebSessionPopHeaders,
  calibrateWebServerClockFromEpochMs,
  calibrateWebServerClockFromHttpDate,
} from "./webSessionPop.ts";
import {
  DEFAULT_CONTROL_REMOTE_URL,
  getOrCreateWebDeviceIdentity,
  getWebTransportMode,
  loadPinnedHostPubkeys,
  loadPrivateCloudConfig,
  loadSelfHostedRelays,
  loadWebAuthSession,
  loadWebBookmarks,
  loadWebRelaySyncPassphrase,
  loadWebSessionPrefsSyncPassphrase,
  loadWebUiPreferences,
  type PersistedWebAuthSession,
  PIONEER_FREE_POLICY,
  removeWebBookmark,
  resetPinnedHostIdentities,
  savePinnedHostPubkey,
  savePrivateCloudConfig,
  saveSelfHostedRelays,
  saveWebAuthSession,
  saveWebRelaySyncPassphrase,
  saveWebSessionPrefsSyncPassphrase,
  saveWebUiPreferences,
  updateWebDeviceName,
  upsertWebBookmark,
} from "./webLocalStorage.ts";

let wasmCryptoBridgeModPromise: Promise<typeof import("./wasmCryptoBridge.ts")> | null = null;

function getWasm(): Promise<KukuWebWasmKernel> {
  if (!wasmCryptoBridgeModPromise) {
    wasmCryptoBridgeModPromise = import("./wasmCryptoBridge.ts").catch((err) => {
      wasmCryptoBridgeModPromise = null;
      throw err;
    });
  }
  return wasmCryptoBridgeModPromise.then((mod) => mod.loadKukuWebWasm());
}

declare const __KUKU_WEB_BUILD_VERSION__: string | undefined;

const WEB_APP_VERSION =
  typeof __KUKU_WEB_BUILD_VERSION__ === "string" && __KUKU_WEB_BUILD_VERSION__
    ? __KUKU_WEB_BUILD_VERSION__
    : "0.1.8.0057";

const WEB_EVENT_NAME = "kuku:web-host-event";
const SSO_STORAGE_KEY = "kuku.web.v1.pending_app_sso";
const CHUNK_BYTES = 256 * 1024;

const webClipboardState = {
  initialized: false,
  listenersAttached: false,
  lastText: "",
  lastImageSha256: "",
  suppressedSeq: 0,
  suppressedImageSha256: "",
  suppressedHostId: "",
  seq: 0,
  updatedAtMs: 0,
};

async function sha256HexBytesWeb(bytes: Uint8Array): Promise<string | null> {
  try {
    if (typeof crypto === "undefined" || !crypto.subtle) return null;
    const copy = new Uint8Array(bytes.byteLength);
    copy.set(bytes);
    const digest = await crypto.subtle.digest("SHA-256", copy);
    return Array.from(new Uint8Array(digest))
      .map((b) => b.toString(16).padStart(2, "0"))
      .join("");
  } catch {
    return null;
  }
}

function uint8ToBase64Web(bytes: Uint8Array): string {
  const chunk = 0x8000;
  let bin = "";
  for (let i = 0; i < bytes.length; i += chunk) {
    bin += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(bin);
}

function ensureWebClipboardListeners(): void {
  if (webClipboardState.listenersAttached || typeof window === "undefined") {
    return;
  }
  webClipboardState.listenersAttached = true;
  const markCopied = () => {
    webClipboardState.initialized = true;
    webClipboardState.seq += 1;
    webClipboardState.updatedAtMs = Date.now();
  };
  window.addEventListener("copy", markCopied, true);
  window.addEventListener("cut", markCopied, true);
}

// =============================================================================
// 1. In-Browser Host Event Bus & Diagnostic Ring Buffer
// =============================================================================

const diagLines: string[] = [];

function pushWebDiag(level: "INFO" | "WARN" | "ERROR", msg: string): void {
  const line = `[${new Date().toISOString()}] [${level}] ${msg}`;
  diagLines.push(line);
  if (diagLines.length > 500) {
    diagLines.splice(0, diagLines.length - 500);
  }
  logDiag(
    level === "ERROR" ? "error" : level === "WARN" ? "warn" : "info",
    "web-runtime",
    msg
  );
}

export function emitWebHostEvent<T = unknown>(event: string, payload: T): void {
  if (typeof window === "undefined") return;
  window.dispatchEvent(
    new CustomEvent(WEB_EVENT_NAME, {
      detail: { event, payload },
    })
  );
}

export function listenWebHostEvent<T = unknown>(
  eventName: string,
  handler: (event: { payload: T }) => void
): Promise<() => void> {
  if (typeof window === "undefined") {
    return Promise.resolve(() => {});
  }
  const listener = (ev: Event) => {
    const detail = (ev as CustomEvent<{ event?: string; payload?: T }>).detail;
    if (detail && detail.event === eventName) {
      handler({ payload: detail.payload as T });
    }
  };
  window.addEventListener(WEB_EVENT_NAME, listener);
  return Promise.resolve(() => window.removeEventListener(WEB_EVENT_NAME, listener));
}

// =============================================================================
// 2. Web Worker Client & Zero-Copy VirtualFrameSocket
// =============================================================================

let transportWorker: Worker | null = null;
let nextWorkerReqId = 1;
const pendingWorkerCalls = new Map<
  number,
  { resolve: (val: unknown) => void; reject: (err: Error) => void }
>();
const reconnectTicketsByHost = new Map<string, string>();
const hostTargetDeviceMap = new Map<string, string>();
const stagedBrowserFiles = new Map<string, File>();

function ensureTransportWorker(): Worker {
  if (transportWorker) return transportWorker;
  const w = new Worker(new URL("./krpTransport.worker.ts", import.meta.url), {
    type: "module",
  });
  w.onmessage = (ev: MessageEvent) => {
    const data = ev.data as {
      kind?: string;
      id?: number;
      ok?: boolean;
      result?: unknown;
      error?: string;
      event?: string;
      payload?: unknown;
    };
    if (!data || typeof data !== "object") return;
    if (data.kind === "event" && typeof data.event === "string") {
      if (data.event === "web-transport-fallback") {
        const fb = (data.payload ?? {}) as { mode?: string; reason?: string };
        pushWebDiag(
          "WARN",
          `Auto-switched Web Remote transport to ${fb.mode ?? "https"} (${fb.reason ?? "WSS blocked"})`
        );
      }
      emitWebHostEvent(data.event, data.payload);
      return;
    }
    if (data.kind === "reply" && typeof data.id === "number") {
      const entry = pendingWorkerCalls.get(data.id);
      if (!entry) return;
      pendingWorkerCalls.delete(data.id);
      if (data.ok) {
        entry.resolve(data.result);
      } else {
        entry.reject(new Error(data.error || "worker call failed"));
      }
    }
  };
  w.onerror = (err) => {
    pushWebDiag("ERROR", `krpTransport.worker error: ${err.message || "unknown"}`);
  };
  transportWorker = w;
  return w;
}

function callWorker<T = unknown>(
  action: string,
  params: Record<string, unknown> = {},
  transfer: Transferable[] = []
): Promise<T> {
  const w = ensureTransportWorker();
  const id = nextWorkerReqId++;
  return new Promise<T>((resolve, reject) => {
    pendingWorkerCalls.set(id, {
      resolve: (v) => resolve(v as T),
      reject,
    });
    w.postMessage({ id, action, params }, transfer);
  });
}

/**
 * Lightweight `WebSocket`-compatible virtual channel backed by a zero-copy `MessageChannel`
 * attached directly to `krpTransport.worker.ts`, allowing `App.tsx`'s 144Hz WebCodecs & WebAudio
 * loop to run with zero localhost port and zero JSON serialization.
 */
export function openWebVirtualFrameSocket(hostId: string): WebSocket {
  const channel = new MessageChannel();
  const port1 = channel.port1;
  const port2 = channel.port2;

  let readyState = 0; // CONNECTING
  let openDispatched = false;
  let onopenHandler: ((ev: Event) => void) | null = null;
  let onmessageHandler: ((ev: MessageEvent) => void) | null = null;
  let onerrorHandler: ((ev: Event) => void) | null = null;
  let oncloseHandler: ((ev: CloseEvent) => void) | null = null;
  const earlyInboundQueue: ArrayBuffer[] = [];

  const flushEarlyInbound = () => {
    if (readyState !== 1 || onmessageHandler === null || earlyInboundQueue.length === 0) return;
    while (readyState === 1 && earlyInboundQueue.length > 0) {
      const handler = onmessageHandler;
      if (handler === null) break;
      const next = earlyInboundQueue.shift()!;
      try {
        handler(new MessageEvent("message", { data: next }));
      } catch {
        // ignore handler error
      }
    }
  };

  const dispatchOpenOnce = () => {
    if (readyState !== 1 || openDispatched || !onopenHandler) return;
    openDispatched = true;
    try {
      onopenHandler(new Event("open"));
    } catch {
      // ignore handler error
    }
    flushEarlyInbound();
  };

  const virtualWs = {
    binaryType: "arraybuffer" as BinaryType,
    bufferedAmount: 0,
    get readyState() {
      return readyState;
    },
    get onopen() {
      return onopenHandler;
    },
    set onopen(fn: ((ev: Event) => void) | null) {
      onopenHandler = fn;
      if (fn && readyState === 1 && !openDispatched) {
        queueMicrotask(dispatchOpenOnce);
      }
    },
    get onmessage() {
      return onmessageHandler;
    },
    set onmessage(fn: ((ev: MessageEvent) => void) | null) {
      onmessageHandler = fn;
      if (fn && readyState === 1 && earlyInboundQueue.length > 0) {
        queueMicrotask(flushEarlyInbound);
      }
    },
    get onerror() {
      return onerrorHandler;
    },
    set onerror(fn: ((ev: Event) => void) | null) {
      onerrorHandler = fn;
    },
    get onclose() {
      return oncloseHandler;
    },
    set onclose(fn: ((ev: CloseEvent) => void) | null) {
      oncloseHandler = fn;
    },
    send(data: string | ArrayBufferLike | Blob | ArrayBufferView) {
      if (readyState !== 1) return;
      if (typeof data === "string") return;
      if (data instanceof ArrayBuffer) {
        const copy = data.slice(0);
        port1.postMessage(copy, [copy]);
      } else if (ArrayBuffer.isView(data)) {
        const copy = data.buffer.slice(
          data.byteOffset,
          data.byteOffset + data.byteLength
        ) as ArrayBuffer;
        port1.postMessage(copy, [copy]);
      }
    },
    close() {
      if (readyState >= 2) return;
      readyState = 3; // CLOSED
      earlyInboundQueue.length = 0;
      try {
        port1.postMessage({ kind: "detach" });
        port1.close();
      } catch {
        // ignore
      }
      oncloseHandler?.(new CloseEvent("close"));
    },
  };

  port1.onmessage = (ev: MessageEvent) => {
    if (readyState >= 2) return;
    if (ev.data instanceof ArrayBuffer) {
      if (readyState === 1 && onmessageHandler) {
        flushEarlyInbound();
        onmessageHandler(new MessageEvent("message", { data: ev.data }));
      } else if (earlyInboundQueue.length < 64) {
        earlyInboundQueue.push(ev.data);
      }
    } else if (ev.data && typeof ev.data === "object" && ev.data.kind === "closed") {
      readyState = 3;
      earlyInboundQueue.length = 0;
      try {
        port1.close();
      } catch {
        // ignore
      }
      oncloseHandler?.(new CloseEvent("close"));
    }
  };

  // Defer Worker attachment by one macrotask/microtask turn AND guarantee `onopen` setter replay
  // so `await remoteApi.openWebFrameSocket(...)` in `App.tsx` NEVER misses `socket.onopen` on warm tabs!
  queueMicrotask(() => {
    if (readyState !== 0) return;
    callWorker<boolean>("attach_frame_port", { hostId }, [port2])
      .then(() => {
        if (readyState !== 0) return;
        readyState = 1; // OPEN
        dispatchOpenOnce();
        flushEarlyInbound();
      })
      .catch(() => {
        if (readyState >= 2) return;
        readyState = 3;
        earlyInboundQueue.length = 0;
        onerrorHandler?.(new Event("error"));
        oncloseHandler?.(new CloseEvent("close"));
      });
  });

  return virtualWs as unknown as WebSocket;
}

// =============================================================================
// 3. Cloud HTTP & Live `/v1/signal` WSS Client
// =============================================================================

let signalWs: WebSocket | null = null;
let signalOnline = false;
let signalFailStreak = 0;
let lastSuccessfulCloudHttpAtMs = 0;
let signalReconnectTimer: ReturnType<typeof setTimeout> | null = null;
let signalAuthenticatedToken = "";
let cachedMeshNodes: MeshNodeSummary[] = [];

const OFFICIAL_DEFAULT_CLOUD_ORIGINS = CLOUD_COMPILED_IN
  ? new Set([
      "https://api.kukuvm.com",
      "https://cloud.kukuvm.com",
      "https://control-remote.kukuvm.com",
    ])
  : new Set<string>();

function isOfficialDefaultCloudOrigin(origin: string): boolean {
  if (!CLOUD_COMPILED_IN) return false;
  return OFFICIAL_DEFAULT_CLOUD_ORIGINS.has(origin.trim().replace(/\/+$/, "").toLowerCase());
}

function normalizeCloudOrigin(cloudUrl?: string | null): string {
  if (!CLOUD_COMPILED_IN) return "";
  const clean = (cloudUrl ?? "").trim().replace(/\/+$/, "");
  if (clean && /^https?:\/\//i.test(clean)) {
    return clean;
  }
  return loadWebAuthSession()?.cloud_base_url || DEFAULT_CONTROL_REMOTE_URL;
}

function resolveWebControlOrigin(cloudUrl?: string | null): string {
  if (!CLOUD_COMPILED_IN) return "";
  const base = normalizeCloudOrigin(cloudUrl);
  if (isOfficialDefaultCloudOrigin(base) || base.toLowerCase() === "https://control.kukuvm.com") {
    return DEFAULT_CONTROL_REMOTE_URL;
  }
  return base;
}

function httpToWsOrigin(httpOrigin: string): string {
  if (httpOrigin.startsWith("https://")) {
    return `wss://${httpOrigin.slice("https://".length)}`;
  }
  if (httpOrigin.startsWith("http://")) {
    return `ws://${httpOrigin.slice("http://".length)}`;
  }
  return httpOrigin;
}

class CloudHttpError extends Error {
  readonly status: number;
  constructor(status: number, message: string) {
    super(message || `HTTP ${status}`);
    this.name = "CloudHttpError";
    this.status = status;
  }
}

function isAuthRevokedHttpError(err: unknown): boolean {
  if (!(err instanceof CloudHttpError)) return false;
  if (err.status === 401) return true;
  if (err.status === 403) {
    return /device not registered|revoked|not active|unauthorized/i.test(err.message);
  }
  return false;
}

function forceSignOutWebSession(reason: string): void {
  const hadSession = Boolean(loadWebAuthSession()?.access_token);
  saveWebAuthSession(null);
  cachedMeshNodes = [];
  cachedOfficialRelayNodes = [];
  teardownSignalSocket();
  if (transportWorker !== null) {
    void callWorker("disconnect_all", {}).catch(() => {});
  }
  emitWebHostEvent("cloud-nodes-updated", []);
  if (hadSession) {
    emitWebHostEvent("account-remotely-signed-out", { by: reason });
  }
}

async function cloudFetchJson<T>(
  url: string,
  init: RequestInit = {},
  bearerToken?: string | null
): Promise<T> {
  const headers = new Headers(init.headers ?? {});
  if (init.body && !headers.has("Content-Type")) {
    headers.set("Content-Type", "application/json");
  }
  if (bearerToken) {
    headers.set("Authorization", `Bearer ${bearerToken}`);
  }
  try {
    const method = (init.method ?? "GET").toUpperCase();
    const pathname = new URL(url, DEFAULT_CONTROL_REMOTE_URL).pathname || "/";
    const includeBind =
      pathname.startsWith("/v1/auth/") ||
      pathname.startsWith("/v1/mesh/devices/") ||
      pathname.startsWith("/v1/feedback/");
    const pop = await buildWebSessionPopHeaders(
      method,
      pathname,
      bearerToken,
      includeBind
    );
    if (pop) {
      headers.set("x-kuku-dpop", pop.dpop);
      headers.set("x-kuku-device-fp", pop.hwFp);
      if (pop.bind) {
        headers.set("x-kuku-session-bind", pop.bind);
      }
    }
  } catch {
    // Graceful no-op in restricted browser/test environments
  }
  const resp = await fetch(url, {
    ...init,
    headers,
  });
  calibrateWebServerClockFromHttpDate(resp.headers?.get?.("Date"));
  if (!resp.ok) {
    let errText = "";
    try {
      const raw = await resp.text();
      try {
        const parsed = JSON.parse(raw) as { error?: string; message?: string };
        errText = parsed.error || parsed.message || raw;
      } catch {
        errText = raw;
      }
    } catch {
      errText = resp.statusText;
    }
    throw new CloudHttpError(resp.status, errText || `HTTP ${resp.status}`);
  }
  lastSuccessfulCloudHttpAtMs = Date.now();
  return (await resp.json()) as T;
}

let inflightWebAuthRefresh: Promise<PersistedWebAuthSession | null> | null = null;

async function refreshWebAuthSessionForRetry(
  cur: PersistedWebAuthSession
): Promise<PersistedWebAuthSession | null> {
  if (!cur.refresh_token) return null;
  const latest = loadWebAuthSession();
  if (latest?.access_token && latest.access_token !== cur.access_token) {
    return latest;
  }
  if (inflightWebAuthRefresh) {
    return inflightWebAuthRefresh;
  }
  const run = (async () => {
    try {
      const dev = getOrCreateWebDeviceIdentity();
      const refreshed = await cloudFetchJson<CloudLoginApiResponse>(
        `${cur.cloud_base_url}/v1/auth/refresh`,
        {
          method: "POST",
          body: JSON.stringify({
            refresh_token: cur.refresh_token,
            device_id: dev.device_id,
          }),
        }
      );
      persistCloudLogin(
        cur.cloud_base_url,
        refreshed,
        cur.trust_mode,
        cur.temp_idle_timeout_mins
      );
      return loadWebAuthSession();
    } catch (err) {
      if (isAuthRevokedHttpError(err)) {
        forceSignOutWebSession("unauthorized");
      }
      return null;
    }
  })().finally(() => {
    inflightWebAuthRefresh = null;
  });
  inflightWebAuthRefresh = run;
  return run;
}

async function cloudFetchJsonAuthed<T>(
  path: string,
  init: RequestInit = {},
  requireAuth = true
): Promise<T> {
  const cur = loadWebAuthSession();
  if (requireAuth && !cur?.access_token) {
    throw new Error("unauthorized");
  }
  const base = cur?.cloud_base_url || normalizeCloudOrigin();
  const tok = cur?.access_token ?? null;
  try {
    return await cloudFetchJson<T>(`${base}${path}`, init, tok);
  } catch (err) {
    if (
      err instanceof CloudHttpError &&
      err.status === 401 &&
      cur?.refresh_token
    ) {
      const next = await refreshWebAuthSessionForRetry(cur);
      if (next?.access_token) {
        return await cloudFetchJson<T>(
          `${next.cloud_base_url}${path}`,
          init,
          next.access_token
        );
      }
    }
    throw err;
  }
}

function buildAccountSessionView(
  persisted: PersistedWebAuthSession | null,
  cloudError: string | null = null
): AccountSessionView {
  const dev = getOrCreateWebDeviceIdentity();
  if (!persisted || !persisted.access_token) {
    return {
      signed_in: false,
      email: null,
      display_name: null,
      avatar: null,
      client_prefs_json: null,
      cloud_url: CLOUD_COMPILED_IN ? DEFAULT_CONTROL_REMOTE_URL : "",
      device_id: dev.device_id,
      policy: PIONEER_FREE_POLICY,
      cloud_online: false,
      cloud_error: cloudError,
      trust_mode: "trusted",
      temp_idle_timeout_mins: 30,
    };
  }
  return {
    signed_in: true,
    email: persisted.email,
    display_name: persisted.display_name,
    avatar: persisted.avatar ?? null,
    client_prefs_json: persisted.client_prefs_json ?? null,
    cloud_url: persisted.cloud_base_url,
    device_id: dev.device_id,
    policy: persisted.policy ?? PIONEER_FREE_POLICY,
    cloud_online:
      signalOnline || Date.now() - lastSuccessfulCloudHttpAtMs < 45_000,
    cloud_error: cloudError,
    trust_mode: persisted.trust_mode ?? "trusted",
    temp_idle_timeout_mins: persisted.temp_idle_timeout_mins ?? 30,
  };
}

function teardownSignalSocket(): void {
  if (signalReconnectTimer) {
    clearTimeout(signalReconnectTimer);
    signalReconnectTimer = null;
  }
  signalOnline = false;
  signalAuthenticatedToken = "";
  if (signalWs) {
    const closing = signalWs;
    signalWs = null;
    closing.onopen = null;
    closing.onmessage = null;
    closing.onerror = null;
    closing.onclose = null;
    try {
      closing.close();
    } catch {
      // ignore
    }
  }
}

export function syncWebSignalTransportMode(): void {
  if (getWebTransportMode() !== "auto") {
    teardownSignalSocket();
  } else if (loadWebAuthSession()?.access_token) {
    signalFailStreak = 0;
    ensureSignalSocketConnected();
  }
}

function ensureSignalSocketConnected(): void {
  if (!CLOUD_COMPILED_IN) return;
  if (typeof window === "undefined") return;
  // In pure-HTTPS firewall-piercing modes (`https_stream` / `https_poll`) or environments without
  // `WebSocket`, never open `/v1/signal` WSS so zero WebSocket connections are attempted.
  if (getWebTransportMode() !== "auto" || typeof WebSocket === "undefined") {
    teardownSignalSocket();
    return;
  }
  const sess = loadWebAuthSession();
  if (!sess || !sess.access_token) {
    teardownSignalSocket();
    return;
  }
  if (
    signalWs &&
    (signalWs.readyState === WebSocket.OPEN || signalWs.readyState === WebSocket.CONNECTING) &&
    signalAuthenticatedToken === sess.access_token
  ) {
    return;
  }

  teardownSignalSocket();
  const dev = getOrCreateWebDeviceIdentity();
  const wsUrl = `${httpToWsOrigin(sess.cloud_base_url)}/v1/signal`;
  let ws: WebSocket;
  try {
    ws = new WebSocket(wsUrl);
  } catch {
    return;
  }
  signalWs = ws;
  signalAuthenticatedToken = sess.access_token;

  ws.onopen = () => {
    if (signalWs !== ws) return;
    signalOnline = true;
    signalFailStreak = 0;
    ws.send(
      JSON.stringify({
        type: "authenticate_session",
        payload: {
          access_token: sess.access_token,
          controller_device_id: dev.device_id,
          ext_proto_ver: 1,
        },
      })
    );
  };

  ws.onmessage = (ev) => {
    if (typeof ev.data !== "string") return;
    try {
      const env = JSON.parse(ev.data) as {
        type?: string;
        payload?: Record<string, unknown>;
      };
      const t = env.type ?? "";
      const p = env.payload ?? {};

      if (t === "directory_snapshot" && Array.isArray(p.nodes)) {
        cachedMeshNodes = p.nodes as MeshNodeSummary[];
        emitWebHostEvent("cloud-nodes-updated", cachedMeshNodes);
      } else if (t === "heartbeat_ack" && typeof p.server_time_ms === "number") {
        calibrateWebServerClockFromEpochMs(p.server_time_ms);
      } else if (t === "policy_updated" && p.policy) {
        const cur = loadWebAuthSession();
        if (cur) {
          cur.policy = p.policy as EntitlementPolicy;
          saveWebAuthSession(cur);
        }
      } else if (t === "profile_updated") {
        const cur = loadWebAuthSession();
        if (cur) {
          if (typeof p.display_name === "string" && p.display_name.trim()) {
            cur.display_name = p.display_name;
          }
          if (typeof p.avatar === "string") {
            cur.avatar = p.avatar;
          }
          if (typeof p.client_prefs_json === "string") {
            cur.client_prefs_json = p.client_prefs_json;
          }
          saveWebAuthSession(cur);
          emitWebHostEvent("account-profile-updated", buildAccountSessionView(cur));
        }
      } else if (t === "remote_account_sign_out") {
        const targetDevId = String(p.target_device_id ?? "");
        if (!targetDevId || targetDevId === dev.device_id) {
          forceSignOutWebSession(String(p.reason ?? "remote"));
        }
      } else if (t === "error") {
        const errCode = String(p.code ?? "");
        if (errCode === "unauthorized" || errCode === "register_denied") {
          forceSignOutWebSession(errCode);
        }
      } else if (t === "krp_extension" && p.schema === "kuku.feedback.updated.v1") {
        emitWebHostEvent("feedback-updated", p.payload ?? {});
      } else if (t === "krp_extension" && Boolean(p.must_understand)) {
        pushWebDiag(
          "WARN",
          `Ignored unsupported must_understand signal extension '${String(p.schema ?? "unknown")}'`
        );
      }
    } catch {
      // ignore malformed signal text
    }
  };

  const scheduleReconnect = () => {
    if (signalWs !== ws) return;
    signalWs = null;
    signalOnline = false;
    signalFailStreak = Math.min(signalFailStreak + 1, 6);
    if (
      getWebTransportMode() === "auto" &&
      loadWebAuthSession()?.access_token &&
      !signalReconnectTimer
    ) {
      const backoffMs =
        signalFailStreak <= 1
          ? 3000
          : signalFailStreak === 2
            ? 8000
            : signalFailStreak === 3
              ? 20_000
              : 60_000;
      signalReconnectTimer = setTimeout(() => {
        signalReconnectTimer = null;
        ensureSignalSocketConnected();
      }, backoffMs);
    }
  };

  ws.onerror = scheduleReconnect;
  ws.onclose = scheduleReconnect;
}

interface CloudLoginApiResponse {
  mfa_required?: boolean;
  mfa_challenge_token?: string;
  user_id: string;
  email: string;
  display_name: string;
  avatar?: string;
  client_prefs_json?: string;
  access_token: string;
  refresh_token?: string;
  policy: EntitlementPolicy;
  lease: Record<string, unknown>;
}

function persistCloudLogin(
  cloudBaseUrl: string,
  login: CloudLoginApiResponse,
  trustMode = "trusted",
  idleTimeoutMins = 30
): AccountSessionView {
  const prev = loadWebAuthSession();
  const persisted: PersistedWebAuthSession = {
    cloud_base_url: cloudBaseUrl,
    access_token: login.access_token,
    refresh_token: login.refresh_token ?? "",
    user_id: login.user_id,
    email: login.email,
    display_name: login.display_name,
    avatar: login.avatar ?? null,
    client_prefs_json:
      typeof login.client_prefs_json === "string"
        ? login.client_prefs_json
        : prev?.user_id === login.user_id
          ? prev.client_prefs_json ?? null
          : null,
    trust_mode: trustMode,
    temp_idle_timeout_mins: idleTimeoutMins,
    policy: login.policy ?? PIONEER_FREE_POLICY,
    lease: login.lease ?? null,
    saved_at_ms: Date.now(),
  };
  saveWebAuthSession(persisted);
  ensureSignalSocketConnected();
  return buildAccountSessionView(persisted);
}

// =============================================================================
// 4. PKCE S256 App SSO & QR Login State
// =============================================================================

interface PendingSsoState {
  ticket_id: string;
  verification_code: string;
  authorize_url: string;
  control_origin: string;
  expires_at_ms: number;
  code_verifier: string;
  oauth_providers: PublicOAuthProviderBrief[];
}

interface PendingQrState {
  qr_id: string;
  cloud_qr_id: string;
  secret: string;
  qr_uri: string;
  cloud_url: string;
  expires_at_ms: number;
}

let activeQrChallenge: PendingQrState | null = null;

async function sha256HexString(input: string): Promise<string> {
  const bytes = new TextEncoder().encode(input);
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
  return Array.from(digest)
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
}

function randomHex(byteLen: number): string {
  const buf = crypto.getRandomValues(new Uint8Array(byteLen));
  return Array.from(buf)
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
}

async function getControllerPubkeyHex(): Promise<string> {
  const dev = getOrCreateWebDeviceIdentity();
  const wasm = await getWasm();
  return wasm.ctrlPubkeyFromSeed(new Uint8Array(dev.controller_seed_32));
}

// =============================================================================
// 5. Connection Broker (`require_wss: true` Official Relay & Self-Hosted WSS)
// =============================================================================

interface RelaySessionTicketDto {
  session_id: string;
  target_device_id: string;
  relay_ws_url: string;
  relay_https_url?: string | null;
  controller_token: string;
  policy: EntitlementPolicy;
  relay_node_id?: string | null;
  max_parallel_lanes?: number | null;
}

interface RelayNodeCapabilityMeta {
  https_url?: string | null;
  supports_http_tunnel?: boolean;
  tls_enabled?: boolean;
  pool_kind?: string;
  pool_tier?: string;
  max_parallel_lanes?: number;
}

let cachedOfficialRelayNodes: OfficialRelayNodeCert[] = [];
let cachedRelayRttProbes: {
  atMs: number;
  probes: Array<{ node_id: string; rtt_ms: number }>;
} | null = null;

function isBlockedSelfHostedRelayHostname(host: string): "official" | "imds" | null {
  const clean = host.trim().toLowerCase().replace(/^\[|\]$/g, "");
  if (!clean) return null;
  if (clean === "kukuvm.com" || clean.endsWith(".kukuvm.com")) {
    return "official";
  }
  if (
    clean.startsWith("169.254.") ||
    clean === "100.100.100.200" ||
    clean.startsWith("fe80:") ||
    clean === "fd00:ec2::254" ||
    clean.startsWith("::ffff:169.254.") ||
    clean === "::ffff:100.100.100.200"
  ) {
    return "imds";
  }
  return null;
}

function validateSelfHostedAccessKeyWeb(raw: unknown): string {
  const clean = typeof raw === "string" ? raw.trim() : "";
  if (clean.length < 8) {
    throw new Error("SELF_HOSTED_KEY_REQUIRED: Access key is required (at least 8 characters)");
  }
  return clean;
}

export function normalizeBrowserRelayEndpoints(rawUrl: string): {
  wsUrl: string;
  httpsUrl: string;
  enteredAsHttps: boolean;
} {
  const trimmed = rawUrl.trim().replace(/\/+$/, "");
  if (!trimmed) {
    throw new Error("Relay node URL is required");
  }
  const lower = trimmed.toLowerCase();
  const enteredAsHttps = lower.startsWith("https://") || lower.startsWith("http://");
  let wsUrl: string;
  if (lower.startsWith("wss://") || lower.startsWith("ws://")) {
    wsUrl = trimmed;
  } else if (lower.startsWith("https://")) {
    wsUrl = `wss://${trimmed.slice("https://".length)}`;
  } else if (lower.startsWith("http://")) {
    wsUrl = `ws://${trimmed.slice("http://".length)}`;
  } else {
    wsUrl = `wss://${trimmed}`;
  }

  let parsedHost = "";
  try {
    const parsed = new URL(wsUrl.replace(/^wss:\/\//i, "https://").replace(/^ws:\/\//i, "http://"));
    parsedHost = parsed.hostname;
  } catch {
    throw new Error("INVALID_RELAY_URL: Invalid self-hosted relay URL format");
  }
  const blocked = isBlockedSelfHostedRelayHostname(parsedHost);
  if (blocked === "official") {
    throw new Error("INVALID_RELAY_URL: Official kukuvm.com domains cannot be added as self-hosted relay nodes");
  }
  if (blocked === "imds") {
    throw new Error("INVALID_RELAY_URL: Cloud metadata and link-local addresses cannot be used as self-hosted relay nodes");
  }

  if (
    typeof window !== "undefined" &&
    window.location.protocol === "https:" &&
    wsUrl.toLowerCase().startsWith("ws://")
  ) {
    throw new Error(
      "BROWSER_WSS_REQUIRED: HTTPS web controller requires https:// or wss:// relay endpoint"
    );
  }

  const httpsUrl = wsUrl.toLowerCase().startsWith("wss://")
    ? `https://${wsUrl.slice("wss://".length)}`
    : `http://${wsUrl.slice("ws://".length)}`;

  return { wsUrl, httpsUrl, enteredAsHttps };
}

function assertBrowserCompatibleWsUrl(rawUrl: string): string {
  return normalizeBrowserRelayEndpoints(rawUrl).wsUrl;
}

async function fetchOfficialRelayNodesWithCaps(
  cloudBaseUrl: string,
  accessToken: string
): Promise<OfficialRelayNodeCert[]> {
  const body = await cloudFetchJson<{
    nodes?: OfficialRelayNodeCert[];
    node_capabilities?: Record<string, RelayNodeCapabilityMeta>;
  }>(`${cloudBaseUrl}/v1/mesh/relay/nodes`, {}, accessToken);
  const all = Array.isArray(body.nodes) ? body.nodes : [];
  const capsMap = body.node_capabilities ?? {};
  const enriched = all.map((n) => {
    const cap = capsMap[n.node_id];
    const cleanWs = n.ws_url.trim().replace(/\/+$/, "");
    const derivedHttps = cleanWs.toLowerCase().startsWith("wss://")
      ? `https://${cleanWs.slice("wss://".length)}`
      : cleanWs.toLowerCase().startsWith("https://")
        ? cleanWs
        : null;
    return {
      ...n,
      https_url: cap?.https_url ?? derivedHttps,
      supports_http_tunnel: Boolean(cap?.supports_http_tunnel),
      tls_enabled: cap?.tls_enabled ?? derivedHttps !== null,
      pool_kind: cap?.pool_kind ?? "official_managed",
      pool_tier: cap?.pool_tier ?? "standard",
      max_parallel_lanes: cap?.max_parallel_lanes ?? 8,
    };
  });
  const filtered =
    typeof window !== "undefined" && window.location.protocol === "https:"
      ? enriched.filter(
          (n) =>
            n.ws_url.trim().toLowerCase().startsWith("wss://") ||
            Boolean(n.https_url && n.https_url.toLowerCase().startsWith("https://"))
        )
      : enriched;
  cachedOfficialRelayNodes = filtered;
  return filtered;
}

async function probeOfficialRelayRtts(
  cloudBaseUrl: string,
  accessToken: string
): Promise<Array<{ node_id: string; rtt_ms: number }>> {
  const now = Date.now();
  if (cachedRelayRttProbes && now - cachedRelayRttProbes.atMs < 30_000) {
    return cachedRelayRttProbes.probes;
  }
  let nodes = cachedOfficialRelayNodes;
  if (nodes.length === 0) {
    try {
      nodes = await fetchOfficialRelayNodesWithCaps(cloudBaseUrl, accessToken);
    } catch {
      return [];
    }
  }
  const candidates = nodes.slice(0, 6);
  const results = await Promise.all(
    candidates.map(async (node) => {
      const httpOrigin =
        node.https_url ??
        node.ws_url
          .trim()
          .replace(/\/+$/, "")
          .replace(/^wss:\/\//i, "https://")
          .replace(/^ws:\/\//i, "http://");
      const ctrl = new AbortController();
      const timer = setTimeout(() => ctrl.abort(), 1400);
      const t0 = performance.now();
      try {
        const resp = await fetch(`${httpOrigin}/v1/diag/ping?ts=${Date.now()}`, {
          method: "GET",
          cache: "no-store",
          signal: ctrl.signal,
        });
        if (!resp.ok) return null;
        const rtt = Math.max(1, Math.round(performance.now() - t0));
        return { node_id: node.node_id, rtt_ms: rtt };
      } catch {
        return null;
      } finally {
        clearTimeout(timer);
      }
    })
  );
  const probes = results.filter(
    (x): x is { node_id: string; rtt_ms: number } => x !== null
  );
  cachedRelayRttProbes = { atMs: now, probes };
  return probes;
}

async function notifySelfHostedRelayBridge(
  cloudBaseUrl: string,
  accessToken: string,
  payload: {
    target_device_id: string;
    session_id: string;
    relay_ws_url: string;
    host_token: string;
  }
): Promise<boolean> {
  try {
    await cloudFetchJson(
      `${cloudBaseUrl}/v1/mesh/relay/self-hosted-bridge`,
      {
        method: "POST",
        body: JSON.stringify(payload),
      },
      accessToken
    );
    return true;
  } catch (err) {
    if (isAuthRevokedHttpError(err)) {
      forceSignOutWebSession("unauthorized");
      throw err;
    }
    const errMsg = err instanceof Error ? err.message : String(err);
    if (isDeterministicBridgeRejectionError(errMsg)) {
      throw err;
    }
    if (signalWs && signalWs.readyState === WebSocket.OPEN) {
      signalWs.send(
        JSON.stringify({
          type: "ephemeral_self_hosted_bridge",
          payload,
        })
      );
      return true;
    }
    return false;
  }
}

function resolveActiveWebSelfHostedRelay(
  explicitSelfHostedRelayId: string | null,
  uiPrefs = loadWebUiPreferences()
): SelfHostedRelayNode | null {
  return resolveActiveWebSelfHostedRelayFromParts(
    loadSelfHostedRelays(),
    null,
    explicitSelfHostedRelayId,
    uiPrefs.preferred_self_hosted_relay_id
  );
}

async function openRelayConnectedSession(
  targetDeviceId: string,
  securityPin: string | null,
  preferredOfficialNodeId: string | null,
  selfHostedRelayId: string | null,
  allowOfficialRelayFallback = false,
  skipSelfHosted = false
): Promise<ConnectedHostView> {
  const sess = loadWebAuthSession();
  if (!sess || !sess.access_token) {
    throw new Error("unauthorized: sign in to KuKu account first");
  }
  const dev = getOrCreateWebDeviceIdentity();
  const uiPrefs = loadWebUiPreferences();
  const pinnedMap = loadPinnedHostPubkeys();
  const userTransportMode = getWebTransportMode();

  // Optional Tier-1 Self-Hosted Relay (`WSS` or `HTTPS` `KRP-HTTP v1` link mode)
  const shNode = skipSelfHosted
    ? null
    : resolveActiveWebSelfHostedRelay(selfHostedRelayId, uiPrefs);
  if (shNode) {
    try {
      const endpoints = normalizeBrowserRelayEndpoints(shNode.https_url || shNode.ws_url);
      const shEffectiveMode: RelayLinkMode =
        shNode.link_mode && shNode.link_mode !== "auto"
          ? shNode.link_mode
          : userTransportMode;
      const sid = `web-${crypto.randomUUID()}`;
      const sharedKey = (shNode.access_token ?? "").trim();
      if (!sharedKey) {
        throw new Error("Self-hosted relay access key is required");
      }
      const ctrlUrl =
        shEffectiveMode === "auto"
          ? `${endpoints.wsUrl}/v1/relay/${encodeURIComponent(sid)}?role=controller&token=${encodeURIComponent(sharedKey)}`
          : `${endpoints.httpsUrl}/v1/relay-http/${encodeURIComponent(sid)}?role=controller&token=${encodeURIComponent(sharedKey)}`;
      const hostUrl = buildSelfHostedBridgeHostRelayUrl(endpoints.wsUrl, sid);

      const bridged = await notifySelfHostedRelayBridge(
        sess.cloud_base_url,
        sess.access_token,
        {
          target_device_id: targetDeviceId,
          session_id: sid,
          relay_ws_url: hostUrl,
          host_token: sharedKey,
        }
      );
      if (!bridged) {
        throw new Error("Failed to notify host of self-hosted relay session");
      }

      const shRes = await callWorker<{
        view: ConnectedHostView;
        hostIdentityPubkeyHex: string | null;
        reconnectTicket: string | null;
        activeTransportLabel?: string;
      }>("connect", {
        attemptId: crypto.randomUUID(),
        wsUrl: ctrlUrl,
        viaRelay: true,
        transportKind: "self_hosted_relay" satisfies TransportPathKind,
        expectedHostId: targetDeviceId,
        pinnedHostPubkeyHex: pinnedMap[targetDeviceId] ?? null,
        clientName: dev.device_name,
        clientPlatform: "web",
        controllerDeviceId: dev.device_id,
        securityPin,
        accountToken: null,
        accountUserId: sess.user_id,
        accountLease: sess.lease,
        controllerSeed32: dev.controller_seed_32,
        reconnectTicket: reconnectTicketsByHost.get(targetDeviceId) ?? null,
        mediaLaneCount: shEffectiveMode === "auto" ? 4 : 1,
        wireMode: shEffectiveMode,
      });
      if (shRes.activeTransportLabel) {
        pushWebDiag(
          "INFO",
          `Connected to ${shRes.view.host_name} via self-hosted relay (${shRes.activeTransportLabel})`
        );
      }
      if (shRes.hostIdentityPubkeyHex) {
        savePinnedHostPubkey(shRes.view.host_id, shRes.hostIdentityPubkeyHex);
      }
      if (shRes.reconnectTicket) {
        reconnectTicketsByHost.set(shRes.view.host_id, shRes.reconnectTicket);
      }
      hostTargetDeviceMap.set(shRes.view.host_id, targetDeviceId);
      return shRes.view;
    } catch (shErr) {
      const errMsg = shErr instanceof Error ? shErr.message : String(shErr);
      const isNonFallbackError =
        /PIN_OR_TOKEN_REQUIRED|INVALID_PIN|AUTH_RATE_LIMITED|rate_limited|remote_control_disabled|HOST_IDENTITY_MISMATCH|HOST_KEY_CHANGED|auth_cancelled|MANUAL_APPROVAL_REJECTED|MANUAL_APPROVAL_TIMEOUT|manual_rejected|target_hosting_disabled|target device is offline|target_offline|plan does not allow self-hosted relay|self_hosted_denied/i.test(
          errMsg
        );
      if (isNonFallbackError) {
        throw shErr;
      }
      if (!allowOfficialRelayFallback) {
        pushWebDiag(
          "WARN",
          `Self-hosted relay '${shNode.name}' failed (${errMsg}); requesting explicit user consent before official relay fallback`
        );
        throw new Error(
          `${SELF_HOSTED_FALLBACK_CONSENT_PREFIX}|${shNode.name}|${errMsg}`
        );
      }
      pushWebDiag(
        "WARN",
        `Self-hosted relay '${shNode.name}' failed (${errMsg}); user consented to official relay fallback`
      );
    }
  }

  const nodeRtts = await probeOfficialRelayRtts(
    sess.cloud_base_url,
    sess.access_token
  ).catch(() => []);

  const dialCloudRelayAttempt = async (
    forceHttpTunnel: boolean,
    wireMode: "auto" | "https_stream" | "https_poll"
  ): Promise<{
    view: ConnectedHostView;
    hostIdentityPubkeyHex: string | null;
    reconnectTicket: string | null;
    activeTransportLabel?: string;
  }> => {
    const ticket = await cloudFetchJson<RelaySessionTicketDto>(
      `${sess.cloud_base_url}/v1/mesh/relay/session`,
      {
        method: "POST",
        body: JSON.stringify({
          target_device_id: targetDeviceId,
          controller_device_id: dev.device_id,
          controller_device_name: dev.device_name,
          controller_os: "web",
          preferred_relay_node_id: preferredOfficialNodeId || undefined,
          node_rtts: nodeRtts.length > 0 ? nodeRtts : undefined,
          official_only: uiPrefs.prefer_official_relay_only,
          require_wss:
            typeof window !== "undefined" ? window.location.protocol === "https:" : true,
          force_http_tunnel: forceHttpTunnel,
        }),
      },
      sess.access_token
    );

    const primaryBaseUrl =
      wireMode !== "auto" && ticket.relay_https_url
        ? ticket.relay_https_url
        : ticket.relay_ws_url;
    const sep = primaryBaseUrl.includes("?") ? "&" : "?";
    const fullRelayUrl = `${primaryBaseUrl}${sep}role=controller&token=${encodeURIComponent(
      ticket.controller_token
    )}`;
    const maxLanes = Math.min(
      4,
      Math.max(1, ticket.max_parallel_lanes ?? (ticket.relay_node_id ? 4 : 1))
    );

    return callWorker<{
      view: ConnectedHostView;
      hostIdentityPubkeyHex: string | null;
      reconnectTicket: string | null;
      activeTransportLabel?: string;
    }>("connect", {
      attemptId: crypto.randomUUID(),
      wsUrl: fullRelayUrl,
      viaRelay: true,
      transportKind: "official_relay" satisfies TransportPathKind,
      expectedHostId: targetDeviceId,
      pinnedHostPubkeyHex: pinnedMap[targetDeviceId] ?? null,
      clientName: dev.device_name,
      clientPlatform: "web",
      controllerDeviceId: dev.device_id,
      securityPin,
      accountToken: null,
      accountUserId: sess.user_id,
      accountLease: sess.lease,
      controllerSeed32: dev.controller_seed_32,
      reconnectTicket: reconnectTicketsByHost.get(targetDeviceId) ?? null,
      mediaLaneCount: wireMode === "auto" ? maxLanes : 1,
      wireMode,
    });
  };

  // Tier-2 Official / Built-in Relay (`WSS` primary -> automatic pure-`HTTPS` tunnel fallback)
  let connected: {
    view: ConnectedHostView;
    hostIdentityPubkeyHex: string | null;
    reconnectTicket: string | null;
    activeTransportLabel?: string;
  };
  if (userTransportMode !== "auto") {
    connected = await dialCloudRelayAttempt(true, userTransportMode);
  } else {
    try {
      connected = await dialCloudRelayAttempt(false, "auto");
    } catch (firstErr) {
      if (isAuthRevokedHttpError(firstErr)) {
        forceSignOutWebSession("unauthorized");
        throw firstErr;
      }
      const errMsg = firstErr instanceof Error ? firstErr.message : String(firstErr);
      const isAuthOrPolicyReject =
        /PIN_OR_TOKEN_REQUIRED|INVALID_PIN|AUTH_RATE_LIMITED|rate_limited|remote_control_disabled|HOST_IDENTITY_MISMATCH|HOST_KEY_CHANGED|auth_cancelled|MANUAL_APPROVAL_REJECTED|MANUAL_APPROVAL_TIMEOUT|manual_rejected|target_hosting_disabled|target_offline_signaling/i.test(
          errMsg
        );
      if (isAuthOrPolicyReject) {
        throw firstErr;
      }
      // Second-level safety net: if an inspecting proxy accepted HTTP 101 `Upgrade: websocket`
      // and then killed the binary WS stream mid-handshake (consuming session #1), allocate a
      // fresh Built-in Cloud Relay session forced strictly over pure HTTPS!
      pushWebDiag(
        "WARN",
        `Primary WSS relay handshake interrupted (${errMsg}); retrying over pure HTTPS tunnel`
      );
      connected = await dialCloudRelayAttempt(true, "https_stream");
    }
  }

  if (connected.activeTransportLabel) {
    pushWebDiag(
      "INFO",
      `Connected to ${connected.view.host_name} via ${connected.activeTransportLabel}`
    );
  }

  if (connected.hostIdentityPubkeyHex) {
    savePinnedHostPubkey(connected.view.host_id, connected.hostIdentityPubkeyHex);
  }
  if (connected.reconnectTicket) {
    reconnectTicketsByHost.set(connected.view.host_id, connected.reconnectTicket);
  }
  hostTargetDeviceMap.set(connected.view.host_id, targetDeviceId);
  return connected.view;
}

// =============================================================================
// 6. Streaming 256 KiB File / APK Upload & Browser File Download
// =============================================================================

function bytesToBase64(bytes: Uint8Array): string {
  let bin = "";
  const step = 0x6000;
  for (let i = 0; i < bytes.byteLength; i += step) {
    const slice = bytes.subarray(i, Math.min(bytes.byteLength, i + step));
    for (let j = 0; j < slice.byteLength; j++) {
      bin += String.fromCharCode(slice[j]);
    }
  }
  return btoa(bin);
}

function base64ToBytes(b64: string): Uint8Array {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) {
    out[i] = bin.charCodeAt(i);
  }
  return out;
}

export function stageWebBrowserFile(file: File): string {
  const virtualPath = `web://staged/${Date.now()}-${Math.random().toString(36).slice(2, 8)}/${file.name}`;
  stagedBrowserFiles.set(virtualPath, file);
  // Evict oldest staged handles if > 32 files staged in one tab
  if (stagedBrowserFiles.size > 32) {
    const oldest = stagedBrowserFiles.keys().next().value;
    if (oldest) stagedBrowserFiles.delete(oldest);
  }
  return virtualPath;
}

async function streamUploadStagedFile(
  hostId: string,
  targetId: string,
  virtualPath: string,
  opts: {
    autoLaunch: boolean;
    transferKind: "package" | "file";
    destDir: string | null;
  }
): Promise<RemoteInstallOutcome> {
  const file = stagedBrowserFiles.get(virtualPath);
  if (!file) {
    throw new Error("Staged local file not found; please re-select or drag the file again");
  }
  const wasm = await getWasm();
  const hasher = wasm.createStreamingSha256();
  for (let off = 0; off < file.size; off += 1024 * 1024) {
    const chunkBuf = await file.slice(off, Math.min(file.size, off + 1024 * 1024)).arrayBuffer();
    hasher.update(new Uint8Array(chunkBuf));
  }
  const sha256 = hasher.finalizeHex();
  const uploadId = `up-${crypto.randomUUID()}`;

  const ready = await callWorker<{ instant_dedup_hit?: boolean }>("upload_init", {
    hostId,
    uploadId,
    targetId,
    fileName: file.name,
    totalBytes: file.size,
    sha256,
    autoLaunch: opts.autoLaunch,
    transferKind: opts.transferKind === "file" ? "generic_file" : null,
    destDir: opts.destDir,
  });

  const dedupHit = Boolean(ready.instant_dedup_hit);
  if (!dedupHit) {
    for (let offset = 0; offset < file.size || offset === 0; offset += CHUNK_BYTES) {
      const sliceBuf = await file
        .slice(offset, Math.min(file.size, offset + CHUNK_BYTES))
        .arrayBuffer();
      const b64 = bytesToBase64(new Uint8Array(sliceBuf));
      await callWorker("upload_chunk", {
        hostId,
        uploadId,
        offset,
        dataBase64: b64,
      });
      if (file.size === 0) break;
    }
  }

  const commitRes = await callWorker<{
    status?: string;
    package_name?: string | null;
    detail?: string;
  }>("upload_commit", {
    hostId,
    uploadId,
  });
  if (commitRes.status === "failed") {
    throw new Error(commitRes.detail || "Remote file upload or install failed");
  }
  return {
    package_name: commitRes.package_name ?? null,
    detail: commitRes.detail || `${file.name} uploaded`,
    instant_dedup_hit: dedupHit,
  };
}

interface SaveFilePickerWindow {
  showSaveFilePicker?: (opts: {
    suggestedName?: string;
  }) => Promise<{
    createWritable(): Promise<{
      write(data: BufferSource): Promise<void>;
      close(): Promise<void>;
    }>;
  }>;
}

async function pullRemoteFileToBrowserDownload(
  hostId: string,
  targetId: string,
  remotePath: string
): Promise<RemoteInstallOutcome> {
  const transferId = `dl-${crypto.randomUUID()}`;
  const ready = await callWorker<{
    file_name?: string;
    total_bytes?: number;
  }>("download_init", {
    hostId,
    transferId,
    targetId,
    remotePath,
  });

  const fileName =
    ready.file_name ||
    remotePath.replace(/\\/g, "/").split("/").filter(Boolean).pop() ||
    "download.bin";
  const totalBytes = Number(ready.total_bytes ?? 0);

  const pickerWin =
    typeof window !== "undefined" ? (window as unknown as SaveFilePickerWindow) : null;
  let writable: { write(data: BufferSource): Promise<void>; close(): Promise<void> } | null = null;
  if (pickerWin?.showSaveFilePicker) {
    try {
      const handle = await pickerWin.showSaveFilePicker({ suggestedName: fileName });
      writable = await handle.createWritable();
    } catch (pickerErr) {
      if (pickerErr instanceof DOMException && pickerErr.name === "AbortError") {
        await callWorker("download_close", { hostId, transferId }).catch(() => {});
        throw new Error("Download save cancelled");
      }
      writable = null;
    }
  }

  if (!writable && totalBytes > 512 * 1024 * 1024) {
    await callWorker("download_close", { hostId, transferId }).catch(() => {});
    throw new Error("FILE_TOO_LARGE");
  }

  const blobParts: BlobPart[] = [];
  let offset = 0;
  try {
    while (true) {
      const chunk = await callWorker<{
        offset?: number;
        eof?: boolean;
        data_base64?: string;
      }>("download_chunk", {
        hostId,
        transferId,
        offset,
        length: CHUNK_BYTES,
      });
      const bytes = chunk.data_base64 ? base64ToBytes(chunk.data_base64) : new Uint8Array(0);
      if (bytes.byteLength > 0) {
        const cleanAb = bytes.buffer.slice(
          bytes.byteOffset,
          bytes.byteOffset + bytes.byteLength
        ) as ArrayBuffer;
        if (writable) {
          await writable.write(cleanAb);
        } else {
          blobParts.push(cleanAb);
        }
        offset += bytes.byteLength;
      }
      if (chunk.eof || bytes.byteLength === 0 || (totalBytes > 0 && offset >= totalBytes)) {
        break;
      }
    }
    if (writable) {
      await writable.close();
    } else if (typeof document !== "undefined") {
      const blob = new Blob(blobParts, { type: "application/octet-stream" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = fileName;
      a.style.display = "none";
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
      // Delay revoking URL so Safari/Firefox finishes starting the download
      setTimeout(() => URL.revokeObjectURL(url), 60_000);
    }
  } finally {
    await callWorker("download_close", { hostId, transferId }).catch(() => {});
  }

  return {
    package_name: null,
    detail: `${fileName} (${offset} bytes)`,
    instant_dedup_hit: false,
  };
}

// =============================================================================
// 7. Unified Command Dispatcher (`webInvoke`)
// =============================================================================

const BUILTIN_KEYMAPS: Array<{ summary: BuiltinKeymapSummary; profile: KeymapProfile }> = [
  {
    summary: { id: "moba_standard", name: "MOBA Standard (WASD + Space)", binding_count: 5 },
    profile: {
      schema_version: 1,
      package_name: "*",
      display_name: "MOBA Standard",
      bindings: [
        { trigger: "KeyW", action: { kind: "joystick", slot: 0, center_x_norm: 0.16, center_y_norm: 0.76, radius_norm: 0.09, dx: 0, dy: -1 } },
        { trigger: "KeyS", action: { kind: "joystick", slot: 0, center_x_norm: 0.16, center_y_norm: 0.76, radius_norm: 0.09, dx: 0, dy: 1 } },
        { trigger: "KeyA", action: { kind: "joystick", slot: 0, center_x_norm: 0.16, center_y_norm: 0.76, radius_norm: 0.09, dx: -1, dy: 0 } },
        { trigger: "KeyD", action: { kind: "joystick", slot: 0, center_x_norm: 0.16, center_y_norm: 0.76, radius_norm: 0.09, dx: 1, dy: 0 } },
        { trigger: "Space", action: { kind: "tap", slot: 1, x_norm: 0.88, y_norm: 0.82, pressed: true } },
      ],
    },
  },
];

const UNSUPPORTED_AGENT_STATUS: AgentHostStatusView = {
  supported: false,
  listening: false,
  shield_paused: false,
  krp_port: 0,
  lan_only_mode: false,
  guard_banner_mode: "lan_silent",
  mobile_guard_overlay_mode: "expanded",
  local_lan_ips: [],
  bound_account_user_id: null,
  blackout_enabled: false,
  emergency_revoked_count: 0,
  last_disconnect_reason: null,
  input_events_received: 0,
  launched_packages: [],
  filesystem_scope: "user_home",
  all_files_access_granted: false,
};

async function tryInvokeCloudCommand<T>(
  cmd: string,
  args: Record<string, unknown>
): Promise<{ handled: true; value: T } | { handled: false }> {
  switch (cmd) {
    case "get_cloud_auth_context": {
      const base = normalizeCloudOrigin(args.cloudUrl as string | null | undefined);
      const res = await cloudFetchJson(`${base}/v1/auth/context`, { method: "GET" });
      return { handled: true, value: res as unknown as T };
    }

    case "get_cloud_auth_captcha": {
      const base = normalizeCloudOrigin(args.cloudUrl as string | null | undefined);
      const res = await cloudFetchJson(`${base}/v1/auth/captcha`, { method: "GET" });
      return { handled: true, value: res as unknown as T };
    }

    case "send_cloud_auth_email_code": {
      const base = normalizeCloudOrigin(args.cloudUrl as string | null | undefined);
      const body: Record<string, unknown> = {
        purpose: String(args.purpose ?? "register"),
        email: String(args.email ?? "").trim(),
      };
      if (typeof args.captchaId === "string" && args.captchaId.trim()) {
        body.captchaId = args.captchaId.trim();
      }
      if (typeof args.captchaCode === "string" && args.captchaCode.trim()) {
        body.captchaCode = args.captchaCode.trim();
      }
      if (typeof args.turnstileToken === "string" && args.turnstileToken.trim()) {
        body.turnstileToken = args.turnstileToken.trim();
      }
      if (typeof args.locale === "string" && args.locale.trim()) {
        body.locale = args.locale.trim();
      }
      const res = await cloudFetchJson(`${base}/v1/auth/email-code/send`, {
        method: "POST",
        body: JSON.stringify(body),
      });
      return { handled: true, value: res as unknown as T };
    }

    case "sign_in_pioneer_account": {
      const mode = String(args.mode ?? "login");
      const loginMethod = String(args.loginMethod ?? "password").toLowerCase();
      const email = String(args.email ?? "").trim();
      const password = String(args.password ?? "");
      const emailCode =
        typeof args.emailCode === "string" && args.emailCode.trim()
          ? args.emailCode.trim()
          : undefined;
      const turnstileToken =
        typeof args.turnstileToken === "string" && args.turnstileToken.trim()
          ? args.turnstileToken.trim()
          : undefined;
      const displayName =
        typeof args.displayName === "string" && args.displayName.trim()
          ? args.displayName.trim()
          : email.split("@")[0] || "KuKu User";
      const base = normalizeCloudOrigin(args.cloudUrl as string | null | undefined);
      const dev = getOrCreateWebDeviceIdentity();
      const pubkeyHex = await getControllerPubkeyHex();

      if (mode === "lan") {
        return {
          handled: true,
          value: buildAccountSessionView(loadWebAuthSession()) as unknown as T,
        };
      }

      const isEmailCodeLogin = mode !== "register" && loginMethod === "email_code";
      const endpoint =
        mode === "register"
          ? "/v1/auth/register"
          : isEmailCodeLogin
            ? "/v1/auth/login-code"
            : "/v1/auth/login";
      const body: Record<string, unknown> =
        mode === "register"
          ? {
              email,
              password,
              display_name: displayName,
              device_id: dev.device_id,
              device_name: dev.device_name,
              os_platform: "web",
              node_kind: "mac_os_desktop",
              apk_flavor: "controller",
              public_key_hex: pubkeyHex,
              supports_turnstile: true,
              ...(emailCode ? { email_code: emailCode } : {}),
              ...(turnstileToken ? { turnstile_token: turnstileToken } : {}),
            }
          : isEmailCodeLogin
            ? {
                email,
                email_code: emailCode ?? "",
                device_id: dev.device_id,
                device_name: dev.device_name,
                os_platform: "web",
                node_kind: "mac_os_desktop",
                apk_flavor: "controller",
                public_key_hex: pubkeyHex,
                supports_mfa: true,
                supports_turnstile: true,
                ...(turnstileToken ? { turnstile_token: turnstileToken } : {}),
              }
            : {
                email,
                password,
                device_id: dev.device_id,
                device_name: dev.device_name,
                os_platform: "web",
                node_kind: "mac_os_desktop",
                apk_flavor: "controller",
                public_key_hex: pubkeyHex,
                supports_mfa: true,
                supports_turnstile: true,
                ...(turnstileToken ? { turnstile_token: turnstileToken } : {}),
              };

      const login = await cloudFetchJson<CloudLoginApiResponse>(`${base}${endpoint}`, {
        method: "POST",
        headers: {
          "x-kuku-mfa-supported": "1",
          "x-kuku-turnstile-supported": "1",
        },
        body: JSON.stringify(body),
      });
      if (login?.mfa_required && login?.mfa_challenge_token) {
        throw new Error(`MFA_REQUIRED:${JSON.stringify(login)}`);
      }
      return {
        handled: true,
        value: persistCloudLogin(base, login) as unknown as T,
      };
    }

    case "totp_2fa_status": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) throw new Error("unauthorized");
      const res = await cloudFetchJson(`${cur.cloud_base_url}/v1/auth/2fa/status`, {}, cur.access_token);
      return { handled: true, value: res as unknown as T };
    }

    case "totp_2fa_setup": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) throw new Error("unauthorized");
      const res = await cloudFetchJson(
        `${cur.cloud_base_url}/v1/auth/2fa/totp/setup`,
        {
          method: "POST",
          body: JSON.stringify({
            password: args.password ?? undefined,
            piv_step_up_token: args.pivStepUpToken ?? args.piv_step_up_token ?? undefined,
          }),
        },
        cur.access_token
      );
      return { handled: true, value: res as unknown as T };
    }

    case "totp_2fa_confirm": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) throw new Error("unauthorized");
      const res = await cloudFetchJson(
        `${cur.cloud_base_url}/v1/auth/2fa/totp/confirm`,
        {
          method: "POST",
          body: JSON.stringify({ code: String(args.code ?? "") }),
        },
        cur.access_token
      );
      return { handled: true, value: res as unknown as T };
    }

    case "totp_2fa_verify_login": {
      const base = normalizeCloudOrigin(args.cloudUrl as string | null | undefined);
      const login = await cloudFetchJson<CloudLoginApiResponse>(`${base}/v1/auth/2fa/totp/verify`, {
        method: "POST",
        body: JSON.stringify({
          mfa_challenge_token: String(args.mfaChallengeToken ?? args.mfa_challenge_token ?? ""),
          code: args.code ?? undefined,
          recovery_code: args.recoveryCode ?? args.recovery_code ?? undefined,
        }),
      });
      return {
        handled: true,
        value: persistCloudLogin(base, login) as unknown as T,
      };
    }

    case "totp_2fa_verify_step_up": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) throw new Error("unauthorized");
      const res = await cloudFetchJson(
        `${cur.cloud_base_url}/v1/auth/2fa/totp/verify`,
        {
          method: "POST",
          body: JSON.stringify({
            code: args.code ?? undefined,
            recovery_code: args.recoveryCode ?? args.recovery_code ?? undefined,
          }),
        },
        cur.access_token
      );
      return { handled: true, value: res as unknown as T };
    }

    case "totp_2fa_disable": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) throw new Error("unauthorized");
      await cloudFetchJson(
        `${cur.cloud_base_url}/v1/auth/2fa/totp/disable`,
        {
          method: "POST",
          body: JSON.stringify({
            password: args.password ?? undefined,
            code: args.code ?? undefined,
            recovery_code: args.recoveryCode ?? args.recovery_code ?? undefined,
            piv_step_up_token: args.pivStepUpToken ?? args.piv_step_up_token ?? undefined,
          }),
        },
        cur.access_token
      );
      return { handled: true, value: undefined as unknown as T };
    }

    case "totp_2fa_regenerate_recovery": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) throw new Error("unauthorized");
      const res = await cloudFetchJson(
        `${cur.cloud_base_url}/v1/auth/2fa/recovery-codes/regenerate`,
        {
          method: "POST",
          body: JSON.stringify({ code: String(args.code ?? "") }),
        },
        cur.access_token
      );
      return { handled: true, value: res as unknown as T };
    }

    case "totp_2fa_set_policy": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) throw new Error("unauthorized");
      const res = await cloudFetchJson(
        `${cur.cloud_base_url}/v1/auth/2fa/policy`,
        {
          method: "POST",
          body: JSON.stringify({
            require_totp_even_with_piv: Boolean(
              args.requireTotpEvenWithPiv ?? args.require_totp_even_with_piv
            ),
          }),
        },
        cur.access_token
      );
      return { handled: true, value: res as unknown as T };
    }

    case "sign_out_account":
    case "expire_temporary_session": {
      const cur = loadWebAuthSession();
      const dev = getOrCreateWebDeviceIdentity();
      if (cur?.access_token) {
        void fetch(`${cur.cloud_base_url}/v1/auth/logout`, {
          method: "POST",
          headers: {
            Authorization: `Bearer ${cur.access_token}`,
            "Content-Type": "application/json",
          },
          body: JSON.stringify({
            refresh_token: cur.refresh_token ?? "",
            device_id: dev.device_id,
            unbind_device: true,
          }),
        }).catch(() => {});
      }
      saveWebAuthSession(null);
      cachedMeshNodes = [];
      cachedOfficialRelayNodes = [];
      teardownSignalSocket();
      if (transportWorker !== null) {
        await callWorker("disconnect_all", {}).catch(() => {});
      }
      return {
        handled: true,
        value: buildAccountSessionView(null) as unknown as T,
      };
    }

    case "refresh_cloud_session": {
      const cur = loadWebAuthSession();
      if (!cur) {
        return {
          handled: true,
          value: buildAccountSessionView(null) as unknown as T,
        };
      }
      const dev = getOrCreateWebDeviceIdentity();
      if (cur.refresh_token) {
        try {
          const refreshed = await cloudFetchJson<CloudLoginApiResponse>(
            `${cur.cloud_base_url}/v1/auth/refresh`,
            {
              method: "POST",
              body: JSON.stringify({
                refresh_token: cur.refresh_token,
                device_id: dev.device_id,
              }),
            }
          );
          return {
            handled: true,
            value: persistCloudLogin(
              cur.cloud_base_url,
              refreshed,
              cur.trust_mode,
              cur.temp_idle_timeout_mins
            ) as unknown as T,
          };
        } catch (err) {
          if (isAuthRevokedHttpError(err)) {
            forceSignOutWebSession("unauthorized");
            return {
              handled: true,
              value: buildAccountSessionView(null, String(err)) as unknown as T,
            };
          }
          return {
            handled: true,
            value: buildAccountSessionView(cur, String(err)) as unknown as T,
          };
        }
      }
      return {
        handled: true,
        value: buildAccountSessionView(cur) as unknown as T,
      };
    }

    case "refresh_cloud_policy": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) {
        return {
          handled: true,
          value: buildAccountSessionView(null) as unknown as T,
        };
      }
      const dev = getOrCreateWebDeviceIdentity();
      try {
        const res = await cloudFetchJson<{
          display_name?: string;
          avatar?: string;
          client_prefs_json?: string;
          policy: EntitlementPolicy;
          lease: Record<string, unknown>;
        }>(
          `${cur.cloud_base_url}/v1/mesh/policy?device_id=${encodeURIComponent(dev.device_id)}`,
          {},
          cur.access_token
        );
        cur.policy = res.policy ?? cur.policy;
        cur.lease = res.lease ?? cur.lease;
        if (res.display_name) cur.display_name = res.display_name;
        if (typeof res.avatar === "string") cur.avatar = res.avatar;
        if (typeof res.client_prefs_json === "string") {
          cur.client_prefs_json = res.client_prefs_json;
        }
        saveWebAuthSession(cur);
        return {
          handled: true,
          value: buildAccountSessionView(cur) as unknown as T,
        };
      } catch (err) {
        if (isAuthRevokedHttpError(err)) {
          forceSignOutWebSession("unauthorized");
          return {
            handled: true,
            value: buildAccountSessionView(null, String(err)) as unknown as T,
          };
        }
        return {
          handled: true,
          value: buildAccountSessionView(cur, String(err)) as unknown as T,
        };
      }
    }

    case "update_account_profile": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) throw new Error("unauthorized");
      const res = await cloudFetchJson<{
        display_name: string;
        avatar?: string;
        client_prefs_json?: string;
      }>(
        `${cur.cloud_base_url}/v1/auth/profile`,
        {
          method: "PUT",
          body: JSON.stringify({
            display_name: args.displayName ?? undefined,
            avatar: args.avatar ?? undefined,
            client_prefs_json: args.clientPrefsJson ?? undefined,
          }),
        },
        cur.access_token
      );
      cur.display_name = res.display_name || cur.display_name;
      if (typeof res.avatar === "string") cur.avatar = res.avatar;
      if (typeof res.client_prefs_json === "string") {
        cur.client_prefs_json = res.client_prefs_json;
      } else if (typeof args.clientPrefsJson === "string") {
        cur.client_prefs_json = args.clientPrefsJson;
      }
      saveWebAuthSession(cur);
      return {
        handled: true,
        value: buildAccountSessionView(cur) as unknown as T,
      };
    }

    case "change_cloud_password": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) throw new Error("unauthorized");
      await cloudFetchJson(
        `${cur.cloud_base_url}/v1/auth/change-password`,
        {
          method: "POST",
          body: JSON.stringify({
            current_password: String(args.currentPassword ?? ""),
            new_password: String(args.newPassword ?? ""),
          }),
        },
        cur.access_token
      );
      return { handled: true, value: undefined as unknown as T };
    }

    case "send_account_email_change_code": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) throw new Error("unauthorized");
      const newEmail = String(args.newEmail ?? args.new_email ?? "").trim();
      const res = await cloudFetchJson<{
        ok?: boolean;
        message?: string;
        target_email?: string;
        expires_in_secs?: number;
        resend_after_secs?: number;
        smtp_otp_required?: boolean;
      }>(
        `${cur.cloud_base_url}/v1/auth/email/send-code`,
        {
          method: "POST",
          body: JSON.stringify({ new_email: newEmail }),
        },
        cur.access_token
      );
      return {
        handled: true,
        value: {
          ok: Boolean(res.ok ?? true),
          message: String(res.message ?? ""),
          target_email: String(res.target_email ?? newEmail),
          expires_in_secs: Number(res.expires_in_secs ?? 600),
          resend_after_secs: Number(res.resend_after_secs ?? 60),
          smtp_otp_required: Boolean(res.smtp_otp_required ?? true),
        } as unknown as T,
      };
    }

    case "change_account_email": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) throw new Error("unauthorized");
      const newEmail = String(args.newEmail ?? args.new_email ?? "").trim();
      const code =
        typeof args.code === "string" && args.code.trim() ? args.code.trim() : undefined;
      const currentPassword =
        typeof args.currentPassword === "string" && args.currentPassword
          ? args.currentPassword
          : undefined;
      const setPassword =
        typeof args.setPassword === "string" && args.setPassword
          ? args.setPassword
          : undefined;
      const totpCode =
        typeof args.totpCode === "string" && args.totpCode.trim()
          ? args.totpCode.trim()
          : undefined;
      const res = await cloudFetchJson<{
        ok?: boolean;
        email?: string;
        has_password?: boolean;
        is_oauth_relay_email?: boolean;
      }>(
        `${cur.cloud_base_url}/v1/auth/email/change`,
        {
          method: "POST",
          body: JSON.stringify({
            new_email: newEmail,
            ...(code ? { code } : {}),
            ...(currentPassword ? { current_password: currentPassword } : {}),
            ...(setPassword ? { set_password: setPassword } : {}),
            ...(totpCode ? { totp_code: totpCode } : {}),
          }),
        },
        cur.access_token
      );
      const nextEmail =
        typeof res.email === "string" && res.email.trim() ? res.email.trim() : newEmail;
      saveWebAuthSession({
        ...cur,
        email: nextEmail,
      });
      return {
        handled: true,
        value: {
          ok: Boolean(res.ok ?? true),
          email: nextEmail,
          has_password: Boolean(res.has_password),
          is_oauth_relay_email: Boolean(res.is_oauth_relay_email),
        } as unknown as T,
      };
    }

    case "get_ios_webcontent_crash_count": {
      return { handled: true, value: 0 as unknown as T };
    }

    case "request_cloud_password_reset": {
      const base = normalizeCloudOrigin(args.cloudUrl as string | null | undefined);
      const res = await cloudFetchJson<{ cooldown_secs?: number }>(
        `${base}/v1/auth/password/forgot`,
        {
          method: "POST",
          body: JSON.stringify({
            email: String(args.email ?? "").trim(),
            locale: String(args.locale ?? "en"),
          }),
        }
      );
      return {
        handled: true,
        value: Number(res.cooldown_secs ?? 60) as unknown as T,
      };
    }

    case "confirm_cloud_password_reset": {
      const base = normalizeCloudOrigin(args.cloudUrl as string | null | undefined);
      await cloudFetchJson(`${base}/v1/auth/password/reset`, {
        method: "POST",
        body: JSON.stringify({
          email: String(args.email ?? "").trim(),
          code: String(args.code ?? "").trim(),
          new_password: String(args.newPassword ?? ""),
        }),
      });
      return { handled: true, value: undefined as unknown as T };
    }

    case "delete_cloud_account": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) throw new Error("unauthorized");
      await cloudFetchJson(
        `${cur.cloud_base_url}/v1/auth/delete-account`,
        {
          method: "POST",
          body: JSON.stringify({ password: String(args.password ?? "") }),
        },
        cur.access_token
      );
      saveWebAuthSession(null);
      cachedMeshNodes = [];
      cachedOfficialRelayNodes = [];
      teardownSignalSocket();
      if (transportWorker !== null) {
        await callWorker("disconnect_all", {}).catch(() => {});
      }
      return {
        handled: true,
        value: buildAccountSessionView(null) as unknown as T,
      };
    }

    case "list_control_oauth_providers": {
      const base = normalizeCloudOrigin(args.cloudUrl as string | null | undefined);
      const list = await cloudFetchJson<PublicOAuthProviderBrief[]>(
        `${base}/v1/public/oauth-providers?product=kuku-remote`
      ).catch(() => []);
      return { handled: true, value: list as unknown as T };
    }

    case "start_control_app_sso_login": {
      const authScope =
        typeof args.authScope === "string" && args.authScope.trim()
          ? args.authScope.trim()
          : null;
      const base = normalizeCloudOrigin(args.cloudUrl as string | null | undefined);
      const ssoApiBase =
        authScope === "kukuvm" && base === DEFAULT_CONTROL_REMOTE_URL
          ? "https://control.kukuvm.com"
          : base;
      const dev = getOrCreateWebDeviceIdentity();
      const pubkeyHex = await getControllerPubkeyHex();
      const codeVerifier = randomHex(32);
      const codeChallenge = await sha256HexString(codeVerifier);
      const providerHint =
        typeof args.providerHint === "string" && args.providerHint.trim()
          ? args.providerHint.trim()
          : null;

      const res = await cloudFetchJson<{
        ticket_id: string;
        verification_code: string;
        authorize_url: string;
        control_origin: string;
        expires_at_ms: number;
        oauth_providers?: PublicOAuthProviderBrief[];
      }>(`${ssoApiBase}/v1/auth/app-sso/start`, {
        method: "POST",
        body: JSON.stringify({
          product: "kuku-remote",
          auth_scope: authScope,
          code_challenge_sha256: codeChallenge,
          device_id: dev.device_id,
          device_name: dev.device_name,
          os_platform: "web",
          node_kind: "mac_os_desktop",
          apk_flavor: "controller",
          public_key_hex: pubkeyHex,
          provider_hint: providerHint,
        }),
      });

      const pending: PendingSsoState = {
        ticket_id: res.ticket_id,
        verification_code: res.verification_code,
        authorize_url: res.authorize_url,
        control_origin: res.control_origin || ssoApiBase,
        expires_at_ms: res.expires_at_ms,
        code_verifier: codeVerifier,
        oauth_providers: res.oauth_providers ?? [],
      };
      try {
        window.sessionStorage.setItem(SSO_STORAGE_KEY, JSON.stringify(pending));
      } catch {
        // ignore
      }

      return {
        handled: true,
        value: {
          ticket_id: res.ticket_id,
          verification_code: res.verification_code,
          authorize_url: res.authorize_url,
          control_origin: pending.control_origin,
          expires_at_ms: res.expires_at_ms,
          status: "pending",
          approved_email: null,
          approved_name: null,
          trust_mode: "trusted",
          idle_timeout_mins: 30,
          session: null,
          oauth_providers: pending.oauth_providers,
        } satisfies AppSsoChallengeView as unknown as T,
      };
    }

    case "poll_control_app_sso_login": {
      const ticketId = String(args.ticketId ?? "");
      let pending: PendingSsoState | null = null;
      try {
        const raw = window.sessionStorage.getItem(SSO_STORAGE_KEY);
        if (raw) pending = JSON.parse(raw) as PendingSsoState;
      } catch {
        pending = null;
      }
      if (!pending || pending.ticket_id !== ticketId) {
        throw new Error("SSO authorization ticket expired");
      }
      const dev = getOrCreateWebDeviceIdentity();
      const polled = await cloudFetchJson<{
        status: string;
        approved_email?: string | null;
        approved_name?: string | null;
        trust_mode?: string;
        idle_timeout_mins?: number;
        login?: CloudLoginApiResponse | null;
      }>(`${pending.control_origin}/v1/auth/app-sso/${encodeURIComponent(ticketId)}/poll`, {
        method: "POST",
        body: JSON.stringify({
          code_verifier: pending.code_verifier,
          device_id: dev.device_id,
        }),
      });

      let sessionView: AccountSessionView | null = null;
      if (polled.status === "approved" && polled.login) {
        try {
          window.sessionStorage.removeItem(SSO_STORAGE_KEY);
        } catch {
          // ignore
        }
        sessionView = persistCloudLogin(
          pending.control_origin,
          polled.login,
          polled.trust_mode ?? "trusted",
          polled.idle_timeout_mins ?? 30
        );
      }
      return {
        handled: true,
        value: {
          ticket_id: pending.ticket_id,
          verification_code: pending.verification_code,
          authorize_url: pending.authorize_url,
          control_origin: pending.control_origin,
          expires_at_ms: pending.expires_at_ms,
          status: polled.status,
          approved_email: polled.approved_email ?? null,
          approved_name: polled.approved_name ?? null,
          trust_mode: polled.trust_mode ?? "trusted",
          idle_timeout_mins: polled.idle_timeout_mins ?? 30,
          session: sessionView,
          oauth_providers: pending.oauth_providers,
        } satisfies AppSsoChallengeView as unknown as T,
      };
    }

    case "cancel_control_app_sso_login": {
      try {
        window.sessionStorage.removeItem(SSO_STORAGE_KEY);
      } catch {
        // ignore
      }
      return { handled: true, value: undefined as unknown as T };
    }

    case "list_my_oauth_identities": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) throw new Error("unauthorized");
      const controlOrigin = resolveWebControlOrigin(cur.cloud_base_url);
      const raw = await cloudFetchJson<{
        providers?: PublicOAuthProviderBrief[];
        bindings?: Array<Record<string, unknown>>;
        has_password?: boolean;
        hasPassword?: boolean;
        email?: string | null;
        is_oauth_relay_email?: boolean;
        isOauthRelayEmail?: boolean;
        email_otp_required?: boolean;
        emailOtpRequired?: boolean;
        totp_enabled?: boolean;
        totpEnabled?: boolean;
      }>(
        `${controlOrigin}/v1/auth/oauth/identities?product=kuku-remote`,
        { credentials: "include" },
        cur.access_token
      );
      const providers = Array.isArray(raw.providers) ? raw.providers : [];
      const bindings: OAuthIdentityBinding[] = (
        Array.isArray(raw.bindings) ? raw.bindings : []
      ).map((b) => {
        const code = String(b.provider_code ?? b.providerCode ?? "");
        const matchedProv = providers.find((p) => p.provider_code === code);
        const rawName = b.provider_name ?? b.providerName;
        const rawEmail = b.provider_email ?? b.providerEmail;
        const rawUsername = b.provider_username ?? b.providerUsername;
        const rawAvatar =
          b.provider_avatar_url ?? b.providerAvatarUrl ?? b.provider_avatar ?? b.providerAvatar;
        const cleanStr = (v: unknown): string | null => {
          if (typeof v !== "string") return null;
          const t = v.trim();
          return t ? t : null;
        };
        return {
          provider_code: code,
          provider_name: cleanStr(rawName) ?? matchedProv?.display_name ?? undefined,
          provider_subject: String(b.provider_subject ?? b.providerSubject ?? ""),
          provider_email: cleanStr(rawEmail),
          provider_username: cleanStr(rawUsername),
          provider_avatar_url: cleanStr(rawAvatar),
          bound_at_ms: Number(b.bound_at_ms ?? b.boundAtMs ?? 0),
        };
      });
      return {
        handled: true,
        value: {
          providers,
          bindings,
          has_password: Boolean(raw.has_password ?? raw.hasPassword),
          ...(typeof raw.email === "string" ? { email: raw.email } : {}),
          ...(raw.is_oauth_relay_email !== undefined || raw.isOauthRelayEmail !== undefined
            ? { is_oauth_relay_email: Boolean(raw.is_oauth_relay_email ?? raw.isOauthRelayEmail) }
            : {}),
          ...(raw.email_otp_required !== undefined || raw.emailOtpRequired !== undefined
            ? { email_otp_required: Boolean(raw.email_otp_required ?? raw.emailOtpRequired) }
            : {}),
          ...(raw.totp_enabled !== undefined || raw.totpEnabled !== undefined
            ? { totp_enabled: Boolean(raw.totp_enabled ?? raw.totpEnabled) }
            : {}),
        } satisfies OAuthIdentitiesSnapshot as unknown as T,
      };
    }

    case "start_oauth_bind_flow": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) throw new Error("unauthorized");
      const provider = encodeURIComponent(
        String(args.providerCode ?? "").trim().toLowerCase()
      );
      const controlOrigin = resolveWebControlOrigin(cur.cloud_base_url);
      return {
        handled: true,
        value: (await cloudFetchJson<OAuthBindStartResult>(
          `${controlOrigin}/v1/auth/oauth/${provider}/bind/start`,
          {
            method: "POST",
            credentials: "include",
            body: JSON.stringify({ product: "kuku-remote" }),
          },
          cur.access_token
        )) as unknown as T,
      };
    }

    case "poll_oauth_bind_status": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) throw new Error("unauthorized");
      const bindState = encodeURIComponent(
        String(args.oauthState ?? args.state ?? "").trim()
      );
      const controlOrigin = resolveWebControlOrigin(cur.cloud_base_url);
      return {
        handled: true,
        value: (await cloudFetchJson<OAuthBindStatusResult>(
          `${controlOrigin}/v1/auth/oauth/bind/${bindState}/status`,
          { credentials: "include" },
          cur.access_token
        )) as unknown as T,
      };
    }

    case "unbind_oauth_provider": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) throw new Error("unauthorized");
      const provider = encodeURIComponent(
        String(args.providerCode ?? "").trim().toLowerCase()
      );
      const controlOrigin = resolveWebControlOrigin(cur.cloud_base_url);
      await cloudFetchJson(
        `${controlOrigin}/v1/auth/oauth/${provider}`,
        {
          method: "DELETE",
          credentials: "include",
        },
        cur.access_token
      );
      return { handled: true, value: undefined as unknown as T };
    }

    case "start_desktop_qr_login": {
      const base = normalizeCloudOrigin(args.cloudUrl as string | null | undefined);
      const dev = getOrCreateWebDeviceIdentity();
      const pubkeyHex = await getControllerPubkeyHex();
      const created = await cloudFetchJson<{
        qr_id: string;
        secret: string;
        expires_at_ms: number;
      }>(`${base}/v1/auth/qr/create`, {
        method: "POST",
        body: JSON.stringify({
          device_id: dev.device_id,
          device_name: dev.device_name,
          os_platform: "web",
          node_kind: "mac_os_desktop",
          apk_flavor: "controller",
          public_key_hex: pubkeyHex,
        }),
      });
      const isOfficialCloud = isOfficialDefaultCloudOrigin(base);
      const qrUri =
        `kukuremote://qrlogin?id=1&dev=w&os=web&cid=${encodeURIComponent(created.qr_id)}` +
        (isOfficialCloud ? "" : `&cloud=${encodeURIComponent(base)}`);

      activeQrChallenge = {
        qr_id: created.qr_id,
        cloud_qr_id: created.qr_id,
        secret: created.secret,
        qr_uri: qrUri,
        cloud_url: base,
        expires_at_ms: created.expires_at_ms,
      };
      return {
        handled: true,
        value: {
          qr_id: created.qr_id,
          qr_uri: qrUri,
          expires_at_ms: created.expires_at_ms,
          status: "pending",
          scanner_email: null,
          scanner_name: null,
          trust_mode: "trusted",
          idle_timeout_mins: 30,
          session: null,
          lan_only: false,
          cloud_error: null,
        } satisfies DesktopQrLoginChallengeView as unknown as T,
      };
    }

    case "poll_desktop_qr_login": {
      const qrId = String(args.qrId ?? "");
      if (!activeQrChallenge || activeQrChallenge.qr_id !== qrId) {
        return {
          handled: true,
          value: {
            qr_id: qrId,
            qr_uri: "",
            expires_at_ms: 0,
            status: "expired",
            scanner_email: null,
            scanner_name: null,
            trust_mode: "trusted",
            idle_timeout_mins: 30,
            session: null,
            lan_only: false,
            cloud_error: null,
          } satisfies DesktopQrLoginChallengeView as unknown as T,
        };
      }
      const st = await cloudFetchJson<{
        status: string;
        scanner_email?: string | null;
        scanner_name?: string | null;
        trust_mode?: string;
        idle_timeout_mins?: number;
        login?: CloudLoginApiResponse | null;
      }>(
        `${activeQrChallenge.cloud_url}/v1/auth/qr/${encodeURIComponent(
          activeQrChallenge.cloud_qr_id
        )}/status?secret=${encodeURIComponent(activeQrChallenge.secret)}`
      );
      let session: AccountSessionView | null = null;
      if (st.status === "confirmed" && st.login) {
        session = persistCloudLogin(
          activeQrChallenge.cloud_url,
          st.login,
          st.trust_mode ?? "trusted",
          st.idle_timeout_mins ?? 30
        );
        activeQrChallenge = null;
      }
      return {
        handled: true,
        value: {
          qr_id: qrId,
          qr_uri: activeQrChallenge?.qr_uri ?? "",
          expires_at_ms: activeQrChallenge?.expires_at_ms ?? Date.now(),
          status: st.status,
          scanner_email: st.scanner_email ?? null,
          scanner_name: st.scanner_name ?? null,
          trust_mode: st.trust_mode ?? "trusted",
          idle_timeout_mins: st.idle_timeout_mins ?? 30,
          session,
          lan_only: false,
          cloud_error: null,
        } satisfies DesktopQrLoginChallengeView as unknown as T,
      };
    }

    case "list_cloud_mesh_nodes": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) return { handled: true, value: [] as unknown as T };
      const dev = getOrCreateWebDeviceIdentity();
      try {
        const nodes = await cloudFetchJson<MeshNodeSummary[]>(
          `${cur.cloud_base_url}/v1/mesh/nodes`,
          {},
          cur.access_token
        );
        const filtered = nodes.filter((n) => n.device_id !== dev.device_id);
        cachedMeshNodes = filtered;
        return { handled: true, value: filtered as unknown as T };
      } catch (err) {
        if (isAuthRevokedHttpError(err)) {
          forceSignOutWebSession("unauthorized");
          return { handled: true, value: [] as unknown as T };
        }
        return { handled: true, value: cachedMeshNodes as unknown as T };
      }
    }

    case "list_official_relay_nodes": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) return { handled: true, value: [] as unknown as T };
      try {
        const filtered = await fetchOfficialRelayNodesWithCaps(
          cur.cloud_base_url,
          cur.access_token
        );
        return { handled: true, value: filtered as unknown as T };
      } catch (err) {
        if (isAuthRevokedHttpError(err)) {
          forceSignOutWebSession("unauthorized");
          return { handled: true, value: [] as unknown as T };
        }
        return { handled: true, value: cachedOfficialRelayNodes as unknown as T };
      }
    }

    case "create_device_enroll_token": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) {
        throw new Error("unauthorized");
      }
      const presetName =
        typeof args.presetName === "string" && args.presetName.trim().length > 0
          ? args.presetName.trim()
          : undefined;
      const allowMcp = Boolean(args.allowMcp);
      return {
        handled: true,
        value: (await cloudFetchJson(
          `${cur.cloud_base_url}/v1/mesh/devices/enroll-token`,
          {
            method: "POST",
            body: JSON.stringify({
              preset_name: presetName,
              ttl_secs: 1800,
              allow_mcp: allowMcp,
            }),
          },
          cur.access_token
        )) as unknown as T,
      };
    }

    case "remote_sign_out_desktop_device": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) throw new Error("unauthorized");
      const targetDeviceId = String(args.targetDeviceId ?? "");
      try {
        await cloudFetchJson(
          `${cur.cloud_base_url}/v1/mesh/devices/${encodeURIComponent(targetDeviceId)}/signout`,
          {
            method: "POST",
            body: JSON.stringify({ caller_platform: "web" }),
          },
          cur.access_token
        );
      } catch (err) {
        if (isAuthRevokedHttpError(err)) {
          forceSignOutWebSession("unauthorized");
        }
        throw err;
      }
      cachedMeshNodes = cachedMeshNodes.filter((n) => n.device_id !== targetDeviceId);
      return { handled: true, value: undefined as unknown as T };
    }

    case "rename_mesh_device": {
      const cur = loadWebAuthSession();
      if (!cur?.access_token) throw new Error("unauthorized");
      const targetDeviceId = String(args.deviceId ?? "").trim();
      const displayName = String(args.displayName ?? "").trim().slice(0, 48);
      if (!targetDeviceId) throw new Error("device_id is required");
      if (!displayName) throw new Error("display_name is required");
      let resp: { device_id: string; display_name: string; updated_at_ms?: number };
      try {
        resp = await cloudFetchJson<{
          device_id: string;
          display_name: string;
          updated_at_ms?: number;
        }>(
          `${cur.cloud_base_url}/v1/mesh/devices/${encodeURIComponent(targetDeviceId)}/name`,
          {
            method: "PUT",
            body: JSON.stringify({ display_name: displayName }),
          },
          cur.access_token
        );
      } catch (err) {
        if (isAuthRevokedHttpError(err)) {
          forceSignOutWebSession("unauthorized");
        }
        throw err;
      }
      const nextName = (resp.display_name || displayName).trim();
      const nextTs = Number(resp.updated_at_ms ?? Date.now()) || Date.now();
      cachedMeshNodes = cachedMeshNodes.map((n) =>
        n.device_id === targetDeviceId
          ? { ...n, display_name: nextName, display_name_updated_at_ms: nextTs }
          : n
      );
      const dev = getOrCreateWebDeviceIdentity();
      if (targetDeviceId === dev.device_id) {
        updateWebDeviceName(nextName);
      }
      return {
        handled: true,
        value: {
          device_id: resp.device_id || targetDeviceId,
          display_name: nextName,
          updated_at_ms: nextTs,
        } as unknown as T,
      };
    }

    case "smart_connect_mesh_node": {
      const node = args.node as MeshNodeSummary;
      const securityPin =
        typeof args.securityPin === "string" && args.securityPin.trim()
          ? args.securityPin.trim()
          : null;
      const selfHostedRelayId =
        typeof args.selfHostedRelayId === "string" ? args.selfHostedRelayId : null;
      const preferredOfficialNodeId =
        typeof args.preferredOfficialNodeId === "string" ? args.preferredOfficialNodeId : null;
      const allowOfficialRelayFallback = Boolean(args.allowOfficialRelayFallback);
      const isMobileTarget =
        node.node_kind === "android_device" || node.node_kind === "harmony_os_mobile";
      const view = await openRelayConnectedSession(
        node.device_id,
        securityPin,
        preferredOfficialNodeId,
        selfHostedRelayId,
        allowOfficialRelayFallback,
        isMobileTarget
      );
      return { handled: true, value: view as unknown as T };
    }

    case "probe_direct_endpoints": {
      const addrs = Array.isArray(args.addrs) ? (args.addrs as string[]) : [];
      return {
        handled: true,
        value: addrs.map((addr) => ({
          addr,
          reachable: false,
          rtt_ms: null,
          error: "browser_unsupported",
        })) as unknown as T,
      };
    }

    case "connect_cloud_relay_node": {
      const targetDeviceId = String(args.targetDeviceId ?? "");
      const securityPin =
        typeof args.securityPin === "string" && args.securityPin.trim()
          ? args.securityPin.trim()
          : null;
      const preferredOfficialNodeId =
        typeof args.preferredOfficialNodeId === "string" ? args.preferredOfficialNodeId : null;
      const view = await openRelayConnectedSession(
        targetDeviceId,
        securityPin,
        preferredOfficialNodeId,
        null,
        true,
        true
      );
      return { handled: true, value: view as unknown as T };
    }

    case "reconnect_host_via_relay": {
      const hostId = String(args.hostId ?? "");
      const targetDeviceId = hostTargetDeviceMap.get(hostId) ?? hostId;
      const securityPin =
        typeof args.securityPin === "string" && args.securityPin.trim()
          ? args.securityPin.trim()
          : null;
      const allowOfficialRelayFallback = Boolean(args.allowOfficialRelayFallback);
      const view = await openRelayConnectedSession(
        targetDeviceId,
        securityPin,
        null,
        null,
        allowOfficialRelayFallback,
        false
      );
      return { handled: true, value: view as unknown as T };
    }

    case "fetch_app_changelogs": {
      const base = normalizeCloudOrigin();
      const body = await cloudFetchJson<{ items?: PublicChangelogEntry[] }>(
        `${base}/v1/public/changelogs?product=kuku-remote`
      ).catch(() => ({ items: [] }));
      return {
        handled: true,
        value: (Array.isArray(body.items) ? body.items : []) as unknown as T,
      };
    }

    case "list_cloud_official_keymap_plans": {
      const base = normalizeCloudOrigin();
      const params = new URLSearchParams();
      if (typeof args.category === "string" && args.category.trim()) {
        params.set("category", args.category.trim());
      }
      const osVal = typeof args.targetOs === "string" ? args.targetOs : args.target_os;
      if (typeof osVal === "string" && osVal.trim()) {
        params.set("target_os", osVal.trim());
      }
      if (typeof args.query === "string" && args.query.trim()) {
        params.set("q", args.query.trim());
      }
      const qs = params.toString();
      const body = await cloudFetchJson<{ items?: CloudKeymapPlanSummary[] }>(
        `${base}/v1/keymap-plans/official${qs ? `?${qs}` : ""}`
      );
      return {
        handled: true,
        value: (Array.isArray(body.items) ? body.items : []) as unknown as T,
      };
    }

    case "list_cloud_user_keymap_plans": {
      const body = await cloudFetchJsonAuthed<{ items?: CloudKeymapPlanSummary[] }>(
        "/v1/keymap-plans/my",
        {},
        true
      );
      return {
        handled: true,
        value: (Array.isArray(body.items) ? body.items : []) as unknown as T,
      };
    }

    case "get_cloud_keymap_plan_content": {
      const planId = encodeURIComponent(String(args.planId ?? args.plan_id ?? "").trim());
      const detail = await cloudFetchJsonAuthed<CloudKeymapPlanDetail>(
        `/v1/keymap-plans/content/${planId}`,
        {},
        false
      );
      return { handled: true, value: detail as unknown as T };
    }

    case "upsert_cloud_user_keymap_plan": {
      const payload = args.payload as CloudKeymapPlanUpsertRequest;
      const detail = await cloudFetchJsonAuthed<CloudKeymapPlanDetail>(
        "/v1/keymap-plans/my",
        {
          method: "POST",
          body: JSON.stringify(payload),
        },
        true
      );
      return { handled: true, value: detail as unknown as T };
    }

    case "delete_cloud_user_keymap_plan": {
      const planId = encodeURIComponent(String(args.planId ?? args.plan_id ?? "").trim());
      await cloudFetchJsonAuthed(
        `/v1/keymap-plans/my/${planId}`,
        { method: "DELETE" },
        true
      );
      return { handled: true, value: undefined as unknown as T };
    }

    case "create_cloud_keymap_share_code": {
      const payload = args.payload as CloudKeymapShareRequest;
      const resp = await cloudFetchJsonAuthed<CloudKeymapShareResponse>(
        "/v1/keymap-plans/share",
        {
          method: "POST",
          body: JSON.stringify(payload),
        },
        true
      );
      return { handled: true, value: resp as unknown as T };
    }

    case "import_cloud_keymap_share_code": {
      const base = normalizeCloudOrigin();
      const shareCode = String(args.shareCode ?? args.share_code ?? "").trim();
      const resp = await cloudFetchJson<CloudKeymapImportResponse>(
        `${base}/v1/keymap-plans/import`,
        {
          method: "POST",
          body: JSON.stringify({ share_code: shareCode }),
        }
      );
      return { handled: true, value: resp as unknown as T };
    }

    case "fetch_official_announcements": {
      const base = normalizeCloudOrigin();
      const body = await cloudFetchJson<{ items?: ClientAnnouncementItem[] }>(
        `${base}/v1/public/announcements?product=kuku-remote`
      );
      return {
        handled: true,
        value: (Array.isArray(body.items) ? body.items : []) as unknown as T,
      };
    }

    case "submit_app_feedback": {
      const base = normalizeCloudOrigin();
      const payload = args.payload as CloudFeedbackSubmitRequest;
      const bearer =
        payload.bind_account === false ? null : (loadWebAuthSession()?.access_token ?? null);
      return {
        handled: true,
        value: (await cloudFetchJson<CloudFeedbackSubmitResponse>(
          `${base}/v1/feedback/submit`,
          {
            method: "POST",
            body: JSON.stringify(payload),
          },
          bearer
        )) as unknown as T,
      };
    }

    case "lookup_app_feedback_tickets": {
      const base = normalizeCloudOrigin();
      const tickets = args.tickets as CloudFeedbackLookupTicket[];
      const bearer = loadWebAuthSession()?.access_token ?? null;
      const res = await cloudFetchJson<{ items?: CloudFeedbackStatusItem[] }>(
        `${base}/v1/feedback/lookup`,
        {
          method: "POST",
          body: JSON.stringify({ tickets, claim_to_account: true }),
        },
        bearer
      ).catch(() => ({ items: [] }));
      return {
        handled: true,
        value: (Array.isArray(res.items) ? res.items : []) as unknown as T,
      };
    }

    case "followup_app_feedback": {
      const base = normalizeCloudOrigin();
      const feedbackId = String(args.feedbackId ?? args.feedback_id ?? "").trim();
      const payload = args.payload as CloudFeedbackFollowUpRequest;
      const bearer = loadWebAuthSession()?.access_token ?? null;
      return {
        handled: true,
        value: (await cloudFetchJson<CloudFeedbackFollowUpResponse>(
          `${base}/v1/feedback/${encodeURIComponent(feedbackId)}/followup`,
          {
            method: "POST",
            body: JSON.stringify(payload),
          },
          bearer
        )) as unknown as T,
      };
    }

    case "get_dynamic_network_profile":
    case "sync_dynamic_network_profile": {
      const base = normalizeCloudOrigin();
      const prof = await cloudFetchJson<DynamicNetworkProfile>(
        `${base}/v1/public/network-profile`
      ).catch(
        () =>
          ({
            revision: 1,
            profile_label: "web-wss-default",
            updated_at_ms: Date.now(),
            enable_ipv6_direct: false,
            enable_cgnat_direct: false,
            enable_stun_discovery: false,
            stun_servers: [],
            stun_timeout_ms: 0,
            enable_udp_hole_punch: false,
            enable_tcp_simul_open: false,
            force_relay_only: true,
            lan_probe_timeout_ms: 0,
            wan_probe_timeout_ms: 0,
            lan_head_start_ms: 0,
            ipv6_head_start_ms: 0,
            wan_ipv4_head_start_ms: 0,
            relay_p2p_tiebreak_ms: 0,
            enable_krp_udp_lan: false,
            enable_krp_udp_wan: false,
            enable_relay_udp: false,
            fec_enabled: false,
            wan_max_inflight_kb: 512,
            lan_default_fps: 60,
            wan_p2p_default_fps: 60,
            relay_default_fps: 60,
            lan_auto_bitrate_kbps: 50000,
            wan_p2p_auto_bitrate_kbps: 24000,
            relay_auto_bitrate_kbps: 10000,
            wan_max_height_px: 1440,
            relay_max_height_px: 1440,
            multi_viewer_fps_cap: 60,
            win_prefer_hw_mft: true,
          }) satisfies DynamicNetworkProfile
      );
      return { handled: true, value: prof as unknown as T };
    }

    default:
      return { handled: false };
  }
}

export async function webInvoke<T>(
  cmd: string,
  args: Record<string, unknown> = {}
): Promise<T> {
  if (CLOUD_COMPILED_IN) {
    // Lazily keep `/v1/signal` alive whenever user is signed in
    if (loadWebAuthSession()?.access_token) {
      ensureSignalSocketConnected();
    }
    const cloudResult = await tryInvokeCloudCommand<T>(cmd, args);
    if (cloudResult.handled) {
      return cloudResult.value;
    }
  }

  if (
    !(typeof __KUKU_STORE_CHANNEL__ !== "undefined" && __KUKU_STORE_CHANNEL__) &&
    cmd === "get_hot_ui_boot_descriptor"
  ) {
    return {
      active: false,
      version: WEB_APP_VERSION,
      nativeVersion: WEB_APP_VERSION,
      baseUrl: "",
      entryJs: "",
      cssFiles: [],
    } as unknown as T;
  }

  switch (cmd) {
    case "confirm_hot_ui_healthy":
    case "report_hot_ui_boot_failure":
    case "confirm_app_boot_healthy":
    case "dismiss_auto_rollback_notice":
    case "set_mobile_system_bar_theme":
    case "set_mobile_keep_screen_awake":
    case "trigger_mobile_haptic":
    case "set_host_guard_collapsed":
    case "set_host_guard_theme_layout":
    case "move_host_guard_window":
      return undefined as unknown as T;

    case "get_ota_rollback_status":
      return {
        canRollback: false,
        track: null,
        fromVersion: null,
        toVersion: null,
        fromSource: null,
        updatedAtMs: null,
        allowRollback: true,
        suppressedVersions: [],
        autoRollbackNotice: null,
        hasPendingFeedback: false,
      } as unknown as T;

    case "flush_pending_rollback_feedback":
      return null as unknown as T;

    case "get_remote_frame_ws_port":
      return 0 as unknown as T;

    case "issue_remote_frame_ws_ticket":
      return { port: 0, ticket: "" } as unknown as T;

    case "get_build_flavor_info": {
      const sess = loadWebAuthSession();
      const info: BuildFlavorInfo = {
        app_version: WEB_APP_VERSION,
        flavor: "controller",
        application_id: "com.kukuvm.remote.web",
        supports_controller_ui: true,
        supports_agent_target: false,
        supports_cloud: CLOUD_COMPILED_IN,
        supports_trackpad_gestures: true,
        os_platform: "web",
        policy: sess?.policy ?? PIONEER_FREE_POLICY,
      };
      return info as unknown as T;
    }

    case "get_account_session": {
      return buildAccountSessionView(loadWebAuthSession()) as unknown as T;
    }

    case "sign_out_account":
    case "expire_temporary_session": {
      saveWebAuthSession(null);
      cachedMeshNodes = [];
      cachedOfficialRelayNodes = [];
      return buildAccountSessionView(null) as unknown as T;
    }

    case "get_ui_preferences": {
      return loadWebUiPreferences() as unknown as T;
    }

    case "sync_ui_preferences": {
      const updated = saveWebUiPreferences({
        language:
          typeof args.language === "string" ? args.language : undefined,
        theme:
          args.theme === "dark" || args.theme === "light" ? args.theme : undefined,
        prefer_official_relay_only:
          typeof args.preferOfficialRelayOnly === "boolean"
            ? args.preferOfficialRelayOnly
            : undefined,
        keep_connection_on_stage_exit:
          typeof args.keepConnectionOnStageExit === "boolean"
            ? args.keepConnectionOnStageExit
            : undefined,
        mobile_auto_pip_on_background:
          typeof args.mobileAutoPipOnBackground === "boolean"
            ? args.mobileAutoPipOnBackground
            : undefined,
        preferred_self_hosted_relay_id:
          typeof args.preferredSelfHostedRelayId === "string"
            ? args.preferredSelfHostedRelayId.trim() || null
            : undefined,
        relay_sync_enabled:
          typeof args.relaySyncEnabled === "boolean"
            ? args.relaySyncEnabled
            : undefined,
        relay_sync_include_keys:
          typeof args.relaySyncIncludeKeys === "boolean"
            ? args.relaySyncIncludeKeys
            : undefined,
        boss_key_enabled:
          typeof args.bossKeyEnabled === "boolean" ? args.bossKeyEnabled : undefined,
        boss_key_shortcut:
          typeof args.bossKeyShortcut === "string" && args.bossKeyShortcut.trim()
            ? args.bossKeyShortcut.trim()
            : undefined,
        boss_key_mute_audio:
          typeof args.bossKeyMuteAudio === "boolean" ? args.bossKeyMuteAudio : undefined,
        boss_key_hide_tray:
          typeof args.bossKeyHideTray === "boolean" ? args.bossKeyHideTray : undefined,
        connection_route_mode:
          args.connectionRouteMode === "force_relay" || args.connectionRouteMode === "p2p_first"
            ? args.connectionRouteMode
            : undefined,
        relay_transport_mode:
          args.relayTransportMode === "tcp_ws_only" || args.relayTransportMode === "auto"
            ? args.relayTransportMode
            : undefined,
        relay_disable_dscp:
          typeof args.relayDisableDscp === "boolean" ? args.relayDisableDscp : undefined,
        direct_encryption_mode:
          args.directEncryptionMode === "full" ||
          args.directEncryptionMode === "weak" ||
          args.directEncryptionMode === "none"
            ? args.directEncryptionMode
            : undefined,
        allow_wan_p2p_unencrypted:
          typeof args.allowWanP2pUnencrypted === "boolean"
            ? args.allowWanP2pUnencrypted
            : undefined,
        host_min_direct_encryption_mode:
          args.hostMinDirectEncryptionMode === "full" ||
          args.hostMinDirectEncryptionMode === "weak" ||
          args.hostMinDirectEncryptionMode === "none"
            ? args.hostMinDirectEncryptionMode
            : undefined,
        experimental_hybrid_gfx:
          typeof args.experimentalHybridGfx === "boolean"
            ? args.experimentalHybridGfx
            : undefined,
        hybrid_gfx_max_patch_kbps:
          typeof args.hybridGfxMaxPatchKbps === "number" &&
          Number.isFinite(args.hybridGfxMaxPatchKbps)
            ? Math.min(80_000, Math.max(512, Math.round(args.hybridGfxMaxPatchKbps)))
            : undefined,
      });
      emitWebHostEvent("kuku-ui-preferences-updated", updated);
      return updated as unknown as T;
    }

    case "get_boss_key_status":
      return {
        enabled: false,
        shortcut: "Ctrl+Alt+Q",
        registered: false,
        hidden: false,
        muteAudio: true,
        hideTray: false,
        errorCode: "web_unsupported",
        backend: "web",
      } as unknown as T;

    case "set_boss_key_recording":
      return undefined as unknown as T;

    case "trigger_boss_key":
      return false as unknown as T;

    case "update_p2p_port_settings":
      throw new Error("unsupported_in_web_controller");

    case "list_cloud_mesh_nodes":
    case "list_official_relay_nodes":
      return [] as unknown as T;

    case "list_self_hosted_relays": {
      return loadSelfHostedRelays() as unknown as T;
    }

    case "add_self_hosted_relay": {
      const endpoints = normalizeBrowserRelayEndpoints(String(args.wsUrl ?? ""));
      const explicitMode =
        args.linkMode === "https_stream" ||
        args.linkMode === "https_poll" ||
        args.linkMode === "auto"
          ? (args.linkMode as RelayLinkMode)
          : undefined;
      const linkMode: RelayLinkMode =
        explicitMode ?? (endpoints.enteredAsHttps ? "https_stream" : "auto");
      const connectionMode: RelayConnectionMode =
        args.connectionMode === "relay_only" ? "relay_only" : "auto";
      const name =
        String(args.name ?? "").trim() ||
        (linkMode === "auto" ? endpoints.wsUrl : endpoints.httpsUrl);
      const list = loadSelfHostedRelays();
      const accessToken = validateSelfHostedAccessKeyWeb(args.accessToken);
      const next: SelfHostedRelayNode = {
        id: `sh-${crypto.randomUUID().slice(0, 8)}`,
        name,
        ws_url: endpoints.wsUrl,
        https_url: endpoints.httpsUrl,
        connection_mode: connectionMode,
        link_mode: linkMode,
        access_token: accessToken,
        server_pubkey_hex:
          typeof args.serverPubkeyHex === "string" && args.serverPubkeyHex.trim()
            ? args.serverPubkeyHex.trim().toLowerCase()
            : null,
        updated_at_ms: Date.now(),
      };
      return saveSelfHostedRelays([...list, next]) as unknown as T;
    }

    case "update_self_hosted_relay": {
      const id = String(args.id ?? "");
      const now = Date.now();
      const updated = loadSelfHostedRelays().map((item) => {
        if (item.id !== id) return item;
        const nextEndpoints =
          typeof args.wsUrl === "string" && args.wsUrl.trim()
            ? normalizeBrowserRelayEndpoints(args.wsUrl)
            : null;
        const nextName =
          typeof args.name === "string" && args.name.trim()
            ? args.name.trim()
            : item.name;
        const nextConnectionMode: RelayConnectionMode =
          args.connectionMode === "relay_only" || args.connectionMode === "auto"
            ? args.connectionMode
            : item.connection_mode ?? "auto";
        const nextLinkMode: RelayLinkMode =
          args.linkMode === "https_stream" ||
          args.linkMode === "https_poll" ||
          args.linkMode === "auto"
            ? args.linkMode
            : item.link_mode ?? "auto";
        const nextToken = args.clearAccessToken
          ? (() => {
              throw new Error("SELF_HOSTED_KEY_REQUIRED: Access key is required (at least 8 characters)");
            })()
          : typeof args.accessToken === "string" && args.accessToken.trim()
            ? validateSelfHostedAccessKeyWeb(args.accessToken)
            : item.access_token ?? null;
        const nextPubkey =
          typeof args.serverPubkeyHex === "string"
            ? args.serverPubkeyHex.trim().toLowerCase() || null
            : item.server_pubkey_hex ?? null;
        return {
          ...item,
          name: nextName,
          ws_url: nextEndpoints ? nextEndpoints.wsUrl : item.ws_url,
          https_url: nextEndpoints
            ? nextEndpoints.httpsUrl
            : item.https_url ?? normalizeBrowserRelayEndpoints(item.ws_url).httpsUrl,
          connection_mode: nextConnectionMode,
          link_mode: nextLinkMode,
          access_token: nextToken,
          server_pubkey_hex: nextPubkey,
          updated_at_ms: now,
        };
      });
      return saveSelfHostedRelays(updated) as unknown as T;
    }

    case "update_self_hosted_relay_link_mode": {
      const id = String(args.id ?? "");
      const linkMode: RelayLinkMode =
        args.linkMode === "https_stream" || args.linkMode === "https_poll"
          ? args.linkMode
          : "auto";
      const updated = loadSelfHostedRelays().map((item) =>
        item.id === id
          ? {
              ...item,
              https_url:
                item.https_url ?? normalizeBrowserRelayEndpoints(item.ws_url).httpsUrl,
              link_mode: linkMode,
              updated_at_ms: Date.now(),
            }
          : item
      );
      return saveSelfHostedRelays(updated) as unknown as T;
    }

    case "replace_self_hosted_relays": {
      const rawNodes = Array.isArray(args.nodes) ? args.nodes : [];
      const cleaned: SelfHostedRelayNode[] = [];
      for (let i = 0; i < rawNodes.length; i += 1) {
        const item = rawNodes[i];
        if (!item || typeof item !== "object") continue;
        const norm = sanitizeRelayNodeForBundle(item as Record<string, unknown>, i);
        if (norm) cleaned.push(norm);
      }
      return saveSelfHostedRelays(cleaned) as unknown as T;
    }

    case "export_self_hosted_relay_code": {
      const all = loadSelfHostedRelays();
      const ids = Array.isArray(args.ids)
        ? (args.ids as unknown[]).map((x) => String(x)).filter(Boolean)
        : [];
      const subset = ids.length > 0 ? all.filter((n) => ids.includes(n.id)) : all;
      const passphrase =
        typeof args.passphrase === "string" && args.passphrase.trim()
          ? args.passphrase.trim()
          : undefined;
      return (await encodeRelayBundleCode(subset, passphrase)) as unknown as T;
    }

    case "import_self_hosted_relay_code": {
      const code = String(args.code ?? "");
      const passphrase =
        typeof args.passphrase === "string" && args.passphrase.trim()
          ? args.passphrase.trim()
          : undefined;
      const decoded = await decodeRelayBundleCode(code, passphrase);
      const merged = upsertImportedRelayNodes(loadSelfHostedRelays(), decoded);
      return saveSelfHostedRelays(merged) as unknown as T;
    }

    case "get_relay_sync_passphrase": {
      return loadWebRelaySyncPassphrase() as unknown as T;
    }

    case "set_relay_sync_passphrase": {
      const passphrase =
        typeof args.passphrase === "string" && args.passphrase.trim()
          ? args.passphrase.trim()
          : null;
      saveWebRelaySyncPassphrase(passphrase);
      return undefined as unknown as T;
    }

    case "get_session_prefs_sync_passphrase": {
      return loadWebSessionPrefsSyncPassphrase() as unknown as T;
    }

    case "set_session_prefs_sync_passphrase": {
      const passphrase =
        typeof args.passphrase === "string" && args.passphrase.trim()
          ? args.passphrase.trim()
          : null;
      saveWebSessionPrefsSyncPassphrase(passphrase);
      return undefined as unknown as T;
    }

    case "remove_self_hosted_relay": {
      const id = String(args.id ?? "");
      return saveSelfHostedRelays(loadSelfHostedRelays().filter((n) => n.id !== id)) as unknown as T;
    }

    case "probe_self_hosted_relay": {
      const reqId = typeof args.id === "string" ? args.id.trim() : "";
      const savedNode = reqId
        ? loadSelfHostedRelays().find((n) => n.id === reqId) ?? null
        : null;
      const rawUrl =
        (typeof args.wsUrl === "string" && args.wsUrl.trim()) ||
        savedNode?.ws_url ||
        "";
      const endpoints = normalizeBrowserRelayEndpoints(rawUrl);
      const expectedPkRaw =
        typeof args.serverPubkeyHex === "string" && args.serverPubkeyHex.trim()
          ? args.serverPubkeyHex.trim().toLowerCase()
          : savedNode?.server_pubkey_hex?.trim().toLowerCase() || null;
      const started = typeof performance !== "undefined" ? performance.now() : Date.now();
      const ctrl = new AbortController();
      const timer = setTimeout(() => ctrl.abort(), 5000);
      let healthData: Record<string, unknown> = {};
      let ok = false;
      let status = 0;
      try {
        const resp = await fetch(`${endpoints.httpsUrl}/healthz`, {
          method: "GET",
          signal: ctrl.signal,
          cache: "no-store",
        });
        status = resp.status;
        ok = resp.ok;
        if (ok) {
          healthData = (await resp.json().catch(() => ({}))) as Record<string, unknown>;
        }
      } finally {
        clearTimeout(timer);
      }
      if (!ok) {
        throw new Error(`SELF_HOSTED_PROBE_FAILED: HTTP ${status || "network_error"}`);
      }
      const elapsed = Math.max(
        1,
        Math.round((typeof performance !== "undefined" ? performance.now() : Date.now()) - started)
      );
      const rawServerPk =
        (typeof healthData.server_pubkey_hex === "string" && healthData.server_pubkey_hex) ||
        (typeof healthData.pubkey_hex === "string" && healthData.pubkey_hex) ||
        null;
      const serverPk = rawServerPk ? rawServerPk.trim().toLowerCase() : null;
      if (expectedPkRaw && serverPk && serverPk !== expectedPkRaw) {
        throw new Error(
          `SELF_HOSTED_PUBKEY_MISMATCH: Relay server public key does not match pinned key (${serverPk.slice(0, 12)} != ${expectedPkRaw.slice(0, 12)})`
        );
      }
      const result: SelfHostedRelayProbeResult = {
        reachable: true,
        rtt_ms: elapsed,
        server_version:
          typeof healthData.version === "string"
            ? healthData.version
            : typeof healthData.server_version === "string"
              ? healthData.server_version
              : null,
        protocol_version:
          typeof healthData.protocol_version === "number" ? healthData.protocol_version : null,
        relay_mode:
          typeof healthData.relay_mode === "string"
            ? healthData.relay_mode
            : typeof healthData.mode === "string"
              ? healthData.mode
              : null,
        server_pubkey_hex: serverPk,
        pubkey_verified: Boolean(expectedPkRaw && serverPk && serverPk === expectedPkRaw),
        observed_ip: typeof healthData.observed_ip === "string" ? healthData.observed_ip : null,
      };
      return result as unknown as T;
    }

    case "get_private_cloud_config": {
      const uiPrefs = loadWebUiPreferences();
      const active = resolveActiveWebSelfHostedRelay(null, uiPrefs);
      const dev = getOrCreateWebDeviceIdentity();
      const hasKey = Boolean(active?.access_token && active.access_token.trim());
      const pubkeyPinned = Boolean(active?.server_pubkey_hex && active.server_pubkey_hex.trim());
      return {
        enabled: Boolean(active && hasKey),
        ws_url: active?.ws_url ?? "",
        has_key: hasKey,
        peer_code: await deriveDeterministicPeerCode(dev.device_id),
        device_id: dev.device_id,
        relay_node_id: active?.id ?? null,
        node_name: active?.name ?? null,
        connection_state: !active ? "disabled" : hasKey ? "online" : "degraded",
        last_error:
          active && !hasKey ? "Missing self-hosted relay Access Key (at least 8 characters)" : null,
        server_pubkey_hex: active?.server_pubkey_hex ?? null,
        pubkey_pinned: pubkeyPinned,
        mobile_controller_only: false,
      } satisfies PrivateCloudStatusView as unknown as T;
    }

    case "set_private_cloud_config": {
      const endpoints = normalizeBrowserRelayEndpoints(String(args.nodeAddr ?? ""));
      const accessKey = validateSelfHostedAccessKeyWeb(args.accessKey);
      const list = loadSelfHostedRelays();
      const now = Date.now();
      let targetId: string;
      const idx = list.findIndex((n) => n.ws_url === endpoints.wsUrl);
      if (idx >= 0) {
        targetId = list[idx].id;
        list[idx] = {
          ...list[idx],
          https_url: endpoints.httpsUrl,
          access_token: accessKey,
          updated_at_ms: now,
        };
      } else {
        targetId = `sh-${crypto.randomUUID().slice(0, 8)}`;
        list.push({
          id: targetId,
          name: endpoints.wsUrl,
          ws_url: endpoints.wsUrl,
          https_url: endpoints.httpsUrl,
          connection_mode: "auto",
          link_mode: endpoints.enteredAsHttps ? "https_stream" : "auto",
          access_token: accessKey,
          server_pubkey_hex: null,
          updated_at_ms: now,
        });
      }
      saveSelfHostedRelays(list);
      savePrivateCloudConfig(null);
      saveWebUiPreferences({ preferred_self_hosted_relay_id: targetId });
      return webInvoke<T>("get_private_cloud_config");
    }

    case "clear_private_cloud_config": {
      savePrivateCloudConfig(null);
      saveWebUiPreferences({ preferred_self_hosted_relay_id: WEB_OFFICIAL_RELAY_OVERRIDE_ID });
      return webInvoke<T>("get_private_cloud_config");
    }

    case "list_private_cloud_peers": {
      return [] as unknown as T;
    }

    case "connect_private_cloud_peer_id": {
      const dev = getOrCreateWebDeviceIdentity();
      const selfPeerCode = await deriveDeterministicPeerCode(dev.device_id);
      const sess = loadWebAuthSession();
      const uiPrefs = loadWebUiPreferences();
      const plan = resolveWebPeerConnectPlan({
        rawPeerId: String(args.peerId ?? ""),
        selfDeviceId: dev.device_id,
        selfPeerCode,
        signedIn: CLOUD_COMPILED_IN && Boolean(sess?.access_token),
        privateCloud: loadPrivateCloudConfig(),
        savedRelays: loadSelfHostedRelays(),
        preferredSelfHostedRelayId: uiPrefs.preferred_self_hosted_relay_id,
      });
      if (plan.kind === "error") {
        throw new Error(plan.code);
      }
      const securityPin = typeof args.securityPin === "string" ? args.securityPin : null;
      if (plan.kind === "official_then_optional_private") {
        if (!CLOUD_COMPILED_IN) {
          throw new Error(CLOUD_DISABLED_ERROR);
        }
        let matched: MeshNodeSummary | null = null;
        try {
          matched = await cloudFetchJson<MeshNodeSummary>(
            `${sess!.cloud_base_url}/v1/mesh/peers/resolve`,
            {
              method: "POST",
              body: JSON.stringify({ peer_code: plan.lookupKey }),
            },
            sess!.access_token
          );
        } catch (err) {
          const msg = err instanceof Error ? err.message : String(err ?? "");
          const isUnauth = /\b401\b|unauthorized|invalid or expired token|token expired/i.test(
            msg
          );
          if (plan.fallbackRelay && !isUnauth) {
            return webInvoke<T>("connect_self_hosted_room_node", {
              wsUrl: plan.fallbackRelay.wsUrl,
              roomId: plan.lookupKey,
              accessToken: plan.fallbackRelay.accessToken,
              securityPin,
            });
          }
          if (/\u672a\u627e\u5230|not found|HTTP 404/i.test(msg)) {
            throw new Error("PEER_CODE_NOT_FOUND");
          }
          throw err;
        }
        if (matched.device_id === dev.device_id) {
          throw new Error("SELF_CONNECTION_FORBIDDEN");
        }
        const isMobileTarget =
          matched.node_kind === "android_device" || matched.node_kind === "harmony_os_mobile";
        const view = await openRelayConnectedSession(
          matched.device_id,
          securityPin,
          null,
          null,
          false,
          isMobileTarget
        );
        await upsertWebBookmark({
          host_id: view.host_id,
          host_name: view.host_name,
          addr: `peer:${plan.lookupKey}`,
          security_pin: securityPin,
          peer_code: plan.lookupKey,
          updated_at_ms: Date.now(),
        });
        return view as unknown as T;
      }
      return webInvoke<T>("connect_self_hosted_room_node", {
        wsUrl: plan.wsUrl,
        roomId: plan.roomId,
        accessToken: plan.accessToken,
        securityPin,
      });
    }

    case "connect_self_hosted_room_node": {
      const rawUrl = String(args.wsUrl ?? "");
      const endpoints = normalizeBrowserRelayEndpoints(rawUrl);
      const roomId = String(args.roomId ?? "").trim();
      if (!roomId) throw new Error("Self-hosted relay room ID is required");
      const token = typeof args.accessToken === "string" ? args.accessToken.trim() : "";
      const securityPin = typeof args.securityPin === "string" ? args.securityPin : null;
      const dev = getOrCreateWebDeviceIdentity();
      const sess = loadWebAuthSession();
      const matchedNode = loadSelfHostedRelays().find(
        (n) => n.ws_url === endpoints.wsUrl || n.https_url === endpoints.httpsUrl
      );
      const wireMode: RelayLinkMode =
        matchedNode?.link_mode && matchedNode.link_mode !== "auto"
          ? matchedNode.link_mode
          : endpoints.enteredAsHttps
            ? "https_stream"
            : getWebTransportMode();
      const fullUrl =
        wireMode === "auto"
          ? `${endpoints.wsUrl}/v1/relay/${encodeURIComponent(roomId)}?role=controller&token=${encodeURIComponent(token)}`
          : `${endpoints.httpsUrl}/v1/relay-http/${encodeURIComponent(roomId)}?role=controller&token=${encodeURIComponent(token)}`;

      const connected = await callWorker<{
        view: ConnectedHostView;
        hostIdentityPubkeyHex: string | null;
        reconnectTicket: string | null;
      }>("connect", {
        attemptId: crypto.randomUUID(),
        wsUrl: fullUrl,
        viaRelay: true,
        transportKind: "self_hosted_relay" satisfies TransportPathKind,
        expectedHostId: null,
        pinnedHostPubkeyHex: null,
        clientName: dev.device_name,
        clientPlatform: "web",
        controllerDeviceId: dev.device_id,
        securityPin,
        accountToken: null,
        accountUserId: sess?.user_id ?? null,
        accountLease: sess?.lease ?? null,
        controllerSeed32: dev.controller_seed_32,
        reconnectTicket: null,
        mediaLaneCount: wireMode === "auto" ? 4 : 1,
        wireMode,
      });
      if (connected.hostIdentityPubkeyHex) {
        savePinnedHostPubkey(connected.view.host_id, connected.hostIdentityPubkeyHex);
      }
      const cleanRoomDigits = roomId.replace(/\s+/g, "");
      const isNumericPeer = /^\d{6,12}$/.test(cleanRoomDigits);
      await upsertWebBookmark({
        host_id: connected.view.host_id,
        host_name: connected.view.host_name,
        addr: isNumericPeer ? `peer:${cleanRoomDigits}` : fullUrl,
        security_pin: securityPin,
        ...(isNumericPeer ? { peer_code: cleanRoomDigits } : {}),
        updated_at_ms: Date.now(),
      });
      return connected.view as unknown as T;
    }

    case "connect_remote_host": {
      const rawAddr = String(args.addr ?? "").trim();
      const isHttpRelayUrl = rawAddr.includes("/v1/relay-http/");
      const isRelayUrl = rawAddr.includes("/v1/relay/") || isHttpRelayUrl;
      const wsUrl = isHttpRelayUrl ? rawAddr : assertBrowserCompatibleWsUrl(rawAddr);
      const wireMode: RelayLinkMode = isHttpRelayUrl
        ? getWebTransportMode() === "https_poll"
          ? "https_poll"
          : "https_stream"
        : isRelayUrl
          ? getWebTransportMode()
          : "auto";
      const securityPin =
        typeof args.securityPin === "string" && args.securityPin.trim()
          ? args.securityPin.trim()
          : null;
      const remember = args.remember !== false;
      const dev = getOrCreateWebDeviceIdentity();
      const sess = loadWebAuthSession();

      const connected = await callWorker<{
        view: ConnectedHostView;
        hostIdentityPubkeyHex: string | null;
        reconnectTicket: string | null;
      }>("connect", {
        attemptId: crypto.randomUUID(),
        wsUrl,
        viaRelay: isRelayUrl,
        transportKind: isRelayUrl
          ? ("self_hosted_relay" satisfies TransportPathKind)
          : ("direct_p2p" satisfies TransportPathKind),
        expectedHostId: null,
        pinnedHostPubkeyHex: null,
        clientName: dev.device_name,
        clientPlatform: "web",
        controllerDeviceId: dev.device_id,
        securityPin,
        accountToken: sess?.access_token ?? null,
        accountUserId: sess?.user_id ?? null,
        accountLease: sess?.lease ?? null,
        controllerSeed32: dev.controller_seed_32,
        reconnectTicket: null,
        mediaLaneCount: isRelayUrl ? 1 : 0,
        wireMode,
      });

      if (connected.hostIdentityPubkeyHex) {
        savePinnedHostPubkey(connected.view.host_id, connected.hostIdentityPubkeyHex);
      }
      if (remember) {
        await upsertWebBookmark({
          host_id: connected.view.host_id,
          host_name: connected.view.host_name,
          addr: wsUrl,
          security_pin: securityPin,
          updated_at_ms: Date.now(),
        });
      }
      return connected.view as unknown as T;
    }

    case "try_silent_upgrade_connection":
      return null as unknown as T;

    case "submit_pending_connect_auth": {
      await callWorker("submit_pending_auth", args);
      return undefined as unknown as T;
    }

    case "cancel_pending_connect_auth": {
      await callWorker("cancel_pending_auth", args);
      return undefined as unknown as T;
    }

    case "disconnect_remote_host": {
      await callWorker("disconnect", { hostId: args.hostId });
      return undefined as unknown as T;
    }

    case "list_connected_hosts": {
      return (await callWorker<ConnectedHostView[]>("list_connected_hosts")) as unknown as T;
    }

    case "list_saved_bookmarks": {
      return (await loadWebBookmarks()) as unknown as T;
    }

    case "remove_saved_bookmark": {
      return (await removeWebBookmark(
        args.hostId as string | null | undefined,
        args.addr as string | null | undefined
      )) as unknown as T;
    }

    case "update_saved_host_endpoints": {
      throw new Error(
        "ENDPOINTS_WEB_UNSUPPORTED: Managing direct host endpoints requires the KuKu Remote desktop or mobile app."
      );
    }

    case "reset_host_trust": {
      const hid = typeof args.hostId === "string" ? args.hostId.trim() : "";
      if (hid) resetPinnedHostIdentities(hid);
      return undefined as unknown as T;
    }

    case "scan_lan_hosts": {
      // Browser HTTPS sandbox cannot emit raw UDP 17588 broadcasts
      return [] as unknown as T;
    }

    case "reset_remote_network_stack": {
      if (typeof args.evictHostId === "string" && args.evictHostId) {
        await callWorker("disconnect", { hostId: args.evictHostId }).catch(() => {});
      }
      if (CLOUD_COMPILED_IN) {
        ensureSignalSocketConnected();
      }
      return true as unknown as T;
    }

    case "refresh_host_targets": {
      return (await callWorker<RemoteTargetSummary[]>("refresh_targets", args)) as unknown as T;
    }

    case "control_remote_target": {
      return (await callWorker<RemoteTargetSummary[]>("control_target", {
        hostId: args.hostId,
        targetId: args.targetId,
        targetAction: args.action,
        extra: args.extra,
      })) as unknown as T;
    }

    case "subscribe_remote_stream": {
      await callWorker("subscribe_stream", args);
      return undefined as unknown as T;
    }

    case "unsubscribe_remote_stream": {
      await callWorker("unsubscribe_stream", args);
      return undefined as unknown as T;
    }

    case "request_remote_keyframe": {
      const pkt = new Uint8Array(8);
      pkt[0] = 0x11;
      pkt[5] = 0x01;
      await callWorker("send_binary_input", { hostId: args.hostId, packet: pkt.buffer }, [
        pkt.buffer,
      ]);
      return undefined as unknown as T;
    }

    case "send_remote_video_ack": {
      const pkt = new Uint8Array(12);
      const dv = new DataView(pkt.buffer);
      pkt[0] = 0x11;
      dv.setUint32(1, Number(args.ackedSeq ?? 0) >>> 0, true);
      dv.setUint16(6, Number(args.renderDelayMs ?? 0) & 0xffff, true);
      dv.setUint16(8, Math.min(65535, Math.round(Number(args.rxKbps ?? 0) / 8)), true);
      dv.setUint16(10, Number(args.jitterMs ?? 0) & 0xffff, true);
      await callWorker("send_binary_input", { hostId: args.hostId, packet: pkt.buffer }, [
        pkt.buffer,
      ]);
      return undefined as unknown as T;
    }

    case "poll_remote_frame": {
      return (await callWorker<ArrayBuffer>("poll_frame", args)) as unknown as T;
    }

    case "poll_remote_live_meta": {
      return (await callWorker<RemoteSessionLiveMeta>("poll_live_meta", args)) as unknown as T;
    }

    case "set_remote_cursor_capture": {
      await callWorker("set_cursor_capture", args);
      return undefined as unknown as T;
    }

    case "release_remote_modifiers": {
      await callWorker("release_modifiers", args);
      return undefined as unknown as T;
    }

    case "set_remote_stream_quality": {
      const preset = (args.preset ?? "balanced") as Parameters<typeof resolveStreamQualityWire>[0];
      const yuv444 = typeof args.yuv444 === "boolean" ? args.yuv444 : null;
      const dataSaver = typeof args.dataSaver === "boolean" ? args.dataSaver : null;
      const resolved = resolveStreamQualityWire(
        preset,
        yuv444 !== null || dataSaver !== null ? { yuv444, dataSaver } : undefined
      );
      await callWorker("set_stream_quality", {
        hostId: args.hostId,
        targetId: args.targetId,
        preset: resolved.wirePreset,
        maxFps: args.maxFps ?? null,
        maxHeightPx: args.maxHeightPx ?? resolved.maxHeightPx,
        bitrateKbps: args.bitrateKbps ?? null,
        dynamicFps: args.dynamicFps ?? undefined,
        yuv444,
        ...(dataSaver !== null ? { dataSaver } : {}),
        ...(typeof args.preferredCodec === "string" && args.preferredCodec
          ? { preferredCodec: args.preferredCodec }
          : {}),
      });
      return undefined as unknown as T;
    }

    case "set_remote_hybrid_gfx_mode": {
      const res = await callWorker<{
        active_pipeline?: string;
        fallback_reason?: string | null;
      }>("set_hybrid_gfx_mode", args);
      return {
        active_pipeline: res?.active_pipeline ?? "classic_video",
        fallback_reason: res?.fallback_reason ?? null,
      } as unknown as T;
    }

    case "get_host_hybrid_gfx_policy":
      return false as unknown as T;

    case "set_host_hybrid_gfx_policy":
      return false as unknown as T;

    case "list_remote_display_modes": {
      return (await callWorker<RemoteDisplayModesView>("list_display_modes", args)) as unknown as T;
    }

    case "set_remote_display_resolution": {
      return (await callWorker<string>("set_display_resolution", args)) as unknown as T;
    }

    case "create_remote_virtual_display": {
      return (await callWorker<RemoteTargetSummary[]>("create_virtual_display", args)) as unknown as T;
    }

    case "remove_remote_virtual_display": {
      return (await callWorker<RemoteTargetSummary[]>("remove_virtual_display", args)) as unknown as T;
    }

    case "send_remote_key_combo": {
      return (await callWorker<string>("send_key_combo", args)) as unknown as T;
    }

    case "set_mic_uplink": {
      const raw = (await callWorker<Record<string, unknown>>("set_mic_uplink", {
        hostId: String(args.hostId ?? args.host_id ?? ""),
        targetId: String(args.targetId ?? args.target_id ?? "primary"),
        enabled: Boolean(args.enabled),
        sampleRateHz: Number(args.sampleRateHz ?? args.sample_rate_hz ?? 16000),
        mode: String(args.mode ?? "continuous"),
      })) ?? {};
      return {
        active: Boolean(raw.active ?? args.enabled),
        muted_by_host: Boolean(raw.muted_by_host),
        reason: typeof raw.reason === "string" ? raw.reason : null,
      } as unknown as T;
    }

    case "send_mic_uplink_frame": {
      const frame = args.frame;
      const bytes =
        frame instanceof Uint8Array
          ? frame
          : Array.isArray(frame)
            ? Uint8Array.from(frame.map((v) => Number(v) & 0xff))
            : null;
      if (bytes && bytes.byteLength >= 16) {
        const packet = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
        await callWorker(
          "send_mic_uplink_frame",
          {
            hostId: String(args.hostId ?? args.host_id ?? ""),
            packet,
          },
          [packet]
        );
      }
      return undefined as unknown as T;
    }

    case "get_host_mic_uplink_status":
    case "set_host_allow_mic_uplink":
    case "host_mute_mic_uplink":
      return {
        supported: false,
        allow_mic_uplink: false,
        active: false,
        muted_by_host: false,
        controller_name: null,
      } as unknown as T;

    case "host_power_control": {
      return (await callWorker<string>("host_power_control", args)) as unknown as T;
    }

    case "set_remote_auto_clipboard": {
      await callWorker("set_auto_clipboard", args);
      return undefined as unknown as T;
    }

    case "get_remote_clipboard": {
      return (await callWorker<string>("get_clipboard", args)) as unknown as T;
    }

    case "set_remote_clipboard": {
      await callWorker("set_clipboard", args);
      return undefined as unknown as T;
    }

    case "set_remote_clipboard_image": {
      await callWorker("set_clipboard_image", args);
      return undefined as unknown as T;
    }

    case "capture_target_thumbnail": {
      return (await callWorker<string>("capture_thumbnail", args)) as unknown as T;
    }

    case "capture_target_thumbnail_if_changed": {
      return (await callWorker("capture_thumbnail_if_changed", args)) as unknown as T;
    }

    case "list_remote_apps": {
      return (await callWorker<RemoteAppEntry[]>("list_apps", args)) as unknown as T;
    }

    case "launch_remote_app": {
      await callWorker("launch_app", args);
      return undefined as unknown as T;
    }

    case "inspect_local_package": {
      const path = String(args.path ?? "");
      const file = stagedBrowserFiles.get(path);
      if (!file) throw new Error("Local APK/APKS file handle expired; please re-select");
      const wasm = await getWasm();
      const bytes = new Uint8Array(await file.arrayBuffer());
      return wasm.inspectApkBytes(bytes, file.name, path) as unknown as T;
    }

    case "install_local_package_to_remote": {
      return (await streamUploadStagedFile(
        String(args.hostId ?? ""),
        String(args.targetId ?? ""),
        String(args.packagePath ?? ""),
        {
          autoLaunch: args.autoLaunch !== false,
          transferKind: "package",
          destDir: null,
        }
      )) as unknown as T;
    }

    case "push_local_file_to_remote": {
      return (await streamUploadStagedFile(
        String(args.hostId ?? ""),
        String(args.targetId ?? ""),
        String(args.filePath ?? ""),
        {
          autoLaunch: false,
          transferKind: "file",
          destDir: typeof args.destDir === "string" ? args.destDir : null,
        }
      )) as unknown as T;
    }

    case "list_local_files": {
      const entries = Array.from(stagedBrowserFiles.entries()).map(([vpath, f]) => ({
        name: f.name,
        path: vpath,
        is_dir: false,
        size_bytes: f.size,
        modified_ms: f.lastModified || Date.now(),
      }));
      return {
        target_id: "browser-local",
        current_path: "browser://staged-files",
        parent_path: null,
        entries,
      } satisfies RemoteFilesListing as unknown as T;
    }

    case "create_local_dir":
      throw new Error("PERMISSION_DENIED: browser sandbox does not create local folders");

    case "delete_local_file": {
      stagedBrowserFiles.delete(String(args.path ?? ""));
      return undefined as unknown as T;
    }

    case "list_remote_files": {
      return (await callWorker<RemoteFilesListing>("list_files", args)) as unknown as T;
    }

    case "create_remote_dir": {
      await callWorker("create_dir", args);
      return undefined as unknown as T;
    }

    case "delete_remote_file": {
      await callWorker("delete_file", args);
      return undefined as unknown as T;
    }

    case "pull_remote_file_to_local": {
      return (await pullRemoteFileToBrowserDownload(
        String(args.hostId ?? ""),
        String(args.targetId ?? ""),
        String(args.remotePath ?? "")
      )) as unknown as T;
    }

    case "check_remote_terminal_environment": {
      return (await callWorker<TerminalEnvironmentView>("check_terminal_env", args)) as unknown as T;
    }

    case "verify_remote_terminal_access": {
      return (await callWorker<TerminalAccessVerifyView>(
        "verify_terminal_access",
        args
      )) as unknown as T;
    }

    case "open_remote_local_terminal_co_view": {
      return (await callWorker<string>("open_local_terminal_coview", args)) as unknown as T;
    }

    case "list_remote_terminals": {
      return (await callWorker<RemoteTerminalSummary[]>("list_terminals", args)) as unknown as T;
    }

    case "open_remote_terminal": {
      return (await callWorker<RemoteTerminalAttachedView>("open_terminal", args)) as unknown as T;
    }

    case "attach_remote_terminal": {
      return (await callWorker<RemoteTerminalAttachedView>("attach_terminal", args)) as unknown as T;
    }

    case "detach_remote_terminal": {
      return (await callWorker<RemoteTerminalSummary[]>("detach_terminal", args)) as unknown as T;
    }

    case "rename_remote_terminal": {
      return (await callWorker<RemoteTerminalSummary[]>("rename_terminal", args)) as unknown as T;
    }

    case "close_remote_terminal": {
      return (await callWorker<RemoteTerminalSummary[]>("close_terminal", args)) as unknown as T;
    }

    case "write_remote_terminal": {
      await callWorker("write_terminal", args);
      return undefined as unknown as T;
    }

    case "resize_remote_terminal": {
      await callWorker("resize_terminal", args);
      return undefined as unknown as T;
    }

    case "signal_remote_terminal": {
      await callWorker("signal_terminal", args);
      return undefined as unknown as T;
    }

    case "poll_remote_terminal_output": {
      return (await callWorker<RemoteTerminalPollView>("poll_terminal", args)) as unknown as T;
    }

    case "exec_remote_command": {
      return (await callWorker<ExecCommandOutcome>("exec_command", args)) as unknown as T;
    }

    case "get_remote_system_telemetry": {
      return (await callWorker<RemoteSystemTelemetry>("get_system_telemetry", args)) as unknown as T;
    }

    case "list_builtin_keymap_presets": {
      return BUILTIN_KEYMAPS.map((k) => k.summary) as unknown as T;
    }

    case "get_builtin_keymap_profile": {
      const presetId = String(args.presetId ?? "");
      const pkg = String(args.packageName ?? "*");
      const found = BUILTIN_KEYMAPS.find((k) => k.summary.id === presetId) ?? BUILTIN_KEYMAPS[0];
      return { ...found.profile, package_name: pkg } as unknown as T;
    }

    case "send_remote_pointer": {
      const buf = new ArrayBuffer(11);
      const dv = new DataView(buf);
      dv.setUint8(0, 0x06); // OP_INPUT_POINTER_MOUSE
      dv.setUint8(1, args.relative ? 1 : 0);
      dv.setUint8(2, Number(args.buttons ?? 0) & 0xff);
      dv.setInt32(3, Number(args.xOrDx ?? 0) | 0, true);
      dv.setInt32(7, Number(args.yOrDy ?? 0) | 0, true);
      await callWorker("send_binary_input", { hostId: args.hostId, packet: buf }, [buf]);
      return undefined as unknown as T;
    }

    case "send_remote_wheel": {
      const cleanPhase = Number(args.phaseFlags ?? 0) & 0xff;
      const buf = new ArrayBuffer(cleanPhase !== 0 ? 11 : 10);
      const dv = new DataView(buf);
      dv.setUint8(0, 0x07); // OP_INPUT_WHEEL_SCROLL
      dv.setUint8(1, args.lineUnits ? 1 : 0);
      dv.setFloat32(2, Number(args.dx ?? 0), true);
      dv.setFloat32(6, Number(args.dy ?? 0), true);
      if (cleanPhase !== 0) {
        dv.setUint8(10, cleanPhase);
      }
      await callWorker("send_binary_input", { hostId: args.hostId, packet: buf }, [buf]);
      return undefined as unknown as T;
    }

    case "send_remote_trackpad_gesture": {
      const buf = new ArrayBuffer(11);
      const dv = new DataView(buf);
      dv.setUint8(0, 0x0b); // OP_INPUT_TRACKPAD_GESTURE
      dv.setUint8(1, Number(args.kind ?? 0) & 0xff);
      dv.setUint8(2, Number(args.phase ?? 0) & 0xff);
      dv.setFloat32(3, Number(args.value ?? 0), true);
      dv.setFloat32(7, Number(args.auxValue ?? 0), true);
      await callWorker("send_binary_input", { hostId: args.hostId, packet: buf }, [buf]);
      return undefined as unknown as T;
    }

    case "send_remote_hid_key": {
      const cleanLocks = Number(args.lockFlags ?? 0) & 0xff;
      const buf = new ArrayBuffer(cleanLocks !== 0 ? 6 : 5);
      const dv = new DataView(buf);
      dv.setUint8(0, 0x02); // OP_INPUT_HID_KEY
      dv.setUint16(1, Number(args.usbHidUsage ?? 0) & 0xffff, true);
      dv.setUint8(3, args.pressed ? 1 : 0);
      dv.setUint8(4, Number(args.modifiers ?? 0) & 0xff);
      if (cleanLocks !== 0) {
        dv.setUint8(5, cleanLocks);
      }
      await callWorker("send_binary_input", { hostId: args.hostId, packet: buf }, [buf]);
      return undefined as unknown as T;
    }

    case "send_remote_multitouch": {
      const slots = (Array.isArray(args.slots) ? args.slots : []) as Array<{
        slot: number;
        pressure: number;
        tracking_id: number;
        x: number;
        y: number;
      }>;
      if (slots.length > 0 && slots.length <= 16) {
        const buf = new ArrayBuffer(1 + slots.length * 16);
        const u8 = new Uint8Array(buf);
        const dv = new DataView(buf);
        u8[0] = 0x01; // OP_INPUT_MULTITOUCH
        const flags = args.normalized ? 0x01 : 0x00;
        for (let i = 0; i < slots.length; i++) {
          const s = slots[i];
          const off = 1 + i * 16;
          u8[off] = s.slot & 0xff;
          u8[off + 1] = flags;
          dv.setUint16(off + 2, s.pressure & 0xffff, true);
          dv.setInt32(off + 4, s.tracking_id | 0, true);
          dv.setUint32(off + 8, s.x >>> 0, true);
          dv.setUint32(off + 12, s.y >>> 0, true);
        }
        await callWorker("send_binary_input", { hostId: args.hostId, packet: buf }, [buf]);
      }
      return undefined as unknown as T;
    }

    case "send_remote_nav": {
      const codeMap: Record<string, number> = {
        back: 1,
        home: 2,
        recents: 3,
        vol_up: 4,
        vol_down: 5,
        rotate: 6,
        wake: 7,
        lock: 8,
      };
      const code = codeMap[String(args.nav ?? "")];
      if (code) {
        const pkt = new Uint8Array([0x03, code]);
        await callWorker("send_binary_input", { hostId: args.hostId, packet: pkt.buffer }, [
          pkt.buffer,
        ]);
      }
      return undefined as unknown as T;
    }

    case "send_remote_gamepad": {
      const buf = new ArrayBuffer(17);
      const dv = new DataView(buf);
      dv.setUint8(0, 0x05); // OP_INPUT_GAMEPAD
      dv.setUint32(1, Number(args.buttons ?? 0) >>> 0, true);
      dv.setInt16(5, Number(args.lx ?? 0) | 0, true);
      dv.setInt16(7, Number(args.ly ?? 0) | 0, true);
      dv.setInt16(9, Number(args.rx ?? 0) | 0, true);
      dv.setInt16(11, Number(args.ry ?? 0) | 0, true);
      dv.setUint16(13, Number(args.lt ?? 0) & 0xffff, true);
      dv.setUint16(15, Number(args.rt ?? 0) & 0xffff, true);
      await callWorker("send_binary_input", { hostId: args.hostId, packet: buf }, [buf]);
      return undefined as unknown as T;
    }

    case "get_gamepad_host_capabilities": {
      return {
        supported: false,
        virtual_gamepad_slots: 0,
        backend: "web_controller",
        driver_ready: false,
      } as unknown as T;
    }

    case "poll_local_native_gamepad": {
      return {
        connected: false,
        name: "",
        vendor_id: 0,
        product_id: 0,
        buttons: 0,
        lx: 0,
        ly: 0,
        rx: 0,
        ry: 0,
        lt: 0,
        rt: 0,
      } as unknown as T;
    }

    case "get_gamepad_driver_install_status":
    case "install_local_gamepad_driver": {
      return {
        state: "unsupported",
        progress_pct: 0,
        downloaded_bytes: 0,
        total_bytes: 0,
        driver_ready: false,
        backend: "web_controller",
        message: "web_controller_only",
      } as unknown as T;
    }

    case "prompt_remote_gamepad_driver_install": {
      const reply = await callWorker<Record<string, unknown>>("call_rpc", {
        hostId: args.hostId,
        request: {
          method: "prompt_gamepad_driver_install",
          params: {
            controller_name: args.controllerName ?? null,
          },
        },
        timeoutSecs: 15,
      });
      return {
        status: String(reply?.status ?? "prompted"),
        driver_ready: Boolean(reply?.driver_ready),
        backend: String(reply?.backend ?? ""),
        detail: String(reply?.detail ?? ""),
      } as unknown as T;
    }

    case "send_remote_text": {
      const utf8 = new TextEncoder().encode(String(args.text ?? ""));
      if (utf8.byteLength > 0 && utf8.byteLength <= 65535) {
        const pkt = new Uint8Array(3 + utf8.byteLength);
        pkt[0] = 0x04; // OP_INPUT_TEXT_COMMIT
        pkt[1] = utf8.byteLength & 0xff;
        pkt[2] = (utf8.byteLength >> 8) & 0xff;
        pkt.set(utf8, 3);
        await callWorker("send_binary_input", { hostId: args.hostId, packet: pkt.buffer }, [
          pkt.buffer,
        ]);
      }
      return undefined as unknown as T;
    }

    case "send_remote_domain_event": {
      const hostId = String(args.hostId ?? "");
      const ev = args.event as InputDomainEvent;
      if (ev && ev.kind === "tap") {
        const buf = new ArrayBuffer(17);
        const u8 = new Uint8Array(buf);
        const dv = new DataView(buf);
        u8[0] = 0x01; // OP_INPUT_MULTITOUCH
        u8[1] = ev.slot & 0xff;
        u8[2] = 0x01; // normalized
        dv.setUint16(3, ev.pressed ? 1000 : 0, true);
        dv.setInt32(5, ev.pressed ? ev.slot : -1, true);
        dv.setUint32(9, Math.round(Math.max(0, Math.min(1, ev.x_norm)) * 65535), true);
        dv.setUint32(13, Math.round(Math.max(0, Math.min(1, ev.y_norm)) * 65535), true);
        await callWorker("send_binary_input", { hostId, packet: buf }, [buf]);
      }
      return undefined as unknown as T;
    }

    case "fetch_app_changelogs":
    case "fetch_official_announcements":
    case "lookup_app_feedback_tickets":
    case "list_cloud_official_keymap_plans":
    case "list_cloud_user_keymap_plans":
      return [] as unknown as T;

    case "get_diagnostic_log_snapshot": {
      const maxLines = Number(args.maxLines ?? 250);
      const warnOnly = Boolean(args.warnOnly);
      const lines = warnOnly
        ? diagLines.filter((l) => l.includes("[WARN]") || l.includes("[ERROR]"))
        : diagLines;
      const sliced = lines.slice(-maxLines);
      return {
        log_text: sliced.join("\n"),
        total_lines: diagLines.length,
        warn_error_count: diagLines.filter(
          (l) => l.includes("[WARN]") || l.includes("[ERROR]")
        ).length,
        log_file_path: "browser://memory/kuku-web-diag.log",
      } satisfies DiagnosticLogSnapshot as unknown as T;
    }

    case "clear_diagnostic_logs": {
      diagLines.length = 0;
      return undefined as unknown as T;
    }

    case "export_remote_host_diagnostic_logs_zip": {
      return (await exportRemoteHostDiagnosticLogsZip(
        String(args.hostId ?? ""),
        args.includeCrashReports !== false
      )) as unknown as T;
    }

    case "fetch_remote_host_diagnostic_log_summary": {
      return (await fetchRemoteHostDiagnosticLogSummary(
        String(args.hostId ?? ""),
        typeof args.maxLines === "number" ? args.maxLines : 250
      )) as unknown as T;
    }

    case "get_pending_crash_report":
    case "record_frontend_fatal_error":
    case "take_pending_launch_uri":
      return null as unknown as T;

    case "take_pending_package_paths":
    case "get_mcp_control_states":
    case "get_mcp_audit_recent":
    case "list_trusted_controllers":
    case "list_security_audit_logs":
      return [] as unknown as T;

    case "submit_anonymous_crash_report":
      return {
        accepted: true,
        crash_id: `web-${Date.now()}`,
        fingerprint: "web",
      } satisfies AnonymousCrashReportResponse as unknown as T;

    case "dismiss_pending_crash_report":
      return undefined as unknown as T;

    case "get_agent_host_status":
    case "set_agent_host_preferences":
    case "set_agent_security_options":
    case "set_agent_terminal_and_mcp_options":
    case "stop_all_agent_sessions":
    case "disconnect_active_agent_sessions": {
      const dev = getOrCreateWebDeviceIdentity();
      return {
        ...UNSUPPORTED_AGENT_STATUS,
        host_id: dev.device_id,
        host_name: dev.device_name,
      } satisfies AgentHostStatusView as unknown as T;
    }

    case "set_local_device_name": {
      const updated = updateWebDeviceName(args.deviceName as string | null);
      return {
        ...UNSUPPORTED_AGENT_STATUS,
        host_id: updated.device_id,
        host_name: updated.device_name,
      } satisfies AgentHostStatusView as unknown as T;
    }

    case "get_host_totp_status":
      return {
        enabled: false,
        mode: "off",
        pending_setup: false,
        recovery_codes_remaining: 0,
        require_totp_for_trusted: false,
        require_totp_even_with_piv: false,
        require_totp_for_same_account: false,
      } satisfies HostTotpStatusView as unknown as T;

    case "setup_host_totp":
    case "confirm_host_totp":
    case "disable_host_totp":
    case "regenerate_host_totp_recovery":
    case "set_host_totp_policy":
      throw new Error("Local host TOTP is only supported on native host runtimes");

    case "get_desktop_permissions":
      return {
        supported: false,
        platform: "web",
        screen_capture_granted: false,
        input_control_granted: false,
      } satisfies DesktopPermissionStatus as unknown as T;

    case "get_mcp_gateway_status":
      return {
        running: false,
        port: 0,
        http_url: "",
        protocol_version: "2025-03-26",
        tool_count: 0,
        allow_agent_operate: false,
        stdio_config_json: "",
        http_config_json: "",
      } satisfies RemoteMcpGatewayStatus as unknown as T;

    case "set_mcp_human_pause":
      return {
        host_id: String(args.hostId ?? ""),
        mode: "view",
        paused: Boolean(args.paused),
        holder: "human",
        epoch: 0,
      } satisfies RemoteMcpControlState as unknown as T;

    case "get_macos_prelogin_status":
      return {
        supported: false,
        service_installed: false,
        filevault_active: false,
        authrestart_supported: false,
      } satisfies MacosPreloginStatus as unknown as T;

    case "get_keep_awake_status":
    case "set_keep_awake_preferences":
      return {
        supported: false,
        enabled: false,
        active: false,
        prevent_lid_sleep: false,
        lid_sleep_supported: false,
        only_on_ac_power: false,
        on_ac_power: null,
        paused_on_battery: false,
        platform: "web",
        method: "idle",
        detail: "web controller runtime",
      } satisfies KeepAwakeStatus as unknown as T;

    case "get_windows_prelogin_status":
      return {
        supported: false,
        service_installed: false,
        service_running: false,
        sas_enabled: false,
      } satisfies WindowsPreloginStatus as unknown as T;

    case "get_linux_prelogin_status":
    case "install_linux_prelogin_service":
    case "uninstall_linux_prelogin_service":
    case "set_linux_prefer_drm_capture":
      return {
        supported: false,
        service_installed: false,
        service_running: false,
        helper_connected: false,
        drm_capable: false,
        active_crtc_count: 0,
        uinput_ready: false,
        active_display_manager: null,
        nvidia_modeset_ok: null,
        prefer_drm_capture: Boolean(args.enabled),
        is_appimage: false,
        detail: null,
      } satisfies LinuxPreloginStatus as unknown as T;

    case "set_linux_close_portal_on_idle": {
      const dev = getOrCreateWebDeviceIdentity();
      return {
        ...UNSUPPORTED_AGENT_STATUS,
        host_id: dev.device_id,
        host_name: dev.device_name,
        linux_close_portal_on_idle: Boolean(args.enabled),
      } satisfies AgentHostStatusView as unknown as T;
    }

    case "set_native_system_key_capture":
      return false as unknown as T;

    case "reset_linux_wayland_portal_token":
      return {
        supported: false,
        platform: "web",
        screen_capture_granted: false,
        input_control_granted: false,
      } as unknown as T;

    case "get_virtual_display_host_status":
      return {
        supported: false,
        platform: "web",
        driver_installed: false,
        driver_active: false,
        driver_name: "",
        os_compatible: false,
        os_build: 0,
        iddcx_present: false,
        preferred_gpu: "",
        physical_display_count: 0,
        virtual_display_count: 0,
        basic_display_only: false,
        headless_takeover_active: false,
        headless_auto_enabled: false,
        can_silent_install: false,
        status_code: "unsupported",
        detail: "",
      } as unknown as T;

    case "force_official_update_check":
    case "check_app_update":
      return {
        current_version: WEB_APP_VERSION,
        latest_version: WEB_APP_VERSION,
        has_update: false,
        product: "kuku-remote",
        platform_slot: "web",
        file_name: "",
        file_size_bytes: 0,
        sha256: "",
        download_url: "",
        published_at: new Date().toISOString().slice(0, 10),
        update_mode: "none",
      } satisfies AppUpdateCheckView as unknown as T;

    case "check_remote_host_update":
      return {
        host_id: String(args.hostId ?? ""),
        current_version: WEB_APP_VERSION,
        latest_version: null,
        update_mode: "none",
        stage: "unsupported",
        percent: 0,
        file_size_bytes: 0,
        changelog: null,
        detail: "Unsupported in Web Controller mode",
      } as unknown as T;

    case "sync_dynamic_network_profile":
      throw new Error(CLOUD_DISABLED_ERROR);

    case "get_dynamic_network_profile": {
      return {
        revision: 1,
        profile_label: "web-wss-default",
        updated_at_ms: Date.now(),
        enable_ipv6_direct: false,
        enable_cgnat_direct: false,
        enable_stun_discovery: false,
        stun_servers: [],
        stun_timeout_ms: 0,
        enable_udp_hole_punch: false,
        enable_tcp_simul_open: false,
        force_relay_only: true,
        lan_probe_timeout_ms: 0,
        wan_probe_timeout_ms: 0,
        lan_head_start_ms: 0,
        ipv6_head_start_ms: 0,
        wan_ipv4_head_start_ms: 0,
        relay_p2p_tiebreak_ms: 0,
        enable_krp_udp_lan: false,
        enable_krp_udp_wan: false,
        enable_relay_udp: false,
        fec_enabled: false,
        wan_max_inflight_kb: 512,
        lan_default_fps: 60,
        wan_p2p_default_fps: 60,
        relay_default_fps: 60,
        lan_auto_bitrate_kbps: 50000,
        wan_p2p_auto_bitrate_kbps: 24000,
        relay_auto_bitrate_kbps: 10000,
        wan_max_height_px: 1440,
        relay_max_height_px: 1440,
        multi_viewer_fps_cap: 60,
        win_prefer_hw_mft: true,
      } satisfies DynamicNetworkProfile as unknown as T;
    }

    case "open_external_url": {
      const url = String(args.url ?? "");
      if (url && typeof window !== "undefined") {
        window.open(url, "_blank", "noopener,noreferrer");
      }
      return undefined as unknown as T;
    }

    case "read_local_clipboard_text": {
      if (typeof navigator !== "undefined" && navigator.clipboard?.readText) {
        return (await navigator.clipboard.readText()) as unknown as T;
      }
      return "" as unknown as T;
    }

    case "write_local_clipboard_text": {
      const txt = String(args.text ?? "");
      webClipboardState.lastText = txt;
      webClipboardState.seq += 1;
      webClipboardState.updatedAtMs = Date.now();
      if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(txt);
      }
      return undefined as unknown as T;
    }

    case "check_mobile_biometric":
    case "authenticate_mobile_biometric":
    case "ensure_mobile_camera_permission":
    case "set_android_auto_pip_state":
      return false as unknown as T;

    case "enter_android_pip_mode":
      return { entered: false, permission_required: false, supported: false } as unknown as T;

    case "set_remote_host_cursor_hidden":
      return (args.hidden ? "unsupported_web" : "ok") as unknown as T;

    case "set_mobile_screen_orientation":
      return {
        supported: false,
        orientation: String(args.orientation ?? "auto"),
      } as unknown as T;

    case "set_mobile_immersive_system_bars":
      return {
        supported: false,
        immersive: Boolean(args.immersive),
      } as unknown as T;

    case "expand_local_drop_paths":
      return [] as unknown as T;

    case "read_local_clipboard_bundle": {
      ensureWebClipboardListeners();
      const suppressEcho = Boolean(args.suppressEcho);
      const suppressHostId = String(args.suppressHostId ?? "").trim();
      let text = "";
      if (typeof navigator !== "undefined" && navigator.clipboard?.readText) {
        try {
          text = await navigator.clipboard.readText();
        } catch {
          text = "";
        }
      }
      let imagePngBase64: string | null = null;
      let imageSha256: string | null = null;
      if (
        !text &&
        typeof navigator !== "undefined" &&
        navigator.clipboard?.read
      ) {
        try {
          const items = await navigator.clipboard.read();
          for (const item of items) {
            if (item.types.includes("image/png")) {
              const blob = await item.getType("image/png");
              if (blob.size > 0 && blob.size <= 4 * 1024 * 1024) {
                const bytes = new Uint8Array(await blob.arrayBuffer());
                if (
                  bytes.length >= 8 &&
                  bytes[0] === 0x89 &&
                  bytes[1] === 0x50 &&
                  bytes[2] === 0x4e &&
                  bytes[3] === 0x47
                ) {
                  imagePngBase64 = uint8ToBase64Web(bytes);
                  imageSha256 = await sha256HexBytesWeb(bytes);
                }
              }
              break;
            }
          }
        } catch {
          imagePngBase64 = null;
        }
      }
      if (text && text !== webClipboardState.lastText) {
        if (webClipboardState.initialized) {
          webClipboardState.seq += 1;
          webClipboardState.updatedAtMs = Date.now();
        } else {
          webClipboardState.initialized = true;
          webClipboardState.seq = 1;
        }
        webClipboardState.lastText = text;
        webClipboardState.lastImageSha256 = "";
      } else if (
        !text &&
        imageSha256 &&
        imageSha256 !== webClipboardState.lastImageSha256
      ) {
        if (webClipboardState.initialized) {
          webClipboardState.seq += 1;
          webClipboardState.updatedAtMs = Date.now();
        } else {
          webClipboardState.initialized = true;
          webClipboardState.seq = 1;
        }
        webClipboardState.lastText = "";
        webClipboardState.lastImageSha256 = imageSha256;
      } else if (!webClipboardState.initialized) {
        webClipboardState.initialized = true;
        webClipboardState.lastText = text;
        webClipboardState.lastImageSha256 = imageSha256 ?? "";
      }
      const updatedAtMs = webClipboardState.updatedAtMs;
      const ageMs = updatedAtMs > 0 ? Math.max(0, Date.now() - updatedAtMs) : null;
      const isEchoSuppressed =
        suppressEcho &&
        !text &&
        Boolean(imagePngBase64) &&
        webClipboardState.seq > 0 &&
        webClipboardState.seq === webClipboardState.suppressedSeq &&
        (!suppressHostId ||
          !webClipboardState.suppressedHostId ||
          suppressHostId === webClipboardState.suppressedHostId);
      if (isEchoSuppressed) {
        return {
          kind: "empty",
          text: "",
          files: [],
          seq: webClipboardState.seq,
          updated_at_ms: updatedAtMs,
          age_ms: ageMs,
        } as unknown as T;
      }
      return {
        kind: text ? "text" : imagePngBase64 ? "image" : "empty",
        text,
        files: [],
        seq: webClipboardState.seq,
        updated_at_ms: updatedAtMs,
        age_ms: ageMs,
        image_png_base64: imagePngBase64,
        image_sha256: imageSha256,
      } as unknown as T;
    }

    case "write_local_clipboard_files":
      return { written: 0, seq: 0 } as unknown as T;

    case "write_local_clipboard_image": {
      const b64 = String(args.imagePngBase64 ?? args.image_png_base64 ?? "")
        .replace(/\s+/g, "");
      const sourceHostId = String(args.sourceHostId ?? args.source_host_id ?? "").trim();
      if (
        !b64 ||
        typeof navigator === "undefined" ||
        !navigator.clipboard?.write ||
        typeof ClipboardItem === "undefined"
      ) {
        return { written: 0, seq: webClipboardState.seq, image_sha256: null } as unknown as T;
      }
      try {
        const bin = atob(b64);
        if (bin.length === 0 || bin.length > 4 * 1024 * 1024) {
          return { written: 0, seq: webClipboardState.seq, image_sha256: null } as unknown as T;
        }
        const bytes = new Uint8Array(bin.length);
        for (let i = 0; i < bin.length; i += 1) {
          bytes[i] = bin.charCodeAt(i);
        }
        const imageSha256 = await sha256HexBytesWeb(bytes);
        if (
          imageSha256 &&
          webClipboardState.seq > 0 &&
          webClipboardState.seq === webClipboardState.suppressedSeq &&
          webClipboardState.suppressedImageSha256 === imageSha256
        ) {
          return {
            written: 0,
            seq: webClipboardState.seq,
            image_sha256: imageSha256,
          } as unknown as T;
        }
        const blob = new Blob([bytes], { type: "image/png" });
        await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
        webClipboardState.initialized = true;
        webClipboardState.lastText = "";
        webClipboardState.lastImageSha256 = imageSha256 ?? "";
        webClipboardState.seq += 1;
        webClipboardState.updatedAtMs = Date.now();
        webClipboardState.suppressedSeq = webClipboardState.seq;
        webClipboardState.suppressedImageSha256 = imageSha256 ?? "";
        webClipboardState.suppressedHostId = sourceHostId;
        return {
          written: 1,
          seq: webClipboardState.seq,
          image_sha256: imageSha256,
        } as unknown as T;
      } catch {
        return { written: 0, seq: webClipboardState.seq, image_sha256: null } as unknown as T;
      }
    }

    case "get_remote_clipboard_bundle": {
      const hostId = String(args.hostId ?? "");
      const targetId = String(args.targetId ?? "display-0");
      if (!hostId) {
        return { kind: "empty", text: "", files: [], seq: 0 } as unknown as T;
      }
      return (await callWorker("get_clipboard_bundle", { hostId, targetId })) as unknown as T;
    }

    case "stage_remote_clipboard_files":
      return "" as unknown as T;

    case "sync_remote_clipboard_files_to_local":
    case "pull_remote_drag_files_to_local":
      return { stagedPaths: [], totalBytes: 0, seq: 0 } as unknown as T;

    case "resolve_remote_drop_target":
      return {
        targetKind: "fallback",
        targetDir: null,
        displayLabel: "",
        preferClipboardPaste: false,
      } as unknown as T;

    case "inspect_remote_active_drag":
      return { active: false, files: [], seq: 0 } as unknown as T;

    // Reject multi-window Tauri calls so `App.tsx` cleanly transitions in-tab (`setActiveSection("stage" | "settings")`)
    case "open_vm_remote_window":
    case "open_settings_window":
    case "open_standalone_remote_window":
      throw new Error("web_inline_navigation");

    case "get_network_proxy_settings":
    case "set_network_proxy_settings":
      return {
        mode: "system",
        customUrl: "",
        controlPlaneOnly: true,
        bypassHosts: "",
        detectedSystemProxy: null,
      } as unknown as T;

    case "test_network_proxy":
      return {
        ok: false,
        latencyMs: 0,
        httpStatus: null,
        connectTunnelOk: null,
        effectiveProxyDisplay: null,
        error: "Network proxy settings are managed by your browser in Web Controller mode.",
      } as unknown as T;

    case "show_main_app_window":
    case "close_current_remote_window":
      return undefined as unknown as T;

    case "list_port_mapping_rules":
    case "list_ephemeral_tunnels":
    case "reconcile_host_port_mappings":
    case "reorder_port_mapping_rules":
      return [] as unknown as T;

    case "export_port_mapping_sync_snapshot":
      return {
        rules: [],
        deleted_ids: {},
        updated_at_ms: 0,
      } satisfies PortMappingSyncSnapshot as unknown as T;

    case "merge_port_mapping_rules_from_cloud":
      return {
        snapshot: (args.snapshot as PortMappingSyncSnapshot | undefined) ?? {
          rules: [],
          deleted_ids: {},
          updated_at_ms: 0,
        },
        changedLocal: false,
      } as unknown as T;

    case "upsert_port_mapping_rule":
    case "delete_port_mapping_rule":
    case "toggle_port_mapping_rule":
    case "probe_port_mapping_target":
    case "pick_free_local_port":
    case "close_ephemeral_tunnel":
    case "set_agent_port_mapping_options":
      throw new Error(
        "PORT_MAPPING_WEB_UNSUPPORTED: Port mapping requires the KuKu Remote desktop or mobile app."
      );

    default:
      pushWebDiag("WARN", `Unhandled webInvoke command: ${cmd}`);
      throw new Error(`Unsupported command in Web Controller mode (${cmd})`);
  }
}

const MAX_REMOTE_DIAG_ZIP_BYTES = 2 * 1024 * 1024;
const MAX_REMOTE_DIAG_ZIP_BASE64_LEN = 2_796_204;

function sanitizeRemoteDiagZipFileName(raw: unknown): string {
  const s = typeof raw === "string" ? raw : "";
  const base = s.split(/[\\/]/).pop() ?? "";
  let cleaned = base.replace(/[^A-Za-z0-9._-]/g, "_").replace(/^[._-]+/, "");
  if (!cleaned) {
    cleaned = "kuku-host-diag.zip";
  }
  if (!cleaned.toLowerCase().endsWith(".zip")) {
    cleaned = `${cleaned}.zip`;
  }
  if (cleaned.length > 120) {
    cleaned = `${cleaned.slice(0, 116)}.zip`;
  }
  return cleaned;
}

export async function exportRemoteHostDiagnosticLogsZip(
  hostId: string,
  includeCrashReports = true
): Promise<ExportedDiagnosticZip> {
  const bundle = (await callWorker("export_remote_host_diagnostic_logs_zip", {
    hostId,
    includeCrashReports,
  })) as Record<string, unknown>;

  const zipBase64 = typeof bundle?.zip_base64 === "string" ? bundle.zip_base64.trim() : "";
  if (!zipBase64) {
    throw new Error("diag_export_invalid_base64: missing diagnostic zip payload");
  }
  if (zipBase64.length > MAX_REMOTE_DIAG_ZIP_BASE64_LEN) {
    throw new Error(
      `diag_export_too_large: base64 payload exceeds ${MAX_REMOTE_DIAG_ZIP_BASE64_LEN} chars`
    );
  }

  let bytes: Uint8Array;
  try {
    bytes = base64ToBytes(zipBase64);
  } catch {
    throw new Error("diag_export_invalid_base64: failed to decode diagnostic zip payload");
  }

  if (bytes.byteLength > MAX_REMOTE_DIAG_ZIP_BYTES) {
    throw new Error(
      `diag_export_too_large: decoded archive exceeds ${MAX_REMOTE_DIAG_ZIP_BYTES} bytes`
    );
  }
  if (
    bytes.byteLength < 4 ||
    bytes[0] !== 0x50 ||
    bytes[1] !== 0x4b ||
    bytes[2] !== 0x03 ||
    bytes[3] !== 0x04
  ) {
    throw new Error("diag_export_invalid_zip: decoded archive does not start with PK\\x03\\x04");
  }

  const fileName = sanitizeRemoteDiagZipFileName(bundle.file_name);

  if (typeof document !== "undefined") {
    const cleanAb = bytes.buffer.slice(
      bytes.byteOffset,
      bytes.byteOffset + bytes.byteLength
    ) as ArrayBuffer;
    const blob = new Blob([cleanAb], { type: "application/zip" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = fileName;
    a.style.display = "none";
    document.body.appendChild(a);
    a.click();
    setTimeout(() => {
      URL.revokeObjectURL(url);
      a.remove();
    }, 1000);
  }

  return {
    zip_path: fileName,
    file_name: fileName,
    size_bytes: bytes.byteLength,
    entries_count: typeof bundle.entries_count === "number" ? bundle.entries_count : 0,
    host_id: hostId,
    host_version: typeof bundle.host_version === "string" ? bundle.host_version : undefined,
    host_os: typeof bundle.host_os === "string" ? bundle.host_os : undefined,
    host_arch: typeof bundle.host_arch === "string" ? bundle.host_arch : undefined,
  };
}

export async function fetchRemoteHostDiagnosticLogSummary(
  hostId: string,
  maxLines = 250
): Promise<RemoteHostDiagnosticLogSummary> {
  const bundle = (await callWorker("export_remote_host_diagnostic_logs_zip", {
    hostId,
    includeCrashReports: false,
  })) as Record<string, unknown>;

  const zipBase64 = typeof bundle?.zip_base64 === "string" ? bundle.zip_base64.trim() : "";
  if (!zipBase64) {
    throw new Error("diag_export_invalid_base64: missing diagnostic zip payload");
  }
  if (zipBase64.length > MAX_REMOTE_DIAG_ZIP_BASE64_LEN) {
    throw new Error(
      `diag_export_too_large: base64 payload exceeds ${MAX_REMOTE_DIAG_ZIP_BASE64_LEN} chars`
    );
  }
  let bytes: Uint8Array;
  try {
    bytes = base64ToBytes(zipBase64);
  } catch {
    throw new Error("diag_export_invalid_base64: failed to decode diagnostic zip payload");
  }
  return extractRemoteDiagSummaryFromZipBytes(
    hostId,
    {
      host_version: typeof bundle.host_version === "string" ? bundle.host_version : undefined,
      host_os: typeof bundle.host_os === "string" ? bundle.host_os : undefined,
      host_arch: typeof bundle.host_arch === "string" ? bundle.host_arch : undefined,
    },
    bytes,
    maxLines
  );
}

export type { HotUiBootDescriptor };
