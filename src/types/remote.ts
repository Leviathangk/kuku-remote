export type AndroidApkFlavor = "controller" | "agent" | "full";
export type StreamQualityPreset =
  | "auto"
  | "p720"
  | "p1080"
  | "p15k"
  | "p2k"
  | "p3k"
  | "p4k"
  | "original"
  | "ultra"
  | "balanced"
  | "smooth"
  | "low"
  | "ultra_low";

export interface ResolveStreamQualityOptions {
  forceNative1To1?: boolean;
  isRelay?: boolean;
  isSelfHostedRelay?: boolean;
  isLan?: boolean;
  isMobile?: boolean;
  hwDecodeMaxHeightCapPx?: number | null;
  dataSaver?: boolean | null;
  yuv444?: boolean | null;
  viewerPhysicalShortPx?: number;
  viewerPhysicalLongPx?: number;
  stageViewportShortPx?: number | null;
  stageViewportLongPx?: number | null;
  targetWidthPx?: number;
  targetHeightPx?: number;
  minAutoShortPx?: number;
}

const AUTO_RES_TIERS = [720, 1080, 1260, 1440, 1800, 2160, 2880, 4320] as const;
const MOBILE_HW_DECODE_MAX_PIXELS = 3840 * 2160;
const MOBILE_HW_DECODE_MAX_SHORT_PX = 2160;
const MOBILE_HW_DECODE_MAX_WIDTH_PX = 4096;

function quantizeAutoShortPx(demandPx: number, maxPx: number): number {
  const clamped = Math.max(720, Math.min(maxPx, Math.round(demandPx)));
  for (const tier of AUTO_RES_TIERS) {
    if (tier >= clamped && tier <= maxPx) {
      return tier;
    }
  }
  return Math.max(720, Math.min(4320, maxPx));
}

function resolveMobileSafeMaxHeightPx(
  tw: number,
  th: number,
  viewerPhysicalShortPx: number
): number {
  const pixelSafeMaxH = Math.floor(
    Math.sqrt(MOBILE_HW_DECODE_MAX_PIXELS * (th / tw))
  );
  const widthSafeMaxH = Math.floor(MOBILE_HW_DECODE_MAX_WIDTH_PX * (th / tw));
  const hwSafeCeiling = Math.max(
    720,
    Math.min(MOBILE_HW_DECODE_MAX_SHORT_PX, pixelSafeMaxH, widthSafeMaxH)
  );
  const mobileTarget =
    viewerPhysicalShortPx > 1440
      ? Math.min(hwSafeCeiling, quantizeAutoShortPx(viewerPhysicalShortPx, hwSafeCeiling))
      : Math.min(1440, hwSafeCeiling);
  return Math.max(720, Math.min(hwSafeCeiling, mobileTarget) & ~1);
}

function clampWithHardCap(
  maxHeightPx: number | null,
  capPx: number | null
): number | null {
  if (capPx === null) return maxHeightPx;
  return maxHeightPx === null ? capPx : Math.min(maxHeightPx, capPx);
}

export function resolveStreamQualityWire(
  preset: StreamQualityPreset,
  options?: ResolveStreamQualityOptions
): {
  wirePreset: "auto" | "smooth" | "balanced" | "ultra" | "original";
  maxHeightPx: number | null;
} {
  const rawHwCap = options?.hwDecodeMaxHeightCapPx;
  const runtimeHwCapPx =
    typeof rawHwCap === "number" && Number.isFinite(rawHwCap) && rawHwCap >= 720
      ? Math.round(rawHwCap)
      : null;

  switch (preset) {
    case "p720":
    case "smooth":
    case "low":
    case "ultra_low":
      return { wirePreset: "smooth", maxHeightPx: clampWithHardCap(720, runtimeHwCapPx) };
    case "p1080":
    case "balanced":
      return { wirePreset: "balanced", maxHeightPx: clampWithHardCap(1080, runtimeHwCapPx) };
    case "p15k":
      return { wirePreset: "balanced", maxHeightPx: clampWithHardCap(1260, runtimeHwCapPx) };
    case "p2k":
      return { wirePreset: "ultra", maxHeightPx: clampWithHardCap(1440, runtimeHwCapPx) };
    case "p3k":
      return { wirePreset: "ultra", maxHeightPx: clampWithHardCap(1800, runtimeHwCapPx) };
    case "p4k":
    case "ultra":
      return { wirePreset: "ultra", maxHeightPx: clampWithHardCap(2160, runtimeHwCapPx) };
    case "original":
      return { wirePreset: "original", maxHeightPx: clampWithHardCap(null, runtimeHwCapPx) };
    case "auto":
    default: {
      const tw = options?.targetWidthPx ?? 0;
      const th = options?.targetHeightPx ?? 0;
      const hostShort = tw > 0 && th > 0 ? Math.min(tw, th) : 0;
      const hostLong = tw > 0 && th > 0 ? Math.max(tw, th) : 0;
      const explicitViewerShort =
        typeof options?.viewerPhysicalShortPx === "number" &&
        Number.isFinite(options.viewerPhysicalShortPx) &&
        options.viewerPhysicalShortPx > 0
          ? options.viewerPhysicalShortPx
          : 0;
      const fallbackViewerShort =
        explicitViewerShort > 0
          ? explicitViewerShort
          : typeof window !== "undefined" && window.screen
            ? Math.min(window.screen.width || 0, window.screen.height || 0) *
              Math.max(1, window.devicePixelRatio || 1)
            : 0;
      const viewerPhysicalShortPx =
        Number.isFinite(fallbackViewerShort) && fallbackViewerShort > 0
          ? fallbackViewerShort
          : 0;

      // Mobile hardware decoders (Android MediaCodec / iOS VideoToolbox) commonly cap at
      // H.264/HEVC Level 5.2 (3840x2160 = 8.29M px). Even over LAN or pinch-zoom 1:1,
      // pushing Level 6.0 hosts (e.g. 3840x2560 = 9.83M px) hangs mobile hardware decoders.
      const mobileSafeCapPx =
        options?.isMobile === true &&
        tw > 0 &&
        th > 0 &&
        (tw * th > MOBILE_HW_DECODE_MAX_PIXELS || hostShort > MOBILE_HW_DECODE_MAX_SHORT_PX)
          ? resolveMobileSafeMaxHeightPx(tw, th, viewerPhysicalShortPx)
          : null;
      const effectiveHardCapPx = clampWithHardCap(mobileSafeCapPx, runtimeHwCapPx);

      if (options?.dataSaver === true) {
        return { wirePreset: "auto", maxHeightPx: clampWithHardCap(1080, effectiveHardCapPx) };
      }
      if (options?.forceNative1To1) {
        return { wirePreset: "auto", maxHeightPx: effectiveHardCapPx };
      }
      if (options?.isLan === true) {
        return { wirePreset: "auto", maxHeightPx: effectiveHardCapPx };
      }
      const rawVpShort =
        options?.stageViewportShortPx && options.stageViewportShortPx > 0
          ? options.stageViewportShortPx
          : viewerPhysicalShortPx;
      const rawVpLong =
        options?.stageViewportLongPx && options.stageViewportLongPx > 0
          ? options.stageViewportLongPx
          : options?.viewerPhysicalLongPx ?? 0;
      const vpShort = Number.isFinite(rawVpShort) && rawVpShort > 0 ? rawVpShort : 0;
      const vpLong = Number.isFinite(rawVpLong) && rawVpLong > 0 ? rawVpLong : 0;
      const minShort =
        typeof options?.minAutoShortPx === "number" &&
        Number.isFinite(options.minAutoShortPx) &&
        options.minAutoShortPx > 0
          ? Math.round(options.minAutoShortPx)
          : 0;

      // Viewport × Host native 2D balancing:
      // - 2K host (1440p) + 2K window (>= 86% of 1440p) -> 1440p crisp 1:1 immediately even over relay.
      // - 4K host (2160p) + 2K window (1440p) -> 1440p (avoids wasting bitrate/encode on unseen pixels).
      // - Desktop host >=1080p on >=1080p viewer display -> never downscale below 1080p just for a small window.
      if (hostShort > 0 && vpShort > 0) {
        const cappedHostShort = Math.min(4320, hostShort);
        const scale =
          vpLong > 0 && hostLong > 0
            ? Math.min(1, vpShort / hostShort, vpLong / hostLong)
            : Math.min(1, vpShort / hostShort);
        const rawFittedShort = Math.round(hostShort * scale);
        const fittedShort =
          viewerPhysicalShortPx >= 1080 && cappedHostShort >= 1080
            ? Math.min(cappedHostShort, Math.max(1080, rawFittedShort))
            : rawFittedShort;
        const demandShort = Math.max(fittedShort, minShort);
        if (demandShort >= Math.round(cappedHostShort * 0.86)) {
          const resolved = cappedHostShort >= hostShort ? null : cappedHostShort;
          return {
            wirePreset: "auto",
            maxHeightPx: clampWithHardCap(resolved, effectiveHardCapPx),
          };
        }
        const quantized = quantizeAutoShortPx(demandShort, cappedHostShort);
        const resolved = quantized >= hostShort ? null : quantized;
        return {
          wirePreset: "auto",
          maxHeightPx: clampWithHardCap(resolved, effectiveHardCapPx),
        };
      }
      if (vpShort > 0 || minShort > 0) {
        const fallbackDemand = Math.max(1080, vpShort, minShort);
        return {
          wirePreset: "auto",
          maxHeightPx: clampWithHardCap(
            quantizeAutoShortPx(fallbackDemand, 4320),
            effectiveHardCapPx
          ),
        };
      }
      return { wirePreset: "auto", maxHeightPx: effectiveHardCapPx };
    }
  }
}
export interface PipelineDiagnostics {
  captureMs: number;
  encodeMs: number;
  pacerMs: number;
  decodeMs: number;
  fecActive: boolean;
  fecRecovered: number;
  sessionState: "connected" | "degraded" | "still";
}

export interface RemoteSessionLiveMeta {
  cursor_css: string;
  cursor_visible: boolean;
  clipboard_seq: number;
  clipboard_text: string | null;
  live_rtt_ms?: number;
  udp_active?: boolean;
  transport_kind?: TransportPathKind;
  addr?: string;
  is_lan?: boolean;
  direct_network?: DirectNetwork | null;
  effective_encryption_mode?: DirectCipherMode | null;
  local_nic_hash?: number;
  capture_ms?: number;
  encode_ms?: number;
  pacer_ms?: number;
  decode_ms?: number;
  fec_active?: boolean;
  fec_recovered?: number;
  quality_tier?: number;
  session_state?: "connected" | "degraded" | "still" | string;
  targets_hash?: number;
  latest_frame_seq?: number;
  last_pong_age_ms?: number;
  tcp_video_frames_rx?: number;
}
export type RemoteNodeKind =
  | "kuku_vm_instance"
  | "android_device"
  | "windows_desktop"
  | "mac_os_desktop"
  | "linux_desktop"
  | "linux_server"
  | "harmony_os_mobile"
  | "harmony_os_desktop"
  | "unknown";

export interface EntitlementPolicy {
  plan_id: string;
  badge_label: string;
  max_bound_nodes: number;
  max_concurrent_streams: number;
  max_lan_fps: number;
  max_wan_height_px: number;
  max_wan_fps: number;
  max_stream_bitrate_kbps: number;
  relay_rate_limit_kbps: number;
  max_desktop_shortcuts: number | null;
  max_apk_upload_mb: number;
  allow_cross_device_sync: boolean;
  allow_self_hosted_relay?: boolean;
}

export type TransportPathKind = "direct_p2p" | "official_relay" | "self_hosted_relay";

export function isRelayTransportKind(kind?: TransportPathKind | string | null): boolean {
  return kind === "official_relay" || kind === "self_hosted_relay";
}

export function isMeteredRelayTransportKind(kind?: TransportPathKind | string | null): boolean {
  return kind === "official_relay";
}

export type DirectNetwork = "lan" | "routed_lan" | "overlay" | "wan" | "other";

export type RelayLinkMode = "auto" | "https_stream" | "https_poll";

export type RelayConnectionMode = "auto" | "relay_only";

export const OFFICIAL_RELAY_OVERRIDE_ID = "__official__";

export const SELF_HOSTED_FALLBACK_CONSENT_PREFIX =
  "SELF_HOSTED_RELAY_FALLBACK_CONSENT_REQUIRED";

export interface OfficialRelayNodeCert {
  node_id: string;
  display_name: string;
  region: string;
  ws_url: string;
  https_url?: string | null;
  supports_http_tunnel?: boolean;
  tls_enabled?: boolean;
  pool_kind?: "official_managed" | "community_contributed" | string;
  pool_tier?: "premium" | "standard" | "onboarding" | string;
  max_parallel_lanes?: number;
  node_pubkey_hex: string;
  issued_at_ms: number;
  expires_at_ms: number;
  signature_hex: string;
}

export interface SelfHostedRelayNode {
  id: string;
  name: string;
  ws_url: string;
  https_url?: string | null;
  connection_mode?: RelayConnectionMode | null;
  link_mode?: RelayLinkMode | null;
  access_token?: string | null;
  server_pubkey_hex?: string | null;
  updated_at_ms?: number;
}

export type ConnectionRouteMode = "p2p_first" | "force_relay";

export type RelayTransportMode = "auto" | "tcp_ws_only";

export type DeviceRouteModeOverride = "inherit" | "p2p_first" | "force_relay";

export type DeviceEndpointKind = "lan" | "overlay" | "ipv6" | "wan" | "custom";

export interface DeviceEndpointCandidate {
  /** Canonical dial string (e.g. `192.168.1.10:17582`, `[2408::1]:17582`, or hostname). */
  addr: string;
  /** Clean display string (default port stripped when redundant; custom port kept). */
  displayAddr: string;
  kind: DeviceEndpointKind;
  isActive?: boolean;
  isCustom?: boolean;
}

export interface DirectEndpointProbeResult {
  addr: string;
  reachable: boolean;
  rtt_ms: number | null;
  error?: string | null;
}

export interface BossKeyStatusView {
  enabled: boolean;
  shortcut: string;
  registered: boolean;
  hidden: boolean;
  muteAudio: boolean;
  hideTray: boolean;
  errorCode?: string | null;
  backend: string;
}

export type DirectCipherMode = "full" | "weak" | "none";

export interface UiPreferencesView {
  language?: string | null;
  theme?: string | null;
  prefer_official_relay_only?: boolean;
  keep_connection_on_stage_exit?: boolean;
  mobile_auto_pip_on_background?: boolean;
  preferred_self_hosted_relay_id?: string | null;
  relay_sync_enabled?: boolean;
  relay_sync_include_keys?: boolean;
  boss_key_enabled?: boolean;
  boss_key_shortcut?: string;
  boss_key_mute_audio?: boolean;
  boss_key_hide_tray?: boolean;
  hide_dock_when_in_tray?: boolean;
  connection_route_mode?: ConnectionRouteMode | string;
  relay_transport_mode?: RelayTransportMode | string;
  relay_disable_dscp?: boolean;
  direct_encryption_mode?: DirectCipherMode | string;
  allow_wan_p2p_unencrypted?: boolean;
  host_min_direct_encryption_mode?: DirectCipherMode | string;
  clipboard_file_sync_enabled?: boolean;
  experimental_hybrid_gfx?: boolean;
  hybrid_gfx_max_patch_kbps?: number;
  update_channel?: "stable" | "dev" | string;
  update_prompt_mode?: "normal" | "quiet" | string;
  auto_update_enabled?: boolean;
}

export type NetworkProxyMode = "system" | "custom" | "direct";

export interface NetworkProxySettingsView {
  mode: NetworkProxyMode;
  customUrl: string;
  controlPlaneOnly: boolean;
  bypassHosts: string;
  detectedSystemProxy?: string | null;
}

export interface NetworkProxyTestResult {
  ok: boolean;
  latencyMs: number;
  httpStatus?: number | null;
  connectTunnelOk?: boolean | null;
  effectiveProxyDisplay?: string | null;
  error?: string | null;
}

export interface SelfHostedRelayProbeResult {
  reachable: boolean;
  rtt_ms?: number | null;
  server_version?: string | null;
  protocol_version?: number | null;
  relay_mode?: string | null;
  server_pubkey_hex?: string | null;
  pubkey_verified: boolean;
  observed_ip?: string | null;
}

export interface PrivateCloudStatusView {
  enabled: boolean;
  ws_url: string;
  has_key: boolean;
  peer_code: string;
  device_id: string;
  relay_node_id?: string | null;
  node_name?: string | null;
  connection_state?: string;
  last_error?: string | null;
  server_version?: string | null;
  server_pubkey_hex?: string | null;
  pubkey_pinned?: boolean;
  rtt_ms?: number | null;
  mobile_controller_only?: boolean;
}

export interface BuildFlavorInfo {
  app_version?: string;
  flavor: AndroidApkFlavor;
  application_id: string;
  supports_controller_ui: boolean;
  supports_agent_target: boolean;
  supports_cloud?: boolean;
  supports_trackpad_gestures?: boolean;
  os_platform: string;
  cpu_arch?: string;
  policy: EntitlementPolicy;
  is_community_build?: boolean;
}

export interface AccountSessionView {
  signed_in: boolean;
  email: string | null;
  display_name: string | null;
  avatar?: string | null;
  client_prefs_json?: string | null;
  cloud_url?: string | null;
  device_id?: string;
  policy: EntitlementPolicy;
  cloud_online?: boolean;
  cloud_error?: string | null;
  trust_mode?: "trusted" | "temporary" | string;
  temp_idle_timeout_mins?: number;
}

export interface PublicOAuthProviderBrief {
  provider_code: string;
  display_name: string;
  icon_url: string;
  owner_scope?: string | null;
  shared?: boolean;
}

export interface OAuthIdentityBinding {
  provider_code: string;
  provider_name?: string;
  provider_subject: string;
  provider_email?: string | null;
  provider_username?: string | null;
  provider_avatar_url?: string | null;
  bound_at_ms: number;
}

export interface OAuthIdentitiesSnapshot {
  providers: PublicOAuthProviderBrief[];
  bindings: OAuthIdentityBinding[];
  has_password: boolean;
  email?: string | null;
  is_oauth_relay_email?: boolean;
  email_otp_required?: boolean;
  totp_enabled?: boolean;
}

export interface SendAccountEmailChangeCodeResult {
  ok: boolean;
  message: string;
  target_email: string;
  expires_in_secs: number;
  resend_after_secs: number;
  smtp_otp_required: boolean;
}

export interface ChangeAccountEmailResult {
  ok: boolean;
  email: string;
  has_password: boolean;
  is_oauth_relay_email: boolean;
}

export function isOAuthRelayEmail(email?: string | null): boolean {
  const normalized = (email ?? "").trim().toLowerCase();
  return (
    normalized.endsWith("@oauth.kukuvm.local") ||
    normalized.endsWith("@privaterelay.linux.do")
  );
}

export interface OAuthBindStartResult {
  authorize_url: string;
  state: string;
  expires_in_secs: number;
}

export interface OAuthBindStatusResult {
  status: "pending" | "success" | "error";
  provider?: string | null;
  error?: string | null;
}

export interface CloudAuthContextView {
  allowMemberLogin: boolean;
  allowMemberRegister: boolean;
  allowOauthRegister?: boolean;
  requireEmailCodeForRegister: boolean;
  enableEmailCodeLogin: boolean;
  requireCaptchaForEmailCode: boolean;
  allowedRegistrationEmailDomains: string[];
  smtpConfigured: boolean;
  turnstileEnabled: boolean;
  turnstileSiteKey: string;
  turnstileRequireOnRegister: boolean;
  turnstileRequireOnLogin: boolean;
  turnstileRequireOnEmailCode: boolean;
  turnstileEmbedUrl: string;
}

export interface CloudAuthCaptchaView {
  captchaId: string;
  svgDataUri: string;
  expiresInSecs: number;
}

export interface SendAuthEmailCodeResult {
  sent: boolean;
  targetEmail: string;
  cooldownSecs: number;
  expiresInSecs: number;
}

export interface AppSsoChallengeView {
  ticket_id: string;
  verification_code: string;
  authorize_url: string;
  control_origin: string;
  expires_at_ms: number;
  status: "pending" | "approved" | "expired" | "cancelled" | string;
  approved_email: string | null;
  approved_name: string | null;
  trust_mode: string;
  idle_timeout_mins: number;
  session: AccountSessionView | null;
  oauth_providers: PublicOAuthProviderBrief[];
}

export interface DesktopQrLoginChallengeView {
  qr_id: string;
  qr_uri: string;
  expires_at_ms: number;
  status: "pending" | "scanned" | "confirmed" | "expired" | string;
  scanner_email: string | null;
  scanner_name: string | null;
  trust_mode: string;
  idle_timeout_mins: number;
  session: AccountSessionView | null;
  lan_only?: boolean;
  cloud_error?: string | null;
}

export interface ScannedQrLoginInfo {
  qr_uri: string;
  qr_id: string;
  desktop_device_id: string;
  desktop_name: string;
  os_platform: string;
  lan_addrs: string[];
  cloud_qr_id?: string | null;
  cloud_url: string;
}

export interface DeviceEnrollTokenView {
  enroll_token: string;
  expires_at_ms: number;
  preset_name?: string | null;
  allow_mcp: boolean;
}

export interface PendingControlApprovalView {
  request_id: string;
  client_name: string;
  client_platform: string;
  peer_addr: string;
  is_self_hosted: boolean;
  expires_at_ms: number;
}

export interface MeshNodeSummary {
  device_id: string;
  user_id: string;
  display_name: string;
  os_platform: string;
  node_kind: RemoteNodeKind;
  apk_flavor?: AndroidApkFlavor | null;
  public_key_hex?: string | null;
  online: boolean;
  krp_port: number;
  lan_addrs: string[];
  wan_addrs?: string[];
  wol_enabled?: boolean;
  wol_macs?: string[];
  wol_broadcast_addrs?: string[];
  requires_pin: boolean;
  targets: RemoteTargetSummary[];
  last_seen_ms: number;
}

export interface WakeRemoteDeviceResult {
  target_device_id: string;
  normalized_macs: string[];
  local_packets_sent: number;
  peer_forwarded_count: number;
  dispatched_peer_ids: string[];
  cloud_error?: string | null;
  tun_active?: boolean;
}

export interface AndroidTargetCapabilities {
  silent_apk_install: boolean;
  split_apks_install: boolean;
  launch_package: boolean;
  supports_root_su: boolean;
  supports_vm_lifecycle: boolean;
  supports_vm_hardware_ctl: boolean;
  supports_amoled_blackout_keepawake: boolean;
}

export interface DesktopTargetCapabilities {
  monitor_count: number;
  supports_session_lock: boolean;
  supports_uac_elevation: boolean;
  is_virtual?: boolean;
  supports_virtual_display?: boolean;
  supports_hide_host_cursor?: boolean;
  virtual_display_ready?: boolean | null;
  supports_power_control?: boolean;
  supports_multi_display_streams?: boolean;
}

export interface LocalDropExpandedFile {
  localPath: string;
  relativePath: string;
  fileName: string;
  sizeBytes: number;
  isDir?: boolean;
}

export interface ResolvedRemoteDropTarget {
  targetKind: string;
  targetDir: string | null;
  displayLabel: string;
  preferClipboardPaste: boolean;
}

export interface RemoteActiveDragBundle {
  active: boolean;
  files: RemoteClipboardFileItem[];
  seq: number;
}

export interface LocalClipboardFileItem {
  localPath: string;
  name: string;
  sizeBytes: number;
  isDir: boolean;
}

export interface LocalClipboardBundle {
  kind: "files" | "text" | "image" | "empty";
  text: string;
  files: LocalClipboardFileItem[];
  seq: number;
  updatedAtMs?: number;
  ageMs?: number | null;
  imagePngBase64?: string | null;
  imageSha256?: string | null;
}

export interface RemoteClipboardFileItem {
  name: string;
  remotePath: string;
  sizeBytes: number;
  isDir: boolean;
}

export interface RemoteClipboardBundle {
  kind: string;
  text: string;
  files: RemoteClipboardFileItem[];
  seq: number;
  updatedAtMs?: number;
  ageMs?: number | null;
  imagePngBase64?: string | null;
  imageSha256?: string | null;
}

export interface RemoteClipboardSyncedFiles {
  stagedPaths: string[];
  totalBytes: number;
  seq: number;
}

export interface KnownUserPaths {
  home: string;
  desktop: string;
  downloads: string;
  documents?: string | null;
  temp: string;
}

export interface TerminalTargetCapabilities {
  pty_backend: string;
  available_shells: string[];
  default_shell: string;
  supports_session_persistence: boolean;
  supports_exec_command: boolean;
  supports_loopback_tunnel: boolean;
  filesystem_scope: string;
  mux_available?: boolean;
  mux_version?: string | null;
  supports_local_co_view?: boolean;
  supports_tcp_tunnel?: boolean;
  tcp_tunnel_scope?: string;
  known_paths?: KnownUserPaths | null;
}

export interface TerminalEnvironmentView {
  target_id: string;
  ready: boolean;
  mux_backend: string;
  mux_version?: string | null;
  available_shells: string[];
  default_shell: string;
  user_logged_in: boolean;
  screen_locked: boolean;
  access_verified: boolean;
  supports_local_co_view: boolean;
  os_platform: string;
  hint?: string | null;
}

export interface TerminalAccessVerifyView {
  target_id: string;
  verified: boolean;
  attempts_used: number;
  max_attempts: number;
  message: string;
}

export interface McpTargetCapabilities {
  mcp_allowed: boolean;
  allow_terminal_exec: boolean;
  allow_file_read: boolean;
  allow_file_write: boolean;
  allow_screen_capture: boolean;
  allow_gui_input: boolean;
  supports_input_ack?: boolean;
  supports_a11y_tree?: boolean;
  supports_system_lock?: boolean;
  supports_unlock_channel?: boolean;
  supports_action_sequence?: boolean;
  missing_permissions_hint?: string | null;
}

export interface RemoteTerminalSummary {
  term_id: string;
  custom_title?: string | null;
  osc_title: string;
  shell: string;
  foreground_cmd: string;
  cwd: string;
  pid: number;
  cols: number;
  rows: number;
  state: "running_task" | "idle_shell" | "exited" | string;
  exit_code?: number | null;
  current_offset: number;
  bell_pending: boolean;
  created_at_ms: number;
  attached_viewers: number;
}

export interface RemoteTerminalAttachedView {
  summary: RemoteTerminalSummary;
  term_num: number;
  hydrate_mode: "delta" | "vt_snapshot" | string;
  payload_base64: string;
}

export interface RemoteTerminalPollView {
  data_base64: string;
  latest_offset?: number | null;
  exit_code?: number | null;
  exit_reason?: string | null;
}

export interface ExecCommandOutcome {
  exit_code?: number | null;
  timed_out: boolean;
  stdout: string;
  stderr: string;
  truncated: boolean;
  duration_ms: number;
}

export interface RemoteSystemTelemetry {
  os_name: string;
  arch: string;
  hostname: string;
  uptime_secs: number;
  cpu_cores: number;
  cpu_usage_pct: number;
  mem_total_bytes: number;
  mem_used_bytes: number;
  disk_total_bytes: number;
  disk_free_bytes: number;
  active_terminals: number;
  screen_locked: boolean;
  net_rx_bps?: number | null;
  net_tx_bps?: number | null;
  disk_label?: string | null;
}

export interface FrameWsTicketView {
  port: number;
  ticket: string;
}

export interface DesktopPermissionStatus {
  supported: boolean;
  platform: string;
  screen_capture_granted: boolean;
  input_control_granted: boolean;
  is_elevated?: boolean;
  service_bridge_ready?: boolean;
  firewall_ready?: boolean;
  virtual_display_ready?: boolean;
  session_type?: string | null;
  permission_hint?: string | null;
  capture_backend?: string | null;
  input_backend?: string | null;
  wayland_restore_token_saved?: boolean | null;
  portal_session_active?: boolean | null;
  macos_bundle_path?: string | null;
  macos_app_translocated?: boolean;
  macos_outside_applications?: boolean;
}

export interface PortMappingTargetCapabilities {
  supported: boolean;
  scope: string;
  supports_probe?: boolean;
  supports_socks5_via_tcp?: boolean;
  max_concurrent_streams?: number;
  guest_blocked?: boolean;
}

export interface GamepadHostCapabilities {
  supported: boolean;
  virtual_gamepad_slots: number;
  backend: string;
  driver_ready: boolean;
  driver_download_url?: string | null;
}

export interface GamepadDriverInstallStatus {
  state: "idle" | "downloading" | "verifying" | "installing" | "installed" | "error" | "unsupported";
  progress_pct: number;
  downloaded_bytes: number;
  total_bytes: number;
  driver_ready: boolean;
  backend: string;
  message: string;
  installer_path?: string | null;
}

export interface GamepadDriverInstallPromptEvent {
  session_id?: string;
  controller_name: string;
  backend: string;
  driver_version: string;
  installer_size_bytes: number;
  download_url: string;
}

export interface RemoteGamepadDriverPromptResult {
  status: "already_installed" | "prompted" | "unsupported" | string;
  driver_ready: boolean;
  backend: string;
  detail: string;
}

export interface LocalGamepadSnapshot {
  connected: boolean;
  name: string;
  vendor_id: number;
  product_id: number;
  buttons: number;
  lx: number;
  ly: number;
  rx: number;
  ry: number;
  lt: number;
  rt: number;
}

export interface TargetCapabilities {
  node_kind: RemoteNodeKind;
  media: {
    codecs: string[];
    supports_yuv444: boolean;
    supports_audio_capture: boolean;
    max_refresh_rate: number;
    supports_mic_uplink?: boolean;
    mic_uplink_codecs?: string[];
    mic_sample_rates?: number[];
    supports_hybrid_gfx_v1?: boolean;
    supports_pure_tile_lite?: boolean;
  };
  input: {
    multitouch_slots: number;
    hid_keyboard: boolean;
    gamepad: boolean;
    relative_mouse: boolean;
    cursor_shape_sync: boolean;
    trackpad_gestures?: boolean;
    virtual_gamepad_slots?: number;
    gamepad_backend?: string | null;
  };
  transfer: {
    clipboard_sync: boolean;
    chunked_file_transfer: boolean;
  };
  android: AndroidTargetCapabilities | null;
  desktop?: DesktopTargetCapabilities | null;
  terminal?: TerminalTargetCapabilities | null;
  mcp?: McpTargetCapabilities | null;
  port_mapping?: PortMappingTargetCapabilities | null;
}

export interface RemoteTargetSummary {
  id: string;
  name: string;
  status: string;
  resolution: [number, number];
  refresh_rate: number;
  android_api: number | null;
  capabilities: TargetCapabilities;
  battery_percent?: number | null;
}

export type RemoteHostUpdateMode = "none" | "ui_hot" | "core_silent" | "full_installer";

export interface RemoteHostUpdateStatus {
  host_id: string;
  current_version: string;
  latest_version?: string | null;
  update_mode: RemoteHostUpdateMode;
  stage: string;
  percent: number;
  file_size_bytes: number;
  changelog?: string | null;
  detail: string;
}

export interface RemoteHostUpdatingHandoffEvent {
  host_id: string;
  new_version: string;
  estimated_handoff_ms: number;
  handoff_token: string;
  preferred_endpoints: string[];
  monitor_id: string;
}

export interface ConnectedHostView {
  host_id: string;
  host_name: string;
  host_platform: string;
  addr: string;
  connected: boolean;
  transport_kind: TransportPathKind;
  rtt_ms: number;
  policy: EntitlementPolicy;
  targets: RemoteTargetSummary[];
  host_app_version?: string | null;
  supports_remote_ota?: boolean;
  is_lan?: boolean;
  direct_network?: DirectNetwork | null;
  effective_encryption_mode?: DirectCipherMode | null;
}

export interface DiscoveredPeer {
  addr: string;
  beacon: {
    protocol_version: number;
    host_id: string;
    host_name: string;
    platform: string;
    krp_port: number;
    requires_pin: boolean;
    target_count: number;
    running_count: number;
    candidate_addrs?: string[];
  };
}

export type SavedHostEndpointScope = "local_lan" | "overlay_mesh" | "custom";

export interface SavedHostEndpoint {
  addr: string;
  scope: SavedHostEndpointScope;
  last_ok_ms?: number;
}

export interface SavedHostBookmark {
  host_id: string;
  host_name: string;
  addr: string;
  security_pin?: string | null;
  peer_code?: string | null;
  updated_at_ms?: number;
  endpoints?: SavedHostEndpoint[];
}

export interface PortMappingDeviceOption {
  id: string;
  name: string;
  online: boolean;
  connected: boolean;
  platformKind?: string;
  supportsPortMapping?: boolean;
  guestBlocked?: boolean;
}

export interface PortMappingPrefillRequest {
  deviceId?: string;
  targetPort?: number;
  name?: string;
}

/**
 * Returns `true` ONLY for desktop hosts that support capture-excluded privacy blackout
 * (Windows `WDA_EXCLUDEFROMCAPTURE` / macOS `sharingType = .none` / desktop virtual curtain).
 * Explicitly returns `false` for Android, iOS, KuKuVM, HarmonyOS mobile, and headless Linux servers
 * where a screen blackout overlay would black out the remote capture stream itself.
 */
export function supportsCaptureExcludedPrivacyBlackout(
  target: RemoteTargetSummary | null | undefined,
  host?: ConnectedHostView | null | undefined
): boolean {
  const nk = (target?.capabilities?.node_kind ?? "") as string;
  if (
    nk === "android_device" ||
    nk === "android_vm" ||
    nk === "kuku_vm_instance" ||
    nk === "ios_device" ||
    nk === "harmony_device" ||
    nk === "harmony_os_mobile" ||
    nk === "linux_server"
  ) {
    return false;
  }
  const plat = (host?.host_platform ?? "").toLowerCase();
  if (
    plat.includes("android") ||
    plat.includes("ios") ||
    plat.includes("iphone") ||
    plat.includes("ipad") ||
    plat.includes("harmony") ||
    plat.includes("ohos")
  ) {
    return false;
  }
  if (
    nk === "windows_desktop" ||
    nk === "mac_os_desktop" ||
    nk === "macos_desktop" ||
    nk === "linux_desktop" ||
    nk === "harmony_os_desktop"
  ) {
    return true;
  }
  const isDesktopPlatform =
    Boolean(target?.capabilities?.desktop) ||
    plat.includes("win") ||
    plat.includes("mac") ||
    plat.includes("darwin") ||
    plat.includes("linux");
  if (!isDesktopPlatform) {
    return false;
  }
  if (target?.capabilities?.android?.supports_amoled_blackout_keepawake === true) {
    return true;
  }
  return Boolean(target?.capabilities?.desktop);
}

export function extractBookmarkPeerCode(
  bookmark: Pick<SavedHostBookmark, "peer_code" | "addr">
): string | null {
  const rawPeer = (bookmark.peer_code ?? "").replace(/\s+/g, "").trim();
  if (/^\d{6,12}$/.test(rawPeer)) {
    return rawPeer;
  }
  const addr = (bookmark.addr ?? "").trim();
  if (addr.startsWith("peer:")) {
    const fromAddr = addr.slice(5).replace(/\s+/g, "").trim();
    if (/^\d{6,12}$/.test(fromAddr)) {
      return fromAddr;
    }
  }
  return null;
}

export function formatPeerCodeDigits(raw?: string | null): string {
  const clean = (raw ?? "").replace(/\s+/g, "").trim();
  if (!clean) return "";
  return clean.replace(/(\d{3})(?=\d)/g, "$1 ");
}

export function formatBookmarkAddressLabel(
  bookmark: Pick<SavedHostBookmark, "peer_code" | "addr">
): string {
  const code = extractBookmarkPeerCode(bookmark);
  const formattedCode = code ? formatPeerCodeDigits(code) : "";
  const addr = (bookmark.addr ?? "").trim();
  if (formattedCode) {
    if (!addr || addr === `peer:${code}`) {
      return `ID ${formattedCode}`;
    }
    return `ID ${formattedCode} · ${addr}`;
  }
  return addr;
}

function mergeBookmarkEndpoints(
  newer?: SavedHostEndpoint[],
  older?: SavedHostEndpoint[]
): SavedHostEndpoint[] | undefined {
  const combined = [...(newer ?? []), ...(older ?? [])];
  if (combined.length === 0) return undefined;
  const seen = new Map<string, SavedHostEndpoint>();
  for (const ep of combined) {
    const cleanAddr = (ep.addr ?? "").trim();
    if (!cleanAddr) continue;
    const prev = seen.get(cleanAddr);
    if (!prev) {
      seen.set(cleanAddr, { ...ep, addr: cleanAddr });
    } else if ((ep.last_ok_ms ?? 0) > (prev.last_ok_ms ?? 0)) {
      seen.set(cleanAddr, { ...prev, ...ep, addr: cleanAddr });
    }
  }
  return seen.size > 0 ? [...seen.values()] : undefined;
}

export function dedupeBookmarks(list: SavedHostBookmark[]): SavedHostBookmark[] {
  const merged: SavedHostBookmark[] = [];
  for (const item of list) {
    const cleanId = (item.host_id ?? "").trim();
    const cleanAddr = (item.addr ?? "").trim();
    const cleanCode = extractBookmarkPeerCode(item);
    const existingIdx = merged.findIndex(
      (b) =>
        (cleanId && b.host_id === cleanId) ||
        (cleanAddr && b.addr === cleanAddr) ||
        (cleanCode && extractBookmarkPeerCode(b) === cleanCode)
    );
    if (existingIdx < 0) {
      merged.push(item);
      continue;
    }
    const prev = merged[existingIdx];
    const prevTs = prev.updated_at_ms ?? 0;
    const itemTs = item.updated_at_ms ?? 0;
    const newer = itemTs >= prevTs ? item : prev;
    const older = itemTs >= prevTs ? prev : item;
    const endpoints = mergeBookmarkEndpoints(newer.endpoints, older.endpoints);
    merged[existingIdx] = {
      ...older,
      ...newer,
      host_id: newer.host_id || older.host_id,
      host_name: newer.host_name || older.host_name,
      addr: newer.addr || older.addr,
      security_pin: newer.security_pin ?? older.security_pin ?? null,
      peer_code: newer.peer_code || older.peer_code || null,
      updated_at_ms: Math.max(prevTs, itemTs) || undefined,
      ...(endpoints ? { endpoints } : {}),
    };
  }
  return merged;
}

export interface DisplayResolutionOption {
  width: number;
  height: number;
  is_native?: boolean;
  has_hi_dpi?: boolean;
  has_lo_dpi?: boolean;
}

export interface RemoteDisplayModesView {
  target_id: string;
  current: [number, number];
  original: [number, number];
  modes: DisplayResolutionOption[];
  current_hi_dpi?: boolean;
  supports_hi_dpi?: boolean;
  current_scale_percent?: number | null;
  recommended_scale_percent?: number | null;
  scale_options?: number[];
}

export interface TouchSlotCommand {
  slot: number;
  tracking_id: number;
  x: number;
  y: number;
  pressure: number;
}

export interface RemoteAppEntry {
  package_name: string;
  label: string;
  version_name: string;
  is_game: boolean;
  recommended_orientation: string;
  icon_data_url?: string | null;
}

export interface RemoteAppLaunchUri {
  host: string;
  target: string;
  package_name: string;
  orientation: string | null;
  standalone: boolean;
  title: string | null;
  addr?: string | null;
}

export interface RemoteShortcutRequest {
  app_name: string;
  host_label: string | null;
  launch_uri: RemoteAppLaunchUri;
  icon_data_url: string | null;
  destination: "desktop" | "applications" | string;
}

export interface CreatedShortcutArtifact {
  platform: string;
  path: string;
  launch_url: string;
  app_user_model_id: string;
}

export interface LocalPackagePreview {
  path: string;
  file_name: string;
  size_bytes: number;
  sha256: string;
  is_split_bundle: boolean;
  split_count: number;
  package_name: string;
  app_label: string;
  version_name: string;
  native_abis: string[];
  arm64_compatible: boolean;
  is_game: boolean;
  recommended_orientation: string;
  icon_data_url: string | null;
}

export interface RemoteInstallOutcome {
  package_name: string | null;
  detail: string;
  instant_dedup_hit: boolean;
}

export interface RemoteFileEntry {
  name: string;
  path: string;
  is_dir: boolean;
  size_bytes: number;
  modified_ms: number;
}

export interface RemoteFilesListing {
  target_id: string;
  current_path: string;
  parent_path?: string | null;
  entries: RemoteFileEntry[];
}

export type FileTransferConflictPolicy = "overwrite" | "rename" | "skip";

export type FileTransferSkippedReason = "existing_skipped" | "auth_required";

export interface FileTransferJob {
  id: string;
  transferId?: string;
  hostId?: string;
  hostName?: string;
  targetId?: string;
  batchId?: string;
  batchLabel?: string;
  folderId?: string;
  folderName?: string;
  folderPath?: string;
  folderFiles?: string[];
  folderDone?: number;
  isDirectory?: boolean;
  localPath?: string;
  conflictPolicy?: FileTransferConflictPolicy;
  skippedReason?: FileTransferSkippedReason;
  direction: "upload" | "download";
  fileName: string;
  sizeBytes: number;
  transferredBytes?: number;
  totalBytes?: number;
  percent?: number;
  phase?: "preparing" | "transferring" | "reconnecting";
  fromPath: string;
  toPath: string;
  status:
    | "queued"
    | "running"
    | "reconnecting"
    | "pausing"
    | "paused"
    | "cancelling"
    | "done"
    | "error"
    | "cancelled";
  pauseUnsupported?: boolean;
  cancelUnsupported?: boolean;
  detail?: string;
  dedupHit?: boolean;
  speedBps?: number;
  elapsedMs?: number;
  startedAtMs?: number;
}

export interface BuiltinKeymapSummary {
  id: string;
  name: string;
  binding_count: number;
}

export type InputDomainEvent =
  | { kind: "tap"; slot: number; x_norm: number; y_norm: number; pressed: boolean }
  | { kind: "rapid_tap"; slot: number; x_norm: number; y_norm: number; rate_hz: number }
  | { kind: "auto_click"; slot: number; x_norm: number; y_norm: number; interval_ms: number }
  | { kind: "joystick"; slot: number; center_x_norm: number; center_y_norm: number; radius_norm: number; dx: number; dy: number }
  | { kind: "swipe"; slot: number; start_x_norm: number; start_y_norm: number; end_x_norm: number; end_y_norm: number; duration_ms: number }
  | { kind: "camera_look"; slot: number; anchor_x_norm: number; anchor_y_norm: number; sensitivity: number; delta_x_norm: number; delta_y_norm: number }
  | { kind: "aimed_skill"; slot: number; origin_x_norm: number; origin_y_norm: number; range_norm: number; aim_dx: number; aim_dy: number; active: boolean };

export interface KeyBindingEntry {
  trigger: string;
  action: InputDomainEvent;
}

export interface KeymapProfile {
  schema_version: number;
  package_name: string;
  display_name: string;
  bindings: KeyBindingEntry[];
}

export interface ActiveControllerSessionView {
  session_id: string;
  client_name: string;
  client_platform: string;
  client_device_id?: string | null;
  peer_addr: string;
  is_relay: boolean;
  is_lan?: boolean;
  connected_at_ms: number;
  last_activity_kind: string;
  last_activity_detail?: string | null;
  last_activity_at_ms: number;
}

export interface AgentHostStatusView {
  supported: boolean;
  host_id?: string;
  host_name?: string;
  listening: boolean;
  shield_paused: boolean;
  krp_port: number;
  lan_only_mode?: boolean;
  lan_allow_overlay_mesh?: boolean;
  guard_banner_mode?: "lan_silent" | "always_show" | "always_silent" | string;
  mobile_guard_overlay_mode?: "expanded" | "collapsed" | "keep_alive_mini" | string;
  allow_mic_uplink?: boolean;
  mic_uplink_supported?: boolean;
  mic_uplink_active?: boolean;
  mic_uplink_muted_by_host?: boolean;
  mic_uplink_controller_name?: string | null;
  local_lan_ips?: string[];
  hosting_remembered?: boolean;
  remember_hosting_state?: boolean;
  launch_at_login?: boolean;
  close_to_tray?: boolean;
  silent_autostart?: boolean;
  headless_virtual_display?: boolean;
  linux_prefer_drm_capture?: boolean;
  linux_close_portal_on_idle?: boolean;
  active_controllers?: ActiveControllerSessionView[];
  requires_pin?: boolean;
  has_static_pin?: boolean;
  has_custom_password?: boolean;
  dynamic_token_enabled?: boolean;
  dynamic_token?: string | null;
  dynamic_token_expires_at_ms?: number;
  manual_approval_enabled?: boolean;
  require_verify_for_same_account?: boolean;
  require_piv_hardware_controller?: boolean;
  agent_only_mode_enabled?: boolean;
  mobile_self_account_only?: boolean;
  mobile_antifraud_acked?: boolean;
  mobile_antifraud_required?: boolean;
  observed_client_country?: string | null;
  self_hosted_security_enforced?: boolean;
  pending_approval?: PendingControlApprovalView | null;
  pending_approvals?: PendingControlApprovalView[];
  restricted_settings_likely?: boolean;
  harmony_os_compat?: boolean;
  harmony_os_version?: string | null;
  screen_capture_granted?: boolean;
  input_control_granted?: boolean;
  bound_account_user_id: string | null;
  blackout_enabled: boolean;
  emergency_revoked_count: number;
  last_disconnect_reason: string | null;
  input_events_received: number;
  launched_packages: string[];
  allow_remote_terminal?: boolean;
  allow_guest_power_control?: boolean;
  filesystem_scope?: "full_filesystem" | "user_home" | "sandbox_shared" | string;
  all_files_access_granted?: boolean;
  mcp_allowed?: boolean;
  mcp_allow_terminal_exec?: boolean;
  mcp_allow_file_read?: boolean;
  mcp_allow_file_write?: boolean;
  mcp_allow_screen_capture?: boolean;
  mcp_allow_gui_input?: boolean;
  active_pty_sessions?: number;
  host_identity_pubkey_hex?: string | null;
  trusted_controller_count?: number;
  host_totp_enabled?: boolean;
  host_totp_mode?: HostTotpMode;
  host_totp_pending_setup?: boolean;
  host_totp_recovery_codes_remaining?: number;
  require_totp_for_trusted?: boolean;
  require_totp_even_with_piv?: boolean;
  require_totp_for_same_account?: boolean;
  allow_host_hybrid_gfx?: boolean;
  allow_port_mapping?: boolean;
  port_mapping_scope?: string;
  active_port_mapping_streams?: number;
  custom_p2p_port?: number;
  external_wan_host?: string | null;
  external_wan_port?: number;
  enable_local_upnp?: boolean;
  upnp_mapped_addr?: string | null;
  wol_enabled?: boolean;
  wol_selected_macs?: string[];
  wol_broadcast_addrs?: string[];
  wol_bios_confirmed?: boolean;
  wol_verified_at_ms?: number;
  wol_verified_macs?: string[];
  wol_verified_os_ready?: boolean;
}

export interface MobileAntiFraudWarningView {
  step: number;
  title: string;
  body: string;
}

export interface MobileAntiFraudQuizOptionView {
  option_id: string;
  label: string;
}

export interface MobileAntiFraudQuizView {
  step: number;
  paired_warning_step: number;
  question: string;
  options: MobileAntiFraudQuizOptionView[];
}

export interface MobileAntiFraudStepAdvanceView {
  current_step: number;
  total_stages: number;
  stage_seconds: number;
}

export interface MobileAntiFraudQuizSubmitView {
  passed: boolean;
  advanced: boolean;
  next_step: number;
  remaining_seconds: number;
}

export interface MobileHostAntiFraudChallengeView {
  challenge_id: string;
  stage_seconds: number;
  total_stages: number;
  required_phrase: string;
  mobile_self_account_only: boolean;
  warnings: MobileAntiFraudWarningView[];
  quizzes: MobileAntiFraudQuizView[];
}

export interface LocalWolAdapterInfo {
  id: string;
  display_name: string;
  mac: string;
  ipv4?: string | null;
  broadcast_addr?: string | null;
  is_wireless: boolean;
  is_up: boolean;
  os_wol_supported?: boolean | null;
  os_wol_enabled?: boolean | null;
  os_detail: string;
}

export interface LocalWolCheckItem {
  key: string;
  status: "pass" | "warn" | "fail" | "pending" | string;
  blocking: boolean;
  title: string;
  detail: string;
  fix_hint?: string | null;
}

export interface LocalWolReadinessReport {
  platform: string;
  supported: boolean;
  can_auto_configure_os: boolean;
  fast_startup_enabled?: boolean | null;
  macos_womp_enabled?: boolean | null;
  adapters: LocalWolAdapterInfo[];
  checks: LocalWolCheckItem[];
  os_ready: boolean;
  recommended_macs: string[];
  recommended_broadcast_addrs: string[];
}

export interface LocalWolVerifyResult {
  ok: boolean;
  verified_at_ms: number;
  verified_macs: string[];
  broadcast_addrs: string[];
  packets_sent: number;
  destinations_tried: number;
  online_lan_peer_count: number;
  readiness: LocalWolReadinessReport;
  failure_reason?: string | null;
}

export interface LocalWolOsSetupResult {
  applied: boolean;
  requires_elevation: boolean;
  message: string;
  manual_commands: string[];
  readiness: LocalWolReadinessReport;
}

export interface TrustedControllerEntry {
  controller_id: string;
  pubkey_hex: string;
  pubkey_fingerprint: string;
  display_name: string;
  platform: string;
  allowed_scopes: string[];
  created_at_ms: number;
  last_used_at_ms: number;
  expires_at_ms: number;
}

export interface SecurityAuditRecord {
  ts_ms: number;
  event: string;
  session_id: string;
  client_name?: string | null;
  client_platform?: string | null;
  controller_fingerprint?: string | null;
  peer_desc?: string | null;
  detail?: string | null;
}

export interface PublicChangelogEntry {
  version: string;
  date: string;
  product: string;
  title_zh: string;
  title_en: string;
  items_zh: string[];
  items_en: string[];
}

export interface FeedbackScreenshotUpload {
  file_name: string;
  content_type: string;
  data_base64: string;
}

export interface FeedbackSystemDiagnostics {
  os_platform: string;
  os_version: string;
  cpu_arch: string;
  memory_gb?: number | null;
  screen_info?: string | null;
  extra_summary?: string | null;
}

export interface DiagnosticLogSnapshot {
  log_text: string;
  total_lines: number;
  warn_error_count: number;
  log_file_path: string;
  adb_pull_hint?: string | null;
}

export interface ExportedDiagnosticZip {
  zip_path: string;
  file_name: string;
  size_bytes: number;
  entries_count: number;
  host_id?: string;
  host_version?: string;
  host_os?: string;
  host_arch?: string;
}

export interface RemoteHostDiagnosticLogSummary {
  host_id: string;
  host_version: string;
  host_os: string;
  host_arch: string;
  total_lines: number;
  warn_error_count: number;
  log_text: string;
}

export interface CloudFeedbackSubmitRequest {
  product: string;
  category: string;
  title: string;
  description: string;
  app_version?: string | null;
  system_info?: FeedbackSystemDiagnostics | null;
  contact_email?: string | null;
  email_notify?: boolean | null;
  screenshots: FeedbackScreenshotUpload[];
  diagnostic_log?: string | null;
  consented_fields: string[];
  bind_account?: boolean | null;
}

export interface CloudFeedbackSubmitResponse {
  feedback_id: string;
  lookup_token: string;
  created_at_ms: number;
}

export interface CloudFeedbackLookupTicket {
  feedback_id: string;
  lookup_token: string;
}

export interface CloudFeedbackReplyPublic {
  reply_id: string;
  responder_name: string;
  body_text: string;
  created_at_ms: number;
}

export interface CloudFeedbackFollowUpPublic {
  followup_id: string;
  action: "comment" | "reopen" | string;
  body_text: string;
  app_version?: string | null;
  has_diagnostic_log?: boolean;
  screenshot_count?: number;
  rating?: number | null;
  created_at_ms: number;
}

export interface CloudFeedbackStatusItem {
  feedback_id: string;
  product: string;
  category: string;
  description_excerpt: string;
  status: string;
  screenshot_count: number;
  created_at_ms: number;
  replies: CloudFeedbackReplyPublic[];
  title?: string | null;
  description?: string | null;
  app_version?: string | null;
  latest_app_version?: string | null;
  has_diagnostic_log?: boolean;
  bound_to_account?: boolean;
  reopen_count?: number;
  updated_at_ms?: number;
  followups?: CloudFeedbackFollowUpPublic[];
}

export interface CloudFeedbackFollowUpRequest {
  action: "comment" | "reopen";
  description: string;
  lookup_token?: string | null;
  app_version?: string | null;
  system_info?: FeedbackSystemDiagnostics | null;
  screenshots: FeedbackScreenshotUpload[];
  diagnostic_log?: string | null;
  consented_fields: string[];
  rating?: number | null;
}

export interface CloudFeedbackFollowUpResponse {
  feedback_id: string;
  followup_id: string;
  status: string;
  reopen_count: number;
  updated_at_ms: number;
  item: CloudFeedbackStatusItem;
}

export interface CloudKeymapPlanSummary {
  id: string;
  name: string;
  description: string;
  category: string;
  game_tag: string;
  target_os: string;
  is_official: boolean;
  is_recommended: boolean;
  sort_order?: number;
  control_count: number;
  download_count: number;
  updated_at_ms: number;
}

export interface CloudKeymapPlanDetail extends CloudKeymapPlanSummary {
  plan_json: string;
}

export interface CloudKeymapPlanUpsertRequest {
  id?: string | null;
  name: string;
  description: string;
  category: string;
  game_tag: string;
  target_os: string;
  control_count: number;
  plan_json: string;
}

export interface CloudKeymapShareRequest {
  plan_id?: string | null;
  plan_json?: string | null;
  name?: string | null;
  category?: string | null;
  description?: string | null;
}

export interface CloudKeymapShareResponse {
  share_code: string;
  plan_name: string;
  control_count: number;
  expires_at_ms?: number | null;
}

export interface CloudKeymapImportResponse {
  share_code: string;
  name: string;
  description: string;
  category: string;
  plan_json: string;
  author_hint: string;
  import_count: number;
}

export interface DynamicNetworkProfile {
  revision: number;
  profile_label: string;
  updated_at_ms: number;
  enable_ipv6_direct: boolean;
  enable_cgnat_direct: boolean;
  enable_stun_discovery: boolean;
  stun_servers: string[];
  stun_timeout_ms: number;
  enable_udp_hole_punch: boolean;
  enable_tcp_simul_open: boolean;
  force_relay_only: boolean;
  lan_probe_timeout_ms: number;
  wan_probe_timeout_ms: number;
  lan_head_start_ms: number;
  ipv6_head_start_ms: number;
  wan_ipv4_head_start_ms: number;
  relay_p2p_tiebreak_ms: number;
  enable_krp_udp_lan: boolean;
  enable_krp_udp_wan: boolean;
  enable_relay_udp: boolean;
  fec_enabled: boolean;
  wan_max_inflight_kb: number;
  lan_default_fps: number;
  wan_p2p_default_fps: number;
  relay_default_fps: number;
  lan_auto_bitrate_kbps: number;
  wan_p2p_auto_bitrate_kbps: number;
  relay_auto_bitrate_kbps: number;
  wan_max_height_px: number;
  relay_max_height_px: number;
  multi_viewer_fps_cap: number;
  win_prefer_hw_mft: boolean;
}

export interface LocalNetworkProfileOverride {
  lan_auto_bitrate_kbps?: number | null;
  wan_p2p_auto_bitrate_kbps?: number | null;
  relay_auto_bitrate_kbps?: number | null;
}

export interface HotUiBootDescriptor {
  active: boolean;
  version: string;
  nativeVersion: string;
  baseUrl: string;
  entryJs: string;
  cssFiles: string[];
}

export interface AppUpdateCheckView {
  current_version: string;
  latest_version: string;
  has_update: boolean;
  product: string;
  platform_slot: string;
  file_name: string;
  file_size_bytes: number;
  sha256: string;
  download_url: string;
  published_at: string;
  update_mode?: "none" | "ui_hot" | "core_silent" | "full_installer" | string;
  is_major_baseline_update?: boolean;
  native_version?: string;
  active_ui_version?: string | null;
  target_changelog?: PublicChangelogEntry | null;
}

export type HostTotpMode = "off" | "totp_only" | "password_and_totp";

export interface HostTotpStatusView {
  enabled: boolean;
  mode: HostTotpMode;
  pending_setup: boolean;
  recovery_codes_remaining: number;
  require_totp_for_trusted: boolean;
  require_totp_even_with_piv: boolean;
  require_totp_for_same_account?: boolean;
}

export interface HostTotpSetupView {
  secret_base32: string;
  otpauth_uri: string;
  digits: number;
  period: number;
}

export interface HostTotpConfirmView {
  enabled: boolean;
  mode: HostTotpMode;
  recovery_codes: string[];
}

export interface HostTotpRecoveryCodesView {
  recovery_codes: string[];
  recovery_codes_remaining: number;
}

export interface RemoteAuthPendingEvent {
  attempt_id: string;
  host_id: string;
  host_name: string;
  request_id: string;
  timeout_secs: number;
  credential_accepted: boolean;
  manual_approval_active: boolean;
  host_totp_mode?: HostTotpMode;
}

export interface AppUpdateProgressEvent {
  stage: "downloading" | "verifying" | "applying" | "done" | "error";
  version: string;
  downloaded_bytes: number;
  total_bytes: number;
  percent: number;
  speed_bps: number;
  detail?: string | null;
  run_id?: number;
  seq?: number;
}

export interface PersistedOtaFailure {
  version: string;
  stage: string;
  error: string;
  mirror_errors: string[];
  platform_slot: string;
  timestamp_ms: number;
}

export interface AppUpdateStateView {
  in_flight: boolean;
  run_id: number;
  latest_progress?: AppUpdateProgressEvent | null;
  last_failure?: PersistedOtaFailure | null;
}

export interface RemoteMcpGatewayStatus {
  running: boolean;
  port: number;
  http_url: string;
  protocol_version: string;
  tool_count: number;
  allow_agent_operate: boolean;
  stdio_config_json: string;
  http_config_json: string;
}

export interface RemoteMcpControlState {
  host_id: string;
  mode: "view" | "operate";
  paused: boolean;
  holder: "none" | "agent" | "human";
  epoch: number;
}

export interface ClientAnnouncementItem {
  id: string;
  slug: string;
  kind: "text" | "image_poster" | string;
  product_scope: string;
  title_zh: string;
  title_en: string;
  summary_zh: string;
  summary_en: string;
  body_text_zh: string;
  body_text_en: string;
  body_html_zh: string;
  body_html_en: string;
  poster_image_url: string;
  target_url: string;
  canonical_web_url: string;
  popup_on_launch: boolean;
  pinned: boolean;
  published_at_ms: number;
  published_date: string;
}

export interface MacosPreloginStatus {
  supported: boolean;
  service_installed: boolean;
  filevault_active: boolean;
  authrestart_supported: boolean;
}

export interface WindowsPreloginStatus {
  supported: boolean;
  service_installed: boolean;
  service_running: boolean;
  sas_enabled: boolean;
}

export interface LinuxPreloginStatus {
  supported: boolean;
  service_installed: boolean;
  service_running: boolean;
  helper_connected: boolean;
  drm_capable: boolean;
  active_crtc_count: number;
  uinput_ready: boolean;
  active_display_manager?: string | null;
  nvidia_modeset_ok?: boolean | null;
  prefer_drm_capture: boolean;
  is_appimage?: boolean;
  detail?: string | null;
}

export interface VirtualDisplayHostStatus {
  supported: boolean;
  platform: string;
  driver_installed: boolean;
  driver_active: boolean;
  driver_name: string;
  os_compatible: boolean;
  os_build: number;
  iddcx_present: boolean;
  preferred_gpu: string;
  physical_display_count: number;
  virtual_display_count: number;
  basic_display_only: boolean;
  headless_takeover_active: boolean;
  headless_auto_enabled: boolean;
  can_silent_install: boolean;
  status_code: "ready" | "driver_missing" | "driver_disabled" | "os_too_old" | "unsupported" | string;
  detail: string;
}

export interface CrashEnvironmentMetadata {
  os_platform: string;
  os_version: string;
  cpu_arch: string;
  cpu_brand?: string | null;
  memory_gb?: number | null;
  gpu_or_renderer?: string | null;
  locale?: string | null;
}

export interface LocalCrashPendingReport {
  report_id: string;
  product: string;
  app_version: string;
  crash_kind: string;
  signal_or_code?: string | null;
  error_summary: string;
  location?: string | null;
  backtrace_scrubbed?: string | null;
  uptime_secs: number;
  occurred_at_ms: number;
  breadcrumbs_scrubbed: string[];
  env_preview: CrashEnvironmentMetadata;
  pending_file_path?: string | null;
}

export interface AnonymousCrashReportResponse {
  accepted: boolean;
  crash_id: string;
  fingerprint: string;
}

export type PortMappingMode = "tcp" | "socks5";

export type PortMappingRuntimeStatus =
  | "disabled"
  | "waiting_connection"
  | "connecting"
  | "active"
  | "degraded"
  | "failed";

export interface PortMappingRule {
  rule_id: string;
  device_id: string;
  name: string;
  mode: PortMappingMode;
  bind_ip: string;
  local_port: number;
  target_host: string;
  target_port: number;
  enabled: boolean;
  auto_start: boolean;
  max_streams: number;
  preset_tag?: string | null;
  sort_order: number;
  created_at_ms: number;
  updated_at_ms: number;
}

export interface PortMappingFailureDetail {
  code: string;
  message: string;
  occurred_at_ms: number;
}

export interface PortMappingRuleRuntimeView {
  rule: PortMappingRule;
  status: PortMappingRuntimeStatus;
  tunnel_id?: string | null;
  active_streams: number;
  total_connections: number;
  bytes_tx: number;
  bytes_rx: number;
  tx_bps: number;
  rx_bps: number;
  last_probe_ok?: boolean | null;
  last_probe_latency_ms?: number | null;
  failure?: PortMappingFailureDetail | null;
}

export interface PortMappingUpsertInput {
  rule_id?: string | null;
  device_id: string;
  name: string;
  mode: PortMappingMode;
  bind_ip: string;
  local_port: number;
  target_host: string;
  target_port: number;
  enabled: boolean;
  auto_start: boolean;
  max_streams?: number | null;
  preset_tag?: string | null;
}

export interface PortMappingProbeResult {
  reachable: boolean;
  resolved_addr?: string | null;
  latency_ms: number;
  error_code?: string | null;
  error_message?: string | null;
}

export interface PortMappingSyncSnapshot {
  rules: PortMappingRule[];
  deleted_ids: Record<string, number>;
  updated_at_ms: number;
}

export interface EphemeralTunnelInfo {
  tunnel_id: string;
  host_id: string;
  target_id: string;
  local_addr: string;
  local_port: number;
  remote_host: string;
  remote_port: number;
  label?: string | null;
  mode: string;
  origin: string;
  active_streams: number;
  total_connections: number;
  bytes_tx: number;
  bytes_rx: number;
  created_at_ms: number;
  expires_at_ms?: number | null;
}

export interface StageTabEntry {
  hostId: string;
  targetId: string;
  title: string;
}

export interface StageWindowTabsPayload {
  windowLabel: string;
  tabs: StageTabEntry[];
  activeIndex: number;
  dedicatedSlot: boolean;
}

export interface StageWindowSummary {
  windowLabel: string;
  activeHostId: string;
  activeTitle: string;
  tabs: StageTabEntry[];
  dedicatedSlot: boolean;
}

export interface StageTabDropProbeResult {
  targetWindowLabel: string | null;
  targetWindowTitle: string | null;
  insertIndex: number | null;
  canDetach: boolean;
}

export interface StageTabDropActionResult {
  action: "merged" | "detached" | "none";
  targetWindowLabel: string | null;
}

export interface StageTabMergeHoverEvent {
  active: boolean;
  sourceWindowLabel?: string | null;
  hostId?: string | null;
  title?: string | null;
  insertIndex?: number | null;
}

export interface AutoRollbackNotice {
  fromVersion: string;
  toVersion: string;
  track: string;
  trigger: string;
  reasonCode: string;
  crashSummary: string;
  diagLogExcerpt?: string | null;
  occurredAtMs: number;
}

export interface OtaRollbackStatusView {
  canRollback: boolean;
  track?: string | null;
  fromVersion?: string | null;
  toVersion?: string | null;
  fromSource?: string | null;
  updatedAtMs?: number | null;
  allowRollback: boolean;
  suppressedVersions: string[];
  autoRollbackNotice?: AutoRollbackNotice | null;
  hasPendingFeedback: boolean;
}

export interface RollbackFeedbackInput {
  submitFeedback: boolean;
  reasons: string[];
  userNote: string;
  includeDiagLog: boolean;
  anonymous: boolean;
}

export type SshFallbackAuthKind = "password" | "private_key";

export interface DeviceSshFallbackSummary {
  device_id: string;
  enabled: boolean;
  auto_fallback: boolean;
  host: string;
  port: number;
  username: string;
  auth_kind: SshFallbackAuthKind;
  has_password: boolean;
  has_private_key: boolean;
  has_private_key_passphrase: boolean;
  host_key_fingerprint_sha256?: string | null;
  startup_command?: string | null;
  updated_at_ms: number;
  storage_scope: "local" | "cloud_e2ee" | string;
}

export interface DeviceSshFallbackSaveInput {
  device_id: string;
  enabled: boolean;
  auto_fallback?: boolean;
  host: string;
  port: number;
  username: string;
  auth_kind: SshFallbackAuthKind;
  password?: string | null;
  clear_password?: boolean;
  private_key_pem?: string | null;
  clear_private_key?: boolean;
  private_key_passphrase?: string | null;
  clear_private_key_passphrase?: boolean;
  host_key_fingerprint_sha256?: string | null;
  clear_host_key_fingerprint?: boolean;
  startup_command?: string | null;
  sync_passphrase?: string | null;
}

export interface E2eeSyncVaultStatus {
  signed_in: boolean;
  unlocked: boolean;
  has_remote_keyring: boolean;
  sync_policy: "piv_or_passphrase" | "hardware_only" | string;
  keyring_version: number;
  last_sync_at_ms: number;
  storage_mode: "local" | "cloud_e2ee" | string;
  error?: string | null;
}

export interface DeviceSshFallbackListView {
  vault_status: E2eeSyncVaultStatus;
  items: DeviceSshFallbackSummary[];
}

export interface SshFallbackTestResult {
  ok: boolean;
  rtt_ms: number;
  host_key_fingerprint_sha256: string;
  host_key_algorithm: string;
}

export interface WallThumbnailCaptureResult {
  unchanged: boolean;
  data_url?: string | null;
  dhash_hex?: string | null;
}

export interface KeepAwakeStatus {
  supported: boolean;
  enabled: boolean;
  active: boolean;
  prevent_lid_sleep: boolean;
  lid_sleep_supported: boolean;
  only_on_ac_power?: boolean;
  on_ac_power?: boolean | null;
  paused_on_battery?: boolean;
  platform: string;
  method: string;
  detail: string;
}

export type HostVideoEncoderBackendPref = "auto" | "nvenc" | "mft" | "software";

export interface HostVideoEncoderPreference {
  backend: HostVideoEncoderBackendPref;
  adapter_key: string | null;
  fallback_on_failure: boolean;
}

export interface HostVideoAdapterInfo {
  adapter_key: string;
  friendly_name: string;
  vendor_id: number;
  dedicated_vram_mb: number;
  has_display_output: boolean;
  nvenc_codecs: string[];
  mft_codecs: string[];
  active_now: boolean;
}
