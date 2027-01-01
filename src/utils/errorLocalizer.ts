export type TranslateFn = (
  key: string,
  params?: Record<string, string | number>
) => string;

export const FORCE_OFFICIAL_UPDATE_EVENT = "kuku:force-official-update";

let lastForceUpdateDispatchMs = 0;

function isTargetHostOfficialRelayUpdateError(err: unknown): boolean {
  const raw = String(err ?? "");
  return (
    /OFFICIAL_CLIENT_REQUIRED_FOR_CN_RELAY/i.test(raw) &&
    /\u76ee\u6807\u88ab\u63a7\u7aef|host_tier_below_cn_threshold|host_oracle_flagged/i.test(raw)
  );
}

export function isForceOfficialUpdateError(err: unknown): boolean {
  const raw = String(err ?? "");
  if (isTargetHostOfficialRelayUpdateError(raw)) {
    return false;
  }
  return /OFFICIAL_CLIENT_REQUIRED|UNOFFICIAL_MOBILE_BLOCKED|LEGACY_MOBILE_DISABLED|MOBILE_VERSION_TOO_OLD|unofficial_client_disconnected|CLIENT_UPDATE_REQUIRED/i.test(
    raw
  );
}

export function triggerForceOfficialUpdateModal(): void {
  if (typeof window === "undefined") return;
  const now = Date.now();
  if (now - lastForceUpdateDispatchMs < 1500) return;
  lastForceUpdateDispatchMs = now;
  window.dispatchEvent(new CustomEvent(FORCE_OFFICIAL_UPDATE_EVENT));
}

function extractCooldownSeconds(raw: string): number | null {
  const m =
    /(?:retry_after_s=|locked_s=|in\s+|after\s+|\u8bf7\s*)(\d{1,4})\s*(?:s|sec|seconds|\u79d2)?/i.exec(
      raw
    ) ?? /\b(\d{1,4})\s*(?:s|sec|seconds|\u79d2)\b/i.exec(raw);
  if (!m) return null;
  const n = Number(m[1]);
  return Number.isFinite(n) && n > 0 ? n : null;
}

export interface HostKeyChangedInfo {
  hostId: string;
  oldFp: string;
  newFp: string;
}

/**
 * Parses the machine-readable TOFU key-change marker emitted by `kuku-remote` core
 * (`[HOST_KEY_CHANGED host=<id> old=<fp> new=<fp>]`) so the UI can offer an explicit re-trust action.
 */
export function parseHostKeyChangedError(err: unknown): HostKeyChangedInfo | null {
  const m = /\[HOST_KEY_CHANGED host=(\S+) old=([0-9A-Z-]+) new=([0-9A-Z-]+)\]/.exec(
    String(err ?? "")
  );
  if (!m) return null;
  return { hostId: m[1], oldFp: m[2], newFp: m[3] };
}

export function isUnknownTauriCommandError(err: unknown, command: string): boolean {
  const raw = err instanceof Error ? err.message : String(err ?? "");
  const escaped = command.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return (
    new RegExp(`command\\s+['"\`]?${escaped}['"\`]?\\s+not\\s+found`, "i").test(raw) ||
    new RegExp(`unknown\\s+command\\b[^\\n]*\\b${escaped}\\b`, "i").test(raw) ||
    new RegExp(`\\b${escaped}['"\`]?\\s+(?:is\\s+)?not\\s+found`, "i").test(raw) ||
    new RegExp(`\\b${escaped}\\b[^\\n]*command\\s+not\\s+found`, "i").test(raw)
  );
}

export function isPermissionDeniedError(err: unknown): boolean {
  const raw = String(err ?? "");
  return /PERMISSION_DENIED|permission denied|access is denied|operation not permitted|os error 13|os error 5|\u62d2\u7edd\u8bbf\u95ee|\u6743\u9650\u4e0d\u8db3/i.test(
    raw
  );
}

export function localizeSelfHostedFallbackDetail(
  detail: string,
  t: TranslateFn
): string {
  const trimmed = detail.trim();
  if (!trimmed) return "";
  if (/SELF_HOSTED_COMMUNITY_NODE_UNVERIFIED/i.test(trimmed)) {
    return t("errors.selfHostedCommunityNodeUnverified");
  }
  if (/SELF_HOSTED_COMMUNITY_NODE_CONFLICT/i.test(trimmed)) {
    return t("errors.selfHostedCommunityNodeConflict");
  }
  if (
    /official or community pool relay nodes cannot be bridged as self-hosted relays/i.test(
      trimmed
    )
  ) {
    return t("errors.selfHostedPoolNodeConflict");
  }
  return trimmed;
}

export function localizeRemoteError(err: unknown, t: TranslateFn): string {
  const raw = (err instanceof Error ? err.message : String(err ?? ""))
    .replace(/^Error:\s*/i, "")
    .trim();
  if (!raw) return t("errors.genericOperationFailed");
  if (raw === "file_transfer_control_unavailable") return t("transferQueue.controlUnavailable");
  if (raw.startsWith("upload_commit:")) {
    const reason = raw.slice("upload_commit:".length).trim();
    if (
      /timed out|timeout|closed|disconnect|not connected|connection reset|connection aborted|broken pipe|early eof/i.test(
        reason
      )
    ) {
      return t("transferQueue.commitUnknown");
    }
    return reason || t("errors.genericOperationFailed");
  }
  if (/^(upload|download)_cleanup_failed:/.test(raw)) return t("transferQueue.cleanupFailed");

  if (raw.startsWith("PINNED_DIRECT_FAILED|")) {
    const parts = raw.split("|");
    const addr = parts[1]?.trim() || "";
    const reason = parts.slice(2).join("|").trim();
    if (/timeout/i.test(reason)) {
      return t("errors.pinnedDirectFailedTimeout", { addr });
    }
    return t("errors.pinnedDirectFailedUnreachable", {
      addr,
      reason: reason || "unreachable",
    });
  }

  // 1. Authentication, Cooldown & Manual Approval
  if (/AGENT_ONLY_MODE_LOCKED|agent_only_mode_locked/i.test(raw)) {
    return t("errors.agentOnlyModeLocked");
  }
  if (/AGENT_ONLY_UNLOCK_PIN_REQUIRED|agent_only_unlock_pin_required/i.test(raw)) {
    return t("errors.agentOnlyUnlockPinRequired");
  }
  if (/AGENT_ONLY_UNLOCK_PIN_INVALID|agent_only_unlock_pin_invalid/i.test(raw)) {
    return t("errors.agentOnlyUnlockPinInvalid");
  }
  if (/remote_diag_export_unsupported|unknown variant.*export_diagnostic_logs/i.test(raw)) {
    return t("stage.errHostDiagExportUnsupported");
  }
  if (/PERM_DIAG_EXPORT_DENIED|SCOPE_DENIED.*desktop_control|scope_denied.*desktop_control/i.test(raw)) {
    return t("stage.errHostDiagExportDenied");
  }
  if (/diag_export_rate_limited/i.test(raw)) {
    return t("stage.errHostDiagExportRateLimited");
  }
  if (/AUTH_COOLDOWN|rate_limited|auth_brute_force_locked|rate_limit_exceeded|too many requests|\bhttp 429\b/i.test(raw)) {
    const secs = extractCooldownSeconds(raw);
    return secs != null ? t("errors.authCooldown", { sec: secs }) : t("errors.authCooldownNoSec");
  }
  if (
    /HOST_UNCONFIGURED_SECURITY|remote_control_disabled|auth_remote_control_disabled/i.test(raw)
  ) {
    return t("errors.hostUnconfiguredSecurity");
  }
  if (
    /MANUAL_APPROVAL_TIMEOUT|manual_approval_timeout|auth_manual_timeout/i.test(raw) ||
    (/manual_rejected|MANUAL_APPROVAL_REJECTED/i.test(raw) &&
      /timeout|\u8d85\u65f6/i.test(raw))
  ) {
    return t("errors.manualApprovalTimeout");
  }
  if (/MANUAL_APPROVAL_REJECTED|manual_rejected|auth_manual_rejected/i.test(raw)) {
    return t("errors.manualApprovalRejected");
  }
  if (/HOST_PASSWORD_AND_TOTP_REQUIRED|host_password_and_totp_required/i.test(raw)) {
    return t("errors.hostPasswordAndTotpRequired");
  }
  if (/HOST_TOTP_REQUIRED|host_totp_required/i.test(raw)) {
    return t("errors.hostTotpRequired");
  }
  if (/PIN_OR_TOKEN_REQUIRED|pin_or_token_required/i.test(raw)) {
    return t("errors.pinOrTokenRequired");
  }
  if (/INVALID_PIN_OR_TOKEN|invalid_pin_or_token|unauthorized or invalid security pin/i.test(raw)) {
    return t("errors.invalidPinOrToken");
  }
  if (/invalid credentials|invalid_credentials|invalid email or password|wrong password|incorrect password/i.test(raw)) {
    return t("errors.invalidCredentials");
  }
  if (/account_banned|account banned|user banned|account suspended|\bbanned\b/i.test(raw)) {
    return t("errors.accountBanned");
  }
  if (/email_already_exists|email already exists|account already exists|already registered/i.test(raw)) {
    return t("errors.emailAlreadyExists");
  }
  if (/invalid reset code|reset code expired|invalid or expired verification code|invalid verification code|invalid_reset_code/i.test(raw)) {
    return t("errors.invalidOrExpiredCode");
  }
  if (/\u8bf7\u5148\u5b8c\u6210.*(?:\u4eba\u673a\u5b89\u5168\u9a8c\u8bc1|Cloudflare Turnstile)/i.test(raw)) {
    return t("app.turnstileRequired");
  }
  if (/Cloudflare Turnstile|\u4eba\u673a\u5b89\u5168\u9a8c\u8bc1|\u4eba\u673a\u9a8c\u8bc1/i.test(raw)) {
    return raw;
  }
  if (/\u56fe\u5f62\u9a8c\u8bc1\u7801/i.test(raw)) {
    return raw;
  }
  if (/\u90ae\u7bb1\u9a8c\u8bc1\u7801/i.test(raw)) {
    return raw;
  }
  if (/password too short|password_too_short|weak password/i.test(raw)) {
    return t("errors.weakPassword");
  }
  if (/qr expired|qr_expired|qrcode expired/i.test(raw)) {
    return t("errors.qrExpired");
  }
  if (/invalid or expired token|token expired|session expired|login expired|auth expired|refresh token expired/i.test(raw)) {
    return t("errors.sessionExpired");
  }
  if (/\bunauthorized\b|\bhttp 401\b/i.test(raw)) {
    return t("errors.unauthorized");
  }
  if (/desktop_signout_forbidden/i.test(raw)) {
    return t("errors.desktopSignoutForbidden");
  }
  const keyChanged = parseHostKeyChangedError(raw);
  if (keyChanged) {
    return t("errors.hostKeyChanged", { oldFp: keyChanged.oldFp, newFp: keyChanged.newFp });
  }
  if (
    /E2EE_REQUIRED|e2ee_required|rejected unencrypted plaintext frame|plaintext frame rejected|HOST_IDENTITY_MISMATCH|host_identity_mismatch|invalid_controller_signature|INVALID_CONTROLLER_SIGNATURE/i.test(
      raw
    )
  ) {
    return t("errors.e2eeOrIdentityMismatch");
  }

  // 2. Host Shield, Routing & Session Lifecycle
  if (/MOBILE_HOST_ACCOUNT_REQUIRED/i.test(raw)) {
    return t("errors.mobileHostAccountRequired");
  }
  if (/MOBILE_ANTIFRAUD_CHALLENGE_REQUIRED/i.test(raw)) {
    return t("errors.mobileAntiFraudChallengeRequired");
  }
  if (/MOBILE_ANTIFRAUD_CHALLENGE_EXPIRED/i.test(raw)) {
    return t("errors.mobileAntiFraudChallengeExpired");
  }
  if (/MOBILE_ANTIFRAUD_TIMER_INCOMPLETE/i.test(raw)) {
    return t("errors.mobileAntiFraudTimerIncomplete");
  }
  if (/MOBILE_ANTIFRAUD_QUIZ_WRONG/i.test(raw)) {
    return t("errors.mobileAntiFraudQuizWrong");
  }
  if (/MOBILE_ANTIFRAUD_STEP_INVALID/i.test(raw)) {
    return t("errors.mobileAntiFraudStepInvalid");
  }
  if (/MOBILE_ANTIFRAUD_DECLARATION_MISMATCH/i.test(raw)) {
    return t("errors.mobileAntiFraudDeclarationMismatch");
  }
  if (/mobile_self_hosted_disabled/i.test(raw)) {
    return t("errors.mobileSelfHostedDisabled");
  }
  if (/SELF_HOSTED_COMMUNITY_NODE_UNVERIFIED/i.test(raw)) {
    return t("errors.selfHostedCommunityNodeUnverified");
  }
  if (/SELF_HOSTED_COMMUNITY_NODE_CONFLICT/i.test(raw)) {
    return t("errors.selfHostedCommunityNodeConflict");
  }
  if (
    /official or community pool relay nodes cannot be bridged as self-hosted relays/i.test(
      raw
    )
  ) {
    return t("errors.selfHostedPoolNodeConflict");
  }
  if (/mobile_self_account_only/i.test(raw)) {
    return t("errors.mobileSelfAccountOnly");
  }
  if (/MOBILE_CROSS_ACCOUNT_FORBIDDEN/i.test(raw)) {
    return t("errors.mobileCrossAccountForbidden");
  }
  if (isTargetHostOfficialRelayUpdateError(raw)) {
    return t("errors.targetHostOfficialUpdateRequired");
  }
  if (/OFFICIAL_CLIENT_REQUIRED_FOR_CN_RELAY/i.test(raw)) {
    triggerForceOfficialUpdateModal();
    return t("errors.controllerOfficialUpdateRequiredForCnRelay");
  }
  if (isForceOfficialUpdateError(raw)) {
    triggerForceOfficialUpdateModal();
    return t("errors.mobileVersionTooOldGeneric");
  }
  if (/Command\s+[\w_]+\s+not\s+found/i.test(raw)) {
    triggerForceOfficialUpdateModal();
    return t("errors.nativeCoreUpgradeRequired");
  }
  if (/AGENT_SHIELD_PAUSED|agent_shield_paused/i.test(raw)) {
    return t("errors.agentShieldPaused");
  }
  if (/local_lan_only_mode/i.test(raw)) {
    return t("errors.localLanOnlyBlocked");
  }
  if (/lan_only_mode|Host is in LAN-Only Mode/i.test(raw)) {
    return t("errors.hostLanOnlyRejected");
  }
  if (/target_hosting_disabled|TARGET_HOSTING_DISABLED/i.test(raw)) {
    return t("kuku.targetHostingDisabledToast");
  }
  if (/kicked_by_host_user|KICKED_BY_HOST_USER/i.test(raw)) {
    return t("kuku.kickedByHostToast");
  }
  if (
    /target_offline_signaling|TARGET_OFFLINE_SIGNALING|not currently connected to signaling gateway/i.test(
      raw
    )
  ) {
    return t("kuku.targetOfflineSignalingToast");
  }
  if (/self_connection_forbidden|SELF_CONNECTION_FORBIDDEN/i.test(raw)) {
    return t("kuku.selfConnectionForbiddenToast");
  }
  if (/circular_control_forbidden|CIRCULAR_CONTROL_FORBIDDEN/i.test(raw)) {
    return t("kuku.circularControlForbiddenToast");
  }
  if (/cross_account_forbidden|CROSS_ACCOUNT_FORBIDDEN|cross-account control is disabled/i.test(raw)) {
    return t("kuku.crossAccountForbiddenToast");
  }
  if (/RELAY_QUOTA_EXCEEDED|relay_quota_exceeded|BPU_INSUFFICIENT/i.test(raw)) {
    return t("errors.relayQuotaExceeded");
  }
  if (
    /PEER_CONNECT_LOGIN_OR_RELAY_REQUIRED|Private WSS relay URL is not configured/i.test(
      raw
    )
  ) {
    return t("errors.peerConnectLoginOrRelayRequired");
  }
  if (/PEER_CODE_NOT_FOUND/i.test(raw)) {
    return t("errors.peerCodeNotFound");
  }
  if (/PEER_ID_REQUIRED/i.test(raw)) {
    return t("errors.peerIdRequired");
  }

  // 3. Terminal & MCP Capabilities
  if (raw.includes("PERM_TERMINAL_DISABLED")) {
    return t("terminal.errTerminalDisabled");
  }
  if (raw.includes("PERM_MCP_DISABLED") || /MCP_SCOPE_DENIED/i.test(raw)) {
    return t("errors.mcpDisabled");
  }
  if (raw.includes("PERM_PRIVILEGED_PORT_BLOCKED")) {
    return t("errors.privilegedPortBlocked");
  }
  if (raw.includes("HOST_USER_NOT_LOGGED_IN")) {
    return t("terminal.errHostUserNotLoggedIn");
  }
  if (raw.includes("HOST_SCREEN_LOCKED")) {
    return t("terminal.errHostScreenLocked");
  }
  if (raw.includes("TERM_VERIFY_RATE_LIMITED")) {
    return t("terminal.errVerifyRateLimited");
  }
  if (raw.includes("TERM_VERIFY_FAILED")) {
    return t("terminal.errVerifyFailed");
  }
  if (raw.includes("PRIVACY_BLACKOUT_WAYLAND_UNSUPPORTED")) {
    return t("stage.errPrivacyBlackoutWaylandUnsupported");
  }
  if (raw.includes("PLATFORM_CAP_UNSUPPORTED") || raw.includes("CAPABILITY_UNSUPPORTED")) {
    return t("terminal.errPlatformUnsupported");
  }
  if (raw.includes("SESSION_TERMINAL_LIMIT")) {
    return t("terminal.errSessionLimit");
  }

  // 4. Virtual Display & Resolution Errors
  if (raw.includes("VIRTUAL_DISPLAY_LIMIT_REACHED")) {
    return t("stage.errVirtualDisplayLimit");
  }
  if (raw.includes("VIRTUAL_DISPLAY_AUTO_FETCH_FAILED")) {
    return t("stage.errVirtualDisplayAutoFetchFailed");
  }
  if (raw.includes("VIRTUAL_DISPLAY_AUTO_INSTALL_FAILED")) {
    return t("stage.errVirtualDisplayAutoInstallFailed");
  }
  if (raw.includes("VIRTUAL_DISPLAY_WIN10_ADAPTER_INIT_FAILED")) {
    return t("stage.errVirtualDisplayWin10AdapterInitFailed");
  }
  if (
    raw.includes("VIRTUAL_DISPLAY_IDD_MISSING") ||
    raw.includes("VIRTUAL_DISPLAY_DRIVER_MISSING")
  ) {
    return t("stage.errVirtualDisplayIddMissing");
  }
  if (
    raw.includes("VIRTUAL_DISPLAY_UNSUPPORTED") ||
    raw.includes("VIRTUAL_DISPLAY_DESKTOP_ONLY") ||
    raw.includes("VIRTUAL_DISPLAY_OS_UNSUPPORTED") ||
    raw.includes("VIRTUAL_DISPLAY_NO_FREE_OUTPUT") ||
    raw.includes("VIRTUAL_DISPLAY_XRANDR_MISSING") ||
    raw.includes("VIRTUAL_DISPLAY_X11_UNAVAILABLE")
  ) {
    return t("stage.errVirtualDisplayUnsupported");
  }
  if (raw.includes("VIRTUAL_DISPLAY_PHYSICAL_PROTECTED")) {
    return t("stage.errVirtualDisplayPhysicalProtected");
  }
  if (raw.includes("VIRTUAL_DISPLAY_NOT_FOUND")) {
    return t("stage.errVirtualDisplayNotFound");
  }
  if (
    raw.includes("VIRTUAL_DISPLAY_CREATE_FAILED") ||
    raw.includes("VIRTUAL_DISPLAY_REMOVE_FAILED") ||
    raw.includes("VIRTUAL_DISPLAY_ENABLE_FAILED") ||
    /^(?:create_virtual_display_failed|remove_virtual_display_failed)(?::\s*(?:[A-Za-z0-9]+(?:_[A-Za-z0-9]+)+)?)?$/i.test(
      raw
    )
  ) {
    return t("stage.errVirtualDisplayFailed");
  }
  if (raw.includes("HIDPI_UNSUPPORTED_RDP")) {
    return t("stage.errHiDpiUnsupportedRdp");
  }
  if (
    raw.includes("HIDPI_UNSUPPORTED") ||
    raw.includes("HIDPI_MODE_UNSUPPORTED") ||
    raw.includes("DISPLAY_HIDPI_UNSUPPORTED")
  ) {
    return t("stage.errHiDpiUnsupported");
  }
  if (raw.includes("HIDPI_MODE_UNAVAILABLE")) {
    return t("stage.errHiDpiModeUnavailable");
  }
  if (raw.includes("DISPLAY_SCALE_UNSUPPORTED")) {
    return t("stage.errSystemScaleUnsupported");
  }
  if (raw.includes("DISPLAY_SCALE_UNAVAILABLE")) {
    return t("stage.errSystemScaleUnavailable");
  }
  if (raw.includes("COMBINED_DESKTOP_FIXED_TOPOLOGY")) {
    return t("stage.errCombinedDesktopFixedTopology");
  }
  if (/set_display_resolution_failed|display_modes_failed/i.test(raw)) {
    return t("errors.displayResolutionFailed");
  }
  if (/wol_bios_confirm_required/i.test(raw)) {
    return t("errors.wolBiosConfirmRequired");
  }
  if (/wol_verification_required/i.test(raw)) {
    return t("errors.wolVerificationRequired");
  }
  if (/wol_mac_required/i.test(raw)) {
    return t("errors.wolMacRequired");
  }
  if (/wol_not_configured|wol_disabled_on_host|wake-on-lan has not been configured/i.test(raw)) {
    return t("errors.wolNotConfigured");
  }
  if (/wol_unsupported_os/i.test(raw)) {
    return t("errors.wolUnsupportedOs");
  }

  // 5. File Transfer & Transport Errors
  if (/FILESYSTEM_SCOPE_DENIED|@drives requires full_filesystem scope/i.test(raw)) {
    return t("errors.filesystemScopeDenied");
  }
  if (/path traversal|PATH_TRAVERSAL_FORBIDDEN/i.test(raw)) {
    return t("errors.pathTraversalForbidden");
  }
  if (/exceeds 16 GiB safety limit|FILE_TOO_LARGE/i.test(raw)) {
    return t("errors.fileTooLarge");
  }
  if (/pkexec.*unavailable|Polkit.*unavailable/i.test(raw)) {
    return t("errors.pkexecUnavailable");
  }
  if (/pkexec|polkit authentication|authentication.*dismissed/i.test(raw)) {
    return t("errors.pkexecFailed");
  }
  if (isPermissionDeniedError(raw)) {
    return t("errors.permissionDenied");
  }
  if (/SELF_HOSTED_KEY_REQUIRED/i.test(raw)) {
    return t("errors.selfHostedKeyRequired");
  }
  if (/INVALID_RELAY_URL|cannot contain userinfo|official domain/i.test(raw)) {
    return t("errors.invalidRelayUrl");
  }
  if (/SELF_HOSTED_PUBKEY_MISMATCH|server_pubkey_hex mismatch/i.test(raw)) {
    return t("errors.selfHostedPubkeyMismatch");
  }
  if (/MOBILE_SELF_HOSTED_DISABLED/i.test(raw)) {
    return t("errors.mobileSelfHostedDisabled");
  }
  if (/BROWSER_WSS_REQUIRED/i.test(raw)) {
    return t("webLocal.browserWssRequired");
  }
  if (/HOST_KEY_CHANGED/i.test(raw)) {
    return t("webLocal.hostKeyChanged");
  }
  if (
    /remote RPC timed out|REMOTE_RPC_TIMED_OUT|pre-auth WS upgrade timeout|waiting for remote host relay handshake timed out|remote host did not respond to E2EE handshake|relay_host_join_timeout|KRP handshake timed out|E2EE handshake timed out/i.test(
      raw
    )
  ) {
    return t("errors.rpcTimedOut");
  }
  if (/remote connection closed while awaiting RPC/i.test(raw)) {
    return t("errors.rpcConnectionClosed");
  }
  if (
    /^(?:disconnected|remote peer disconnected|remote connection closed|relay_session_expired)$/i.test(
      raw
    )
  ) {
    return t("errors.peerDisconnected");
  }

  // 5b. Native SSH Fallback & Plane B E2EE Sync Vault Errors
  if (/E2EE_SYNC_INIT_REQUIRED/i.test(raw)) {
    return t("sshFallback.errSyncInitRequired");
  }
  if (/E2EE_SYNC_UNLOCK_REQUIRED/i.test(raw)) {
    return t("sshFallback.errSyncUnlockRequired");
  }
  if (/sync vault AEAD decryption failed/i.test(raw)) {
    return t("sshFallback.errSyncVaultDecryptFailed");
  }
  if (
    /sync vault SHA-256 checksum mismatch|sync vault ciphertext truncated|decompress sync vault failed|parse VaultSyncDocument failed/i.test(
      raw
    )
  ) {
    return t("sshFallback.errSyncVaultCorrupted");
  }
  if (/sync vault AEAD seal failed|invalid sync_dek/i.test(raw)) {
    return t("sshFallback.errSyncVaultEncryptFailed");
  }
  if (/SSH_CONNECT_TIMEOUT/i.test(raw)) {
    return t("sshFallback.errConnectTimeout");
  }
  if (/SSH_CONNECT_FAILED/i.test(raw)) {
    return t("sshFallback.errConnectFailed");
  }
  if (/SSH_HANDSHAKE_FAILED/i.test(raw)) {
    return t("sshFallback.errHandshakeFailed");
  }
  if (/SSH_AUTH_TIMEOUT/i.test(raw)) {
    return t("sshFallback.errAuthTimeout");
  }
  if (/SSH_AUTH_FAILED/i.test(raw)) {
    return t("sshFallback.errAuthFailed");
  }
  if (/SSH_KEY_INVALID/i.test(raw)) {
    return t("sshFallback.errKeyInvalid");
  }
  if (/SSH_CONFIG_MISSING/i.test(raw)) {
    return t("sshFallback.errConfigMissing");
  }
  if (/SSH_CONFIG_DISABLED/i.test(raw)) {
    return t("sshFallback.errConfigDisabled");
  }
  if (/SSH_SESSION_LIMIT/i.test(raw)) {
    return t("sshFallback.errSessionLimit");
  }
  if (/SSH_FALLBACK_UNSUPPORTED/i.test(raw)) {
    return t("sshFallback.errUnsupported");
  }
  if (/SSH_CHANNEL_FAILED|SSH_PTY_FAILED|SSH_SHELL_FAILED/i.test(raw)) {
    return t("sshFallback.errChannelFailed");
  }
  if (/SSH_CONFIG_INVALID/i.test(raw)) {
    if (/password/i.test(raw)) return t("sshFallback.errPasswordRequired");
    if (/private key/i.test(raw)) return t("sshFallback.errPrivateKeyRequired");
    return t("sshFallback.errConfigInvalid");
  }

  // 6. General Cloud API, Update, Network & Timeout Errors
  if (
    /INSUFFICIENT_STORAGE|no space left on device|os error 28\b|os error 112\b|storage full/i.test(
      raw
    )
  ) {
    return t("errors.insufficientStorageOta");
  }
  if (/\bforbidden\b|\bhttp 403\b/i.test(raw)) {
    return t("errors.forbidden");
  }
  if (
    /update check failed|failed to check.*update|ota.*failed|manifest.*fetch|checksum mismatch|sha256 mismatch|signature verification failed/i.test(
      raw
    )
  ) {
    return t("errors.updateCheckFailed");
  }
  if (
    /network error|failed to fetch|error sending request for url|dns error|name or service not known|connection refused|connection reset|broken pipe|connection aborted|unreachable|eof while parsing|\btls\b|\bssl\b|certificate/i.test(
      raw
    )
  ) {
    return t("errors.networkError");
  }
  if (/timed out|\btimeout\b/i.test(raw)) {
    return t("errors.operationTimedOut");
  }
  if (/\bexpired\b/i.test(raw)) {
    return t("errors.expired");
  }

  // 7. Never leak bare snake_case / UPPER_SNAKE_CASE error codes to end users
  const stripped = raw.replace(/^[A-Za-z0-9]+(?:_[A-Za-z0-9]+)+:\s*/, "").trim();
  if (/^[A-Za-z0-9]+(?:_[A-Za-z0-9]+)+$/.test(stripped)) {
    return t("errors.genericOperationFailed");
  }
  return stripped || t("errors.genericOperationFailed");
}
