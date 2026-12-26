//! Per-host offline local Authenticator TOTP connection verification (`docs/32`).
//!
//! - 100% offline, zero cloud dependency: 160-bit CSPRNG secret stays sealed inside
//!   `<data_dir>/host_totp.enc` (`ChaCha20-Poly1305`, random 12-byte nonce, AAD = `host_id`).
//! - RFC 6238 HMAC-SHA1, 6 digits, 30-second step, `±1` step tolerance (`[T-1, T, T+1]`),
//!   non-short-circuiting constant-time comparison, and persisted anti-replay `last_used_step`.
//! - 6 single-use `XXXX-XXXX` emergency recovery codes stored inside the same AEAD vault.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::Zeroize;

pub const HOST_TOTP_FILE_NAME: &str = "host_totp.enc";
pub const HOST_TOTP_DIGITS: u8 = 6;
pub const HOST_TOTP_PERIOD_SECS: u16 = 30;
pub const HOST_TOTP_RECOVERY_COUNT: usize = 6;
const HOST_TOTP_SECRET_BYTES: usize = 20; // 160-bit
const HOST_TOTP_MAGIC: &[u8; 4] = b"KHTP";
const HOST_TOTP_FORMAT_VERSION: u8 = 1;
const NONCE_LEN: usize = 12;

const BASE32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const RECOVERY_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Normalizes a user-entered TOTP or recovery code: trims whitespace, uppercases ASCII,
/// and keeps only ASCII alphanumeric characters (`A-Z0-9`).
pub fn normalize_host_totp_input(raw: &str) -> String {
    raw.trim()
        .to_ascii_uppercase()
        .bytes()
        .filter(|b| b.is_ascii_alphanumeric())
        .map(char::from)
        .collect()
}

/// Returns the domain-separated plaintext string used for KRP channel-bound TOTP proofs (`docs/32` §4).
pub fn host_totp_domain_string(raw_code: &str) -> String {
    format!("kuku-host-totp-v1:{}", normalize_host_totp_input(raw_code))
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Encodes raw bytes as RFC 4648 Base32 without padding.
pub fn base32_encode_nopad(input: &[u8]) -> String {
    let mut out = String::with_capacity((input.len() * 8).div_ceil(5));
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for &byte in input {
        acc = (acc << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            let idx = ((acc >> bits) & 0x1F) as usize;
            out.push(BASE32_ALPHABET[idx] as char);
        }
    }
    if bits > 0 {
        let idx = ((acc << (5 - bits)) & 0x1F) as usize;
        out.push(BASE32_ALPHABET[idx] as char);
    }
    out
}

/// Decodes RFC 4648 Base32 (ignoring whitespace, hyphens, and trailing `=` padding).
pub fn base32_decode_nopad(encoded: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(encoded.len() * 5 / 8);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for b in encoded.bytes() {
        if b.is_ascii_whitespace() || b == b'-' || b == b'=' {
            continue;
        }
        let val: u8 = match b.to_ascii_uppercase() {
            b'A'..=b'Z' => b.to_ascii_uppercase() - b'A',
            b'2'..=b'7' => 26 + (b - b'2'),
            _ => return Err("invalid Base32 character in TOTP secret".to_owned()),
        };
        acc = (acc << 5) | u32::from(val);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

/// Percent-encodes an RFC 3986 path/label segment for `otpauth://` URIs without extra crates.
fn percent_encode_label(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Builds a standard `otpauth://totp/KuKuHost:<label>?...` URI compatible with mainstream Authenticators.
pub fn build_otpauth_uri(label: &str, secret_b32: &str) -> String {
    let clean_label = {
        let t = label.trim();
        if t.is_empty() { "Host" } else { t }
    };
    let encoded_label = percent_encode_label(clean_label);
    format!(
        "otpauth://totp/KuKuHost:{encoded_label}?secret={secret_b32}&issuer=KuKuRemote&algorithm=SHA1&digits={HOST_TOTP_DIGITS}&period={HOST_TOTP_PERIOD_SECS}"
    )
}

/// Computes a 6-digit RFC 6238 HMAC-SHA1 HOTP/TOTP code for a given time step counter.
pub fn compute_totp_for_step(secret: &[u8], step: u64) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
    let tag = hmac::sign(&key, &step.to_be_bytes());
    let digest = tag.as_ref();
    let offset = (digest[digest.len() - 1] & 0x0F) as usize;
    let bin_code = ((u32::from(digest[offset]) & 0x7F) << 24)
        | (u32::from(digest[offset + 1]) << 16)
        | (u32::from(digest[offset + 2]) << 8)
        | u32::from(digest[offset + 3]);
    let code = bin_code % 1_000_000;
    format!("{code:06}")
}

fn generate_random_secret_b32() -> Result<String, String> {
    let rng = SystemRandom::new();
    let mut raw = [0u8; HOST_TOTP_SECRET_BYTES];
    rng.fill(&mut raw)
        .map_err(|_| "failed to generate CSPRNG TOTP secret".to_owned())?;
    let b32 = base32_encode_nopad(&raw);
    raw.zeroize();
    Ok(b32)
}

fn generate_recovery_codes() -> Result<Vec<String>, String> {
    let rng = SystemRandom::new();
    let mut codes = Vec::with_capacity(HOST_TOTP_RECOVERY_COUNT);
    for _ in 0..HOST_TOTP_RECOVERY_COUNT {
        let mut buf = [0u8; 8];
        rng.fill(&mut buf)
            .map_err(|_| "failed to generate CSPRNG recovery codes".to_owned())?;
        let mut code = String::with_capacity(9);
        for (i, &b) in buf.iter().enumerate() {
            if i == 4 {
                code.push('-');
            }
            code.push(RECOVERY_ALPHABET[(b & 0x1F) as usize] as char);
        }
        buf.zeroize();
        codes.push(code);
    }
    Ok(codes)
}

/// Non-short-circuiting check of a raw 6-digit code across `[T-1, T, T+1]`, returning the highest
/// matching step strictly greater than `last_used_step` (if any).
fn match_totp_step_raw(
    secret: &[u8],
    normalized_code: &str,
    now_secs: u64,
    last_used_step: u64,
) -> Option<u64> {
    if normalized_code.len() != usize::from(HOST_TOTP_DIGITS)
        || !normalized_code.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let cur_step = now_secs / u64::from(HOST_TOTP_PERIOD_SECS);
    let steps = [
        cur_step.saturating_sub(1),
        cur_step,
        cur_step.saturating_add(1),
    ];
    let mut matched = false;
    let mut best_step = 0u64;
    for step in steps {
        let expected = compute_totp_for_step(secret, step);
        let eq = bool::from(expected.as_bytes().ct_eq(normalized_code.as_bytes()));
        if eq && step > last_used_step && (!matched || step > best_step) {
            matched = true;
            best_step = step;
        }
    }
    matched.then_some(best_step)
}

/// Non-short-circuiting check of a channel-bound proof across `[T-1, T, T+1]`, returning the
/// highest matching step strictly greater than `last_used_step` (if any).
fn match_totp_step_channel_bound(
    secret: &[u8],
    transcript_id: &[u8; 32],
    proof: &str,
    allow_legacy_pin_proof: bool,
    now_secs: u64,
    last_used_step: u64,
) -> Option<u64> {
    let cur_step = now_secs / u64::from(HOST_TOTP_PERIOD_SECS);
    let steps = [
        cur_step.saturating_sub(1),
        cur_step,
        cur_step.saturating_add(1),
    ];
    let mut matched = false;
    let mut best_step = 0u64;
    for step in steps {
        let candidate = compute_totp_for_step(secret, step);
        let domain = format!("kuku-host-totp-v1:{candidate}");
        let domain_ok =
            crate::e2ee::verify_exact_pin_channel_binding(transcript_id, proof, &domain);
        let legacy_ok = allow_legacy_pin_proof
            && (crate::e2ee::verify_exact_pin_channel_binding(transcript_id, proof, &candidate)
                || crate::e2ee::verify_dynamic_token_channel_binding(
                    transcript_id,
                    proof,
                    &candidate,
                ));
        if (domain_ok || legacy_ok) && step > last_used_step && (!matched || step > best_step) {
            matched = true;
            best_step = step;
        }
    }
    matched.then_some(best_step)
}

fn match_recovery_code_raw(codes: &[String], normalized_input: &str) -> Option<usize> {
    if normalized_input.is_empty() {
        return None;
    }
    let mut hit: Option<usize> = None;
    for (idx, stored) in codes.iter().enumerate() {
        let norm_stored = normalize_host_totp_input(stored);
        let eq = norm_stored.len() == normalized_input.len()
            && bool::from(norm_stored.as_bytes().ct_eq(normalized_input.as_bytes()));
        if eq && hit.is_none() {
            hit = Some(idx);
        }
    }
    hit
}

fn match_recovery_code_channel_bound(
    codes: &[String],
    transcript_id: &[u8; 32],
    proof: &str,
    allow_legacy_pin_proof: bool,
) -> Option<usize> {
    let mut hit: Option<usize> = None;
    for (idx, stored) in codes.iter().enumerate() {
        let norm_stored = normalize_host_totp_input(stored);
        if norm_stored.is_empty() {
            continue;
        }
        let domain = format!("kuku-host-totp-v1:{norm_stored}");
        let domain_ok =
            crate::e2ee::verify_exact_pin_channel_binding(transcript_id, proof, &domain);
        let legacy_ok = allow_legacy_pin_proof
            && (crate::e2ee::verify_exact_pin_channel_binding(transcript_id, proof, stored.trim())
                || crate::e2ee::verify_exact_pin_channel_binding(
                    transcript_id,
                    proof,
                    &norm_stored,
                )
                || crate::e2ee::verify_dynamic_token_channel_binding(
                    transcript_id,
                    proof,
                    &norm_stored,
                ));
        if (domain_ok || legacy_ok) && hit.is_none() {
            hit = Some(idx);
        }
    }
    hit
}

fn derive_vault_key(local_key: &[u8; 32], host_id: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"kuku-host-totp-vault-v1\0");
    h.update(local_key);
    h.update(b"\0");
    h.update(host_id.trim().as_bytes());
    h.finalize().into()
}

fn seal_vault_bytes(key_bytes: &[u8; 32], host_id: &str, plaintext: &[u8]) -> Result<Vec<u8>, String> {
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, key_bytes)
        .map_err(|_| "failed to initialize host TOTP AEAD key".to_owned())?;
    let key = LessSafeKey::new(unbound);
    let rng = SystemRandom::new();
    let mut nonce_bytes = [0u8; NONCE_LEN];
    rng.fill(&mut nonce_bytes)
        .map_err(|_| "failed to generate host TOTP AEAD nonce".to_owned())?;
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);
    let mut in_out = plaintext.to_vec();
    key.seal_in_place_append_tag(nonce, Aad::from(host_id.trim().as_bytes()), &mut in_out)
        .map_err(|_| "failed to seal host TOTP vault".to_owned())?;
    let mut out = Vec::with_capacity(4 + 1 + NONCE_LEN + in_out.len());
    out.extend_from_slice(HOST_TOTP_MAGIC);
    out.push(HOST_TOTP_FORMAT_VERSION);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&in_out);
    in_out.zeroize();
    Ok(out)
}

fn open_vault_bytes(key_bytes: &[u8; 32], host_id: &str, blob: &[u8]) -> Result<Vec<u8>, String> {
    let header_len = 4 + 1 + NONCE_LEN;
    if blob.len() < header_len + CHACHA20_POLY1305.tag_len() {
        return Err("host TOTP vault file truncated".to_owned());
    }
    if &blob[..4] != HOST_TOTP_MAGIC || blob[4] != HOST_TOTP_FORMAT_VERSION {
        return Err("host TOTP vault header mismatch".to_owned());
    }
    let mut nonce_bytes = [0u8; NONCE_LEN];
    nonce_bytes.copy_from_slice(&blob[5..header_len]);
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, key_bytes)
        .map_err(|_| "failed to initialize host TOTP AEAD key".to_owned())?;
    let key = LessSafeKey::new(unbound);
    let mut buf = blob[header_len..].to_vec();
    let plain = key
        .open_in_place(nonce, Aad::from(host_id.trim().as_bytes()), &mut buf)
        .map_err(|_| "host TOTP vault AEAD authentication failed".to_owned())?;
    Ok(plain.to_vec())
}

fn write_atomic_private_bytes(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = dest.with_file_name(format!(
        ".{}.tmp.{}",
        dest.file_name().and_then(|n| n.to_str()).unwrap_or("totp"),
        uuid::Uuid::new_v4().simple()
    ));
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| format!("create temp host TOTP vault failed: {e}"))?;
        f.write_all(bytes)
            .and_then(|_| f.sync_all())
            .map_err(|e| {
                let _ = fs::remove_file(&tmp);
                format!("write temp host TOTP vault failed: {e}")
            })?;
    }
    #[cfg(not(unix))]
    {
        fs::write(&tmp, bytes).map_err(|e| format!("write temp host TOTP vault failed: {e}"))?;
    }
    fs::rename(&tmp, dest).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("finalize host TOTP vault failed: {e}")
    })
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HostTotpState {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    secret_b32: Option<String>,
    #[serde(default)]
    pending_secret_b32: Option<String>,
    #[serde(default)]
    last_used_step: u64,
    #[serde(default)]
    recovery_codes: Vec<String>,
}

impl Drop for HostTotpState {
    fn drop(&mut self) {
        if let Some(ref mut s) = self.secret_b32 {
            s.zeroize();
        }
        if let Some(ref mut s) = self.pending_secret_b32 {
            s.zeroize();
        }
        for c in &mut self.recovery_codes {
            c.zeroize();
        }
    }
}

/// Snapshot of local TOTP vault enrollment status (never exposes secret material).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostTotpVaultSnapshot {
    pub enabled: bool,
    pub pending_setup: bool,
    pub recovery_codes_remaining: usize,
}

/// Output returned by [`HostTotpVault::begin_setup`].
#[derive(Debug, Clone)]
pub struct HostTotpBeginSetupResult {
    pub secret_base32: String,
    pub otpauth_uri: String,
    pub digits: u8,
    pub period: u16,
}

/// ChaCha20-Poly1305 AEAD-sealed per-host local Authenticator TOTP vault (`<data_dir>/host_totp.enc`).
pub struct HostTotpVault {
    file_path: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    host_id: String,
    aead_key: [u8; 32],
    state: Mutex<HostTotpState>,
}

impl Drop for HostTotpVault {
    fn drop(&mut self) {
        self.aead_key.zeroize();
    }
}

impl HostTotpVault {
    /// Creates an ephemeral in-memory vault (for tests or read-only portable mode).
    pub fn in_memory(host_id: impl Into<String>) -> Self {
        let mut local_key = [0u8; 32];
        let _ = SystemRandom::new().fill(&mut local_key);
        let hid = host_id.into();
        let aead_key = derive_vault_key(&local_key, &hid);
        local_key.zeroize();
        Self {
            file_path: None,
            data_dir: None,
            host_id: hid,
            aead_key,
            state: Mutex::new(HostTotpState::default()),
        }
    }

    /// Loads `<data_dir>/host_totp.enc` (returning disabled default if missing) using the
    /// directory's shared `.host_pin_master.key` and `host_id` as AAD.
    pub fn load_or_create(data_dir: &Path, host_id: impl Into<String>) -> Result<Self, String> {
        let mut local_key = crate::e2ee::load_or_create_local_vault_key(data_dir)?;
        let hid = host_id.into();
        let aead_key = derive_vault_key(&local_key, &hid);
        local_key.zeroize();
        let file_path = data_dir.join(HOST_TOTP_FILE_NAME);
        let state = Self::load_state_from_path(&file_path, &aead_key, &hid)?;
        Ok(Self {
            file_path: Some(file_path),
            data_dir: Some(data_dir.to_path_buf()),
            host_id: hid,
            aead_key,
            state: Mutex::new(state),
        })
    }

    fn load_state_from_path(
        file_path: &Path,
        aead_key: &[u8; 32],
        host_id: &str,
    ) -> Result<HostTotpState, String> {
        if !file_path.is_file() {
            return Ok(HostTotpState::default());
        }
        let blob = fs::read(file_path).map_err(|e| format!("read host TOTP vault failed: {e}"))?;
        let mut plain = open_vault_bytes(aead_key, host_id, &blob)?;
        let parsed = serde_json::from_slice::<HostTotpState>(&plain)
            .map_err(|e| format!("parse host TOTP vault failed: {e}"));
        plain.zeroize();
        parsed
    }

    /// Reloads vault state (and local key) from disk — used by Linux pre-login resume.
    pub fn reload(&self) -> Result<(), String> {
        let (Some(file_path), Some(data_dir)) = (&self.file_path, &self.data_dir) else {
            return Ok(());
        };
        let mut local_key = crate::e2ee::load_or_create_local_vault_key(data_dir)?;
        let key = derive_vault_key(&local_key, &self.host_id);
        local_key.zeroize();
        let next = Self::load_state_from_path(file_path, &key, &self.host_id)?;
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "host TOTP vault lock poisoned".to_owned())?;
        *guard = next;
        Ok(())
    }

    fn persist_locked(&self, st: &HostTotpState) -> Result<(), String> {
        let Some(ref path) = self.file_path else {
            return Ok(());
        };
        let mut json =
            serde_json::to_vec(st).map_err(|e| format!("serialize host TOTP vault failed: {e}"))?;
        let sealed = seal_vault_bytes(&self.aead_key, &self.host_id, &json);
        json.zeroize();
        let blob = sealed?;
        write_atomic_private_bytes(path, &blob)
    }

    pub fn snapshot(&self) -> HostTotpVaultSnapshot {
        let Ok(st) = self.state.lock() else {
            return HostTotpVaultSnapshot::default();
        };
        HostTotpVaultSnapshot {
            enabled: st.enabled && st.secret_b32.as_deref().is_some_and(|s| !s.is_empty()),
            pending_setup: st
                .pending_secret_b32
                .as_deref()
                .is_some_and(|s| !s.is_empty()),
            recovery_codes_remaining: st.recovery_codes.len(),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.snapshot().enabled
    }

    /// Generates a new pending 160-bit TOTP secret. Strictly rejects when TOTP is already enabled
    /// so an active factor can never be silently overwritten without disabling it first.
    pub fn begin_setup(&self, label: &str) -> Result<HostTotpBeginSetupResult, String> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| "host TOTP vault lock poisoned".to_owned())?;
        if st.enabled && st.secret_b32.as_deref().is_some_and(|s| !s.is_empty()) {
            return Err(
                "HOST_TOTP_ALREADY_ENABLED: 请先验证关闭当前本机验证器后，再重新绑定新的设备密钥"
                    .to_owned(),
            );
        }
        let secret_b32 = generate_random_secret_b32()?;
        let otpauth_uri = build_otpauth_uri(label, &secret_b32);
        st.pending_secret_b32 = Some(secret_b32.clone());
        self.persist_locked(&st)?;
        Ok(HostTotpBeginSetupResult {
            secret_base32: secret_b32,
            otpauth_uri,
            digits: HOST_TOTP_DIGITS,
            period: HOST_TOTP_PERIOD_SECS,
        })
    }

    /// Verifies the pending secret against a user-entered 6-digit code, activates TOTP, generates
    /// 6 single-use recovery codes, persists atomically, and returns the recovery codes once.
    pub fn confirm_setup(&self, code: &str, now_secs: u64) -> Result<Vec<String>, String> {
        let norm = normalize_host_totp_input(code);
        let mut st = self
            .state
            .lock()
            .map_err(|_| "host TOTP vault lock poisoned".to_owned())?;
        if st.enabled && st.secret_b32.as_deref().is_some_and(|s| !s.is_empty()) {
            return Err("HOST_TOTP_ALREADY_ENABLED: 本机验证器已处于启用状态".to_owned());
        }
        let Some(pending_b32) = st.pending_secret_b32.clone() else {
            return Err("HOST_TOTP_NO_PENDING_SETUP: 未找到待激活的本机验证器密钥".to_owned());
        };
        let mut secret = base32_decode_nopad(&pending_b32)?;
        let matched_step = match_totp_step_raw(&secret, &norm, now_secs, 0);
        secret.zeroize();
        let Some(step) = matched_step else {
            return Err("HOST_TOTP_INVALID_CODE: 6 位动态验证码不正确，请检查设备时钟后重试".to_owned());
        };
        let recovery_codes = generate_recovery_codes()?;
        if let Some(ref mut old) = st.pending_secret_b32 {
            old.zeroize();
        }
        st.pending_secret_b32 = None;
        st.secret_b32 = Some(pending_b32);
        st.enabled = true;
        st.last_used_step = step;
        st.recovery_codes = recovery_codes.clone();
        self.persist_locked(&st)?;
        Ok(recovery_codes)
    }

    /// Verifies a KRP channel-bound proof against active TOTP (`[T-1, T, T+1]`, anti-replay) or
    /// any unused emergency recovery code (atomically consumed on success).
    pub fn verify_channel_bound_proof(
        &self,
        transcript_id: &[u8; 32],
        proof: &str,
        allow_legacy_pin_proof: bool,
        now_secs: u64,
    ) -> bool {
        let clean_proof = proof.trim();
        if clean_proof.is_empty() {
            return false;
        }
        let Ok(mut st) = self.state.lock() else {
            return false;
        };
        if !st.enabled {
            return false;
        }
        let Some(secret_b32) = st.secret_b32.clone() else {
            return false;
        };
        if let Ok(mut secret) = base32_decode_nopad(&secret_b32) {
            let step_opt = match_totp_step_channel_bound(
                &secret,
                transcript_id,
                clean_proof,
                allow_legacy_pin_proof,
                now_secs,
                st.last_used_step,
            );
            secret.zeroize();
            if let Some(step) = step_opt {
                st.last_used_step = step;
                if self.persist_locked(&st).is_err() {
                    return false;
                }
                return true;
            }
        }
        if let Some(idx) = match_recovery_code_channel_bound(
            &st.recovery_codes,
            transcript_id,
            clean_proof,
            allow_legacy_pin_proof,
        ) {
            let mut removed = st.recovery_codes.remove(idx);
            removed.zeroize();
            if self.persist_locked(&st).is_err() {
                return false;
            }
            return true;
        }
        false
    }

    /// Verifies a local raw 6-digit TOTP code or recovery code for privileged local operations
    /// (disabling TOTP or regenerating recovery codes). Enforces anti-replay & single-use removal.
    pub fn verify_raw_code_or_recovery(
        &self,
        code: Option<&str>,
        recovery_code: Option<&str>,
        now_secs: u64,
    ) -> bool {
        let Ok(mut st) = self.state.lock() else {
            return false;
        };
        if !st.enabled {
            return false;
        }
        if let Some(raw_code) = code.map(str::trim).filter(|s| !s.is_empty()) {
            let norm = normalize_host_totp_input(raw_code);
            if let Some(ref secret_b32) = st.secret_b32
                && let Ok(mut secret) = base32_decode_nopad(secret_b32)
            {
                let step_opt = match_totp_step_raw(&secret, &norm, now_secs, st.last_used_step);
                secret.zeroize();
                if let Some(step) = step_opt {
                    st.last_used_step = step;
                    return self.persist_locked(&st).is_ok();
                }
            }
        }
        if let Some(raw_rc) = recovery_code.map(str::trim).filter(|s| !s.is_empty()) {
            let norm = normalize_host_totp_input(raw_rc);
            if let Some(idx) = match_recovery_code_raw(&st.recovery_codes, &norm) {
                let mut removed = st.recovery_codes.remove(idx);
                removed.zeroize();
                return self.persist_locked(&st).is_ok();
            }
        }
        false
    }

    /// Disables local TOTP and wipes secret / pending secret / recovery codes, persisting the
    /// cleared AEAD vault so Linux pre-login sync overwrites any previously synced `host_totp.enc`.
    pub fn disable(&self) -> Result<(), String> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| "host TOTP vault lock poisoned".to_owned())?;
        st.enabled = false;
        if let Some(ref mut s) = st.secret_b32 {
            s.zeroize();
        }
        st.secret_b32 = None;
        if let Some(ref mut s) = st.pending_secret_b32 {
            s.zeroize();
        }
        st.pending_secret_b32 = None;
        st.last_used_step = 0;
        for c in &mut st.recovery_codes {
            c.zeroize();
        }
        st.recovery_codes.clear();
        self.persist_locked(&st)
    }

    /// Regenerates all 6 single-use recovery codes after verifying a live 6-digit TOTP code.
    pub fn regenerate_recovery_codes(&self, code: &str, now_secs: u64) -> Result<Vec<String>, String> {
        let norm = normalize_host_totp_input(code);
        let mut st = self
            .state
            .lock()
            .map_err(|_| "host TOTP vault lock poisoned".to_owned())?;
        if !st.enabled {
            return Err("HOST_TOTP_NOT_ENABLED: 本机验证器尚未启用".to_owned());
        }
        let Some(ref secret_b32) = st.secret_b32 else {
            return Err("HOST_TOTP_NOT_ENABLED: 本机验证器尚未启用".to_owned());
        };
        let mut secret = base32_decode_nopad(secret_b32)?;
        let step_opt = match_totp_step_raw(&secret, &norm, now_secs, st.last_used_step);
        secret.zeroize();
        let Some(step) = step_opt else {
            return Err("HOST_TOTP_INVALID_CODE: 6 位动态验证码不正确或已被使用".to_owned());
        };
        let next_codes = generate_recovery_codes()?;
        st.last_used_step = step;
        for c in &mut st.recovery_codes {
            c.zeroize();
        }
        st.recovery_codes = next_codes.clone();
        self.persist_locked(&st)?;
        Ok(next_codes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6238_official_sha1_test_vectors() {
        // RFC 6238 Appendix B secret: ASCII "12345678901234567890"
        let secret = b"12345678901234567890";
        let vectors = [
            (59u64, "287082"),
            (1_111_111_109u64, "081804"),
            (1_111_111_111u64, "050471"),
            (1_234_567_890u64, "005924"),
            (2_000_000_000u64, "279037"),
            (20_000_000_000u64, "353130"),
        ];
        for (ts, expected) in vectors {
            let code = compute_totp_for_step(secret, ts / 30);
            assert_eq!(code, expected, "RFC 6238 mismatch at ts={ts}");
        }
    }

    #[test]
    fn base32_and_otpauth_uri_roundtrip() {
        let raw = b"12345678901234567890";
        let b32 = base32_encode_nopad(raw);
        assert_eq!(b32, "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        assert_eq!(base32_decode_nopad(&b32).unwrap(), raw);
        let uri = build_otpauth_uri("Office Mac Mini", &b32);
        assert_eq!(
            uri,
            format!(
                "otpauth://totp/KuKuHost:Office%20Mac%20Mini?secret={b32}&issuer=KuKuRemote&algorithm=SHA1&digits=6&period=30"
            )
        );
    }

    #[test]
    fn setup_confirm_reject_double_enable_window_and_replay() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-host-totp-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        let vault = HostTotpVault::load_or_create(&dir, "host-abc").unwrap();
        assert!(!vault.is_enabled());

        let setup = vault.begin_setup("TestHost").unwrap();
        let secret = base32_decode_nopad(&setup.secret_base32).unwrap();
        let base_ts = 1_700_000_010u64;
        let base_step = base_ts / 30;
        let code_t = compute_totp_for_step(&secret, base_step);

        let recovery = vault.confirm_setup(&code_t, base_ts).unwrap();
        assert_eq!(recovery.len(), HOST_TOTP_RECOVERY_COUNT);
        assert!(vault.is_enabled());

        // Double begin_setup must be strictly rejected while enabled.
        assert!(vault.begin_setup("TestHost").is_err());

        // Replay of the exact same step must be rejected.
        let tid = [0x42u8; 32];
        let proof_t = crate::e2ee::compute_host_totp_channel_binding(&tid, &code_t);
        assert!(!vault.verify_channel_bound_proof(&tid, &proof_t, false, base_ts));

        // ±1 window: T+1 accepted at base_ts, then replaying T (older than last_used_step) rejected.
        let code_next = compute_totp_for_step(&secret, base_step + 1);
        let proof_next = crate::e2ee::compute_host_totp_channel_binding(&tid, &code_next);
        assert!(vault.verify_channel_bound_proof(&tid, &proof_next, false, base_ts));
        assert!(!vault.verify_channel_bound_proof(&tid, &proof_next, false, base_ts));

        // Legacy pin proof compatibility.
        let code_t2 = compute_totp_for_step(&secret, base_step + 2);
        let legacy_proof = crate::e2ee::compute_pin_channel_binding(&tid, &code_t2);
        assert!(!vault.verify_channel_bound_proof(&tid, &legacy_proof, false, base_ts + 60));
        assert!(vault.verify_channel_bound_proof(&tid, &legacy_proof, true, base_ts + 60));

        // Recovery code is single-use and case/hyphen-insensitive.
        let rc_lower = recovery[0].to_ascii_lowercase().replace('-', "");
        let rc_proof = crate::e2ee::compute_host_totp_channel_binding(&tid, &rc_lower);
        assert!(vault.verify_channel_bound_proof(&tid, &rc_proof, false, base_ts + 60));
        assert!(!vault.verify_channel_bound_proof(&tid, &rc_proof, false, base_ts + 60));
        assert_eq!(vault.snapshot().recovery_codes_remaining, 5);

        // Wrong host_id AAD fails decryption on reload.
        assert!(HostTotpVault::load_or_create(&dir, "other-host").is_err());

        // Reload preserves last_used_step and remaining recovery codes.
        let reloaded = HostTotpVault::load_or_create(&dir, "host-abc").unwrap();
        assert!(reloaded.is_enabled());
        assert_eq!(reloaded.snapshot().recovery_codes_remaining, 5);
        assert!(!reloaded.verify_channel_bound_proof(&tid, &legacy_proof, true, base_ts + 60));

        // Disable wipes everything and persists disabled state.
        reloaded.disable().unwrap();
        assert!(!reloaded.is_enabled());
        let after_disable = HostTotpVault::load_or_create(&dir, "host-abc").unwrap();
        assert!(!after_disable.is_enabled());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn raw_verify_and_regenerate_recovery_codes() {
        let vault = HostTotpVault::in_memory("host-mem");
        let setup = vault.begin_setup("MemHost").unwrap();
        let secret = base32_decode_nopad(&setup.secret_base32).unwrap();
        let ts = 1_700_001_000u64;
        let step = ts / 30;
        let initial_rc = vault
            .confirm_setup(&compute_totp_for_step(&secret, step), ts)
            .unwrap();
        let new_rc = vault
            .regenerate_recovery_codes(&compute_totp_for_step(&secret, step + 1), ts + 30)
            .unwrap();
        assert_eq!(new_rc.len(), 6);
        assert!(!vault.verify_raw_code_or_recovery(None, Some(&initial_rc[0]), ts + 60));
        assert!(vault.verify_raw_code_or_recovery(None, Some(&new_rc[0]), ts + 60));
        assert!(!vault.verify_raw_code_or_recovery(None, Some(&new_rc[0]), ts + 60));
    }

    #[test]
    fn vault_disk_format_hides_plaintext_secrets_and_rejects_corruption_and_bad_base32() {
        assert!(base32_decode_nopad("GEZD-GNBV ===").is_ok());
        assert!(base32_decode_nopad("INVALID89!").is_err());

        let dir = std::env::temp_dir().join(format!(
            "kuku-host-totp-corrupt-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        let vault = HostTotpVault::load_or_create(&dir, "host-seal").unwrap();
        let setup = vault.begin_setup("SealedHost").unwrap();
        let secret = base32_decode_nopad(&setup.secret_base32).unwrap();
        let ts = 1_700_002_000u64;
        let recovery = vault
            .confirm_setup(&compute_totp_for_step(&secret, ts / 30), ts)
            .unwrap();

        let vault_path = dir.join(HOST_TOTP_FILE_NAME);
        let raw_blob = fs::read(&vault_path).unwrap();
        assert_eq!(&raw_blob[..4], b"KHTP");
        assert_eq!(raw_blob[4], 1);
        let lossy = String::from_utf8_lossy(&raw_blob);
        assert!(
            !lossy.contains(&setup.secret_base32),
            "host_totp.enc must never expose plaintext secret_base32"
        );
        for rc in &recovery {
            assert!(
                !lossy.contains(rc),
                "host_totp.enc must never expose plaintext recovery code"
            );
        }

        // Bit-flipped AEAD tag/ciphertext must fail authentication.
        let mut flipped = raw_blob.clone();
        let last = flipped.len() - 1;
        flipped[last] ^= 0x5A;
        fs::write(&vault_path, &flipped).unwrap();
        assert!(HostTotpVault::load_or_create(&dir, "host-seal").is_err());

        // Unsupported version header must fail.
        let mut bad_ver = raw_blob.clone();
        bad_ver[4] = 99;
        fs::write(&vault_path, &bad_ver).unwrap();
        assert!(HostTotpVault::load_or_create(&dir, "host-seal").is_err());

        // Bad magic header and truncated file must fail.
        let mut bad_magic = raw_blob;
        bad_magic[..4].copy_from_slice(b"XXXX");
        fs::write(&vault_path, &bad_magic).unwrap();
        assert!(HostTotpVault::load_or_create(&dir, "host-seal").is_err());

        fs::write(&vault_path, b"KHTP\x01short").unwrap();
        assert!(HostTotpVault::load_or_create(&dir, "host-seal").is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
