//! Low-latency `KRP-UDP` ChaCha20-Poly1305 Encrypted Datagram Fast-Path (`docs/08` §5.2).
//!
//! Eliminates TCP head-of-line (HOL) retransmit stalls for real-time video (`OP_VIDEO_FRAME`),
//! sub-millisecond input (`OP_INPUT_*`), and congestion ACKs (`OP_VIDEO_ACK`) whenever direct or
//! NAT-mapped UDP reachability exists between controller and host, seamlessly falling back to
//! KRP WebSocket/TCP when carrier firewalls block UDP.
//!
//! Security invariants:
//! - Every datagram is AEAD-authenticated with per-session 256-bit `ChaCha20-Poly1305` keys
//!   exchanged inside the authenticated `Welcome` handshake (`Aad` binds header + `session_id` +
//!   direction bit + monotonic 64-bit `nonce_seq`).
//! - Unauthenticated or replayed UDP packets are silently dropped in O(1) without allocating or
//!   amplifying traffic (zero reflection/RCE surface).

use std::collections::HashMap;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use rand::RngCore;
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use ring::digest::{SHA256, digest};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

pub const KRP_UDP_MAGIC: [u8; 2] = *b"KU";
/// Direct-only `Weak` selective single-block (`<= 64B`) prefix AEAD datagram magic (`b"KW"`).
/// Automatically dropped at line 1 by all Relay UDP forwarders (`pkt[0..2] != b"KU"`).
pub const KRP_UDP_WEAK_MAGIC: [u8; 2] = *b"KW";
/// Direct-only `None` zero-encryption media datagram magic (`b"KC"`).
/// Automatically dropped at line 1 by all Relay UDP forwarders (`pkt[0..2] != b"KU"`).
pub const KRP_UDP_CLEAR_MAGIC: [u8; 2] = *b"KC";
pub const WEAK_UDP_PREFIX_MAX: usize = 64;
const WEAK_UDP_WIRE_HDR_LEN: usize = 22;
pub const UDP_PKT_PROBE: u8 = 0x01;
pub const UDP_PKT_PROBE_ACK: u8 = 0x02;
pub const UDP_PKT_CTRL_INPUT: u8 = 0x03;
pub const UDP_PKT_VIDEO_FRAG: u8 = 0x04;
pub const UDP_PKT_RELAY_BIND: u8 = 0x05;
pub const UDP_PKT_RELAY_BIND_ACK: u8 = 0x06;
pub const UDP_PKT_VIDEO_FEC_PARITY: u8 = 0x07;
pub const UDP_PKT_VIDEO_NACK: u8 = 0x08;
pub const UDP_PKT_VIDEO_RTX: u8 = 0x09;
pub const UDP_PKT_EDGE_ECHO_REQ: u8 = 0x0A;
pub const UDP_PKT_EDGE_ECHO_RESP: u8 = 0x0B;
pub const UDP_PKT_AUDIO_FRAME: u8 = 0x0C;

/// Reason recorded whenever [`FecSuppressionController`] toggles parity redundancy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FecSuppressionReason {
    SafeHeadroom,
    PacketLossDetected,
    SustainedOveruse,
    Reset,
}

/// Adaptive FEC suppressor: keeps parity redundancy at `0%` (`group_size = 0`) when the link has
/// clean headroom so 100% of bitrate goes to sharp video, and activates block parity (`1/6` or `1/4`)
/// immediately upon packet loss or sustained queueing overuse.
#[derive(Debug, Clone)]
pub struct FecSuppressionController {
    group_size: u8,
    clean_acks: u16,
    last_reason: FecSuppressionReason,
}

impl Default for FecSuppressionController {
    fn default() -> Self {
        Self {
            group_size: 0,
            clean_acks: 0,
            last_reason: FecSuppressionReason::SafeHeadroom,
        }
    }
}

impl FecSuppressionController {
    pub fn reset(&mut self) {
        self.group_size = 0;
        self.clean_acks = 0;
        self.last_reason = FecSuppressionReason::Reset;
    }

    /// Active parity block size (`0` = FEC suppressed; `4` = 25% parity; `6` = 16.7% parity).
    pub fn active_group_size(&self) -> u8 {
        self.group_size
    }

    pub fn is_active(&self) -> bool {
        self.group_size >= 2
    }

    pub fn last_reason(&self) -> FecSuppressionReason {
        self.last_reason
    }

    pub fn on_packet_loss(&mut self, severe: bool) {
        self.clean_acks = 0;
        self.group_size = if severe || self.group_size == 6 { 4 } else { 6 };
        self.last_reason = FecSuppressionReason::PacketLossDetected;
    }

    pub fn on_sustained_overuse(&mut self) {
        self.clean_acks = 0;
        if self.group_size == 0 {
            self.group_size = 6;
        }
        self.last_reason = FecSuppressionReason::SustainedOveruse;
    }

    pub fn on_clean_delivery(&mut self) {
        if self.group_size == 0 {
            return;
        }
        self.clean_acks = self.clean_acks.saturating_add(1);
        if self.clean_acks >= 28 {
            self.clean_acks = 0;
            self.group_size = match self.group_size {
                4 => 6,
                _ => {
                    self.last_reason = FecSuppressionReason::SafeHeadroom;
                    0
                }
            };
        }
    }
}

/// Conservative 1280-PMTU-safe outbound fragment payload size (`960` bytes plaintext ->
/// `UDP_PKT_VIDEO_FRAG` = `1004B` UDP / `1052B` IPv6; `UDP_PKT_VIDEO_FEC_PARITY` = `1008B` UDP /
/// `1056B` IPv6), leaving `224B` headroom under 1280-byte IPv6 + Clash/Sing-box/WireGuard/GTP TUNs.
pub const MAX_UDP_VIDEO_CHUNK: usize = 960;
/// Maximum accepted inbound fragment / parity payload size (`>= 1120` legacy `v0.1.8.0081` chunks)
/// so `960B` and `1120B` peers remain 100% wire-compatible in both directions.
pub const MAX_INBOUND_UDP_VIDEO_CHUNK: usize = 1400;
/// Full-MTU wire size (`1008` bytes, matching max `UDP_PKT_VIDEO_FEC_PARITY`) for outbound
/// `UDP_PKT_PROBE` datagrams so tunnels that drop `1008B` packets never falsely activate `KRP-UDP`.
pub const UDP_PROBE_WIRE_LEN: usize = 1008;
const WIRE_HDR_LEN: usize = 20; // [b'K', b'U', kind, dir, session_id(8B LE), pkt_seq(8B LE)]
const TAG_LEN: usize = 16;
const UDP_PROBE_PLAIN_LEN: usize = UDP_PROBE_WIRE_LEN - WIRE_HDR_LEN - TAG_LEN;
/// Legacy per-frame fragment ceiling understood by `<= v0.1.9.038` receivers (`~1.15 MiB` at `960B`).
pub const LEGACY_MAX_VIDEO_FRAGS_PER_FRAME: u16 = 1200;
/// Raised receiver/opted-in sender ceiling (`~2.68 MiB` at `960B`) so 4K@120fps IDRs (`1.75+ MiB`)
/// stay on `KRP-UDP` instead of falling back to TCP control (`#96`).
pub const MAX_VIDEO_FRAGS_PER_FRAME: u16 = 2800;

const DIR_CLIENT_TO_HOST: u8 = 0;
const DIR_HOST_TO_CLIENT: u8 = 1;

pub fn generate_udp_session_key() -> ([u8; 32], u64, String) {
    let mut key = [0u8; 32];
    rand::rng().fill_bytes(&mut key);
    let sid = session_id_from_key(&key);
    let hex = kuku_proto::hex_encode(&key);
    (key, sid, hex)
}

/// Derives the deterministic 64-bit `KRP-UDP` routing tag for an authenticated `kuku-relay` session.
pub fn derive_relay_udp_session_id(relay_session_id: &str) -> u64 {
    let d = digest(
        &SHA256,
        format!("kuku-relay-udp-sid-v1:{}", relay_session_id.trim()).as_bytes(),
    );
    u64::from_le_bytes(d.as_ref()[0..8].try_into().unwrap())
}

/// Derives a 128-bit role-bound proof from the peer's secret WebSocket ticket/access token so
/// only the genuine authenticated WebSocket endpoints can bind UDP addresses on `kuku-relay`.
pub fn derive_relay_udp_bind_mac(is_host: bool, relay_session_id: &str, ws_token: &str) -> [u8; 16] {
    let role = if is_host { "host" } else { "controller" };
    let d = digest(
        &SHA256,
        format!(
            "kuku-relay-udp-bind-v1:{role}:{}:{}",
            relay_session_id.trim(),
            ws_token.trim()
        )
        .as_bytes(),
    );
    d.as_ref()[0..16].try_into().unwrap()
}

/// Builds a 36-byte `UDP_PKT_RELAY_BIND` datagram (`[b'K', b'U', 0x05, dir, sid(8B), seq(8B), mac(16B)]`).
pub fn build_relay_bind_datagram(
    is_host: bool,
    udp_sid: u64,
    seq: u64,
    bind_mac: &[u8; 16],
) -> [u8; 36] {
    let mut out = [0u8; 36];
    out[0..2].copy_from_slice(&KRP_UDP_MAGIC);
    out[2] = UDP_PKT_RELAY_BIND;
    out[3] = if is_host {
        DIR_HOST_TO_CLIENT
    } else {
        DIR_CLIENT_TO_HOST
    };
    out[4..12].copy_from_slice(&udp_sid.to_le_bytes());
    out[12..20].copy_from_slice(&seq.to_le_bytes());
    out[20..36].copy_from_slice(bind_mac);
    out
}

/// Builds a 36-byte stateless `UDP_PKT_EDGE_ECHO_REQ` datagram (`[b'K', b'U', 0x0A, 0, nonce(8B), ts_ms(8B), pad(16B)]`)
/// for sub-50ms relay UDP reachability, RTT, and STUN-like NAT mapping discovery.
pub fn build_edge_echo_request(nonce: u64, ts_ms: u64) -> [u8; 36] {
    let mut out = [0u8; 36];
    out[0..2].copy_from_slice(&KRP_UDP_MAGIC);
    out[2] = UDP_PKT_EDGE_ECHO_REQ;
    out[3] = 0;
    out[4..12].copy_from_slice(&nonce.to_le_bytes());
    out[12..20].copy_from_slice(&ts_ms.to_le_bytes());
    out
}

/// Encodes a 28-byte non-amplifying `UDP_PKT_EDGE_ECHO_RESP` (`28 <= 36` request bytes) carrying
/// the caller's echoed `nonce`, `ts_ms`, and externally observed `SocketAddr` (for NAT classification).
pub fn build_edge_echo_response(req_pkt: &[u8], observed: SocketAddr) -> Option<[u8; 28]> {
    if req_pkt.len() < 36 || req_pkt[0..2] != KRP_UDP_MAGIC || req_pkt[2] != UDP_PKT_EDGE_ECHO_REQ {
        return None;
    }
    let mut out = [0u8; 28];
    out[0..2].copy_from_slice(&KRP_UDP_MAGIC);
    out[2] = UDP_PKT_EDGE_ECHO_RESP;
    out[4..20].copy_from_slice(&req_pkt[4..20]); // nonce(8B) + ts_ms(8B)
    out[20..22].copy_from_slice(&observed.port().to_le_bytes());
    match observed.ip() {
        std::net::IpAddr::V4(v4) => {
            out[3] = 1;
            let oct = v4.octets();
            // XOR with magic constant so middleboxes/NAT ALGs never rewrite the payload IP!
            out[22] = oct[0] ^ 0x4B;
            out[23] = oct[1] ^ 0x55;
            out[24] = oct[2] ^ 0xA5;
            out[25] = oct[3] ^ 0x5A;
        }
        std::net::IpAddr::V6(v6) => {
            out[3] = 2;
            let seg = v6.octets();
            for i in 0..6 {
                out[22 + i] = seg[i] ^ seg[10 + i] ^ 0x5A;
            }
        }
    }
    Some(out)
}

/// Parses a 28-byte `UDP_PKT_EDGE_ECHO_RESP` matching `expected_nonce`, returning `(echoed_ts_ms, reflex_v4_addr)`.
pub fn parse_edge_echo_response(
    pkt: &[u8],
    expected_nonce: u64,
) -> Option<(u64, Option<SocketAddr>)> {
    if pkt.len() < 28 || pkt[0..2] != KRP_UDP_MAGIC || pkt[2] != UDP_PKT_EDGE_ECHO_RESP {
        return None;
    }
    let got_nonce = u64::from_le_bytes(pkt[4..12].try_into().ok()?);
    if got_nonce != expected_nonce {
        return None;
    }
    let ts_ms = u64::from_le_bytes(pkt[12..20].try_into().ok()?);
    let port = u16::from_le_bytes([pkt[20], pkt[21]]);
    let reflex = match pkt[3] {
        1 if port > 0 => {
            let ip = std::net::Ipv4Addr::new(
                pkt[22] ^ 0x4B,
                pkt[23] ^ 0x55,
                pkt[24] ^ 0xA5,
                pkt[25] ^ 0x5A,
            );
            Some(SocketAddr::new(std::net::IpAddr::V4(ip), port))
        }
        _ => None,
    };
    Some((ts_ms, reflex))
}

/// Generates an end-to-end 256-bit `ChaCha20-Poly1305` key whose first 8 bytes match the relay's
/// deterministic `udp_sid` while keeping 192 bits of CSPRNG key material completely unknown to the relay.
pub fn generate_relay_udp_session_key(relay_session_id: &str) -> ([u8; 32], u64, String) {
    let sid = derive_relay_udp_session_id(relay_session_id);
    let mut key = [0u8; 32];
    key[0..8].copy_from_slice(&sid.to_le_bytes());
    rand::rng().fill_bytes(&mut key[8..32]);
    let hex = kuku_proto::hex_encode(&key);
    (key, sid, hex)
}

/// Parses `(relay_session_id, relay_port, decoded_ws_token)` from a relay WebSocket URL
/// (`ws://host:17690/v1/relay/{sid}?role=host&token=...`).
pub fn parse_relay_ws_info(relay_ws_url: &str) -> Option<(String, u16, String)> {
    let trimmed = relay_ws_url.trim();
    let (default_port, rest) = if let Some(r) = trimmed.strip_prefix("wss://") {
        (443u16, r)
    } else if let Some(r) = trimmed.strip_prefix("ws://") {
        (80u16, r)
    } else {
        (17690u16, trimmed)
    };
    let (host_port, path_query) = rest.split_once('/')?;
    let port = if let Ok(sock) = host_port.parse::<SocketAddr>() {
        sock.port()
    } else if let Some((_, p_str)) = host_port.rsplit_once(':') {
        p_str.parse::<u16>().ok().unwrap_or(default_port)
    } else {
        default_port
    };
    let (path_only, query) = match path_query.split_once('?') {
        Some((p, q)) => (p, q),
        None => (path_query, ""),
    };
    let sid = path_only
        .strip_prefix("v1/relay/")
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let mut token = String::new();
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k.trim() == "token" {
                token = kuku_proto::percent_decode(v.trim());
                break;
            }
    }
    Some((sid, port, token))
}

/// Resolves an IP or DNS WebSocket endpoint + explicit UDP port into a `SocketAddr`.
pub fn resolve_udp_endpoint_addr(endpoint: &str, udp_port: u16) -> Option<SocketAddr> {
    if udp_port == 0 {
        return None;
    }
    let trimmed = endpoint
        .trim()
        .strip_prefix("ws://")
        .or_else(|| endpoint.trim().strip_prefix("wss://"))
        .or_else(|| endpoint.trim().strip_prefix("udp://"))
        .unwrap_or(endpoint.trim());
    let host_port = trimmed.split('/').next().unwrap_or(trimmed);
    if let Ok(mut sock) = host_port.parse::<SocketAddr>() {
        sock.set_port(udp_port);
        return Some(sock);
    }
    let host_only = if host_port.starts_with('[') {
        host_port
            .split_once(']')
            .map(|(h, _)| h.trim_start_matches('['))
            .unwrap_or(host_port)
    } else {
        host_port
            .rsplit_once(':')
            .map(|(h, _)| h)
            .unwrap_or(host_port)
    };
    if let Ok(ip) = host_only.parse::<std::net::IpAddr>() {
        return Some(SocketAddr::new(ip, udp_port));
    }
    (host_only, udp_port).to_socket_addrs().ok()?.next()
}

pub fn parse_udp_session_key(hex: &str) -> Option<([u8; 32], u64)> {
    let raw = kuku_proto::hex_decode_vec(hex.trim()).ok()?;
    if raw.len() != 32 {
        return None;
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&raw);
    let sid = session_id_from_key(&key);
    Some((key, sid))
}

fn session_id_from_key(key: &[u8; 32]) -> u64 {
    u64::from_le_bytes([
        key[0], key[1], key[2], key[3], key[4], key[5], key[6], key[7],
    ])
}

fn build_nonce(dir: u8, session_id: u64, pkt_seq: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[0] = dir;
    n[1..4].copy_from_slice(&session_id.to_le_bytes()[..3]);
    n[4..12].copy_from_slice(&pkt_seq.to_le_bytes());
    Nonce::assume_unique_for_key(n)
}

#[inline]
const fn is_udp_bulk_media_kind(kind: u8) -> bool {
    matches!(
        kind,
        UDP_PKT_VIDEO_FRAG
            | UDP_PKT_VIDEO_FEC_PARITY
            | UDP_PKT_VIDEO_RTX
            | UDP_PKT_AUDIO_FRAME
    )
}

#[inline]
const fn encode_udp_cipher_mode(mode: kuku_proto::DirectCipherMode) -> u8 {
    match mode {
        kuku_proto::DirectCipherMode::None => 0,
        kuku_proto::DirectCipherMode::Weak => 1,
        kuku_proto::DirectCipherMode::Full => 2,
    }
}

#[inline]
const fn decode_udp_cipher_mode(val: u8) -> kuku_proto::DirectCipherMode {
    match val {
        0 => kuku_proto::DirectCipherMode::None,
        1 => kuku_proto::DirectCipherMode::Weak,
        _ => kuku_proto::DirectCipherMode::Full,
    }
}

pub struct KrpUdpCipher {
    aead: LessSafeKey,
    pub session_id: u64,
    tx_seq: AtomicU64,
    replay_guard: Mutex<ReplayWindow>,
    /// Isolated anti-replay window for unauthenticated `b"KC"` packets so forged clear sequence
    /// numbers can NEVER poison authenticated `b"KU"` / `b"KW"` replay state or liveness.
    clear_replay_guard: Mutex<ReplayWindow>,
    mode: std::sync::atomic::AtomicU8,
    relay_locked: bool,
}

const MAX_CLEAR_UDP_FORWARD_JUMP: u64 = 65_536;

#[derive(Default)]
struct ReplayWindow {
    highest_seq: u64,
    words: [u64; 8], // 512-packet sliding anti-replay window
    initialized: bool,
}

impl ReplayWindow {
    fn check_and_accept_bounded(&mut self, seq: u64, max_forward_jump: u64) -> Option<bool> {
        if !self.initialized {
            if seq > max_forward_jump {
                return None;
            }
        } else if seq > self.highest_seq && (seq - self.highest_seq) > max_forward_jump {
            return None;
        }
        self.check_and_accept_detailed(seq)
    }
    /// Validates `seq` against the 512-packet sliding anti-replay bitmap.
    /// Returns `Some(true)` when `seq` strictly advances `highest_seq` (`seq > prev_highest_seq`),
    /// `Some(false)` when `seq` is an unseen out-of-order packet within the window, or `None` on replay/stale.
    fn check_and_accept_detailed(&mut self, seq: u64) -> Option<bool> {
        if !self.initialized {
            self.initialized = true;
            self.highest_seq = seq;
            self.words = [0; 8];
            self.words[0] = 1;
            return Some(true);
        }
        if seq > self.highest_seq {
            let shift = seq - self.highest_seq;
            if shift >= 512 {
                self.words = [0; 8];
                self.words[0] = 1;
            } else {
                let word_shift = (shift / 64) as usize;
                let bit_shift = (shift % 64) as u32;
                let mut next = [0u64; 8];
                for (dst_i, dst_word) in next.iter_mut().enumerate().skip(word_shift) {
                    let src_i = dst_i - word_shift;
                    *dst_word = self.words[src_i] << bit_shift;
                    if bit_shift > 0 && src_i > 0 {
                        *dst_word |= self.words[src_i - 1] >> (64 - bit_shift);
                    }
                }
                next[0] |= 1;
                self.words = next;
            }
            self.highest_seq = seq;
            Some(true)
        } else {
            let diff = self.highest_seq - seq;
            if diff >= 512 {
                return None;
            }
            let wi = (diff / 64) as usize;
            let mask = 1u64 << (diff % 64);
            if (self.words[wi] & mask) != 0 {
                return None;
            }
            self.words[wi] |= mask;
            Some(false)
        }
    }
}

impl KrpUdpCipher {
    pub fn new(key: &[u8; 32]) -> Result<Self, String> {
        Self::new_with_mode(key, kuku_proto::DirectCipherMode::Full, false)
    }

    pub fn new_with_mode(
        key: &[u8; 32],
        mode: kuku_proto::DirectCipherMode,
        relay_locked: bool,
    ) -> Result<Self, String> {
        let unbound = UnboundKey::new(&CHACHA20_POLY1305, key)
            .map_err(|_| "failed to init ChaCha20-Poly1305 UDP key".to_owned())?;
        let effective_mode = if relay_locked {
            kuku_proto::DirectCipherMode::Full
        } else {
            mode
        };
        Ok(Self {
            aead: LessSafeKey::new(unbound),
            session_id: session_id_from_key(key),
            tx_seq: AtomicU64::new(1),
            replay_guard: Mutex::new(ReplayWindow::default()),
            clear_replay_guard: Mutex::new(ReplayWindow::default()),
            mode: std::sync::atomic::AtomicU8::new(encode_udp_cipher_mode(effective_mode)),
            relay_locked,
        })
    }

    #[inline]
    pub fn is_relay_locked(&self) -> bool {
        self.relay_locked
    }

    #[inline]
    pub fn direct_cipher_mode(&self) -> kuku_proto::DirectCipherMode {
        if self.relay_locked {
            kuku_proto::DirectCipherMode::Full
        } else {
            decode_udp_cipher_mode(self.mode.load(Ordering::Relaxed))
        }
    }

    pub fn set_direct_cipher_mode(
        &self,
        mode: kuku_proto::DirectCipherMode,
    ) -> Result<(), String> {
        if self.relay_locked && mode != kuku_proto::DirectCipherMode::Full {
            return Err("SECURITY_VIOLATION: relay KRP-UDP cipher is locked to Full E2EE".into());
        }
        self.mode
            .store(encode_udp_cipher_mode(mode), Ordering::Relaxed);
        Ok(())
    }

    pub fn seal_datagram(&self, kind: u8, dir: u8, plaintext: &[u8]) -> Result<Vec<u8>, String> {
        let seq = crate::atomic_u64_update(
            &self.tx_seq,
            Ordering::Relaxed,
            Ordering::Relaxed,
            |cur| (cur < u64::MAX).then_some(cur + 1),
        )
        .map_err(|_| "UDP AEAD sequence counter exhausted".to_owned())?;
        let mut out = Vec::with_capacity(WIRE_HDR_LEN + plaintext.len() + TAG_LEN);
        out.extend_from_slice(&KRP_UDP_MAGIC);
        out.push(kind);
        out.push(dir);
        out.extend_from_slice(&self.session_id.to_le_bytes());
        out.extend_from_slice(&seq.to_le_bytes());
        let hdr_copy: [u8; WIRE_HDR_LEN] = out[..WIRE_HDR_LEN].try_into().unwrap();
        out.extend_from_slice(plaintext);
        let nonce = build_nonce(dir, self.session_id, seq);
        let tag = self
            .aead
            .seal_in_place_separate_tag(nonce, Aad::from(&hdr_copy), &mut out[WIRE_HDR_LEN..])
            .map_err(|_| "UDP AEAD seal error".to_owned())?;
        out.extend_from_slice(tag.as_ref());
        Ok(out)
    }

    /// Seals H2C bulk media datagrams (`VIDEO_FRAG`, `VIDEO_FEC_PARITY`, `VIDEO_RTX`, `AUDIO_FRAME`)
    /// using the negotiated [`kuku_proto::DirectCipherMode`] (`b"KU"` Full, `b"KW"` 1-block 64B prefix
    /// AEAD, or `b"KC"` zero-encryption on verified Direct links). Control/input/probe packets and
    /// all Relay sessions unconditionally use `b"KU"` Full AEAD.
    pub fn seal_media_datagram(
        &self,
        kind: u8,
        dir: u8,
        plaintext: &[u8],
    ) -> Result<Vec<u8>, String> {
        let active_mode = self.direct_cipher_mode();
        if active_mode == kuku_proto::DirectCipherMode::Full
            || dir != DIR_HOST_TO_CLIENT
            || !is_udp_bulk_media_kind(kind)
        {
            return self.seal_datagram(kind, dir, plaintext);
        }
        let seq = crate::atomic_u64_update(
            &self.tx_seq,
            Ordering::Relaxed,
            Ordering::Relaxed,
            |cur| (cur < u64::MAX).then_some(cur + 1),
        )
        .map_err(|_| "UDP sequence counter exhausted".to_owned())?;

        match active_mode {
            kuku_proto::DirectCipherMode::Full => unreachable!(),
            kuku_proto::DirectCipherMode::Weak => {
                let total_len_u16 = u16::try_from(plaintext.len())
                    .map_err(|_| "UDP Weak payload exceeds u16".to_owned())?;
                let prefix_len = plaintext.len().min(WEAK_UDP_PREFIX_MAX);
                let mut out =
                    Vec::with_capacity(WEAK_UDP_WIRE_HDR_LEN + plaintext.len() + TAG_LEN);
                out.extend_from_slice(&KRP_UDP_WEAK_MAGIC);
                out.push(kind);
                out.push(dir);
                out.extend_from_slice(&self.session_id.to_le_bytes());
                out.extend_from_slice(&seq.to_le_bytes());
                out.extend_from_slice(&total_len_u16.to_le_bytes());
                let hdr_copy: [u8; WEAK_UDP_WIRE_HDR_LEN] =
                    out[..WEAK_UDP_WIRE_HDR_LEN].try_into().unwrap();
                out.extend_from_slice(&plaintext[..prefix_len]);
                let nonce = build_nonce(dir, self.session_id, seq);
                let tag = self
                    .aead
                    .seal_in_place_separate_tag(
                        nonce,
                        Aad::from(&hdr_copy),
                        &mut out[WEAK_UDP_WIRE_HDR_LEN..],
                    )
                    .map_err(|_| "UDP Weak prefix AEAD seal error".to_owned())?;
                out.extend_from_slice(tag.as_ref());
                out.extend_from_slice(&plaintext[prefix_len..]);
                Ok(out)
            }
            kuku_proto::DirectCipherMode::None => {
                let mut out = Vec::with_capacity(WIRE_HDR_LEN + plaintext.len());
                out.extend_from_slice(&KRP_UDP_CLEAR_MAGIC);
                out.push(kind);
                out.push(dir);
                out.extend_from_slice(&self.session_id.to_le_bytes());
                out.extend_from_slice(&seq.to_le_bytes());
                out.extend_from_slice(plaintext);
                Ok(out)
            }
        }
    }

    pub fn open_datagram(&self, expected_dir: u8, packet: &[u8]) -> Option<(u8, Vec<u8>)> {
        let mut buf = packet.to_vec();
        let (kind, plain) = self.open_datagram_in_place(expected_dir, &mut buf)?;
        Some((kind, plain.to_vec()))
    }

    /// Zero-allocation in-place ChaCha20-Poly1305 datagram opener: authenticates and decrypts
    /// directly inside the caller's reusable receive buffer.
    pub fn open_datagram_in_place<'a>(
        &self,
        expected_dir: u8,
        packet: &'a mut [u8],
    ) -> Option<(u8, &'a [u8])> {
        self.open_datagram_in_place_detailed(expected_dir, packet)
            .map(|(kind, plain, _, _)| (kind, plain))
    }

    /// Authenticates and decrypts `packet` in place, returning `(kind, plaintext, wire_seq, is_newest_seq)`
    /// where `is_newest_seq == true` iff `wire_seq` strictly advanced the anti-replay high-water mark.
    pub fn open_datagram_in_place_detailed<'a>(
        &self,
        expected_dir: u8,
        packet: &'a mut [u8],
    ) -> Option<(u8, &'a [u8], u64, bool)> {
        if packet.len() < WIRE_HDR_LEN || packet[3] != expected_dir {
            return None;
        }
        let magic: [u8; 2] = [packet[0], packet[1]];
        let kind = packet[2];
        let sid = u64::from_le_bytes(packet[4..12].try_into().ok()?);
        if sid != self.session_id {
            return None;
        }
        let seq = u64::from_le_bytes(packet[12..20].try_into().ok()?);
        if seq == 0 {
            return None;
        }

        if magic == KRP_UDP_MAGIC {
            if packet.len() < WIRE_HDR_LEN + TAG_LEN {
                return None;
            }
            let hdr: [u8; WIRE_HDR_LEN] = packet[..WIRE_HDR_LEN].try_into().ok()?;
            let nonce = build_nonce(expected_dir, sid, seq);
            let plain_len = self
                .aead
                .open_in_place(nonce, Aad::from(&hdr), &mut packet[WIRE_HDR_LEN..])
                .ok()?
                .len();
            let is_newest_seq = match self.replay_guard.lock() {
                Ok(mut rw) => rw.check_and_accept_detailed(seq)?,
                Err(_) => return None,
            };
            return Some((
                kind,
                &packet[WIRE_HDR_LEN..WIRE_HDR_LEN + plain_len],
                seq,
                is_newest_seq,
            ));
        }

        if magic == KRP_UDP_WEAK_MAGIC {
            if self.relay_locked
                || self.direct_cipher_mode() != kuku_proto::DirectCipherMode::Weak
                || expected_dir != DIR_HOST_TO_CLIENT
                || !is_udp_bulk_media_kind(kind)
                || packet.len() < WEAK_UDP_WIRE_HDR_LEN + TAG_LEN
            {
                return None;
            }
            let total_len = u16::from_le_bytes([packet[20], packet[21]]) as usize;
            if packet.len() != WEAK_UDP_WIRE_HDR_LEN + total_len + TAG_LEN {
                return None;
            }
            let prefix_len = total_len.min(WEAK_UDP_PREFIX_MAX);
            let hdr: [u8; WEAK_UDP_WIRE_HDR_LEN] =
                packet[..WEAK_UDP_WIRE_HDR_LEN].try_into().ok()?;
            let nonce = build_nonce(expected_dir, sid, seq);
            let sealed_prefix_end = WEAK_UDP_WIRE_HDR_LEN + prefix_len + TAG_LEN;
            let opened_prefix_len = self
                .aead
                .open_in_place(
                    nonce,
                    Aad::from(&hdr),
                    &mut packet[WEAK_UDP_WIRE_HDR_LEN..sealed_prefix_end],
                )
                .ok()?
                .len();
            if opened_prefix_len != prefix_len {
                return None;
            }
            let is_newest_seq = match self.replay_guard.lock() {
                Ok(mut rw) => rw.check_and_accept_detailed(seq)?,
                Err(_) => return None,
            };
            if total_len > prefix_len {
                // Shift <= 64B decrypted prefix forward over the 16B tag instead of shifting the
                // ~900B unencrypted tail backward (~14x less memcpy per UDP datagram).
                packet.copy_within(
                    WEAK_UDP_WIRE_HDR_LEN..WEAK_UDP_WIRE_HDR_LEN + prefix_len,
                    WEAK_UDP_WIRE_HDR_LEN + TAG_LEN,
                );
                return Some((
                    kind,
                    &packet[WEAK_UDP_WIRE_HDR_LEN + TAG_LEN
                        ..WEAK_UDP_WIRE_HDR_LEN + TAG_LEN + total_len],
                    seq,
                    is_newest_seq,
                ));
            }
            return Some((
                kind,
                &packet[WEAK_UDP_WIRE_HDR_LEN..WEAK_UDP_WIRE_HDR_LEN + total_len],
                seq,
                is_newest_seq,
            ));
        }

        if magic == KRP_UDP_CLEAR_MAGIC {
            if self.relay_locked
                || self.direct_cipher_mode() != kuku_proto::DirectCipherMode::None
                || expected_dir != DIR_HOST_TO_CLIENT
                || !is_udp_bulk_media_kind(kind)
            {
                return None;
            }
            let is_newest_seq = match self.clear_replay_guard.lock() {
                Ok(mut rw) => rw.check_and_accept_bounded(seq, MAX_CLEAR_UDP_FORWARD_JUMP)?,
                Err(_) => return None,
            };
            return Some((kind, &packet[WIRE_HDR_LEN..], seq, is_newest_seq));
        }

        None
    }
}

pub fn peek_datagram_session_id(packet: &[u8]) -> Option<u64> {
    if packet.len() < WIRE_HDR_LEN + TAG_LEN || packet[0..2] != KRP_UDP_MAGIC {
        return None;
    }
    u64::from_le_bytes(packet[4..12].try_into().ok()?).into()
}

/// Fragments a full `OP_VIDEO_FRAME` byte buffer into MTU-safe encrypted `UDP_PKT_VIDEO_FRAG` datagrams.
pub fn fragment_and_seal_video_frame(
    cipher: &KrpUdpCipher,
    frame_seq: u32,
    encoded_frame: &[u8],
) -> Option<Vec<Vec<u8>>> {
    fragment_and_seal_video_frame_with_fec(cipher, frame_seq, encoded_frame, 0)
}

/// Fragments `encoded_frame` into `UDP_PKT_VIDEO_FRAG` datagrams and optionally appends per-block
/// `UDP_PKT_VIDEO_FEC_PARITY` XOR parity datagrams (`fec_group_size` in `2..=8`) so any single
/// lost UDP packet per block is reconstructed in 0ms on the receiver without waiting for an IDR.
pub fn fragment_and_seal_video_frame_with_fec(
    cipher: &KrpUdpCipher,
    frame_seq: u32,
    encoded_frame: &[u8],
    fec_group_size: u8,
) -> Option<Vec<Vec<u8>>> {
    fragment_and_seal_video_frame_with_fec_capped(
        cipher,
        frame_seq,
        encoded_frame,
        fec_group_size,
        MAX_VIDEO_FRAGS_PER_FRAME,
    )
}

pub fn fragment_and_seal_video_frame_with_fec_capped(
    cipher: &KrpUdpCipher,
    frame_seq: u32,
    encoded_frame: &[u8],
    fec_group_size: u8,
    max_frags: u16,
) -> Option<Vec<Vec<u8>>> {
    if encoded_frame.is_empty() {
        return None;
    }
    let effective_cap = max_frags.clamp(1, MAX_VIDEO_FRAGS_PER_FRAME) as usize;
    let total_chunks = encoded_frame.len().div_ceil(MAX_UDP_VIDEO_CHUNK);
    if total_chunks == 0 || total_chunks > effective_cap {
        return None;
    }
    let frag_total = total_chunks as u16;
    let group_sz = if fec_group_size >= 2 && total_chunks >= 2 {
        (fec_group_size as usize).clamp(2, 8)
    } else {
        0
    };
    let parity_count = if group_sz > 0 {
        total_chunks.div_ceil(group_sz)
    } else {
        0
    };
    let mut out = Vec::with_capacity(total_chunks + parity_count);
    let mut plain = Vec::with_capacity(12 + MAX_UDP_VIDEO_CHUNK);
    let raw_chunks: Vec<&[u8]> = encoded_frame.chunks(MAX_UDP_VIDEO_CHUNK).collect();

    for (idx, &chunk) in raw_chunks.iter().enumerate() {
        plain.clear();
        plain.extend_from_slice(&frame_seq.to_le_bytes());
        plain.extend_from_slice(&(idx as u16).to_le_bytes());
        plain.extend_from_slice(&frag_total.to_le_bytes());
        plain.extend_from_slice(chunk);
        let dgram = cipher
            .seal_media_datagram(UDP_PKT_VIDEO_FRAG, DIR_HOST_TO_CLIENT, &plain)
            .ok()?;
        out.push(dgram);
    }

    if group_sz > 0 {
        let mut xor_buf = [0u8; MAX_UDP_VIDEO_CHUNK];
        let mut g_start = 0usize;
        while g_start < total_chunks {
            let g_end = (g_start + group_sz).min(total_chunks);
            let g_count = g_end - g_start;
            if g_count >= 2 {
                let mut max_len = 0usize;
                let mut len_xor = 0u16;
                xor_buf.fill(0);
                for &ch in &raw_chunks[g_start..g_end] {
                    max_len = max_len.max(ch.len());
                    len_xor ^= ch.len() as u16;
                    for (dst, &src) in xor_buf[..ch.len()].iter_mut().zip(ch.iter()) {
                        *dst ^= src;
                    }
                }
                plain.clear();
                plain.extend_from_slice(&frame_seq.to_le_bytes());
                plain.extend_from_slice(&(g_start as u16).to_le_bytes());
                plain.extend_from_slice(&frag_total.to_le_bytes());
                plain.push(g_count as u8);
                plain.push(0); // reserved
                plain.extend_from_slice(&len_xor.to_le_bytes());
                plain.extend_from_slice(&xor_buf[..max_len]);
                if let Ok(parity_dgram) =
                    cipher.seal_media_datagram(UDP_PKT_VIDEO_FEC_PARITY, DIR_HOST_TO_CLIENT, &plain)
                {
                    out.push(parity_dgram);
                }
            }
            g_start = g_end;
        }
    }
    Some(out)
}

#[derive(Clone)]
struct FecParityRecord {
    group_start: u16,
    group_count: u8,
    len_xor: u16,
    xor_payload: Vec<u8>,
}

struct PartialUdpFrame {
    started_at: Instant,
    last_pkt_at: Instant,
    frag_total: u16,
    received_count: u16,
    fec_recovered: bool,
    rtx_recovered: bool,
    highest_seen_idx: u16,
    nack_count: Vec<u8>,
    last_nack_at: Vec<Option<Instant>>,
    chunks: Vec<Option<Vec<u8>>>,
    parities: Vec<FecParityRecord>,
}

impl PartialUdpFrame {
    fn collect_unrecoverable_gap_nacks(&mut self, upto_idx: u16, now: Instant) -> Vec<u16> {
        let limit = (upto_idx as usize).min(self.chunks.len());
        let mut out = Vec::new();
        for idx in 0..limit {
            if self.chunks[idx].is_none() && self.nack_count[idx] == 0 {
                self.nack_count[idx] = 1;
                self.last_nack_at[idx] = Some(now);
                out.push(idx as u16);
                if out.len() >= 6 {
                    break;
                }
            }
        }
        out
    }

    fn collect_tail_or_retry_nacks(&mut self, retry_delay: Duration, now: Instant) -> Vec<u16> {
        let mut out = Vec::new();
        for idx in 0..self.chunks.len() {
            if self.chunks[idx].is_some() {
                continue;
            }
            let due = match self.nack_count[idx] {
                0 => true,
                1 => self.last_nack_at[idx]
                    .is_some_and(|prev| now.saturating_duration_since(prev) >= retry_delay),
                _ => false,
            };
            if due {
                self.nack_count[idx] = self.nack_count[idx].saturating_add(1);
                self.last_nack_at[idx] = Some(now);
                out.push(idx as u16);
                if out.len() >= 8 {
                    break;
                }
            }
        }
        out
    }

    fn try_apply_parity(&mut self, p: &FecParityRecord) -> bool {
        let g_start = p.group_start as usize;
        let g_end = g_start.saturating_add(p.group_count as usize);
        if p.group_count < 2 || g_end > self.chunks.len() {
            return false;
        }
        let mut missing_idx: Option<usize> = None;
        let mut known_len_xor = 0u16;
        for (idx, chunk) in self.chunks[g_start..g_end].iter().enumerate() {
            match chunk {
                Some(data) => {
                    known_len_xor ^= data.len() as u16;
                }
                None => {
                    if missing_idx.is_some() {
                        // >= 2 chunks still missing in this block; wait for more data chunks
                        return false;
                    }
                    missing_idx = Some(g_start + idx);
                }
            }
        }
        let Some(target_idx) = missing_idx else {
            return false; // All chunks in this block already arrived
        };
        let recovered_len = (p.len_xor ^ known_len_xor) as usize;
        if recovered_len == 0
            || recovered_len > MAX_INBOUND_UDP_VIDEO_CHUNK
            || recovered_len > p.xor_payload.len()
        {
            return false;
        }
        let mut recovered = p.xor_payload.clone();
        for (idx, chunk) in self.chunks[g_start..g_end].iter().enumerate() {
            if g_start + idx != target_idx
                && let Some(data) = chunk {
                    let n = data.len().min(recovered.len());
                    for (dst, &src) in recovered[..n].iter_mut().zip(data[..n].iter()) {
                        *dst ^= src;
                    }
                }
        }
        recovered.truncate(recovered_len);
        self.chunks[target_idx] = Some(recovered);
        self.received_count += 1;
        self.fec_recovered = true;
        true
    }
}

/// Outcome of feeding a video data, RTX, or parity datagram into [`UdpVideoReassembler`].
#[derive(Debug, Default)]
pub struct UdpReassemblyOutcome {
    pub completed_frame: Option<Vec<u8>>,
    pub loss_detected: bool,
    pub fec_recovered: bool,
    pub rtx_recovered: bool,
    /// Selective `(frame_seq, missing_frag_indices)` NACKs to request immediate 1-KB fragment RTX.
    pub nack_requests: Vec<(u32, Vec<u16>)>,
}

#[inline]
fn ooo_recovery_grace_ms(eff_rtt_ms: u32) -> u64 {
    u64::from(eff_rtt_ms.saturating_mul(2).saturating_add(60)).clamp(220, 420)
}

#[inline]
fn tlp_retry_delay_ms(eff_rtt_ms: u32) -> u64 {
    u64::from(eff_rtt_ms.saturating_add(eff_rtt_ms / 4).saturating_add(12)).clamp(35, 180)
}

#[inline]
fn tlp_max_age_ms(eff_rtt_ms: u32) -> u64 {
    u64::from(eff_rtt_ms.saturating_mul(4).saturating_add(80)).clamp(360, 600)
}

/// Client-side zero-HOL-blocking UDP video frame reassembler with 0ms block XOR parity recovery
/// and selective 1-RTT fragment NACK/RTX retransmission.
#[derive(Default)]
pub struct UdpVideoReassembler {
    watermark_initialized: bool,
    last_completed_seq: u32,
    completed_bitmap: u64,
    last_accept_at: Option<Instant>,
    last_rtt_ms: u32,
    in_flight: HashMap<u32, PartialUdpFrame>,
}

impl UdpVideoReassembler {
    /// Resets completion watermarks and in-flight fragments when the stream subscription restarts
    /// (e.g. returning from background `UnsubscribeStream` -> `SubscribeStream` or target switch)
    /// so a restarted host `frame_seq` (`1, 2, ...`) is never dropped as an already-completed duplicate.
    pub fn reset(&mut self) {
        self.watermark_initialized = false;
        self.last_completed_seq = 0;
        self.completed_bitmap = 0;
        self.last_accept_at = None;
        self.last_rtt_ms = 0;
        self.in_flight.clear();
    }

    fn maybe_reset_for_restarted_sequence(&mut self, frame_seq: u32, is_rtx: bool, now: Instant) {
        if is_rtx
            || frame_seq == 0
            || self.last_completed_seq <= 16
            || frame_seq >= self.last_completed_seq
        {
            return;
        }
        let idle_gap = self
            .last_accept_at
            .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(750));
        if frame_seq <= 32
            || (idle_gap && self.last_completed_seq.saturating_sub(frame_seq) > 64)
        {
            self.reset();
        }
    }

    pub fn has_inflight(&self) -> bool {
        !self.in_flight.is_empty()
    }

    pub fn inflight_count(&self) -> usize {
        self.in_flight.len()
    }

    /// Returns the lowest incomplete `frame_seq` currently undergoing multi-fragment reassembly
    /// (`0` when no multi-fragment frame is in flight).
    pub fn oldest_inflight_seq(&self) -> u32 {
        self.in_flight.keys().copied().min().unwrap_or(0)
    }

    fn is_already_completed(&self, frame_seq: u32) -> bool {
        if self.last_completed_seq > 0 && frame_seq <= self.last_completed_seq {
            return true;
        }
        if (self.watermark_initialized || self.last_completed_seq > 0)
            && frame_seq > self.last_completed_seq
        {
            let diff = frame_seq - self.last_completed_seq;
            if (1..=64).contains(&diff) && (self.completed_bitmap & (1u64 << (diff - 1))) != 0 {
                return true;
            }
        }
        false
    }

    fn advance_completed_watermark(&mut self, completed_seq: u32, min_inflight_older: Option<u32>) {
        self.watermark_initialized = true;
        let target_floor = match min_inflight_older {
            Some(oldest_incomplete) => oldest_incomplete.saturating_sub(1),
            None => completed_seq,
        };
        if completed_seq > self.last_completed_seq {
            let diff = completed_seq - self.last_completed_seq;
            if (1..=64).contains(&diff) {
                self.completed_bitmap |= 1u64 << (diff - 1);
            } else if diff > 64 {
                self.last_completed_seq = completed_seq.saturating_sub(64);
                self.completed_bitmap = 1u64 << 63;
            }
        }
        if target_floor > self.last_completed_seq {
            let shift = target_floor - self.last_completed_seq;
            if shift >= 64 {
                self.completed_bitmap = 0;
            } else {
                self.completed_bitmap >>= shift;
            }
            self.last_completed_seq = target_floor;
        }
        while (self.completed_bitmap & 1) != 0 {
            let next_seq = self.last_completed_seq.wrapping_add(1);
            if self.in_flight.contains_key(&next_seq) {
                break;
            }
            self.last_completed_seq = next_seq;
            self.completed_bitmap >>= 1;
        }
    }

    fn collect_older_frame_nacks(
        &mut self,
        frame_seq: u32,
        now: Instant,
        out: &mut Vec<(u32, Vec<u16>)>,
    ) {
        for back in 1..=3u32 {
            let prev_seq = frame_seq.wrapping_sub(back);
            if let Some(prev_entry) = self.in_flight.get_mut(&prev_seq)
                && now.saturating_duration_since(prev_entry.started_at) < Duration::from_millis(380)
                && prev_entry.frag_total.saturating_sub(prev_entry.received_count) <= 64
            {
                let missing = prev_entry.collect_unrecoverable_gap_nacks(prev_entry.frag_total, now);
                if !missing.is_empty() {
                    out.push((prev_seq, missing));
                }
            }
        }
    }

    /// RFC 8985-inspired Tail-Loss Probe (TLP) & 2nd-chance retry NACK scanner:
    /// Fires when an incomplete frame receives no datagrams for `clamp(rtt/2, 10, 24)ms` (recovering
    /// dropped trailing fragments in 1 RTT without waiting for the next video frame!) and allows one
    /// bounded retry NACK after `clamp(rtt + rtt/4 + 12, 35, 180)ms` if the initial NACK/RTX dropped.
    pub fn poll_tail_loss_nacks(&mut self, now: Instant, rtt_ms: u32) -> Vec<(u32, Vec<u16>)> {
        self.last_rtt_ms = rtt_ms;
        if self.in_flight.is_empty() {
            return Vec::new();
        }
        let eff_rtt = if rtt_ms == 0 { 28 } else { rtt_ms };
        let tlp_silence = Duration::from_millis(u64::from((eff_rtt / 2).clamp(10, 24)));
        let retry_delay = Duration::from_millis(tlp_retry_delay_ms(eff_rtt));
        let max_age = Duration::from_millis(tlp_max_age_ms(eff_rtt));
        let mut out = Vec::new();
        let mut seqs: Vec<u32> = self.in_flight.keys().copied().collect();
        seqs.sort_unstable();
        for seq in seqs {
            let Some(entry) = self.in_flight.get_mut(&seq) else {
                continue;
            };
            if now.saturating_duration_since(entry.started_at) >= max_age
                || entry.frag_total.saturating_sub(entry.received_count) > 64
                || now.saturating_duration_since(entry.last_pkt_at) < tlp_silence
            {
                continue;
            }
            let missing = entry.collect_tail_or_retry_nacks(retry_delay, now);
            if !missing.is_empty() {
                out.push((seq, missing));
            }
        }
        out
    }

    pub fn push_fragment(&mut self, plain: &[u8], now: Instant) -> (Option<Vec<u8>>, bool) {
        let out = self.push_datagram(UDP_PKT_VIDEO_FRAG, plain, now);
        (out.completed_frame, out.loss_detected)
    }

    pub fn push_datagram(
        &mut self,
        kind: u8,
        plain: &[u8],
        now: Instant,
    ) -> UdpReassemblyOutcome {
        match kind {
            UDP_PKT_VIDEO_FRAG => self.push_data_fragment(plain, false, now),
            UDP_PKT_VIDEO_RTX => self.push_data_fragment(plain, true, now),
            UDP_PKT_VIDEO_FEC_PARITY => self.push_fec_parity(plain, now),
            _ => UdpReassemblyOutcome::default(),
        }
    }

    fn evict_stale(&mut self, frame_seq: u32, now: Instant) -> bool {
        let mut loss_detected = false;
        self.in_flight.retain(|&s, f| {
            let max_seq_gap = if f.frag_total >= 16 { 48 } else { 32 };
            let expired = now.saturating_duration_since(f.started_at) >= Duration::from_millis(650)
                || frame_seq.saturating_sub(s) >= max_seq_gap;
            if expired {
                loss_detected = true;
            }
            !expired
        });
        while self.in_flight.len() >= 16 && !self.in_flight.contains_key(&frame_seq) {
            let Some(&oldest_seq) = self.in_flight.keys().min() else {
                break;
            };
            self.in_flight.remove(&oldest_seq);
            loss_detected = true;
        }
        loss_detected
    }

    fn finalize_if_complete(
        &mut self,
        frame_seq: u32,
        mut loss_detected: bool,
        nack_requests: Vec<(u32, Vec<u16>)>,
        now: Instant,
    ) -> UdpReassemblyOutcome {
        let is_done = self
            .in_flight
            .get(&frame_seq)
            .is_some_and(|e| e.received_count == e.frag_total);
        if !is_done {
            return UdpReassemblyOutcome {
                completed_frame: None,
                loss_detected,
                fec_recovered: false,
                rtx_recovered: false,
                nack_requests,
            };
        }
        let finished = self.in_flight.remove(&frame_seq).unwrap();
        let fec_recovered = finished.fec_recovered;
        let rtx_recovered = finished.rtx_recovered;
        let total_bytes: usize = finished
            .chunks
            .iter()
            .map(|c| c.as_ref().map_or(0, Vec::len))
            .sum();
        let mut full = Vec::with_capacity(total_bytes);
        for part in finished.chunks.into_iter().flatten() {
            full.extend_from_slice(&part);
        }
        let ooo_grace = Duration::from_millis(ooo_recovery_grace_ms(self.last_rtt_ms));
        self.in_flight.retain(|&s, f| {
            if s >= frame_seq {
                now.saturating_duration_since(f.started_at) < Duration::from_millis(650)
            } else {
                // Keep young (RTT-scaled 220..=420ms) incomplete older frames alive so 1-RTT
                // NACK/RTX + Parity FEC finish recovering out-of-order packets instead of PLI storms.
                let keep = now.saturating_duration_since(f.started_at) < ooo_grace;
                if !keep {
                    loss_detected = true;
                }
                keep
            }
        });
        let min_inflight_older = self
            .in_flight
            .keys()
            .copied()
            .filter(|&s| s < frame_seq)
            .min();
        self.advance_completed_watermark(frame_seq, min_inflight_older);
        UdpReassemblyOutcome {
            completed_frame: Some(full),
            loss_detected,
            fec_recovered,
            rtx_recovered,
            nack_requests,
        }
    }

    fn push_data_fragment(
        &mut self,
        plain: &[u8],
        is_rtx: bool,
        now: Instant,
    ) -> UdpReassemblyOutcome {
        if plain.len() <= 8 {
            return UdpReassemblyOutcome::default();
        }
        let frame_seq = u32::from_le_bytes([plain[0], plain[1], plain[2], plain[3]]);
        let frag_idx = u16::from_le_bytes([plain[4], plain[5]]);
        let frag_total = u16::from_le_bytes([plain[6], plain[7]]);
        let payload = &plain[8..];

        if frag_total == 0
            || frag_idx >= frag_total
            || frag_total > MAX_VIDEO_FRAGS_PER_FRAME
            || (frag_total > 1 && payload.len() > MAX_INBOUND_UDP_VIDEO_CHUNK)
            || payload.len() > 2048
        {
            return UdpReassemblyOutcome::default();
        }
        self.maybe_reset_for_restarted_sequence(frame_seq, is_rtx, now);
        if self.is_already_completed(frame_seq) {
            return UdpReassemblyOutcome::default();
        }
        self.last_accept_at = Some(now);

        // Single-datagram fast path (typical P-frames are 400–1100 bytes -> 1 UDP packet!)
        if frag_total == 1 {
            let mut nack_requests = Vec::new();
            if !is_rtx {
                self.collect_older_frame_nacks(frame_seq, now, &mut nack_requests);
            }
            let mut expired_older_loss = false;
            let ooo_grace = Duration::from_millis(ooo_recovery_grace_ms(self.last_rtt_ms));
            self.in_flight.retain(|&s, f| {
                if s >= frame_seq {
                    now.saturating_duration_since(f.started_at) < Duration::from_millis(650)
                } else {
                    let keep = now.saturating_duration_since(f.started_at) < ooo_grace;
                    if !keep {
                        expired_older_loss = true;
                    }
                    keep
                }
            });
            let min_inflight_older = self
                .in_flight
                .keys()
                .copied()
                .filter(|&s| s < frame_seq)
                .min();
            self.advance_completed_watermark(frame_seq, min_inflight_older);
            return UdpReassemblyOutcome {
                completed_frame: Some(payload.to_vec()),
                loss_detected: expired_older_loss,
                fec_recovered: false,
                rtx_recovered: is_rtx,
                nack_requests,
            };
        }

        let loss_detected = self.evict_stale(frame_seq, now);
        let mut nack_requests: Vec<(u32, Vec<u16>)> = Vec::new();
        if !is_rtx {
            self.collect_older_frame_nacks(frame_seq, now, &mut nack_requests);
        }

        let entry = self
            .in_flight
            .entry(frame_seq)
            .or_insert_with(|| PartialUdpFrame {
                started_at: now,
                last_pkt_at: now,
                frag_total,
                received_count: 0,
                fec_recovered: false,
                rtx_recovered: false,
                highest_seen_idx: 0,
                nack_count: vec![0u8; frag_total as usize],
                last_nack_at: vec![None; frag_total as usize],
                chunks: vec![None; frag_total as usize],
                parities: Vec::new(),
            });
        entry.last_pkt_at = now;
        if entry.frag_total != frag_total {
            self.in_flight.remove(&frame_seq);
            return UdpReassemblyOutcome {
                completed_frame: None,
                loss_detected: true,
                fec_recovered: false,
                rtx_recovered: false,
                nack_requests,
            };
        }
        let slot = &mut entry.chunks[frag_idx as usize];
        if slot.is_none() {
            *slot = Some(payload.to_vec());
            entry.received_count += 1;
            if is_rtx {
                entry.rtx_recovered = true;
            }
            if frag_idx > entry.highest_seen_idx {
                entry.highest_seen_idx = frag_idx;
            }
            if !entry.parities.is_empty() && entry.received_count < entry.frag_total {
                let stashed = entry.parities.clone();
                for p in &stashed {
                    let _ = entry.try_apply_parity(p);
                }
            }
            // Selective gap NACK: when at least 2 slots precede `frag_idx` (tolerating 1-packet
            // network reorder) and any earlier slot is still missing after parity application,
            // emit a one-shot NACK immediately so 1-KB RTX arrives within 1 RTT!
            if !is_rtx && frag_idx >= 2 && entry.received_count < entry.frag_total {
                let gap_upto = frag_idx.saturating_sub(1);
                let missing = entry.collect_unrecoverable_gap_nacks(gap_upto, now);
                if !missing.is_empty() {
                    nack_requests.push((frame_seq, missing));
                }
            }
        }
        self.finalize_if_complete(frame_seq, loss_detected, nack_requests, now)
    }

    fn push_fec_parity(&mut self, plain: &[u8], now: Instant) -> UdpReassemblyOutcome {
        if plain.len() <= 12 {
            return UdpReassemblyOutcome::default();
        }
        let frame_seq = u32::from_le_bytes([plain[0], plain[1], plain[2], plain[3]]);
        let group_start = u16::from_le_bytes([plain[4], plain[5]]);
        let frag_total = u16::from_le_bytes([plain[6], plain[7]]);
        let group_count = plain[8];
        let len_xor = u16::from_le_bytes([plain[10], plain[11]]);
        let xor_payload = &plain[12..];

        if !(2..=MAX_VIDEO_FRAGS_PER_FRAME).contains(&frag_total)
            || !(2..=8).contains(&group_count)
            || group_start.saturating_add(u16::from(group_count)) > frag_total
            || xor_payload.len() > MAX_INBOUND_UDP_VIDEO_CHUNK
        {
            return UdpReassemblyOutcome::default();
        }
        self.maybe_reset_for_restarted_sequence(frame_seq, false, now);
        if self.is_already_completed(frame_seq) {
            return UdpReassemblyOutcome::default();
        }
        self.last_accept_at = Some(now);

        let loss_detected = self.evict_stale(frame_seq, now);
        let entry = self
            .in_flight
            .entry(frame_seq)
            .or_insert_with(|| PartialUdpFrame {
                started_at: now,
                last_pkt_at: now,
                frag_total,
                received_count: 0,
                fec_recovered: false,
                rtx_recovered: false,
                highest_seen_idx: 0,
                nack_count: vec![0u8; frag_total as usize],
                last_nack_at: vec![None; frag_total as usize],
                chunks: vec![None; frag_total as usize],
                parities: Vec::new(),
            });
        entry.last_pkt_at = now;
        if entry.frag_total != frag_total {
            self.in_flight.remove(&frame_seq);
            return UdpReassemblyOutcome {
                completed_frame: None,
                loss_detected: true,
                fec_recovered: false,
                rtx_recovered: false,
                nack_requests: Vec::new(),
            };
        }
        let rec = FecParityRecord {
            group_start,
            group_count,
            len_xor,
            xor_payload: xor_payload.to_vec(),
        };
        let mut nack_requests = Vec::new();
        if !entry.try_apply_parity(&rec) {
            if entry.parities.len() < 384 {
                entry.parities.push(rec);
            }
            // Parity arrived at end of block `[group_start .. group_end]` and >= 2 chunks are still
            // missing in that block: immediately NACK the missing slots in that block!
            let g_end = group_start.saturating_add(u16::from(group_count));
            let missing = entry.collect_unrecoverable_gap_nacks(g_end, now);
            if !missing.is_empty() {
                nack_requests.push((frame_seq, missing));
            }
        }
        self.finalize_if_complete(frame_seq, loss_detected, nack_requests, now)
    }
}

const RTX_FRAME_RING_CAP: usize = 32;
const RTX_MAX_AGE: Duration = Duration::from_millis(650);

struct CachedSentVideoFrame {
    frame_seq: u32,
    frag_total: u16,
    sent_at: Instant,
    payload: Arc<[u8]>,
}

/// Zero-fragment-clone 32-frame sent ring + token-bucket RTX bandwidth cap (`rtx_cap_bps`) and
/// 650ms late-packet rejection guard. Stores 1 `Arc<[u8]>` per frame instead of 80+ fragment `Vec`s,
/// slicing out individual 1180-byte chunks lazily only when a NACK actually arrives!
struct UdpRtxSentCache {
    ring: std::collections::VecDeque<CachedSentVideoFrame>,
    cap_bytes_per_sec: f64,
    tokens_bytes: f64,
    last_refill: Instant,
    pub late_rejected_count: u64,
    pub budget_rejected_count: u64,
}

impl UdpRtxSentCache {
    fn new(now: Instant) -> Self {
        Self {
            ring: std::collections::VecDeque::with_capacity(RTX_FRAME_RING_CAP),
            cap_bytes_per_sec: 512.0 * 1024.0,
            tokens_bytes: 256.0 * 1024.0,
            last_refill: now,
            late_rejected_count: 0,
            budget_rejected_count: 0,
        }
    }

    fn set_target_bitrate_bps(&mut self, target_bps: u32) {
        let cap = ((target_bps as f64) / 8.0 * 0.35).clamp(128.0 * 1024.0, 3.0 * 1024.0 * 1024.0);
        self.cap_bytes_per_sec = cap;
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn record_sent_frame(&mut self, frame_seq: u32, encoded_frame: Arc<[u8]>, now: Instant) {
        self.record_sent_frame_capped(frame_seq, encoded_frame, MAX_VIDEO_FRAGS_PER_FRAME, now);
    }

    fn record_sent_frame_capped(
        &mut self,
        frame_seq: u32,
        encoded_frame: Arc<[u8]>,
        max_frags: u16,
        now: Instant,
    ) {
        if encoded_frame.is_empty() {
            return;
        }
        let effective_cap = max_frags.clamp(1, MAX_VIDEO_FRAGS_PER_FRAME) as usize;
        let total_chunks = encoded_frame.len().div_ceil(MAX_UDP_VIDEO_CHUNK);
        if total_chunks == 0 || total_chunks > effective_cap {
            return;
        }
        if self.ring.len() >= RTX_FRAME_RING_CAP {
            self.ring.pop_front();
        }
        self.ring.push_back(CachedSentVideoFrame {
            frame_seq,
            frag_total: total_chunks as u16,
            sent_at: now,
            payload: encoded_frame,
        });
    }

    fn fetch_for_rtx(&mut self, frame_seq: u32, frag_idx: u16, now: Instant) -> Option<Vec<u8>> {
        let elapsed = now.saturating_duration_since(self.last_refill).as_secs_f64();
        self.last_refill = now;
        let max_burst = (self.cap_bytes_per_sec * 0.75).max(128.0 * 1024.0);
        self.tokens_bytes = (self.tokens_bytes + elapsed * self.cap_bytes_per_sec).min(max_burst);

        let found = self.ring.iter().rev().find(|c| c.frame_seq == frame_seq)?;
        if frag_idx >= found.frag_total {
            return None;
        }
        if now.saturating_duration_since(found.sent_at) > RTX_MAX_AGE {
            self.late_rejected_count = self.late_rejected_count.saturating_add(1);
            return None;
        }
        let start = (frag_idx as usize) * MAX_UDP_VIDEO_CHUNK;
        if start >= found.payload.len() {
            return None;
        }
        let end = (start + MAX_UDP_VIDEO_CHUNK).min(found.payload.len());
        let slice = &found.payload[start..end];
        let cost = (8 + slice.len()) as f64;
        if self.tokens_bytes < cost {
            self.budget_rejected_count = self.budget_rejected_count.saturating_add(1);
            return None;
        }
        self.tokens_bytes -= cost;
        let mut plain = Vec::with_capacity(8 + slice.len());
        plain.extend_from_slice(&frame_seq.to_le_bytes());
        plain.extend_from_slice(&frag_idx.to_le_bytes());
        plain.extend_from_slice(&found.frag_total.to_le_bytes());
        plain.extend_from_slice(slice);
        Some(plain)
    }
}

/// Idempotent `KRP-UDP` probe & rebind gate ensuring:
/// 1. Triggering a probe/rebind while UDP media is actively flowing (`last_rx_age < stall_timeout`)
///    is safely ignored unless the OS route fingerprint genuinely changed,
/// 2. Concurrent probe triggers coalesce onto an already in-flight probe,
/// 3. Failed probes honor `failure_cooldown` instead of hammering sockets in tight loops.
#[derive(Debug, Clone)]
pub struct UdpFastProbeCoordinator {
    stall_timeout: Duration,
    failure_cooldown: Duration,
    probe_in_flight: bool,
    probe_started_at: Option<Instant>,
    last_failed_at: Option<Instant>,
    route_fingerprint: u64,
}

impl Default for UdpFastProbeCoordinator {
    fn default() -> Self {
        Self::new(Duration::from_millis(2500), Duration::from_secs(4))
    }
}

impl UdpFastProbeCoordinator {
    pub fn new(stall_timeout: Duration, failure_cooldown: Duration) -> Self {
        Self {
            stall_timeout,
            failure_cooldown,
            probe_in_flight: false,
            probe_started_at: None,
            last_failed_at: None,
            route_fingerprint: 0,
        }
    }

    pub fn try_begin_probe(
        &mut self,
        channel_active: bool,
        last_rx_age: Duration,
        route_fingerprint: u64,
        now: Instant,
    ) -> bool {
        let route_changed =
            self.route_fingerprint != 0 && route_fingerprint != 0 && route_fingerprint != self.route_fingerprint;
        if route_fingerprint != 0 {
            self.route_fingerprint = route_fingerprint;
        }
        if route_changed {
            self.last_failed_at = None;
            self.probe_in_flight = true;
            self.probe_started_at = Some(now);
            return true;
        }
        if channel_active && last_rx_age < self.stall_timeout {
            return false;
        }
        if self.probe_in_flight
            && self
                .probe_started_at
                .is_some_and(|started| now.saturating_duration_since(started) < Duration::from_millis(1200))
        {
            return false;
        }
        if self
            .last_failed_at
            .is_some_and(|failed| now.saturating_duration_since(failed) < self.failure_cooldown)
        {
            return false;
        }
        self.probe_in_flight = true;
        self.probe_started_at = Some(now);
        true
    }

    pub fn finish_probe(&mut self, succeeded: bool, now: Instant) {
        self.probe_in_flight = false;
        self.probe_started_at = None;
        if succeeded {
            self.last_failed_at = None;
        } else {
            self.last_failed_at = Some(now);
        }
    }
}

const NEVER_SEEN_NS: u64 = u64::MAX;

struct HostUdpSessionSlot {
    created_at: Instant,
    cipher: Arc<KrpUdpCipher>,
    peer_addr: std::sync::RwLock<Option<SocketAddr>>,
    last_rx_elapsed_ns: AtomicU64,
    last_confirmed_rx_elapsed_ns: AtomicU64,
    last_video_tx_elapsed_ns: AtomicU64,
    unconfirmed_probe_streak: std::sync::atomic::AtomicU8,
    max_rx_seq: AtomicU64,
    /// Dedicated monotonic sequence watermark for pure hover (`OP_INPUT_POINTER_MOUSE` `0->0`)
    /// so `OP_VIDEO_ACK` bursts sharing `wire_seq` never drop valid hover packets (`#101`).
    last_hover_udp_seq: AtomicU64,
    rx_confirmed: std::sync::atomic::AtomicBool,
    inbound_tx: mpsc::UnboundedSender<Vec<u8>>,
    rtx_cache: Mutex<UdpRtxSentCache>,
    target_bps: std::sync::atomic::AtomicU32,
    srtt_ms: std::sync::atomic::AtomicU32,
    preferred_v4_ifindex: std::sync::atomic::AtomicU32,
    peer_max_video_frags: std::sync::atomic::AtomicU16,
    warned_frag_cap: std::sync::atomic::AtomicBool,
}

impl HostUdpSessionSlot {
    #[inline]
    fn preferred_v4_ifindex(&self) -> Option<u32> {
        let idx = self.preferred_v4_ifindex.load(Ordering::Relaxed);
        (idx > 0).then_some(idx)
    }

    #[inline]
    fn now_elapsed_ns(&self) -> u64 {
        self.created_at
            .elapsed()
            .as_nanos()
            .min((NEVER_SEEN_NS - 1) as u128) as u64
    }

    #[inline]
    fn has_recent_rx(&self, max_age: Duration) -> bool {
        let last_ns = self.last_rx_elapsed_ns.load(Ordering::Relaxed);
        if last_ns == NEVER_SEEN_NS {
            return false;
        }
        let cur_ns = self.now_elapsed_ns();
        Duration::from_nanos(cur_ns.saturating_sub(last_ns)) < max_age
    }

    #[inline]
    fn mark_confirmed_rx(&self) {
        self.last_confirmed_rx_elapsed_ns
            .store(self.now_elapsed_ns(), Ordering::Relaxed);
        self.unconfirmed_probe_streak.store(0, Ordering::Relaxed);
        self.rx_confirmed.store(true, Ordering::Relaxed);
    }

    #[inline]
    fn has_recent_confirmed_rx(&self, max_age: Duration) -> bool {
        let last_ns = self.last_confirmed_rx_elapsed_ns.load(Ordering::Relaxed);
        if last_ns == NEVER_SEEN_NS {
            return false;
        }
        let cur_ns = self.now_elapsed_ns();
        Duration::from_nanos(cur_ns.saturating_sub(last_ns)) < max_age
    }

    #[inline]
    fn record_video_tx(&self) {
        self.last_video_tx_elapsed_ns
            .store(self.now_elapsed_ns(), Ordering::Relaxed);
    }

    #[inline]
    fn has_recent_video_tx(&self, max_age: Duration) -> bool {
        let last_ns = self.last_video_tx_elapsed_ns.load(Ordering::Relaxed);
        if last_ns == NEVER_SEEN_NS {
            return false;
        }
        let cur_ns = self.now_elapsed_ns();
        Duration::from_nanos(cur_ns.saturating_sub(last_ns)) < max_age
    }

    #[inline]
    fn active_peer_addr(&self) -> Option<SocketAddr> {
        if !self.has_recent_rx(Duration::from_secs(5)) {
            return None;
        }
        self.peer_addr.read().ok().and_then(|g| *g)
    }

    /// Atomically updates `peer_addr` in `O(1)` upon receiving an AEAD-authenticated datagram:
    /// - Only a strictly monotonic `seq > max_rx_seq` (`is_newest_seq == true`) can migrate
    ///   `peer_addr` to a new NAT `SocketAddr`, preventing delayed out-of-order packets from an
    ///   old network path from rolling back a live cellular/Wi-Fi NAT rebind!
    /// - Steady-state packets from the unchanged `SocketAddr` update `last_rx_elapsed_ns` via a
    ///   single lock-free `AtomicU64::store` without acquiring any write lock.
    #[inline]
    fn record_authenticated_rx(&self, peer: SocketAddr, seq: u64, is_newest_seq: bool) {
        self.max_rx_seq.fetch_max(seq, Ordering::Relaxed);
        if is_newest_seq {
            self.last_rx_elapsed_ns
                .store(self.now_elapsed_ns(), Ordering::Relaxed);
            let same_addr = self
                .peer_addr
                .read()
                .ok()
                .is_some_and(|g| *g == Some(peer));
            if !same_addr
                && let Ok(mut w) = self.peer_addr.write()
            {
                *w = Some(peer);
            }
        } else if self
            .peer_addr
            .read()
            .ok()
            .is_some_and(|g| *g == Some(peer))
        {
            self.last_rx_elapsed_ns
                .store(self.now_elapsed_ns(), Ordering::Relaxed);
        }
    }
}

static ACTIVE_HOST_UDP_MUX: std::sync::OnceLock<std::sync::RwLock<Option<Weak<HostUdpMux>>>> =
    std::sync::OnceLock::new();

/// Returns a strong handle to the currently active `HostUdpMux`, if bound.
pub fn active_host_udp_mux() -> Option<Arc<HostUdpMux>> {
    ACTIVE_HOST_UDP_MUX
        .get()
        .and_then(|lk| lk.read().ok())
        .and_then(|g| g.as_ref().and_then(Weak::upgrade))
}

/// Returns `(NatBehaviorKind, signed_stride)` observed on the active `HostUdpMux`, if cached.
pub fn active_host_nat_behavior() -> (crate::preflight::NatBehaviorKind, i16) {
    active_host_udp_mux()
        .map(|m| m.cached_nat_behavior())
        .unwrap_or_else(|| {
            crate::preflight::cached_nat_behavior_report()
                .map(|r| (r.behavior, r.stride))
                .unwrap_or((crate::preflight::NatBehaviorKind::Unknown, 0))
        })
}

/// Returns cached hairpin support for the host's public WAN IPv4, if known.
pub fn active_host_hairpin_support() -> crate::preflight::HairpinSupport {
    cached_host_wan_ipv4()
        .map(|v4| crate::preflight::cached_hairpin_support_for_ip(std::net::IpAddr::V4(v4)))
        .unwrap_or(crate::preflight::HairpinSupport::Unknown)
}

const HOST_WAN_UDP_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(18);
const PUNCH_ECHO_CAP: usize = 64;
const PUNCH_ECHO_TTL: Duration = Duration::from_secs(12);
const PUNCH_ECHO_MIN_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Default)]
pub(crate) struct PunchEchoRegistry {
    tokens: HashMap<u64, Instant>,
    peer_ips: HashMap<std::net::IpAddr, Instant>,
    echo_last_at: HashMap<std::net::IpAddr, Instant>,
}

impl PunchEchoRegistry {
    fn prune(&mut self, now: Instant) {
        self.tokens.retain(|_, exp| *exp > now);
        self.peer_ips.retain(|_, exp| *exp > now);
        if let Some(cutoff) = now.checked_sub(PUNCH_ECHO_MIN_INTERVAL) {
            self.echo_last_at.retain(|_, last| *last > cutoff);
        }
    }

    fn evict_oldest<K: Copy + Eq + std::hash::Hash>(map: &mut HashMap<K, Instant>) {
        if let Some((&oldest_k, _)) = map.iter().min_by_key(|(_, ts)| **ts) {
            map.remove(&oldest_k);
        }
    }

    pub(crate) fn register_punch(
        &mut self,
        punch_token: u64,
        peer_ips: impl IntoIterator<Item = std::net::IpAddr>,
        now: Instant,
    ) {
        self.prune(now);
        let exp = now + PUNCH_ECHO_TTL;
        if punch_token != 0 {
            if !self.tokens.contains_key(&punch_token) && self.tokens.len() >= PUNCH_ECHO_CAP {
                Self::evict_oldest(&mut self.tokens);
            }
            self.tokens.insert(punch_token, exp);
        } else {
            // Only populate the legacy `token == 0` IP allowlist for unauthenticated legacy punches.
            for ip in peer_ips {
                if !self.peer_ips.contains_key(&ip) && self.peer_ips.len() >= PUNCH_ECHO_CAP {
                    Self::evict_oldest(&mut self.peer_ips);
                }
                self.peer_ips.insert(ip, exp);
            }
        }
    }

    /// Returns `true` when an inbound 20B `UDP_PKT_HOLE_PUNCH` matches a live `punch_token`
    /// (or live legacy punched peer IP when `punch_token == 0`) and satisfies the per-IP `>= 25ms`
    /// echo rate limit. Records `now` as the last echo timestamp when returning `true`.
    pub(crate) fn allow_echo(&mut self, peer: SocketAddr, punch_token: u64, now: Instant) -> bool {
        self.prune(now);
        let peer_ip = peer.ip();
        let authorized = if punch_token != 0 {
            self.tokens
                .get(&punch_token)
                .is_some_and(|exp| *exp > now)
        } else {
            self.peer_ips.get(&peer_ip).is_some_and(|exp| *exp > now)
        };
        if !authorized {
            return false;
        }
        if let Some(&last) = self.echo_last_at.get(&peer_ip)
            && now.saturating_duration_since(last) < PUNCH_ECHO_MIN_INTERVAL
        {
            return false;
        }
        // Reject new echoes when at capacity rather than evicting unexpired rate-limit entries
        // so source-port/IP churn cannot bypass the per-IP rate limit.
        if !self.echo_last_at.contains_key(&peer_ip) && self.echo_last_at.len() >= PUNCH_ECHO_CAP {
            return false;
        }
        self.echo_last_at.insert(peer_ip, now);
        true
    }
}

fn wan_udp_cache_ttl(
    list: &[String],
    allow_fresh_forced: bool,
    cached_nic_hash: u64,
    current_nic_hash: u64,
) -> Option<Duration> {
    if cached_nic_hash != current_nic_hash {
        return None;
    }
    if allow_fresh_forced {
        return Some(Duration::from_millis(1_500));
    }
    if list.is_empty() {
        Some(Duration::from_secs(5))
    } else {
        Some(Duration::from_secs(24))
    }
}

/// Non-blocking 0ms read of the active `HostUdpMux`'s cached public WAN IPv4 (if any).
pub fn cached_host_wan_ipv4() -> Option<std::net::Ipv4Addr> {
    let mux = ACTIVE_HOST_UDP_MUX
        .get()
        .and_then(|lk| lk.read().ok())
        .and_then(|g| g.as_ref().and_then(Weak::upgrade))?;
    let guard = mux.cached_wan_udp.lock().ok()?;
    let (list, ts, cached_nic_hash) = guard.as_ref()?;
    if ts.elapsed() >= Duration::from_secs(180)
        || *cached_nic_hash != crate::discovery::cached_or_compute_local_nic_hash()
    {
        return None;
    }
    list.iter().find_map(|u| {
        let body = u.strip_prefix("udp://").unwrap_or(u.as_str());
        match body.parse::<SocketAddr>().ok()?.ip() {
            std::net::IpAddr::V4(v4) if crate::portmap::is_routable_wan_ipv4(v4) => Some(v4),
            _ => None,
        }
    })
}

/// Queries the Host's REAL listening `HostUdpMux` socket via multi-server RFC 5389 STUN,
/// returning `udp://public_ip:mapped_port` plus sequential port-stride predictions (`+delta`, `+2*delta`)
/// when the host sits behind a predictable-stride Symmetric NAT!
pub async fn active_host_discover_wan_udp_addrs(force_fresh: bool, timeout: Duration) -> Vec<String> {
    active_host_discover_wan_udp_addrs_with_extra(force_fresh, None, timeout).await
}

/// Queries the Host's REAL listening `HostUdpMux` socket via multi-server RFC 5389 STUN plus an
/// optional self-hosted `kuku-relay` built-in STUN endpoint (`extra_stun_server`).
pub async fn active_host_discover_wan_udp_addrs_with_extra(
    force_fresh: bool,
    extra_stun_server: Option<&str>,
    timeout: Duration,
) -> Vec<String> {
    let mux = ACTIVE_HOST_UDP_MUX
        .get()
        .and_then(|lk| lk.read().ok())
        .and_then(|g| g.as_ref().and_then(Weak::upgrade));
    let Some(mux) = mux else {
        return Vec::new();
    };
    mux.discover_live_wan_udp_addrs_with_extra(force_fresh, extra_stun_server, timeout)
        .await
}

/// Fires staggered outbound NAT pinhole bursts (`0ms .. 2200ms`) **directly from the Host's active
/// `HostUdpMux` socket** towards `udp://` `peer_addrs`, opening the router's stateful UDP firewall
/// pinhole straight into `HostUdpMux`!
pub fn active_host_punch_towards(peer_addrs: &[String]) {
    active_host_punch_towards_with_token(peer_addrs, false, 0);
}

pub fn active_host_punch_towards_with_options(peer_addrs: &[String], allow_loopback: bool) {
    active_host_punch_towards_with_token(peer_addrs, allow_loopback, 0);
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PeerNatHint {
    pub behavior: crate::preflight::NatBehaviorKind,
    pub stride: i16,
    pub hairpin: crate::preflight::HairpinSupport,
}

const HOST_BIRTHDAY_COOLDOWN: Duration = Duration::from_millis(2_500);
const HOST_BIRTHDAY_MAX_CONCURRENT: usize = 2;
const HOST_BIRTHDAY_MAP_CAP: usize = 64;

static HOST_BIRTHDAY_ACTIVE: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static HOST_BIRTHDAY_COOLDOWNS: std::sync::OnceLock<Mutex<HashMap<std::net::IpAddr, Instant>>> =
    std::sync::OnceLock::new();

struct HostBirthdayFlightGuard;
impl Drop for HostBirthdayFlightGuard {
    fn drop(&mut self) {
        HOST_BIRTHDAY_ACTIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

fn try_acquire_host_birthday_slot(
    peer_ip: std::net::IpAddr,
    now: Instant,
    map: &mut HashMap<std::net::IpAddr, Instant>,
    active: &std::sync::atomic::AtomicUsize,
) -> bool {
    if let Some(&last_at) = map.get(&peer_ip)
        && now.saturating_duration_since(last_at) < HOST_BIRTHDAY_COOLDOWN
    {
        return false;
    }
    loop {
        let cur = active.load(Ordering::Acquire);
        if cur >= HOST_BIRTHDAY_MAX_CONCURRENT {
            return false;
        }
        if active
            .compare_exchange(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            break;
        }
    }
    if !map.contains_key(&peer_ip) && map.len() >= HOST_BIRTHDAY_MAP_CAP {
        map.retain(|_, ts| now.saturating_duration_since(*ts) < HOST_BIRTHDAY_COOLDOWN);
        if map.len() >= HOST_BIRTHDAY_MAP_CAP
            && let Some(oldest_ip) = map
                .iter()
                .min_by_key(|(_, ts)| **ts)
                .map(|(ip, _)| *ip)
        {
            map.remove(&oldest_ip);
        }
    }
    map.insert(peer_ip, now);
    true
}

fn cap_birthday_role1_sockets_for_nofile(base_m: usize, soft_nofile: Option<u64>) -> usize {
    match soft_nofile {
        Some(limit) if limit <= 128 => 0,
        Some(limit) if limit <= 256 => (limit.saturating_sub(192) as usize).clamp(16, 32).min(base_m),
        Some(limit) if limit <= 512 => 64.min(base_m),
        Some(limit) => (limit.saturating_sub(128) as usize).min(base_m),
        None => base_m,
    }
}

fn current_process_soft_nofile() -> Option<u64> {
    #[cfg(unix)]
    {
        let mut lim = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: `getrlimit` writes only to the valid stack-allocated `lim`.
        #[allow(clippy::unnecessary_cast)]
        if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) } == 0
            && lim.rlim_cur != libc::RLIM_INFINITY
        {
            Some(lim.rlim_cur as u64)
        } else {
            None
        }
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn try_claim_host_birthday_flight(peer_ip: std::net::IpAddr) -> Option<HostBirthdayFlightGuard> {
    let map_mutex = HOST_BIRTHDAY_COOLDOWNS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = map_mutex.lock().ok()?;
    if try_acquire_host_birthday_slot(peer_ip, Instant::now(), &mut map, &HOST_BIRTHDAY_ACTIVE) {
        Some(HostBirthdayFlightGuard)
    } else {
        None
    }
}

pub fn active_host_punch_towards_with_token(
    peer_addrs: &[String],
    allow_loopback: bool,
    punch_token: u64,
) {
    active_host_punch_towards_with_nat_hint(
        peer_addrs,
        allow_loopback,
        punch_token,
        PeerNatHint::default(),
    );
}

pub fn active_host_punch_towards_with_nat_hint(
    peer_addrs: &[String],
    allow_loopback: bool,
    punch_token: u64,
    peer_hint: PeerNatHint,
) {
    if let Some(mux) = active_host_udp_mux() {
        mux.punch_towards_peer_addrs_with_nat_hint(
            peer_addrs,
            allow_loopback,
            punch_token,
            peer_hint,
        );
    }
}

type OutboundHandshakeIpMap =
    Mutex<HashMap<std::net::IpAddr, Vec<(u64, mpsc::UnboundedSender<(SocketAddr, Vec<u8>)>)>>>;
type CachedNatBehaviorSlot = Mutex<Option<(crate::preflight::NatBehaviorKind, i16, Instant)>>;
static NEXT_HANDSHAKE_REG_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_CLIENT_STREAM_REG_ID: AtomicU64 = AtomicU64::new(1);

/// Shared UDP listener multiplexor bound alongside `KrpHostServer` on LAN or outbound to `kuku-relay`.
pub struct HostUdpMux {
    socket: Arc<UdpSocket>,
    socket_v6: Option<Arc<UdpSocket>>,
    relay_socket_override: std::sync::RwLock<Option<Arc<UdpSocket>>>,
    relay_bind_ack_seen: std::sync::atomic::AtomicBool,
    actual_udp_sndbuf: usize,
    is_wildcard_listener: bool,
    pinned_v4_if: Arc<Mutex<u32>>,
    pinned_v6_if: Arc<Mutex<Option<u32>>>,
    pub local_port: u16,
    pub relay_info: Option<(String, u16)>,
    relay_bind_target: Option<(SocketAddr, [u8; 16])>,
    relay_meter: Option<Arc<crate::ws::RelayByteMeter>>,
    sessions: Mutex<HashMap<u64, Arc<HostUdpSessionSlot>>>,
    stream_acceptor: Option<Arc<crate::udp_stream::HostUdpStreamAcceptor>>,
    stun_waiters: Mutex<Vec<([u8; 12], tokio::sync::oneshot::Sender<SocketAddr>)>>,
    outbound_punch_waiters: Mutex<HashMap<u64, mpsc::UnboundedSender<SocketAddr>>>,
    #[allow(clippy::type_complexity)]
    outbound_client_streams: Mutex<HashMap<SocketAddr, (u64, mpsc::UnboundedSender<Vec<u8>>)>>,
    outbound_handshake_ips: OutboundHandshakeIpMap,
    birthday_peer_sockets: Mutex<HashMap<SocketAddr, Arc<UdpSocket>>>,
    punch_echo_registry: Arc<Mutex<PunchEchoRegistry>>,
    pinhole_burst_cooldown: Mutex<HashMap<std::net::IpAddr, Instant>>,
    cached_wan_udp: Mutex<Option<(Vec<String>, Instant, u64)>>,
    cached_nat_behavior: CachedNatBehaviorSlot,
    wan_probe_singleflight: tokio::sync::Mutex<()>,
}

pub struct HostUdpSessionHandle {
    mux: Arc<HostUdpMux>,
    slot: Arc<HostUdpSessionSlot>,
}

impl Drop for HostUdpSessionHandle {
    fn drop(&mut self) {
        if let Ok(mut map) = self.mux.sessions.lock() {
            map.remove(&self.slot.cipher.session_id);
        }
    }
}

impl HostUdpSessionHandle {
    pub fn preconfirm_peer(&self, peer: SocketAddr) {
        if let Ok(mut g) = self.slot.peer_addr.write() {
            *g = Some(peer);
        }
        self.slot
            .last_rx_elapsed_ns
            .store(self.slot.now_elapsed_ns(), Ordering::Relaxed);
        self.slot.mark_confirmed_rx();
    }

    /// Returns the currently authenticated peer `SocketAddr` if the session is active.
    pub fn peer_addr(&self) -> Option<SocketAddr> {
        self.slot.active_peer_addr()
    }

    pub fn is_active(&self) -> bool {
        if !self.slot.rx_confirmed.load(Ordering::Relaxed) {
            return false;
        }
        self.slot.active_peer_addr().is_some()
    }

    pub fn update_rtx_bitrate_bps(&self, target_bps: u32) {
        self.slot
            .target_bps
            .store(target_bps, Ordering::Relaxed);
        if let Ok(mut c) = self.slot.rtx_cache.lock() {
            c.set_target_bitrate_bps(target_bps);
        }
    }

    pub fn update_srtt_ms(&self, srtt_ms: u32) {
        self.slot.srtt_ms.store(srtt_ms, Ordering::Relaxed);
    }

    /// Pins outbound wildcard IPv4 datagrams for this session to the exact local physical NIC
    /// (`IP_BOUND_IF` / `IP_UNICAST_IF`) on which the controller's TCP connection arrived, so
    /// dual-NIC same-subnet hosts reply with the matching source IPv4 expected by the controller's
    /// `connect()`ed UDP socket.
    pub fn set_preferred_v4_ifindex(&self, if_idx: Option<u32>) {
        self.slot
            .preferred_v4_ifindex
            .store(if_idx.unwrap_or(0), Ordering::Relaxed);
    }

    pub fn preferred_v4_ifindex(&self) -> Option<u32> {
        self.slot.preferred_v4_ifindex()
    }

    /// Configures the peer's maximum accepted UDP video fragment count, clamped strictly to
    /// `LEGACY_MAX_VIDEO_FRAGS_PER_FRAME..=MAX_VIDEO_FRAGS_PER_FRAME` so older `<= v0.1.9.038`
    /// receivers never receive unreassemblable `> 1200`-frag 4K IDRs (`#96`).
    pub fn set_peer_max_video_frags(&self, cap: u16) {
        let clamped = cap.clamp(LEGACY_MAX_VIDEO_FRAGS_PER_FRAME, MAX_VIDEO_FRAGS_PER_FRAME);
        self.slot
            .peer_max_video_frags
            .store(clamped, Ordering::Relaxed);
    }

    pub fn peer_max_video_frags(&self) -> u16 {
        self.slot.peer_max_video_frags.load(Ordering::Relaxed)
    }

    pub async fn try_send_video_frame(&self, frame_seq: u32, encoded: &[u8]) -> bool {
        self.try_send_video_frame_with_fec(frame_seq, encoded, 0).await
    }

    /// Sends a single unfragmented low-latency `OP_AUDIO_FRAME` datagram (`<= 1120` bytes) over
    /// the dedicated `UDP_PKT_AUDIO_FRAME` lane, completely bypassing video queues and micro-pacing.
    pub async fn try_send_audio_frame(&self, encoded_audio: &[u8]) -> bool {
        if encoded_audio.is_empty() || encoded_audio.len() > MAX_UDP_VIDEO_CHUNK {
            return false;
        }
        if !self.slot.rx_confirmed.load(Ordering::Relaxed) {
            return false;
        }
        let Some(addr) = self.slot.active_peer_addr() else {
            return false;
        };
        let Ok(dgram) = self
            .slot
            .cipher
            .seal_media_datagram(UDP_PKT_AUDIO_FRAME, DIR_HOST_TO_CLIENT, encoded_audio)
        else {
            return false;
        };
        self.mux
            .send_session_datagram(&dgram, addr, self.slot.preferred_v4_ifindex())
            .await
            .is_ok()
    }

    /// Fragments, caches recent slices for 1-RTT selective RTX, optionally computes off-thread block
    /// parity FEC, seals, and transmits a video frame with smooth WAN sub-frame micro-pacing.
    pub async fn try_send_video_frame_with_fec(
        &self,
        frame_seq: u32,
        encoded: &[u8],
        fec_group_size: u8,
    ) -> bool {
        if !self.slot.rx_confirmed.load(Ordering::Relaxed) {
            return false;
        }
        let Some(initial_addr) = self.slot.active_peer_addr() else {
            return false;
        };
        let srtt_ms = self.slot.srtt_ms.load(Ordering::Relaxed);
        // Never treat unmeasured (`srtt_ms == 0`) or high-RTT (`srtt_ms >= 15`) RFC1918 peers
        // (e.g. EasyTier/VPN/hairpin/Frame-0 IDR) as LAN so smooth WAN pacing engages cleanly.
        let is_lan_peer = is_verified_low_rtt_lan_peer(
            self.mux.relay_info.is_some(),
            &initial_addr.to_string(),
            srtt_ms,
        );
        let cur_bps_for_fec = self.slot.target_bps.load(Ordering::Relaxed);
        let narrowband_link = !is_lan_peer && cur_bps_for_fec > 0 && cur_bps_for_fec <= 6_000_000;
        let lan_loss_active = is_lan_peer && fec_group_size > 0;
        let clean_low_rtt_lan = is_lan_peer && srtt_ms > 0 && srtt_ms < 10 && !lan_loss_active;
        // Loss-gated adaptive FEC: when measured loss is 0, keep delta frames at 0% overhead
        // and only attach light 1-in-10 parity on large (>= 28-chunk) IDRs; disable speculative
        // parity bloat on narrowband <= 6 Mbps links (`docs/33` §4).
        let effective_fec = compute_effective_fec_group_size_for_srtt(
            narrowband_link,
            crate::net_profile::active_network_profile().fec_enabled,
            clean_low_rtt_lan,
            srtt_ms,
            encoded.len(),
            fec_group_size,
        );

        let peer_max_frags = self.slot.peer_max_video_frags.load(Ordering::Relaxed);
        let shared_encoded: Arc<[u8]> = Arc::from(encoded);
        if let Ok(mut rtx) = self.slot.rtx_cache.lock() {
            rtx.record_sent_frame_capped(
                frame_seq,
                Arc::clone(&shared_encoded),
                peer_max_frags,
                Instant::now(),
            );
        }
        // Offload multi-block parity XOR + AEAD sealing onto the dedicated blocking worker pool
        // so large keyframes never stall the async network I/O thread.
        let dgrams_opt = if effective_fec >= 2 && encoded.len() > MAX_UDP_VIDEO_CHUNK * 6 {
            let cipher_clone = Arc::clone(&self.slot.cipher);
            let payload_owned = Arc::clone(&shared_encoded);
            tokio::task::spawn_blocking(move || {
                fragment_and_seal_video_frame_with_fec_capped(
                    &cipher_clone,
                    frame_seq,
                    &payload_owned,
                    effective_fec,
                    peer_max_frags,
                )
            })
            .await
            .ok()
            .flatten()
        } else {
            fragment_and_seal_video_frame_with_fec_capped(
                &self.slot.cipher,
                frame_seq,
                &shared_encoded,
                effective_fec,
                peer_max_frags,
            )
        };
        let Some(dgrams) = dgrams_opt else {
            let total_chunks = encoded.len().div_ceil(MAX_UDP_VIDEO_CHUNK);
            if total_chunks > peer_max_frags as usize
                && !self.slot.warned_frag_cap.swap(true, Ordering::Relaxed)
            {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "net.udp",
                    &format!(
                        "UDP frame ({} B, {total_chunks} frags) exceeds peer MAX_VIDEO_FRAGS_PER_FRAME={peer_max_frags}; falling back to TCP",
                        encoded.len()
                    ),
                );
            }
            return false;
        };
        let total_dgrams = dgrams.len();
        let burst_wire_bytes: usize = dgrams.iter().map(Vec::len).sum();
        let actual_sndbuf = self.mux.actual_udp_sndbuf;
        let exceeds_sndbuf_half = burst_wire_bytes > (actual_sndbuf / 2).max(64 * 1024);
        let low_rtt_lan = is_lan_peer && srtt_ms > 0 && srtt_ms < 10 && !exceeds_sndbuf_half;
        let cur_bps_for_burst = self.slot.target_bps.load(Ordering::Relaxed);
        let fast_burst_cap = if lan_loss_active {
            8
        } else if is_lan_peer && srtt_ms > 0 && srtt_ms < 6 && !exceeds_sndbuf_half {
            32
        } else if low_rtt_lan {
            16
        } else if is_lan_peer && srtt_ms >= 25 {
            8
        } else if cur_bps_for_burst > 0 && cur_bps_for_burst <= 10_000_000 {
            4
        } else {
            6
        };
        let pref_v4_if = self.slot.preferred_v4_ifindex();
        if total_dgrams <= fast_burst_cap && !exceeds_sndbuf_half {
            let mut cur_addr = self.slot.active_peer_addr().unwrap_or(initial_addr);
            for (idx, dgram) in dgrams.into_iter().enumerate() {
                if idx > 0 && idx % 16 == 0 {
                    tokio::task::yield_now().await;
                    if let Some(updated) = self.slot.active_peer_addr() {
                        cur_addr = updated;
                    }
                }
                if self
                    .mux
                    .send_session_datagram(&dgram, cur_addr, pref_v4_if)
                    .await
                    .is_err()
                {
                    return false;
                }
            }
        } else {
            // Smooth Sub-Frame Micro-Pacing for large bursts (`> fast_burst_cap` or exceeding half
            // of `SO_SNDBUF`). Clean low-RTT LANs (`srtt_ms < 15`) with Linux default `wmem_max`
            // use a high-throughput `<= 10ms` / 32-dgram stride (400/240 Mbps) so 4K60 bursts stay
            // within a 16.6ms frame interval instead of falling back to 25..=45ms WAN pacing.
            let cur_bps = self.slot.target_bps.load(Ordering::Relaxed);
            let (pace_us, max_pace_budget) = compute_udp_pacing_params_for_sndbuf_with_loss(
                is_lan_peer,
                srtt_ms,
                cur_bps,
                total_dgrams,
                burst_wire_bytes,
                actual_sndbuf,
                lan_loss_active,
            );
            let pace_stride = compute_udp_pacing_stride(
                is_lan_peer,
                srtt_ms,
                exceeds_sndbuf_half,
                lan_loss_active,
            );
            let pace_started = Instant::now();
            let mut target_elapsed = Duration::ZERO;
            let mut cur_addr = self.slot.active_peer_addr().unwrap_or(initial_addr);
            for (idx, dgram) in dgrams.into_iter().enumerate() {
                if idx > 0 && idx % pace_stride == 0 {
                    target_elapsed = target_elapsed.saturating_add(Duration::from_micros(pace_us));
                    let elapsed = pace_started.elapsed();
                    if elapsed < max_pace_budget
                        && let Some(wait) = target_elapsed.checked_sub(elapsed)
                        && wait >= Duration::from_micros(500)
                    {
                        tokio::time::sleep(wait.min(max_pace_budget.saturating_sub(elapsed)))
                            .await;
                        if let Some(updated) = self.slot.active_peer_addr() {
                            cur_addr = updated;
                        }
                    }
                }
                if self
                    .mux
                    .send_session_datagram(&dgram, cur_addr, pref_v4_if)
                    .await
                    .is_err()
                {
                    return false;
                }
            }
        }
        self.slot.record_video_tx();
        true
    }
}

#[inline]
#[cfg_attr(not(test), allow(dead_code))]
fn compute_udp_pacing_params(
    is_lan_peer: bool,
    srtt_ms: u32,
    cur_bps: u32,
    total_dgrams: usize,
) -> (u64, Duration) {
    compute_udp_pacing_params_for_sndbuf(
        is_lan_peer,
        srtt_ms,
        cur_bps,
        total_dgrams,
        total_dgrams.saturating_mul(MAX_UDP_VIDEO_CHUNK),
        4 * 1024 * 1024,
    )
}

#[inline]
#[cfg_attr(not(test), allow(dead_code))]
fn compute_udp_pacing_params_for_sndbuf(
    is_lan_peer: bool,
    srtt_ms: u32,
    cur_bps: u32,
    total_dgrams: usize,
    burst_wire_bytes: usize,
    actual_udp_sndbuf: usize,
) -> (u64, Duration) {
    compute_udp_pacing_params_for_sndbuf_with_loss(
        is_lan_peer,
        srtt_ms,
        cur_bps,
        total_dgrams,
        burst_wire_bytes,
        actual_udp_sndbuf,
        false,
    )
}

#[inline]
fn compute_effective_fec_group_size_for_srtt(
    narrowband_link: bool,
    fec_enabled: bool,
    clean_low_rtt_lan: bool,
    srtt_ms: u32,
    encoded_len: usize,
    fec_group_size: u8,
) -> u8 {
    if narrowband_link {
        if fec_group_size >= 2 {
            fec_group_size.max(8)
        } else {
            0
        }
    } else if fec_enabled && !clean_low_rtt_lan {
        if fec_group_size >= 2 {
            if encoded_len >= MAX_UDP_VIDEO_CHUNK * 28 {
                fec_group_size.min(4)
            } else {
                fec_group_size
            }
        } else if encoded_len >= MAX_UDP_VIDEO_CHUNK * 28 {
            10
        } else {
            0
        }
    } else if fec_enabled
        && clean_low_rtt_lan
        && fec_group_size == 0
        && srtt_ms >= 5
        && encoded_len >= MAX_UDP_VIDEO_CHUNK * 48
    {
        // Wi-Fi LAN (`5..9ms` SRTT) giant 2K/4K IDRs (`>= 48` chunks): keep lightweight 10%
        // proactive FEC so single-burst Wi-Fi drops recover locally instead of stalling on PLI.
        10
    } else {
        fec_group_size
    }
}

#[inline]
#[cfg_attr(not(test), allow(dead_code))]
fn compute_effective_fec_group_size(
    narrowband_link: bool,
    fec_enabled: bool,
    clean_low_rtt_lan: bool,
    encoded_len: usize,
    fec_group_size: u8,
) -> u8 {
    compute_effective_fec_group_size_for_srtt(
        narrowband_link,
        fec_enabled,
        clean_low_rtt_lan,
        0,
        encoded_len,
        fec_group_size,
    )
}

#[inline]
fn is_verified_low_rtt_lan_peer(has_relay: bool, peer_addr: &str, srtt_ms: u32) -> bool {
    !has_relay
        && crate::discovery::is_endpoint_on_local_lan(peer_addr, false)
        && srtt_ms > 0
        && srtt_ms < 15
}

#[inline]
fn compute_udp_pacing_stride(
    is_lan_peer: bool,
    srtt_ms: u32,
    exceeds_sndbuf_half: bool,
    lan_loss_active: bool,
) -> usize {
    if is_lan_peer && lan_loss_active && srtt_ms > 0 {
        8
    } else if is_lan_peer && srtt_ms > 0 && srtt_ms < 10 && exceeds_sndbuf_half {
        32
    } else if !is_lan_peer {
        6
    } else if is_lan_peer && srtt_ms > 0 && srtt_ms <= 5 {
        16
    } else if is_lan_peer && (6..10).contains(&srtt_ms) {
        12
    } else {
        // Elevated/high/unmeasured-RTT LAN (`srtt_ms == 0 || srtt_ms >= 10`) paces in 8-dgram
        // micro-bursts so userspace TUN / Wi-Fi queues drain cleanly without IDR burst drops.
        8
    }
}

#[inline]
fn compute_udp_pacing_params_for_sndbuf_with_loss(
    is_lan_peer: bool,
    srtt_ms: u32,
    cur_bps: u32,
    total_dgrams: usize,
    burst_wire_bytes: usize,
    actual_udp_sndbuf: usize,
    lan_loss_active: bool,
) -> (u64, Duration) {
    if is_lan_peer && lan_loss_active && srtt_ms > 0 {
        let pace_bps = (u64::from(cur_bps) * 5 / 4).clamp(16_000_000, 40_000_000);
        let stride = 8u64;
        let burst_bits: u64 = stride * (UDP_PROBE_WIRE_LEN as u64) * 8;
        let pace_us = ((burst_bits * 1_000_000) / pace_bps).clamp(200, 4_500);
        return (pace_us, Duration::from_millis(25));
    }
    let sndbuf_half = (actual_udp_sndbuf / 2).max(64 * 1024);
    let exceeds_sndbuf_half = burst_wire_bytes > sndbuf_half;
    let wifi_lan_large_idr =
        is_lan_peer && (6..10).contains(&srtt_ms) && !exceeds_sndbuf_half && total_dgrams > 64;
    let low_rtt_lan =
        is_lan_peer && srtt_ms > 0 && srtt_ms < 10 && !exceeds_sndbuf_half && !wifi_lan_large_idr;
    let lan_sndbuf_fast = is_lan_peer && srtt_ms > 0 && srtt_ms < 10 && exceeds_sndbuf_half;
    let elevated_rtt_lan = is_lan_peer && (10..30).contains(&srtt_ms);
    let pace_bps = if lan_sndbuf_fast {
        400_000_000u64
    } else if wifi_lan_large_idr {
        // 6..=9ms Wi-Fi LAN giant IDRs (>64 datagrams): pace at 64 Mbps across up to 12ms
        // instead of abandoning pacing at 5ms and overflowing AP / Android RX rings.
        64_000_000u64
    } else if low_rtt_lan {
        96_000_000u64
    } else if elevated_rtt_lan {
        // Elevated-RTT LAN (`10..30ms`, e.g. Wi-Fi jitter or Android/userspace TUN forwarding):
        // pace at 1.5x target clamped to 24..64 Mbps so large 2K/4K HEVC IDR bursts spread
        // smoothly across ~10-25ms instead of overflowing userspace TUN UDP ring buffers.
        (u64::from(cur_bps) * 3 / 2).clamp(24_000_000, 64_000_000)
    } else {
        let base_bps = u64::from(cur_bps.max(1_200_000));
        let paced = if cur_bps <= 16_000_000 {
            (base_bps.saturating_mul(27)) / 25
        } else {
            (base_bps.saturating_mul(5)) / 4
        };
        paced.clamp(1_500_000, 96_000_000)
    };
    let stride = compute_udp_pacing_stride(
        is_lan_peer,
        srtt_ms,
        exceeds_sndbuf_half,
        lan_loss_active,
    ) as u64;
    let burst_bits: u64 = stride * (UDP_PROBE_WIRE_LEN as u64) * 8;
    let max_pace_us = if !is_lan_peer {
        8_000
    } else if lan_sndbuf_fast {
        1_200
    } else if wifi_lan_large_idr {
        2_000
    } else if low_rtt_lan {
        900
    } else {
        2_800
    };
    let raw_pace_us = ((burst_bits * 1_000_000) / pace_bps).clamp(200, max_pace_us);
    // Avoid skipping the first `>= 1ms` sleep when a burst already exceeds half of `SO_SNDBUF`.
    let pace_us = if lan_sndbuf_fast {
        raw_pace_us.max(1_000)
    } else {
        raw_pace_us
    };
    let max_pace_budget = if wifi_lan_large_idr {
        Duration::from_millis(12)
    } else if low_rtt_lan {
        Duration::from_millis(5)
    } else if lan_sndbuf_fast {
        Duration::from_millis(10)
    } else if !is_lan_peer {
        // Scale WAN pacing budget proportionally with datagram count up to 300ms so large IDRs
        // stay smoothly paced instead of dropping pacing after 65ms and bursting at line rate (`fb_23221c62`).
        let estimated_ms = ((total_dgrams as u64).div_ceil(6)).saturating_mul(pace_us) / 1_000;
        Duration::from_millis(estimated_ms.saturating_add(15).clamp(25, 300))
    } else {
        let extra_ms = (total_dgrams.saturating_sub(100) / 10).min(20) as u64;
        Duration::from_millis(25 + extra_ms)
    };
    (pace_us, max_pace_budget)
}

pub(crate) fn tune_udp_socket_buffers(sock: &std::net::UdpSocket) {
    let _ = tune_udp_socket_buffers_with_sndbuf(sock);
}

fn tune_udp_socket_buffers_with_sndbuf(sock: &std::net::UdpSocket) -> usize {
    const DEFAULT_LINUX_UDP_SNDBUF_FLOOR: usize = 212_992;
    let sock_ref = socket2::SockRef::from(sock);
    crate::discovery::disable_windows_udp_connreset_raw(&sock_ref);
    let _ = sock_ref.set_send_buffer_size(4 * 1024 * 1024);
    let _ = sock_ref.set_recv_buffer_size(4 * 1024 * 1024);
    let actual_sndbuf = sock_ref
        .send_buffer_size()
        .unwrap_or(DEFAULT_LINUX_UDP_SNDBUF_FLOOR)
        .max(65_536);
    // Mark DSCP AF41 (`0x88`) so OS & Wi-Fi 802.11e WMM place KuKu media in the low-latency `AC_VI` queue
    if !crate::p2p_config::is_relay_dscp_disabled() {
        let _ = sock_ref.set_tos_v4(0x88);
    }
    actual_sndbuf
}

fn bind_companion_ipv6_udp_socket(local_port: u16) -> Option<Arc<UdpSocket>> {
    let s6 = socket2::Socket::new(
        socket2::Domain::IPV6,
        socket2::Type::DGRAM,
        Some(socket2::Protocol::UDP),
    )
    .ok()?;
    let _ = s6.set_only_v6(true);
    let _ = s6.set_reuse_address(true);
    let v6_addr = SocketAddr::from(([0u16; 8], local_port));
    s6.bind(&v6_addr.into()).ok()?;
    let std_v6: std::net::UdpSocket = s6.into();
    tune_udp_socket_buffers(&std_v6);
    std_v6.set_nonblocking(true).ok()?;
    let tok_v6 = UdpSocket::from_std(std_v6).ok()?;
    Some(Arc::new(tok_v6))
}

fn select_wildcard_v4_bind_ifindex_with<FPub, FLan>(
    tun_active: bool,
    is_public: bool,
    phys_egress_if: FPub,
    phys_lan_if: FLan,
) -> Option<u32>
where
    FPub: FnOnce() -> Option<u32>,
    FLan: FnOnce() -> Option<u32>,
{
    if !tun_active {
        return None;
    }
    if is_public {
        phys_egress_if()
    } else {
        phys_lan_if()
    }
}

fn select_wildcard_v4_bind_ifindex_for_session_with<FPub, FLan>(
    tun_active: bool,
    is_public: bool,
    preferred_ifindex: Option<u32>,
    phys_egress_if: FPub,
    phys_lan_if: FLan,
) -> Option<u32>
where
    FPub: FnOnce() -> Option<u32>,
    FLan: FnOnce() -> Option<u32>,
{
    if let Some(pref_idx) = preferred_ifindex.filter(|&i| i > 0) {
        return Some(pref_idx);
    }
    select_wildcard_v4_bind_ifindex_with(tun_active, is_public, phys_egress_if, phys_lan_if)
}

fn compute_desired_wildcard_v4_ifindex(
    dst_v4: std::net::Ipv4Addr,
    preferred_ifindex: Option<u32>,
) -> u32 {
    if dst_v4.is_loopback() {
        return 0;
    }
    let tun_active = crate::discovery::is_any_tun_adapter_active();
    let allow_if_pin = !cfg!(target_os = "android") || !tun_active;
    if !allow_if_pin {
        return 0;
    }
    select_wildcard_v4_bind_ifindex_for_session_with(
        tun_active,
        crate::ws::is_public_unicast_ipv4(dst_v4),
        preferred_ifindex,
        || {
            crate::discovery::find_primary_physical_egress_v4_if_tun_active()
                .and_then(|(_, idx)| idx)
        },
        || crate::discovery::find_local_physical_lan_bind_v4(dst_v4).and_then(|(_, idx)| idx),
    )
    .unwrap_or(0)
}

fn route_wildcard_v4_socket_for_dest(
    sock: &UdpSocket,
    pinned_v4_if: &Mutex<u32>,
    dst_v4: std::net::Ipv4Addr,
    preferred_ifindex: Option<u32>,
) {
    let desired = compute_desired_wildcard_v4_ifindex(dst_v4, preferred_ifindex);
    let mut g = pinned_v4_if
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if *g != desired {
        let sref = socket2::SockRef::from(sock);
        crate::discovery::bind_ipv4_socket_to_interface(&sref, (desired > 0).then_some(desired));
        *g = desired;
    }
}

/// Synchronously holds `pinned_v4_if` (`std::sync::Mutex<u32>`) across BOTH `setsockopt(IP_BOUND_IF)`
/// and the non-blocking `sock.try_send_to(dgram, dst)` call (releasing the lock before any `.await`
/// fallback on `WouldBlock`) so concurrent 18s STUN keepalives or hole-punch waves cannot flip
/// `IP_BOUND_IF` between `setsockopt` and `try_send_to`.
fn try_send_wildcard_v4_datagram(
    sock: &UdpSocket,
    is_wildcard_listener: bool,
    pinned_v4_if: &Mutex<u32>,
    dst: SocketAddr,
    dgram: &[u8],
    preferred_ifindex: Option<u32>,
) -> std::io::Result<usize> {
    if !is_wildcard_listener {
        return sock.try_send_to(dgram, dst);
    }
    let std::net::IpAddr::V4(v4) = dst.ip() else {
        return sock.try_send_to(dgram, dst);
    };
    let desired = compute_desired_wildcard_v4_ifindex(v4, preferred_ifindex);
    let mut g = pinned_v4_if
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if *g != desired {
        let sref = socket2::SockRef::from(sock);
        crate::discovery::bind_ipv4_socket_to_interface(&sref, (desired > 0).then_some(desired));
        *g = desired;
    }
    sock.try_send_to(dgram, dst)
}

async fn send_wildcard_v4_datagram(
    sock: &UdpSocket,
    is_wildcard_listener: bool,
    pinned_v4_if: &Mutex<u32>,
    dst: SocketAddr,
    dgram: &[u8],
    preferred_ifindex: Option<u32>,
) -> std::io::Result<usize> {
    match try_send_wildcard_v4_datagram(
        sock,
        is_wildcard_listener,
        pinned_v4_if,
        dst,
        dgram,
        preferred_ifindex,
    ) {
        Ok(n) => Ok(n),
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => sock.send_to(dgram, dst).await,
        Err(e) => Err(e),
    }
}

fn route_wildcard_v6_socket_for_dest(
    sock: &UdpSocket,
    pinned_v6_if: &Mutex<Option<u32>>,
    dst_v6: std::net::Ipv6Addr,
) {
    let tun_active = crate::discovery::is_any_tun_adapter_active();
    let allow_if_pin = !cfg!(target_os = "android") || !tun_active;
    let desired = if allow_if_pin && crate::discovery::is_global_unicast_ipv6(dst_v6) {
        crate::discovery::find_primary_physical_egress_v6_if_tun_active()
            .and_then(|(_, idx)| idx)
    } else {
        None
    };
    if let Ok(mut g) = pinned_v6_if.lock()
        && *g != desired
    {
        let sref = socket2::SockRef::from(sock);
        crate::discovery::bind_ipv6_socket_to_interface(&sref, desired);
        *g = desired;
    }
}

fn is_valid_pinhole_burst_target(target: SocketAddr) -> bool {
    if target.port() < 1024 {
        return false;
    }
    match target.ip() {
        std::net::IpAddr::V4(v4) => {
            !v4.is_unspecified() && !v4.is_multicast() && !v4.is_broadcast()
        }
        std::net::IpAddr::V6(v6) => {
            !v6.is_unspecified() && !v6.is_multicast() && !v6.is_unicast_link_local()
        }
    }
}

impl HostUdpMux {
    #[inline]
    fn active_socket(&self) -> Arc<UdpSocket> {
        if self.relay_bind_target.is_some()
            && let Ok(g) = self.relay_socket_override.read()
            && let Some(ref fb) = *g
        {
            return Arc::clone(fb);
        }
        Arc::clone(&self.socket)
    }

    /// Returns `true` when this mux can send and receive IPv6 UDP datagrams.
    pub fn has_ipv6_socket(&self) -> bool {
        self.socket_v6.is_some() || self.socket.local_addr().is_ok_and(|a| a.is_ipv6())
    }

    fn prepare_outbound_route(&self, dst: SocketAddr) {
        self.prepare_outbound_route_with_pref(dst, None);
    }

    fn prepare_outbound_route_with_pref(
        &self,
        dst: SocketAddr,
        preferred_v4_ifindex: Option<u32>,
    ) {
        if !self.is_wildcard_listener {
            return;
        }
        match dst.ip() {
            std::net::IpAddr::V4(v4) => {
                route_wildcard_v4_socket_for_dest(
                    &self.socket,
                    &self.pinned_v4_if,
                    v4,
                    preferred_v4_ifindex,
                );
            }
            std::net::IpAddr::V6(v6) => {
                if let Some(ref s6) = self.socket_v6 {
                    route_wildcard_v6_socket_for_dest(s6, &self.pinned_v6_if, v6);
                }
            }
        }
    }

    async fn send_session_datagram(
        &self,
        dgram: &[u8],
        addr: SocketAddr,
        preferred_v4_ifindex: Option<u32>,
    ) -> std::io::Result<usize> {
        let birthday_sock = self
            .birthday_peer_sockets
            .lock()
            .ok()
            .and_then(|g| g.get(&addr).cloned());
        let res = if let Some(bs) = birthday_sock {
            match bs.try_send_to(dgram, addr) {
                Ok(n) => Ok(n),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    bs.send_to(dgram, addr).await
                }
                Err(e) => Err(e),
            }
        } else if addr.is_ipv6() {
            self.prepare_outbound_route_with_pref(addr, None);
            let sock = self
                .socket_v6
                .as_ref()
                .cloned()
                .unwrap_or_else(|| self.active_socket());
            match sock.try_send_to(dgram, addr) {
                Ok(n) => Ok(n),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    sock.send_to(dgram, addr).await
                }
                Err(e) => Err(e),
            }
        } else {
            let sock = self.active_socket();
            send_wildcard_v4_datagram(
                &sock,
                self.is_wildcard_listener,
                &self.pinned_v4_if,
                addr,
                dgram,
                preferred_v4_ifindex,
            )
            .await
        };
        if let Ok(n) = res
            && n > 0
            && let Some(ref m) = self.relay_meter
        {
            m.tx_bytes.fetch_add(n as u64, Ordering::Relaxed);
        }
        res
    }

    pub fn bind_matching(tcp_bind_ip: std::net::IpAddr, preferred_port: u16) -> Option<Arc<Self>> {
        Self::bind_matching_with_streams(tcp_bind_ip, preferred_port).map(|(m, _)| m)
    }

    #[allow(clippy::type_complexity)]
    pub fn bind_matching_with_streams(
        tcp_bind_ip: std::net::IpAddr,
        preferred_port: u16,
    ) -> Option<(
        Arc<Self>,
        tokio::sync::mpsc::Receiver<(crate::udp_stream::UdpReliableStream, SocketAddr)>,
    )> {
        let std_sock = std::net::UdpSocket::bind((tcp_bind_ip, preferred_port))
            .or_else(|_| std::net::UdpSocket::bind((tcp_bind_ip, 0)))
            .ok()?;
        let actual_udp_sndbuf = tune_udp_socket_buffers_with_sndbuf(&std_sock);
        let local_port = std_sock.local_addr().ok()?.port();
        std_sock.set_nonblocking(true).ok()?;
        let sock = Arc::new(UdpSocket::from_std(std_sock).ok()?);
        let socket_v6 = if tcp_bind_ip == std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED) {
            bind_companion_ipv6_udp_socket(local_port)
        } else {
            None
        };
        let is_wildcard_listener = tcp_bind_ip.is_unspecified();
        let pinned_v4_if = Arc::new(Mutex::new(0));
        let pinned_v6_if = Arc::new(Mutex::new(None));
        let route_hook: Option<Arc<dyn Fn(SocketAddr) + Send + Sync>> = if is_wildcard_listener {
            let s4_hook = Arc::clone(&sock);
            let s6_hook = socket_v6.clone();
            let p4_hook = Arc::clone(&pinned_v4_if);
            let p6_hook = Arc::clone(&pinned_v6_if);
            Some(Arc::new(move |dst: SocketAddr| match dst.ip() {
                std::net::IpAddr::V4(v4) => {
                    route_wildcard_v4_socket_for_dest(&s4_hook, &p4_hook, v4, None);
                }
                std::net::IpAddr::V6(v6) => {
                    if let Some(ref s6) = s6_hook {
                        route_wildcard_v6_socket_for_dest(s6, &p6_hook, v6);
                    }
                }
            }))
        } else {
            None
        };
        let (acceptor, accept_rx) =
            crate::udp_stream::HostUdpStreamAcceptor::new_with_route_hook(route_hook);
        let mux = Arc::new(Self {
            socket: sock,
            socket_v6,
            relay_socket_override: std::sync::RwLock::new(None),
            relay_bind_ack_seen: std::sync::atomic::AtomicBool::new(false),
            actual_udp_sndbuf,
            is_wildcard_listener,
            pinned_v4_if,
            pinned_v6_if,
            local_port,
            relay_info: None,
            relay_bind_target: None,
            relay_meter: None,
            sessions: Mutex::new(HashMap::new()),
            stream_acceptor: Some(acceptor),
            stun_waiters: Mutex::new(Vec::new()),
            outbound_punch_waiters: Mutex::new(HashMap::new()),
            outbound_client_streams: Mutex::new(HashMap::new()),
            outbound_handshake_ips: Mutex::new(HashMap::new()),
            birthday_peer_sockets: Mutex::new(HashMap::new()),
            punch_echo_registry: Arc::new(Mutex::new(PunchEchoRegistry::default())),
            pinhole_burst_cooldown: Mutex::new(HashMap::new()),
            cached_wan_udp: Mutex::new(None),
            cached_nat_behavior: Mutex::new(None),
            wan_probe_singleflight: tokio::sync::Mutex::new(()),
        });
        Self::spawn_rx_loop_on_socket(&mux, Arc::clone(&mux.socket));
        if let Some(ref v6) = mux.socket_v6 {
            Self::spawn_rx_loop_on_socket(&mux, Arc::clone(v6));
        }
        if !tcp_bind_ip.is_loopback() {
            let lock = ACTIVE_HOST_UDP_MUX.get_or_init(|| std::sync::RwLock::new(None));
            if let Ok(mut g) = lock.write() {
                *g = Some(Arc::downgrade(&mux));
            }
            // Background NAT pinhole keepalive (every 18s) so the Host's STUN-mapped UDP port on
            // `HostUdpMux.socket` stays open across residential NATs with 30s UDP timeouts and
            // remains warm inside the 24s `wan_udp_cache_ttl`.
            let weak_ka = Arc::downgrade(&mux);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(HOST_WAN_UDP_KEEPALIVE_INTERVAL).await;
                    let Some(live) = weak_ka.upgrade() else {
                        break;
                    };
                    let _ = live
                        .discover_live_wan_udp_addrs(true, Duration::from_millis(220))
                        .await;
                }
            });
        }
        Some((mux, accept_rx))
    }

    pub async fn discover_live_wan_udp_addrs(
        &self,
        force_fresh: bool,
        timeout: Duration,
    ) -> Vec<String> {
        self.discover_live_wan_udp_addrs_with_extra(force_fresh, None, timeout)
            .await
    }

    pub async fn discover_live_wan_udp_addrs_with_extra(
        &self,
        force_fresh: bool,
        extra_stun_server: Option<&str>,
        timeout: Duration,
    ) -> Vec<String> {
        let prof = crate::net_profile::active_network_profile();
        if (!prof.enable_stun_discovery && extra_stun_server.is_none())
            || !crate::preflight::execute_udp_preflight()
                .allows_punch_with_intranet(extra_stun_server.is_some())
        {
            return Vec::new();
        }

        let mut extra_resolved: Option<SocketAddr> = None;
        if let Some(ext) = extra_stun_server.map(str::trim).filter(|s| !s.is_empty()) {
            extra_resolved = crate::preflight::resolve_extra_stun_server_addr(ext).await;
        }
        let allow_loopback = extra_resolved.is_some_and(|sa| sa.ip().is_loopback());
        let allow_private_intranet = extra_resolved.is_some_and(|sa| match sa.ip() {
            std::net::IpAddr::V4(v4) => !crate::portmap::is_routable_wan_ipv4(v4),
            std::net::IpAddr::V6(_) => false,
        });
        let bypass_public_cache = allow_loopback || allow_private_intranet;

        let current_nic_hash = if bypass_public_cache {
            0
        } else {
            crate::discovery::compute_local_nic_fingerprint(
                &crate::discovery::detect_local_lan_ips(0),
            )
        };
        let check_cached = |allow_fresh_forced: bool| -> Option<Vec<String>> {
            if bypass_public_cache {
                return None;
            }
            let g = self.cached_wan_udp.lock().ok()?;
            let (list, ts, cached_nic_hash) = g.as_ref()?;
            let ttl = wan_udp_cache_ttl(
                list,
                allow_fresh_forced,
                *cached_nic_hash,
                current_nic_hash,
            )?;
            (ts.elapsed() < ttl).then(|| list.clone())
        };
        if !force_fresh
            && let Some(cached) = check_cached(false)
        {
            return cached;
        }

        let _flight_guard = self.wan_probe_singleflight.lock().await;
        if let Some(cached) = check_cached(force_fresh) {
            return cached;
        }

        let mut stun_targets: Vec<SocketAddr> = Vec::new();
        if allow_loopback {
            if let Some(ext_sa) = extra_resolved {
                stun_targets.push(ext_sa);
            }
        } else {
            if let Some(ext_sa) = extra_resolved {
                stun_targets.push(ext_sa);
            }
            let mut candidate_hosts: Vec<String> = crate::preflight::registered_self_hosted_stun_servers();
            if prof.enable_stun_discovery {
                for s in prof.stun_servers.into_iter().take(4) {
                    if !candidate_hosts.contains(&s) {
                        candidate_hosts.push(s);
                    }
                }
                for rel in crate::preflight::registered_official_relay_stun_servers() {
                    if !candidate_hosts.contains(&rel) {
                        candidate_hosts.push(rel);
                    }
                }
            }
            for addr in crate::preflight::resolve_stun_server_addrs(&candidate_hosts)
                .await
                .into_iter()
                .take(6)
            {
                if !stun_targets.iter().any(|a| a.ip() == addr.ip()) {
                    stun_targets.push(addr);
                }
            }
        }
        if stun_targets.is_empty() {
            if !bypass_public_cache
                && let Ok(mut g) = self.cached_wan_udp.lock()
            {
                *g = Some((Vec::new(), Instant::now(), current_nic_hash));
            }
            return Vec::new();
        }

        let mut sent_reqs: Vec<(usize, SocketAddr, [u8; 20])> = Vec::with_capacity(stun_targets.len());
        let mut waiter_set = tokio::task::JoinSet::new();
        for target in &stun_targets {
            let txid: [u8; 12] = rand::random();
            let req = crate::preflight::build_stun_binding_request(&txid);
            let (tx, rx) = tokio::sync::oneshot::channel();
            if let Ok(mut w) = self.stun_waiters.lock() {
                if w.len() >= 32 {
                    w.remove(0);
                }
                w.push((txid, tx));
            }
            let sent_ok = if target.is_ipv4() {
                send_wildcard_v4_datagram(
                    &self.socket,
                    self.is_wildcard_listener,
                    &self.pinned_v4_if,
                    *target,
                    &req,
                    None,
                )
                .await
                .is_ok()
            } else {
                self.prepare_outbound_route(*target);
                self.socket.send_to(&req, *target).await.is_ok()
            };
            if sent_ok {
                let idx = sent_reqs.len();
                sent_reqs.push((idx, *target, req));
                waiter_set.spawn(async move {
                    let mapped = rx.await.ok()?;
                    Some((idx, mapped))
                });
            }
        }

        let total_sent = sent_reqs.len();
        let hard_deadline = tokio::time::Instant::now()
            + timeout.clamp(Duration::from_millis(55), Duration::from_millis(250));
        let retransmit_at = tokio::time::Instant::now() + Duration::from_millis(85);
        let mut retransmitted = false;
        let mut current_deadline = hard_deadline;
        let mut observed: Vec<(usize, SocketAddr)> = Vec::new();
        while !waiter_set.is_empty() {
            enum StunWaitStep {
                Timeout,
                Retransmit,
                Joined(Option<Result<Option<(usize, SocketAddr)>, tokio::task::JoinError>>),
            }
            let step = tokio::select! {
                _ = tokio::time::sleep_until(current_deadline) => StunWaitStep::Timeout,
                _ = tokio::time::sleep_until(retransmit_at), if !retransmitted && retransmit_at < current_deadline => StunWaitStep::Retransmit,
                j = waiter_set.join_next() => StunWaitStep::Joined(j),
            };
            match step {
                StunWaitStep::Timeout => break,
                StunWaitStep::Retransmit => {
                    retransmitted = true;
                    for (idx, addr, req) in &sent_reqs {
                        if !observed.iter().any(|(i, _)| i == idx) {
                            if addr.is_ipv4() {
                                let _ = send_wildcard_v4_datagram(
                                    &self.socket,
                                    self.is_wildcard_listener,
                                    &self.pinned_v4_if,
                                    *addr,
                                    req,
                                    None,
                                )
                                .await;
                            } else {
                                self.prepare_outbound_route(*addr);
                                let _ = self.socket.send_to(req, *addr).await;
                            }
                        }
                    }
                }
                StunWaitStep::Joined(None) => break,
                StunWaitStep::Joined(Some(Ok(Some((idx, mapped))))) => {
                    if let std::net::IpAddr::V4(v4) = mapped.ip()
                        && mapped.port() > 0
                        && !crate::ws::is_fake_tun_ipv4(mapped.ip())
                        && !observed.iter().any(|(i, _)| *i == idx)
                        && (crate::portmap::is_routable_wan_ipv4(v4)
                            || (allow_private_intranet
                                && !v4.is_unspecified()
                                && (!v4.is_loopback() || allow_loopback)))
                    {
                        observed.push((idx, mapped));
                        if total_sent <= 1 || observed.len() >= 3 {
                            break;
                        }
                        if observed.len() == 1 {
                            current_deadline = hard_deadline
                                .min(tokio::time::Instant::now() + Duration::from_millis(120));
                        } else if observed.len() == 2 {
                            // Matching `Cone` replies finish immediately; differing ports get a
                            // 65ms grace window for a 3rd reply to confirm stride vs hard NAT.
                            if observed[0].1 == observed[1].1 {
                                break;
                            }
                            current_deadline = hard_deadline
                                .min(tokio::time::Instant::now() + Duration::from_millis(65));
                        }
                    }
                }
                StunWaitStep::Joined(Some(_)) => {}
            }
        }
        drop(waiter_set);
        if let Ok(mut w) = self.stun_waiters.lock() {
            w.retain(|(_, tx)| !tx.is_closed());
        }
        if observed.is_empty() {
            if !bypass_public_cache
                && let Ok(mut g) = self.cached_wan_udp.lock()
            {
                *g = Some((Vec::new(), Instant::now(), current_nic_hash));
            }
            return Vec::new();
        }
        observed.sort_by_key(|(idx, _)| *idx);
        let ordered: Vec<SocketAddr> = observed.iter().map(|(_, sa)| *sa).collect();

        let local_ips: Vec<std::net::IpAddr> = crate::discovery::detect_local_lan_ips(0)
            .into_iter()
            .filter_map(|s| s.parse::<std::net::IpAddr>().ok())
            .collect();
        let (nat_behavior, stride) = crate::preflight::classify_nat_behavior_indexed(
            &observed,
            self.local_port,
            &local_ips,
        );
        if !bypass_public_cache {
            if let Ok(mut g) = self.cached_nat_behavior.lock() {
                *g = Some((nat_behavior, stride, Instant::now()));
            }
            let nic_hash = crate::discovery::cached_or_compute_local_nic_hash();
            crate::preflight::cache_nat_behavior_report(
                nic_hash,
                crate::preflight::NatProbeReport {
                    behavior: nat_behavior,
                    stride,
                    mapped_addrs: ordered.clone(),
                    hairpin: ordered
                        .first()
                        .map(|sa| crate::preflight::cached_hairpin_support_for_ip(sa.ip()))
                        .unwrap_or(crate::preflight::HairpinSupport::Unknown),
                },
            );
        }

        let mut out: Vec<String> = Vec::new();
        for addr in &ordered {
            let u = format!("udp://{addr}");
            if !out.contains(&u) {
                out.push(u);
            }
        }
        // Sequential Port-Stride Prediction for predictable-stride Symmetric NATs (`SymmetricEasyInc/Dec`):
        // Using true send-ordered STUN observations prevents arrival-race sign inversion.
        if stride != 0
            && let Some(&(last_idx, last_sa)) = observed.last()
        {
            let ip = last_sa.ip();
            for pred in crate::preflight::compute_stride_predicted_ports_after_batch(
                total_sent,
                last_idx,
                last_sa.port(),
                stride,
                5,
            ) {
                let cand = format!("udp://{ip}:{pred}");
                if !out.contains(&cand) {
                    out.push(cand);
                }
            }
        }

        if !bypass_public_cache
            && let Ok(mut g) = self.cached_wan_udp.lock()
        {
            *g = Some((out.clone(), Instant::now(), current_nic_hash));
        }
        out
    }

    pub fn cached_nat_behavior(&self) -> (crate::preflight::NatBehaviorKind, i16) {
        if let Ok(g) = self.cached_nat_behavior.lock()
            && let Some((behavior, stride, ts)) = *g
            && ts.elapsed() < Duration::from_secs(180)
        {
            return (behavior, stride);
        }
        crate::preflight::cached_nat_behavior_report()
            .map(|r| (r.behavior, r.stride))
            .unwrap_or((crate::preflight::NatBehaviorKind::Unknown, 0))
    }

    pub fn cached_cone_external_udp_port(&self) -> Option<u16> {
        let is_cone = self
            .cached_nat_behavior
            .lock()
            .ok()
            .and_then(|g| *g)
            .is_some_and(|(behavior, _, ts)| {
                matches!(
                    behavior,
                    crate::preflight::NatBehaviorKind::OpenInternet
                        | crate::preflight::NatBehaviorKind::Cone
                ) && ts.elapsed() < Duration::from_secs(180)
            });
        if !is_cone {
            return None;
        }
        let guard = self.cached_wan_udp.lock().ok()?;
        let (list, ts, cached_nic_hash) = guard.as_ref()?;
        if ts.elapsed() >= Duration::from_secs(180)
            || *cached_nic_hash != crate::discovery::cached_or_compute_local_nic_hash()
        {
            return None;
        }
        let first = list.iter().find(|u| u.starts_with("udp://"))?;
        let port = first
            .strip_prefix("udp://")?
            .parse::<SocketAddr>()
            .ok()?
            .port();
        (port >= 1024).then_some(port)
    }

    pub fn punch_towards_peer_addrs(&self, peer_addrs: &[String]) {
        self.punch_towards_peer_addrs_with_token(peer_addrs, false, 0);
    }

    /// Emits a bounded 3-packet H2C `UDP_PKT_HOLE_PUNCH` burst (`0ms`, `60ms`, `180ms`) toward
    /// a direct client's advertised ephemeral UDP port to open stateful IPv6/IPv4 SPI pinholes
    /// after TCP `SubscribeStream`. Uses `punch_token = 0` with `pkt[3] = 1` (H2C) so peers never
    /// echo-ping-pong or poison RTT filters, and enforces a 200ms per-IP cooldown (cap 256).
    pub fn send_post_tcp_udp_pinhole_burst(&self, target: std::net::SocketAddr) {
        self.send_post_tcp_udp_pinhole_burst_with_ifindex(target, None);
    }

    pub fn send_post_tcp_udp_pinhole_burst_with_ifindex(
        &self,
        target: std::net::SocketAddr,
        preferred_v4_ifindex: Option<u32>,
    ) {
        const PINHOLE_BURST_COOLDOWN: Duration = Duration::from_millis(200);
        const PINHOLE_BURST_MAP_CAP: usize = 256;

        let target = match target {
            SocketAddr::V6(v6) => match v6.ip().to_ipv4_mapped() {
                Some(v4) => SocketAddr::new(std::net::IpAddr::V4(v4), v6.port()),
                None => target,
            },
            v4 => v4,
        };
        if !is_valid_pinhole_burst_target(target) {
            return;
        }
        let sock = match target.ip() {
            std::net::IpAddr::V6(_) => match self.socket_v6.as_ref() {
                Some(s6) => Arc::clone(s6),
                None if self.socket.local_addr().is_ok_and(|a| a.is_ipv6()) => {
                    Arc::clone(&self.socket)
                }
                None => return,
            },
            std::net::IpAddr::V4(_) => {
                if self.socket.local_addr().is_ok_and(|a| a.is_ipv4()) {
                    Arc::clone(&self.socket)
                } else {
                    return;
                }
            }
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let now = Instant::now();
        let ip = target.ip();
        if let Ok(mut map) = self.pinhole_burst_cooldown.lock() {
            map.retain(|_, ts| now.saturating_duration_since(*ts) < PINHOLE_BURST_COOLDOWN);
            if map.contains_key(&ip) || map.len() >= PINHOLE_BURST_MAP_CAP {
                return;
            }
            map.insert(ip, now);
        } else {
            return;
        }
        let is_wildcard = self.is_wildcard_listener;
        let pinned_v4 = Arc::clone(&self.pinned_v4_if);
        let pinned_v6 = Arc::clone(&self.pinned_v6_if);
        handle.spawn(async move {
            let base_nonce = rand::random::<u64>();
            let mut prev_ms = 0u64;
            for (wave, target_ms) in [0u64, 60, 180].into_iter().enumerate() {
                let wait_ms = target_ms.saturating_sub(prev_ms);
                prev_ms = target_ms;
                if wait_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                }
                let mut pkt = crate::udp_stream::build_hole_punch_probe_with_token(
                    base_nonce.wrapping_add(wave as u64),
                    0,
                );
                pkt[3] = 1;
                match target.ip() {
                    std::net::IpAddr::V6(v6) => {
                        if is_wildcard {
                            route_wildcard_v6_socket_for_dest(&sock, &pinned_v6, v6);
                        }
                        let _ = sock.send_to(&pkt, target).await;
                    }
                    std::net::IpAddr::V4(_) => {
                        let _ = send_wildcard_v4_datagram(
                            &sock,
                            is_wildcard,
                            &pinned_v4,
                            target,
                            &pkt,
                            preferred_v4_ifindex,
                        )
                        .await;
                    }
                }
            }
        });
    }

    pub fn punch_towards_peer_addrs_with_options(
        &self,
        peer_addrs: &[String],
        allow_loopback: bool,
    ) {
        self.punch_towards_peer_addrs_with_token(peer_addrs, allow_loopback, 0);
    }

    pub fn punch_towards_peer_addrs_with_token(
        &self,
        peer_addrs: &[String],
        allow_loopback: bool,
        punch_token: u64,
    ) {
        self.punch_towards_peer_addrs_with_nat_hint(
            peer_addrs,
            allow_loopback,
            punch_token,
            PeerNatHint::default(),
        );
    }

    pub fn punch_towards_peer_addrs_with_nat_hint(
        &self,
        peer_addrs: &[String],
        allow_loopback: bool,
        punch_token: u64,
        peer_hint: PeerNatHint,
    ) {
        let targets =
            collect_host_udp_punch_targets_with_hint(peer_addrs, allow_loopback, Some(peer_hint));
        if targets.is_empty() {
            return;
        }
        if let Ok(mut reg) = self.punch_echo_registry.lock() {
            reg.register_punch(punch_token, targets.iter().map(|sa| sa.ip()), Instant::now());
        }
        let sock4 = Arc::clone(&self.socket);
        let sock6 = self.socket_v6.clone();
        let is_wildcard = self.is_wildcard_listener;
        let pinned_v4 = Arc::clone(&self.pinned_v4_if);
        let pinned_v6 = Arc::clone(&self.pinned_v6_if);
        let targets_for_waves = targets.clone();
        tokio::spawn(async move {
            const PUNCH_SCHEDULE_MS: [u64; 10] = [0, 30, 80, 160, 300, 500, 800, 1200, 1700, 2200];
            let base_nonce = rand::random::<u64>();
            let mut prev_ms = 0u64;
            for (wave, target_ms) in PUNCH_SCHEDULE_MS.into_iter().enumerate() {
                let wait_ms = target_ms.saturating_sub(prev_ms);
                prev_ms = target_ms;
                if wait_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                }
                let pkt = crate::udp_stream::build_hole_punch_probe_with_token(
                    base_nonce.wrapping_add(wave as u64),
                    punch_token,
                );
                for &dst in &targets_for_waves {
                    match dst.ip() {
                        std::net::IpAddr::V6(v6) => {
                            if let Some(ref s6) = sock6 {
                                if is_wildcard {
                                    route_wildcard_v6_socket_for_dest(s6, &pinned_v6, v6);
                                }
                                let _ = s6.send_to(&pkt, dst).await;
                            }
                        }
                        std::net::IpAddr::V4(_) => {
                            let _ = send_wildcard_v4_datagram(
                                &sock4,
                                is_wildcard,
                                &pinned_v4,
                                dst,
                                &pkt,
                                None,
                            )
                            .await;
                        }
                    }
                }
            }
        });

        // EasyTier Birthday Paradox complementary punching for SymmetricHard NATs:
        if punch_token == 0 {
            return;
        }
        let wan_v4_targets: Vec<SocketAddr> = targets
            .iter()
            .copied()
            .filter(|sa| {
                matches!(sa.ip(), std::net::IpAddr::V4(v4) if crate::portmap::is_routable_wan_ipv4(v4))
            })
            .collect();
        if wan_v4_targets.is_empty() {
            return;
        }
        let (local_nat, _) = self.cached_nat_behavior();
        let peer_is_hard = peer_hint.behavior == crate::preflight::NatBehaviorKind::SymmetricHard;
        let local_is_hard = local_nat == crate::preflight::NatBehaviorKind::SymmetricHard;

        if peer_is_hard
            && local_nat.is_easy_cone()
            && let Some(flight_guard) = try_claim_host_birthday_flight(wan_v4_targets[0].ip())
        {
            // Peer has random ports (`SymmetricHard`) and local host is `OpenInternet`/`Cone`:
            // spray K distinct pseudo-random ports from our single `HostUdpMux` socket across
            // staggered overlap waves `[0, 80, 180, 320, 500, 750, 1050]ms` so peer's multi-socket
            // pool collides cleanly without burst loss.
            const BDAY_SPRAY_PORTS: usize = if cfg!(any(target_os = "android", target_os = "ios", target_env = "ohos")) {
                480
            } else {
                640
            };
            const BDAY_SPRAY_WAVES_MS: [u64; 7] = [0, 80, 180, 320, 500, 750, 1050];
            let hint_sa = wan_v4_targets[0];
            let spray_ports =
                crate::preflight::generate_birthday_probe_ports(Some(hint_sa.port()), BDAY_SPRAY_PORTS);
            let spray_sock = Arc::clone(&self.socket);
            let pinned_spray = Arc::clone(&self.pinned_v4_if);
            let is_wc = self.is_wildcard_listener;
            tokio::spawn(async move {
                let _guard = flight_guard;
                let std::net::IpAddr::V4(v4) = hint_sa.ip() else {
                    return;
                };
                let chunk_len = spray_ports.len().div_ceil(BDAY_SPRAY_WAVES_MS.len()).max(1);
                let mut prev_ms = 0u64;
                for (wave_idx, target_ms) in BDAY_SPRAY_WAVES_MS.into_iter().enumerate() {
                    let start = wave_idx * chunk_len;
                    if start >= spray_ports.len() {
                        break;
                    }
                    let end = (start + chunk_len).min(spray_ports.len());
                    let wait_ms = target_ms.saturating_sub(prev_ms);
                    prev_ms = target_ms;
                    if wait_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                    }
                    let pkt = crate::udp_stream::build_hole_punch_probe_with_token(
                        rand::random(),
                        punch_token,
                    );
                    for &p in &spray_ports[start..end] {
                        let dst = SocketAddr::new(std::net::IpAddr::V4(v4), p);
                        let _ = send_wildcard_v4_datagram(
                            &spray_sock,
                            is_wc,
                            &pinned_spray,
                            dst,
                            &pkt,
                            None,
                        )
                        .await;
                    }
                }
            });
        } else if local_is_hard
            && !peer_is_hard
            && let Some(acceptor) = self.stream_acceptor.as_ref().map(Arc::clone)
        {
            // Local host has random ports (`SymmetricHard`) and Peer is Cone / Easy Stride:
            // Open M ephemeral UDP sockets (96 on macOS/mobile, 160 on Windows/Linux, capped by
            // Unix RLIMIT_NOFILE to keep >= 128 FDs free and stopping early on EMFILE/ENFILE),
            // bypass TUN VPNs, punch peer WAN targets across staggered waves
            // `[0, 120, 300, 600, 1000]ms`, then keep ONLY the winning socket alive while
            // aborting losers and releasing `HostBirthdayFlightGuard` immediately once matched.
            const BDAY_SOCK_COUNT: usize = if cfg!(any(
                target_os = "macos",
                target_os = "ios",
                target_os = "android",
                target_env = "ohos"
            )) {
                96
            } else {
                160
            };
            let bday_sock_count =
                cap_birthday_role1_sockets_for_nofile(BDAY_SOCK_COUNT, current_process_soft_nofile());
            let Some(flight_guard) = (bday_sock_count > 0)
                .then(|| try_claim_host_birthday_flight(wan_v4_targets[0].ip()))
                .flatten()
            else {
                return;
            };
            const ROLE1_WAVE_MS: [u64; 5] = [0, 120, 300, 600, 1000];
            let peer_targets: Vec<SocketAddr> = wan_v4_targets.into_iter().take(4).collect();
            let weak_mux = ACTIVE_HOST_UDP_MUX
                .get()
                .and_then(|lock| lock.read().ok().and_then(|g| g.clone()));
            tokio::spawn(async move {
                let mut set: tokio::task::JoinSet<Option<(Arc<UdpSocket>, SocketAddr, u64)>> =
                    tokio::task::JoinSet::new();
                for _ in 0..bday_sock_count {
                    let Some(sock) = crate::preflight::bind_physical_or_any_v4_udp_socket(0) else {
                        // Stop gracefully on socket exhaustion (EMFILE/ENFILE).
                        break;
                    };
                    let bs = Arc::new(sock);
                    let targets_c = peer_targets.clone();
                    let acc_c = Arc::clone(&acceptor);
                    set.spawn(async move {
                        let started_at = tokio::time::Instant::now();
                        let deadline = started_at + Duration::from_millis(2400);
                        let pkt1 = crate::udp_stream::build_hole_punch_probe_with_token(
                            rand::random(),
                            punch_token,
                        );
                        for &dst in &targets_c {
                            let _ = bs.send_to(&pkt1, dst).await;
                        }
                        let mut next_wave_idx: usize = 1;
                        let mut buf = [0u8; 2048];
                        loop {
                            let next_wave_at = ROLE1_WAVE_MS
                                .get(next_wave_idx)
                                .map(|&ms| started_at + Duration::from_millis(ms));
                            let step = tokio::select! {
                                _ = tokio::time::sleep_until(deadline) => None,
                                _ = async {
                                    match next_wave_at {
                                        Some(at) => tokio::time::sleep_until(at).await,
                                        None => std::future::pending::<()>().await,
                                    }
                                }, if next_wave_at.is_some() => Some(Err(true)),
                                r = bs.recv_from(&mut buf) => Some(Ok(r)),
                            };
                            match step {
                                None => return None,
                                Some(Err(true)) => {
                                    next_wave_idx += 1;
                                    let pkt_w =
                                        crate::udp_stream::build_hole_punch_probe_with_token(
                                            rand::random(),
                                            punch_token,
                                        );
                                    for &dst in &targets_c {
                                        let _ = bs.send_to(&pkt_w, dst).await;
                                    }
                                }
                                Some(Err(false)) => continue,
                                Some(Ok(Ok((n, src)))) => {
                                    if let Some(tok) =
                                        crate::udp_stream::parse_hole_punch_probe_token(&buf[..n])
                                        && tok == punch_token
                                    {
                                        let mut ack_pkt =
                                            crate::udp_stream::build_hole_punch_probe_with_token(
                                                rand::random(),
                                                punch_token,
                                            );
                                        // Mark echoed probe as H2C so two hosts never echo-ping-pong.
                                        ack_pkt[3] = 1;
                                        let _ = bs.send_to(&ack_pkt, src).await;
                                        continue;
                                    }
                                    if let Some(cid) =
                                        crate::udp_stream::extract_stream_syn_conn_id(&buf[..n])
                                    {
                                        acc_c.handle_datagram_with_options(&buf[..n], src, &bs, false);
                                        if acc_c.is_stream_active(cid) {
                                            return Some((bs, src, cid));
                                        }
                                        continue;
                                    }
                                    acc_c.handle_datagram_with_options(&buf[..n], src, &bs, false);
                                }
                                Some(Ok(Err(e)))
                                    if e.kind() == std::io::ErrorKind::ConnectionReset
                                        || e.raw_os_error() == Some(10054) =>
                                {
                                    continue;
                                }
                                Some(Ok(Err(_))) => return None,
                            }
                        }
                    });
                }

                let mut winner: Option<(Arc<UdpSocket>, SocketAddr, u64)> = None;
                while let Some(joined) = set.join_next().await {
                    if let Ok(Some(win)) = joined {
                        winner = Some(win);
                        break;
                    }
                }
                set.abort_all();
                while set.join_next().await.is_some() {}
                drop(flight_guard);

                let Some((win_sock, initial_src, cid)) = winner else {
                    return;
                };
                if let Some(mux_live) = weak_mux.as_ref().and_then(|w| w.upgrade()) {
                    mux_live.register_birthday_peer_socket(initial_src, Arc::clone(&win_sock));
                }
                let mut registered_peers: Vec<SocketAddr> = vec![initial_src];
                let mut buf = [0u8; 2048];
                loop {
                    let idle = tokio::time::sleep(Duration::from_secs(30));
                    let recv = tokio::select! {
                        _ = idle => break,
                        r = win_sock.recv_from(&mut buf) => r,
                    };
                    match recv {
                        Ok((n, src)) => {
                            let pkt = &mut buf[..n];
                            let is_krp_udp_magic = pkt.len() >= 16 && pkt[0..2] == KRP_UDP_MAGIC;
                            if is_krp_udp_magic
                                && !registered_peers.contains(&src)
                                && registered_peers.len() < 8
                                && crate::udp_stream::should_update_stream_peer_addr(
                                    initial_src,
                                    src,
                                    true,
                                )
                                && let Some(mux_live) = weak_mux.as_ref().and_then(|w| w.upgrade())
                            {
                                mux_live.register_birthday_peer_socket(src, Arc::clone(&win_sock));
                                registered_peers.push(src);
                            }
                            if is_krp_udp_magic
                                && crate::udp_stream::is_udp_stream_packet_kind(pkt[2])
                            {
                                acceptor.handle_datagram_with_options(pkt, src, &win_sock, false);
                            } else if let Some(mux_live) =
                                weak_mux.as_ref().and_then(|w| w.upgrade())
                            {
                                mux_live
                                    .dispatch_authenticated_krp_udp(pkt, n, src, &win_sock, false)
                                    .await;
                            }
                            if !acceptor.is_stream_active(cid) {
                                break;
                            }
                        }
                        Err(e)
                            if e.kind() == std::io::ErrorKind::ConnectionReset
                                || e.raw_os_error() == Some(10054) =>
                        {
                            continue;
                        }
                        Err(_) => break,
                    }
                }
                if let Some(mux_live) = weak_mux.as_ref().and_then(|w| w.upgrade()) {
                    for p in registered_peers {
                        mux_live.unregister_birthday_peer_socket(p, &win_sock);
                    }
                }
            });
        }
    }

    /// Creates an outbound UDP fast-path socket towards a `kuku-relay` server (`17690/udp`),
    /// allowing NAT-ed hosts and controllers to exchange ChaCha20-Poly1305 datagrams through the
    /// relay with zero TCP head-of-line blocking!
    pub fn connect_relay_outbound(relay_ws_url: &str) -> Option<Arc<Self>> {
        Self::connect_relay_outbound_with_caps(relay_ws_url, None)
    }

    /// Same as [`Self::connect_relay_outbound`], honoring `X-KuKu-Relay-Caps` (`supports_udp_fast`
    /// and explicit `udp_port`, e.g. `17690/udp` behind a `:443` `wss://` Caddy/Nginx proxy).
    pub fn connect_relay_outbound_with_caps(
        relay_ws_url: &str,
        relay_caps: Option<&kuku_proto::RelayTransportCapabilities>,
    ) -> Option<Arc<Self>> {
        if crate::p2p_config::active_relay_transport_mode()
            == crate::p2p_config::RelayTransportMode::TcpWsOnly
        {
            return None;
        }
        if relay_caps.is_some_and(|c| !c.supports_udp_fast) {
            return None;
        }
        let (relay_sid, parsed_port, host_token) = parse_relay_ws_info(relay_ws_url)?;
        let relay_port = match relay_caps.and_then(|c| c.udp_port).filter(|&p| p > 0) {
            Some(explicit_udp_port) => explicit_udp_port,
            None => {
                // Built-in `KuKu Cloud` fallback (`/v1/relay/{sid}` behind `wss://...:443`) omits
                // `X-KuKu-Relay-Caps` and has no UDP listener on port 443; skip blackhole UDP bind.
                if relay_caps.is_none()
                    && relay_ws_url.trim().starts_with("wss://")
                    && parsed_port == 443
                {
                    return None;
                }
                parsed_port
            }
        };
        let relay_addr = resolve_udp_endpoint_addr(relay_ws_url, relay_port)?;
        let tun_active = crate::discovery::is_any_tun_adapter_active();
        let allow_if_pin = !cfg!(target_os = "android") || !tun_active;
        let mut used_physical_pin = false;
        let std_sock = if let std::net::IpAddr::V4(v4) = relay_addr.ip() {
            let phys_cand = crate::discovery::find_local_physical_lan_bind_v4(v4).or_else(|| {
                if allow_if_pin && crate::discovery::should_bypass_tun_for_v4(v4) {
                    crate::discovery::find_primary_physical_egress_v4_for_target_if_tun_active(v4)
                } else {
                    None
                }
            });
            let built_phys = phys_cand.and_then(|(local_v4, if_idx)| {
                let s2 = socket2::Socket::new(
                    socket2::Domain::IPV4,
                    socket2::Type::DGRAM,
                    Some(socket2::Protocol::UDP),
                )
                .ok()?;
                let sref = socket2::SockRef::from(&s2);
                if allow_if_pin {
                    crate::discovery::bind_ipv4_socket_to_interface(&sref, if_idx);
                }
                let bind_sa = SocketAddr::from((local_v4, 0));
                s2.bind(&bind_sa.into()).ok()?;
                Some(std::net::UdpSocket::from(s2))
            });
            match built_phys {
                Some(s) => {
                    used_physical_pin = true;
                    s
                }
                None => std::net::UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], 0))).ok()?,
            }
        } else {
            let built_phys_v6 = match relay_addr.ip() {
                std::net::IpAddr::V6(v6)
                    if allow_if_pin && crate::discovery::is_global_unicast_ipv6(v6) =>
                {
                    crate::discovery::find_primary_physical_egress_v6_if_tun_active().and_then(
                        |(local_v6, if_idx)| {
                            let s6 = socket2::Socket::new(
                                socket2::Domain::IPV6,
                                socket2::Type::DGRAM,
                                Some(socket2::Protocol::UDP),
                            )
                            .ok()?;
                            let sref = socket2::SockRef::from(&s6);
                            crate::discovery::bind_ipv6_socket_to_interface(&sref, if_idx);
                            let bind_sa = SocketAddr::from((local_v6, 0));
                            s6.bind(&bind_sa.into()).ok()?;
                            Some(std::net::UdpSocket::from(s6))
                        },
                    )
                }
                _ => None,
            };
            match built_phys_v6 {
                Some(s) => {
                    used_physical_pin = true;
                    s
                }
                None => {
                    let bind_v6: SocketAddr = ([0u16; 8], 0).into();
                    std::net::UdpSocket::bind(bind_v6).ok()?
                }
            }
        };
        let actual_udp_sndbuf = tune_udp_socket_buffers_with_sndbuf(&std_sock);
        let local_port = std_sock.local_addr().ok()?.port();
        std_sock.set_nonblocking(true).ok()?;
        let sock = UdpSocket::from_std(std_sock).ok()?;
        let host_mac = derive_relay_udp_bind_mac(true, &relay_sid, &host_token);
        let prebind_sid = derive_relay_udp_session_id(&relay_sid);
        let (base_sid, _) = kuku_proto::split_relay_substream_sid(&relay_sid);
        let relay_meter = crate::ws::lookup_relay_byte_meter(base_sid, "host");
        let mux = Arc::new(Self {
            socket: Arc::new(sock),
            socket_v6: None,
            relay_socket_override: std::sync::RwLock::new(None),
            relay_bind_ack_seen: std::sync::atomic::AtomicBool::new(false),
            actual_udp_sndbuf,
            is_wildcard_listener: false,
            pinned_v4_if: Arc::new(Mutex::new(0)),
            pinned_v6_if: Arc::new(Mutex::new(None)),
            local_port,
            relay_info: Some((relay_sid, relay_port)),
            relay_bind_target: Some((relay_addr, host_mac)),
            relay_meter,
            sessions: Mutex::new(HashMap::new()),
            stream_acceptor: None,
            stun_waiters: Mutex::new(Vec::new()),
            outbound_punch_waiters: Mutex::new(HashMap::new()),
            outbound_client_streams: Mutex::new(HashMap::new()),
            outbound_handshake_ips: Mutex::new(HashMap::new()),
            birthday_peer_sockets: Mutex::new(HashMap::new()),
            punch_echo_registry: Arc::new(Mutex::new(PunchEchoRegistry::default())),
            pinhole_burst_cooldown: Mutex::new(HashMap::new()),
            cached_wan_udp: Mutex::new(None),
            cached_nat_behavior: Mutex::new(None),
            wan_probe_singleflight: tokio::sync::Mutex::new(()),
        });
        let (pin_rx_stop_tx, pin_rx_stop_rx) = if used_physical_pin && tun_active {
            let (tx, rx) = tokio::sync::watch::channel(false);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        // Pre-bind `host_addr` on `kuku-relay` immediately (before `Hello` even arrives!) so the
        // controller's very first t=0ms `UDP_PKT_PROBE` is routed with zero race drop!
        // When physical egress pinning under an active TUN fails to receive `UDP_PKT_RELAY_BIND_ACK`
        // within 450ms, cleanly fall back to an unpinned OS/TUN default-route UDP socket.
        let prebind_sock = Arc::clone(&mux.socket);
        let weak_mux = Arc::downgrade(&mux);
        tokio::spawn(async move {
            let mut seq = 1_000_000u64;
            for delay_ms in [0u64, 75, 200, 450] {
                if delay_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                }
                let Some(live_mux) = weak_mux.upgrade() else {
                    return;
                };
                if delay_ms >= 450
                    && should_fallback_host_relay_udp_to_os_route(
                        used_physical_pin,
                        tun_active,
                        live_mux.relay_bind_ack_seen.load(Ordering::Acquire),
                    )
                    && let Some(fb_sock) = bind_unpinned_relay_udp_socket(relay_addr)
                {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "net.udp",
                        &format!(
                            "host relay UDP physical-pinned bind received no BIND_ACK after 450ms for {relay_addr} (tun={tun_active}); falling back to unpinned OS/TUN route"
                        ),
                    );
                    live_mux.activate_relay_os_fallback_socket(
                        Arc::clone(&fb_sock),
                        pin_rx_stop_tx.as_ref(),
                    );
                    for fb_delay_ms in [0u64, 75, 200] {
                        if fb_delay_ms > 0 {
                            tokio::time::sleep(Duration::from_millis(fb_delay_ms)).await;
                        }
                        let Some(cur_mux) = weak_mux.upgrade() else {
                            return;
                        };
                        let pkt = build_relay_bind_datagram(true, prebind_sid, seq, &host_mac);
                        seq = seq.wrapping_add(1);
                        let _ = fb_sock.send_to(&pkt, relay_addr).await;
                        let session_sids: Vec<u64> = cur_mux
                            .sessions
                            .lock()
                            .ok()
                            .map(|m| m.keys().copied().collect())
                            .unwrap_or_default();
                        for sess_sid in session_sids {
                            let spkt = build_relay_bind_datagram(true, sess_sid, seq, &host_mac);
                            seq = seq.wrapping_add(1);
                            let _ = fb_sock.send_to(&spkt, relay_addr).await;
                        }
                        if cur_mux.relay_bind_ack_seen.load(Ordering::Acquire) {
                            break;
                        }
                    }
                    return;
                }
                let pkt = build_relay_bind_datagram(true, prebind_sid, seq, &host_mac);
                seq = seq.wrapping_add(1);
                let _ = prebind_sock.send_to(&pkt, relay_addr).await;
            }
        });
        Self::spawn_rx_loop_on_socket_inner(&mux, Arc::clone(&mux.socket), pin_rx_stop_rx);
        Some(mux)
    }

    fn activate_relay_os_fallback_socket(
        self: &Arc<Self>,
        fb_sock: Arc<UdpSocket>,
        pin_rx_stop_tx: Option<&tokio::sync::watch::Sender<bool>>,
    ) {
        if let Ok(mut g) = self.relay_socket_override.write() {
            *g = Some(Arc::clone(&fb_sock));
        }
        if let Some(tx) = pin_rx_stop_tx {
            let _ = tx.send(true);
        }
        Self::spawn_rx_loop_on_socket(self, fb_sock);
    }

    pub fn socket_for_peer(&self, peer: SocketAddr) -> Arc<UdpSocket> {
        if peer.is_ipv6()
            && let Some(ref v6) = self.socket_v6
        {
            return Arc::clone(v6);
        }
        self.active_socket()
    }

    pub fn register_outbound_punch_waiter(
        &self,
        punch_token: u64,
    ) -> mpsc::UnboundedReceiver<SocketAddr> {
        let (tx, rx) = mpsc::unbounded_channel();
        if let Ok(mut g) = self.outbound_punch_waiters.lock() {
            g.retain(|_, ch| !ch.is_closed());
            g.insert(punch_token, tx);
        }
        rx
    }

    pub fn unregister_outbound_punch_waiter(&self, punch_token: u64) {
        if let Ok(mut g) = self.outbound_punch_waiters.lock() {
            g.remove(&punch_token);
        }
    }

    pub fn register_birthday_peer_socket(&self, peer: SocketAddr, sock: Arc<UdpSocket>) {
        if let Ok(mut g) = self.birthday_peer_sockets.lock() {
            if g.len() >= 128 {
                g.clear();
            }
            g.insert(peer, sock);
        }
    }

    pub fn unregister_birthday_peer_socket(&self, peer: SocketAddr, sock: &Arc<UdpSocket>) {
        if let Ok(mut g) = self.birthday_peer_sockets.lock()
            && g.get(&peer).is_some_and(|cur| Arc::ptr_eq(cur, sock))
        {
            g.remove(&peer);
        }
    }

    pub fn register_outbound_handshake_ip(
        &self,
        peer_ip: std::net::IpAddr,
    ) -> (u64, mpsc::UnboundedReceiver<(SocketAddr, Vec<u8>)>) {
        let reg_id = NEXT_HANDSHAKE_REG_ID.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::unbounded_channel();
        if let Ok(mut g) = self.outbound_handshake_ips.lock() {
            for entries in g.values_mut() {
                entries.retain(|(_, ch)| !ch.is_closed());
            }
            g.retain(|_, entries| !entries.is_empty());
            g.entry(peer_ip).or_default().push((reg_id, tx));
        }
        (reg_id, rx)
    }

    pub fn unregister_outbound_handshake_ip(&self, peer_ip: std::net::IpAddr, reg_id: u64) {
        if let Ok(mut g) = self.outbound_handshake_ips.lock()
            && let Some(entries) = g.get_mut(&peer_ip)
        {
            entries.retain(|(id, _)| *id != reg_id);
            if entries.is_empty() {
                g.remove(&peer_ip);
            }
        }
    }

    pub fn register_outbound_client_stream(
        &self,
        peer: SocketAddr,
    ) -> (u64, mpsc::UnboundedReceiver<Vec<u8>>) {
        let reg_id = NEXT_CLIENT_STREAM_REG_ID.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::unbounded_channel();
        if let Ok(mut g) = self.outbound_client_streams.lock() {
            g.retain(|_, (_, ch)| !ch.is_closed());
            g.insert(peer, (reg_id, tx));
        }
        (reg_id, rx)
    }

    pub fn unregister_outbound_client_stream(&self, peer: SocketAddr, reg_id: u64) {
        if let Ok(mut g) = self.outbound_client_streams.lock()
            && g.get(&peer).is_some_and(|(id, _)| *id == reg_id)
        {
            g.remove(&peer);
        }
    }

    pub async fn send_raw_to(&self, dst: SocketAddr, pkt: &[u8]) -> std::io::Result<usize> {
        if dst.is_ipv4() {
            let sock = self.active_socket();
            send_wildcard_v4_datagram(
                &sock,
                self.is_wildcard_listener,
                &self.pinned_v4_if,
                dst,
                pkt,
                None,
            )
            .await
        } else {
            let sock = self.socket_for_peer(dst);
            self.prepare_outbound_route(dst);
            sock.send_to(pkt, dst).await
        }
    }

    fn spawn_rx_loop_on_socket(mux: &Arc<Self>, rx_sock: Arc<UdpSocket>) {
        Self::spawn_rx_loop_on_socket_inner(mux, rx_sock, None);
    }

    fn spawn_rx_loop_on_socket_inner(
        mux: &Arc<Self>,
        rx_sock: Arc<UdpSocket>,
        mut stop_rx: Option<tokio::sync::watch::Receiver<bool>>,
    ) {
        let mux_rx = Arc::clone(mux);
        tokio::spawn(async move {
            let mut buf = vec![0u8; 2048];
            loop {
                let recv_res = if let Some(ref mut rx) = stop_rx {
                    tokio::select! {
                        changed = rx.changed() => {
                            if *rx.borrow_and_update() {
                                return;
                            }
                            if changed.is_err() {
                                stop_rx = None;
                            }
                            continue;
                        }
                        r = rx_sock.recv_from(&mut buf) => r,
                    }
                } else {
                    rx_sock.recv_from(&mut buf).await
                };
                let (mut n, mut peer) = match recv_res {
                    Ok(pair) => pair,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::ConnectionReset
                            || e.raw_os_error() == Some(10054) =>
                    {
                        continue;
                    }
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        continue;
                    }
                };
                for batch_i in 0..32usize {
                    if batch_i > 0 {
                        match rx_sock.try_recv_from(&mut buf) {
                            Ok((next_n, next_peer)) => {
                                n = next_n;
                                peer = next_peer;
                            }
                            Err(_) => break,
                        }
                    }
                    let pkt = &mut buf[..n];
                    // 1. Intercept RFC 5389 STUN Binding Success Responses on shared HostUdpMux socket
                    if pkt.len() >= 20
                        && pkt[0..2] == [0x01, 0x01]
                        && pkt[4..8] == [0x21, 0x12, 0xA4, 0x42]
                    {
                        if let Ok(txid) = <[u8; 12]>::try_from(&pkt[8..20]) {
                            let waiter_opt = mux_rx.stun_waiters.lock().ok().and_then(|mut w| {
                                let pos = w.iter().position(|(id, _)| *id == txid)?;
                                Some(w.remove(pos).1)
                            });
                            if let Some(tx) = waiter_opt
                                && let Some(mapped) =
                                    crate::preflight::parse_stun_binding_response(pkt, &txid)
                                {
                                    let _ = tx.send(mapped);
                                }
                        }
                        continue;
                    }
                    // 2. Dispatch NAT-traversed `UdpReliableStream` (`udp://`) & hole-punch datagrams
                    if pkt.len() >= 16
                        && pkt[0..2] == KRP_UDP_MAGIC
                        && crate::udp_stream::is_udp_stream_packet_kind(pkt[2])
                    {
                        if let Some(tok) = crate::udp_stream::parse_hole_punch_probe_token(pkt) {
                            if tok != 0
                                && let Some(tx) = mux_rx
                                    .outbound_punch_waiters
                                    .lock()
                                    .ok()
                                    .and_then(|g| g.get(&tok).cloned())
                            {
                                let _ = tx.send(peer);
                            }
                            if mux_rx.stream_acceptor.is_some() && pkt[3] == 0 {
                                let should_echo = mux_rx
                                    .punch_echo_registry
                                    .lock()
                                    .ok()
                                    .is_some_and(|mut reg| {
                                        reg.allow_echo(peer, tok, Instant::now())
                                    });
                                if should_echo {
                                    let mut echo =
                                        crate::udp_stream::build_hole_punch_probe_with_token(
                                            rand::random(),
                                            tok,
                                        );
                                    // Mark echoed probe as H2C so two hosts never echo-ping-pong.
                                    echo[3] = 1;
                                    if peer.is_ipv4() {
                                        let _ = try_send_wildcard_v4_datagram(
                                            &rx_sock,
                                            mux_rx.is_wildcard_listener,
                                            &mux_rx.pinned_v4_if,
                                            peer,
                                            &echo,
                                            None,
                                        );
                                    } else {
                                        mux_rx.prepare_outbound_route(peer);
                                        let _ = rx_sock.try_send_to(&echo, peer);
                                    }
                                }
                            }
                        }
                        if pkt[2] == crate::udp_stream::UDP_PKT_HOLE_PUNCH
                            || pkt[3] == 1
                        {
                            let waiters: Vec<_> = mux_rx
                                .outbound_handshake_ips
                                .lock()
                                .ok()
                                .and_then(|g| {
                                    g.get(&peer.ip())
                                        .map(|entries| entries.iter().map(|(_, tx)| tx.clone()).collect())
                                })
                                .unwrap_or_default();
                            for tx in waiters {
                                let _ = tx.send((peer, pkt.to_vec()));
                            }
                            if pkt[3] == 1
                                && let Some(tx) = mux_rx
                                    .outbound_client_streams
                                    .lock()
                                    .ok()
                                    .and_then(|g| g.get(&peer).map(|(_, tx)| tx.clone()))
                            {
                                let _ = tx.send(pkt.to_vec());
                                continue;
                            }
                        }
                        if pkt[3] != 1
                            && let Some(ref acc) = mux_rx.stream_acceptor
                        {
                            mux_rx.prepare_outbound_route(peer);
                            acc.handle_datagram(pkt, peer, &rx_sock);
                        }
                        continue;
                    }
                    if let Some(tx) = mux_rx
                        .outbound_client_streams
                        .lock()
                        .ok()
                        .and_then(|g| g.get(&peer).map(|(_, tx)| tx.clone()))
                        && tx.send(pkt.to_vec()).is_ok()
                    {
                        continue;
                    }
                    if pkt.len() >= 20
                        && pkt[0..2] == KRP_UDP_MAGIC
                        && pkt[2] == UDP_PKT_RELAY_BIND_ACK
                    {
                        mux_rx.relay_bind_ack_seen.store(true, Ordering::Release);
                        continue;
                    }
                    mux_rx
                        .dispatch_authenticated_krp_udp(pkt, n, peer, &rx_sock, true)
                        .await;
                }
            }
        });
    }

    async fn dispatch_authenticated_krp_udp(
        &self,
        pkt: &mut [u8],
        n: usize,
        peer: SocketAddr,
        rx_sock: &Arc<UdpSocket>,
        use_route_hook: bool,
    ) {
        let Some(sid) = peek_datagram_session_id(pkt) else {
            return;
        };
        let slot = self
            .sessions
            .lock()
            .ok()
            .and_then(|m| m.get(&sid).cloned());
        let Some(slot) = slot else {
            return;
        };
        let Some((kind, plain, wire_seq, is_newest_seq)) =
            slot.cipher.open_datagram_in_place_detailed(DIR_CLIENT_TO_HOST, pkt)
        else {
            return;
        };
        if let Some(ref m) = self.relay_meter {
            m.rx_bytes.fetch_add(n as u64, Ordering::Relaxed);
        }
        if self.relay_bind_target.is_some() {
            self.relay_bind_ack_seen.store(true, Ordering::Release);
        }
        let had_recent_confirmed_flow = slot.has_recent_confirmed_rx(Duration::from_millis(5000));
        let had_recent_video_tx = slot.has_recent_video_tx(Duration::from_millis(5000));
        slot.record_authenticated_rx(peer, wire_seq, is_newest_seq);
        match kind {
            UDP_PKT_PROBE => {
                if plain.len() >= 9 {
                    if plain[8] != 0 {
                        slot.mark_confirmed_rx();
                    } else if is_newest_seq {
                        let streak = slot
                            .unconfirmed_probe_streak
                            .fetch_add(1, Ordering::Relaxed)
                            .saturating_add(1);
                        // Only clear `rx_confirmed` when confirmed flow has genuinely stalled
                        // (repeated 2s `rx_ok=false` recovery probes do NOT refresh
                        // `last_confirmed_rx_elapsed_ns`) OR when repeated (`>= 2`) `rx_ok=false`
                        // probes arrive while the host is NOT actively transmitting UDP video.
                        // A single transient out-of-order probe during active confirmed flow still
                        // preserves the live UDP stream!
                        if !had_recent_confirmed_flow || (streak >= 2 && !had_recent_video_tx) {
                            slot.rx_confirmed.store(false, Ordering::Relaxed);
                        }
                    }
                } else if plain.len() >= 8 {
                    // Legacy 8-byte probe client (`44B` wire)
                    slot.mark_confirmed_rx();
                } else {
                    return;
                }
                let ack_plain = select_probe_ack_payload(plain);
                if let Ok(ack) = slot
                    .cipher
                    .seal_datagram(UDP_PKT_PROBE_ACK, DIR_HOST_TO_CLIENT, ack_plain)
                {
                    if use_route_hook && peer.is_ipv4() {
                        let _ = send_wildcard_v4_datagram(
                            rx_sock,
                            self.is_wildcard_listener,
                            &self.pinned_v4_if,
                            peer,
                            &ack,
                            slot.preferred_v4_ifindex(),
                        )
                        .await;
                    } else {
                        if use_route_hook {
                            self.prepare_outbound_route(peer);
                        }
                        if rx_sock.try_send_to(&ack, peer).is_err() {
                            let _ = rx_sock.send_to(&ack, peer).await;
                        }
                    }
                }
            }
            UDP_PKT_CTRL_INPUT => {
                slot.mark_confirmed_rx();
                if is_pure_hover_udp_ctrl(plain)
                    && !accept_hover_udp_seq(&slot.last_hover_udp_seq, wire_seq)
                {
                    return;
                }
                let _ = slot.inbound_tx.send(plain.to_vec());
            }
            UDP_PKT_VIDEO_NACK => {
                slot.mark_confirmed_rx();
                if let Some((fseq, indices)) = decode_video_nack_payload(plain) {
                    let now = Instant::now();
                    let mut rtx_pkts: Vec<Vec<u8>> = Vec::with_capacity(indices.len());
                    if let Ok(mut cache) = slot.rtx_cache.lock() {
                        for idx in indices {
                            if let Some(frag_plain) = cache.fetch_for_rtx(fseq, idx, now)
                                && let Ok(dgram) = slot.cipher.seal_media_datagram(
                                    UDP_PKT_VIDEO_RTX,
                                    DIR_HOST_TO_CLIENT,
                                    &frag_plain,
                                ) {
                                    rtx_pkts.push(dgram);
                                }
                        }
                    }
                    let pref_v4_if = slot.preferred_v4_ifindex();
                    if use_route_hook && peer.is_ipv4() {
                        for dgram in rtx_pkts {
                            let _ = send_wildcard_v4_datagram(
                                rx_sock,
                                self.is_wildcard_listener,
                                &self.pinned_v4_if,
                                peer,
                                &dgram,
                                pref_v4_if,
                            )
                            .await;
                        }
                    } else {
                        if use_route_hook && !rtx_pkts.is_empty() {
                            self.prepare_outbound_route(peer);
                        }
                        for dgram in rtx_pkts {
                            if rx_sock.try_send_to(&dgram, peer).is_err() {
                                let _ = rx_sock.send_to(&dgram, peer).await;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub fn register_session(
        self: &Arc<Self>,
        key: &[u8; 32],
    ) -> Result<(HostUdpSessionHandle, mpsc::UnboundedReceiver<Vec<u8>>), String> {
        self.register_session_with_mode(key, kuku_proto::DirectCipherMode::Full)
    }

    pub fn register_session_with_mode(
        self: &Arc<Self>,
        key: &[u8; 32],
        requested_mode: kuku_proto::DirectCipherMode,
    ) -> Result<(HostUdpSessionHandle, mpsc::UnboundedReceiver<Vec<u8>>), String> {
        let is_relay = self.relay_info.is_some() || self.relay_bind_target.is_some();
        let cipher = Arc::new(KrpUdpCipher::new_with_mode(key, requested_mode, is_relay)?);
        let sid = cipher.session_id;
        let (tx, rx) = mpsc::unbounded_channel();
        let now = Instant::now();
        let slot = Arc::new(HostUdpSessionSlot {
            created_at: now,
            cipher,
            peer_addr: std::sync::RwLock::new(None),
            last_rx_elapsed_ns: AtomicU64::new(NEVER_SEEN_NS),
            last_confirmed_rx_elapsed_ns: AtomicU64::new(NEVER_SEEN_NS),
            last_video_tx_elapsed_ns: AtomicU64::new(NEVER_SEEN_NS),
            unconfirmed_probe_streak: std::sync::atomic::AtomicU8::new(0),
            max_rx_seq: AtomicU64::new(0),
            last_hover_udp_seq: AtomicU64::new(u64::MAX),
            rx_confirmed: std::sync::atomic::AtomicBool::new(false),
            inbound_tx: tx,
            rtx_cache: Mutex::new(UdpRtxSentCache::new(now)),
            target_bps: std::sync::atomic::AtomicU32::new(12_000_000),
            srtt_ms: std::sync::atomic::AtomicU32::new(0),
            preferred_v4_ifindex: std::sync::atomic::AtomicU32::new(0),
            peer_max_video_frags: std::sync::atomic::AtomicU16::new(LEGACY_MAX_VIDEO_FRAGS_PER_FRAME),
            warned_frag_cap: std::sync::atomic::AtomicBool::new(false),
        });
        if let Ok(mut map) = self.sessions.lock() {
            if map.len() >= 128 {
                map.retain(|_, existing| !existing.inbound_tx.is_closed());
            }
            map.insert(sid, Arc::clone(&slot));
        }
        if let Some((relay_addr, host_mac)) = self.relay_bind_target {
            let weak_mux: Weak<HostUdpMux> = Arc::downgrade(self);
            let weak_slot: Weak<HostUdpSessionSlot> = Arc::downgrade(&slot);
            tokio::spawn(async move {
                let mut seq = 1u64;
                for fast_delay_ms in [0u64, 60, 180, 400] {
                    if fast_delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(fast_delay_ms)).await;
                    }
                    let (Some(_live_slot), Some(live_mux)) =
                        (weak_slot.upgrade(), weak_mux.upgrade())
                    else {
                        return;
                    };
                    let sock = live_mux.active_socket();
                    let pkt = build_relay_bind_datagram(true, sid, seq, &host_mac);
                    seq = seq.wrapping_add(1);
                    let _ = sock.send_to(&pkt, relay_addr).await;
                }
                loop {
                    let Some(live) = weak_slot.upgrade() else {
                        break;
                    };
                    let active = live.active_peer_addr().is_some();
                    drop(live);
                    tokio::time::sleep(if active {
                        Duration::from_secs(8)
                    } else {
                        Duration::from_millis(650)
                    })
                    .await;
                    let (Some(_live_slot), Some(live_mux)) =
                        (weak_slot.upgrade(), weak_mux.upgrade())
                    else {
                        break;
                    };
                    let sock = live_mux.active_socket();
                    let pkt = build_relay_bind_datagram(true, sid, seq, &host_mac);
                    seq = seq.wrapping_add(1);
                    let _ = sock.send_to(&pkt, relay_addr).await;
                }
            });
        }
        Ok((
            HostUdpSessionHandle {
                mux: Arc::clone(self),
                slot,
            },
            rx,
        ))
    }
}

#[inline]
fn should_fallback_host_relay_udp_to_os_route(
    used_physical_pin: bool,
    tun_active: bool,
    bind_ack_seen: bool,
) -> bool {
    used_physical_pin && tun_active && !bind_ack_seen
}

fn bind_unpinned_relay_udp_socket(relay_addr: SocketAddr) -> Option<Arc<UdpSocket>> {
    let bind_sa: SocketAddr = if relay_addr.is_ipv4() {
        ([0, 0, 0, 0], 0).into()
    } else {
        ([0u16; 8], 0).into()
    };
    let std_sock = std::net::UdpSocket::bind(bind_sa).ok()?;
    tune_udp_socket_buffers(&std_sock);
    std_sock.set_nonblocking(true).ok()?;
    UdpSocket::from_std(std_sock).ok().map(Arc::new)
}

#[cfg(test)]
pub(crate) fn collect_host_udp_punch_targets(
    peer_addrs: &[String],
    allow_loopback: bool,
) -> Vec<SocketAddr> {
    collect_host_udp_punch_targets_with_hint(peer_addrs, allow_loopback, None)
}

pub(crate) fn collect_host_udp_punch_targets_with_hint(
    peer_addrs: &[String],
    allow_loopback: bool,
    peer_hint: Option<PeerNatHint>,
) -> Vec<SocketAddr> {
    let mut primary: Vec<SocketAddr> = Vec::new();
    for raw in peer_addrs.iter().take(16) {
        let Some(stripped) = raw.trim().strip_prefix("udp://") else {
            continue;
        };
        let Ok(sa) = stripped.parse::<SocketAddr>() else {
            continue;
        };
        if sa.port() == 0 || (sa.ip().is_loopback() && !allow_loopback) {
            continue;
        }
        if !primary.contains(&sa) {
            primary.push(sa);
            if primary.len() >= 12 {
                break;
            }
        }
    }

    let explicit_stride = peer_hint.and_then(|h| {
        if matches!(
            h.behavior,
            crate::preflight::NatBehaviorKind::SymmetricEasyInc
                | crate::preflight::NatBehaviorKind::SymmetricEasyDec
        ) && h.stride != 0
            && h.stride.unsigned_abs() <= 64
        {
            Some(h.stride)
        } else {
            None
        }
    });

    let mut targets = primary.clone();
    if let Some(stride) = explicit_stride {
        for sa in &primary {
            if let std::net::IpAddr::V4(v4) = sa.ip()
                && crate::portmap::is_routable_wan_ipv4(v4)
            {
                for p in crate::preflight::generate_stride_predicted_ports(sa.port(), stride, 6) {
                    let cand = SocketAddr::new(std::net::IpAddr::V4(v4), p);
                    if targets.len() < 24 && !targets.contains(&cand) {
                        targets.push(cand);
                    }
                }
            }
        }
        return targets;
    }

    let mut stride_ips: Vec<std::net::Ipv4Addr> = Vec::new();
    for (idx, &a) in primary.iter().enumerate() {
        let std::net::IpAddr::V4(v4) = a.ip() else {
            continue;
        };
        if !crate::portmap::is_routable_wan_ipv4(v4) || stride_ips.contains(&v4) {
            continue;
        }
        let has_stride_pair = primary[idx + 1..].iter().any(|&b| {
            b.ip() == std::net::IpAddr::V4(v4)
                && matches!(
                    i32::from(b.port()).abs_diff(i32::from(a.port())),
                    1..=16
                )
        });
        if has_stride_pair {
            stride_ips.push(v4);
        }
    }

    for sa in primary {
        if let std::net::IpAddr::V4(v4) = sa.ip()
            && stride_ips.contains(&v4)
        {
            for delta in [1i32, -1i32, 2i32, -2i32] {
                let p = i32::from(sa.port()) + delta;
                if (1024..=65535).contains(&p) {
                    let neighbor = SocketAddr::new(std::net::IpAddr::V4(v4), p as u16);
                    if targets.len() < 16 && !targets.contains(&neighbor) {
                        targets.push(neighbor);
                    }
                }
            }
        }
    }
    targets
}

pub fn seal_client_probe(cipher: &KrpUdpCipher, ts_ms: u64) -> Result<Vec<u8>, String> {
    seal_client_probe_with_rx_state(cipher, ts_ms, true)
}

pub fn seal_client_probe_with_rx_state(
    cipher: &KrpUdpCipher,
    ts_ms: u64,
    rx_confirmed: bool,
) -> Result<Vec<u8>, String> {
    let mut plain = [0u8; UDP_PROBE_PLAIN_LEN];
    plain[0..8].copy_from_slice(&ts_ms.to_le_bytes());
    plain[8] = u8::from(rx_confirmed);
    cipher.seal_datagram(UDP_PKT_PROBE, DIR_CLIENT_TO_HOST, &plain)
}

pub fn seal_client_input_or_ack(cipher: &KrpUdpCipher, payload: &[u8]) -> Result<Vec<u8>, String> {
    cipher.seal_datagram(UDP_PKT_CTRL_INPUT, DIR_CLIENT_TO_HOST, payload)
}

#[inline]
pub(crate) fn select_probe_ack_payload(plain: &[u8]) -> &[u8] {
    if plain.len() >= 9 && plain[8] != 0 {
        &plain[..plain.len().min(16)]
    } else {
        &plain[..plain.len().min(UDP_PROBE_PLAIN_LEN)]
    }
}

#[inline]
pub(crate) fn is_pure_hover_udp_ctrl(plain: &[u8]) -> bool {
    plain.len() == 11
        && plain[0] == kuku_proto::OP_INPUT_POINTER_MOUSE
        && plain[1] == 0
        && plain[2] == 0
}

#[inline]
pub(crate) fn accept_hover_udp_seq(last_hover_seq: &AtomicU64, seq: u64) -> bool {
    let mut cur = last_hover_seq.load(Ordering::Relaxed);
    loop {
        if cur != u64::MAX && (seq.wrapping_sub(cur) as i64) <= 0 {
            return false;
        }
        match last_hover_seq.compare_exchange_weak(cur, seq, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return true,
            Err(next) => cur = next,
        }
    }
}

#[cfg(test)]
#[inline]
pub(crate) fn should_drop_out_of_order_udp_ctrl(is_newest_seq: bool, plain: &[u8]) -> bool {
    !is_newest_seq && is_pure_hover_udp_ctrl(plain)
}

/// Seals a compact selective fragment NACK (`[frame_seq(4B), count(1B), idx_0(2B), ...]`, max 8 indices).
pub fn seal_client_video_nack(
    cipher: &KrpUdpCipher,
    frame_seq: u32,
    missing_indices: &[u16],
) -> Result<Vec<u8>, String> {
    let count = missing_indices.len().min(8);
    if count == 0 {
        return Err("empty NACK index list".into());
    }
    let mut plain = Vec::with_capacity(5 + count * 2);
    plain.extend_from_slice(&frame_seq.to_le_bytes());
    plain.push(count as u8);
    for &idx in &missing_indices[..count] {
        plain.extend_from_slice(&idx.to_le_bytes());
    }
    cipher.seal_datagram(UDP_PKT_VIDEO_NACK, DIR_CLIENT_TO_HOST, &plain)
}

pub fn decode_video_nack_payload(plain: &[u8]) -> Option<(u32, Vec<u16>)> {
    if plain.len() < 7 {
        return None;
    }
    let frame_seq = u32::from_le_bytes([plain[0], plain[1], plain[2], plain[3]]);
    let count = (plain[4] as usize).clamp(1, 8);
    if plain.len() < 5 + count * 2 {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off = 5 + i * 2;
        out.push(u16::from_le_bytes([plain[off], plain[off + 1]]));
    }
    Some((frame_seq, out))
}

pub fn open_host_datagram(cipher: &KrpUdpCipher, packet: &[u8]) -> Option<(u8, Vec<u8>)> {
    cipher.open_datagram(DIR_HOST_TO_CLIENT, packet)
}

pub fn open_host_datagram_in_place<'a>(
    cipher: &KrpUdpCipher,
    packet: &'a mut [u8],
) -> Option<(u8, &'a [u8])> {
    cipher.open_datagram_in_place(DIR_HOST_TO_CLIENT, packet)
}

/// Like [`open_host_datagram_in_place`], but also returns `is_authenticated == true` iff the
/// packet carried a Poly1305 AEAD tag (`b"KU"` or `b"KW"`), preventing unauthenticated `b"KC"`
/// packets from spoofing UDP liveness or forcing transport activation.
pub fn open_host_datagram_in_place_with_auth<'a>(
    cipher: &KrpUdpCipher,
    packet: &'a mut [u8],
) -> Option<(u8, &'a [u8], bool)> {
    let is_authenticated = packet.len() >= 2 && packet[0..2] != KRP_UDP_CLEAR_MAGIC;
    let (kind, plain) = cipher.open_datagram_in_place(DIR_HOST_TO_CLIENT, packet)?;
    Some((kind, plain, is_authenticated))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn krp_udp_cipher_fragments_reassembles_and_blocks_replay_or_tamper() {
        let (key, _sid, hex) = generate_udp_session_key();
        let (parsed_key, _) = parse_udp_session_key(&hex).unwrap();
        let host_cipher = KrpUdpCipher::new(&key).unwrap();
        let client_cipher = KrpUdpCipher::new(&parsed_key).unwrap();

        // Multi-fragment video frame (~3.6 KB -> 4 MTU-safe datagrams)
        let orig_frame: Vec<u8> = (0..3600).map(|i| ((i * 7 + 13) & 0xff) as u8).collect();
        let mut dgrams = fragment_and_seal_video_frame(&host_cipher, 42, &orig_frame).unwrap();
        assert_eq!(dgrams.len(), 4);

        // Tampered datagram is rejected cleanly
        let mut tampered = dgrams[0].clone();
        let last_idx = tampered.len() - 1;
        tampered[last_idx] ^= 0x55;
        assert!(open_host_datagram(&client_cipher, &tampered).is_none());

        // Out-of-order delivery reassembles accurately without HOL stall
        dgrams.swap(1, 2);
        let mut reasm = UdpVideoReassembler::default();
        let now = Instant::now();
        let replay_copy = dgrams[0].clone();

        for (idx, dg) in dgrams.iter().enumerate() {
            let (kind, plain) = open_host_datagram(&client_cipher, dg).expect("decrypt valid dgram");
            assert_eq!(kind, UDP_PKT_VIDEO_FRAG);
            let (done, loss) = reasm.push_fragment(&plain, now);
            assert!(!loss);
            if idx < 3 {
                assert!(done.is_none());
            } else {
                assert_eq!(done.unwrap(), orig_frame);
            }
        }

        // Exact replay is rejected by sliding anti-replay bitmap
        assert!(open_host_datagram(&client_cipher, &replay_copy).is_none());
    }

    #[test]
    fn adaptive_fec_recovers_dropped_middle_or_trailing_fragment_in_zero_rtt_and_suppresses_when_clean() {
        let mut fec_ctrl = FecSuppressionController::default();
        assert_eq!(fec_ctrl.active_group_size(), 0);
        assert_eq!(fec_ctrl.last_reason(), FecSuppressionReason::SafeHeadroom);

        // Loss activates 1/6 parity, repeated/severe loss steps to 1/4 parity, clean streak suppresses back to 0!
        fec_ctrl.on_packet_loss(false);
        assert_eq!(fec_ctrl.active_group_size(), 6);
        fec_ctrl.on_packet_loss(true);
        assert_eq!(fec_ctrl.active_group_size(), 4);
        for _ in 0..56 {
            fec_ctrl.on_clean_delivery();
        }
        assert_eq!(fec_ctrl.active_group_size(), 0);
        assert_eq!(fec_ctrl.last_reason(), FecSuppressionReason::SafeHeadroom);

        // Build a 5-chunk frame with an uneven 317-byte trailing chunk (`4 * 1120 + 317 = 4797` bytes)
        // and group_size = 4 -> Group 0 covers [0,1,2,3] (+1 parity), chunk 4 is standalone.
        // Also test a 6-chunk frame (`5 * 1120 + 317 = 5917` bytes) with group_size = 4 where the
        // uneven trailing chunk 5 is LOST and recovered from Group 1 [4, 5] parity!
        let (key, _, _) = generate_udp_session_key();
        let host_cipher = KrpUdpCipher::new(&key).unwrap();
        let client_cipher = KrpUdpCipher::new(&key).unwrap();

        let orig_frame: Vec<u8> = (0..(5 * MAX_UDP_VIDEO_CHUNK + 317))
            .map(|i| ((i * 31 + 17) & 0xff) as u8)
            .collect();
        let dgrams =
            fragment_and_seal_video_frame_with_fec(&host_cipher, 77, &orig_frame, 4).unwrap();
        // 6 data chunks + 2 parity chunks (for [0..4] and [4..6]) = 8 datagrams
        assert_eq!(dgrams.len(), 8);

        // Drop data chunk #1 (middle of Group 0) AND data chunk #5 (uneven 317B tail of Group 1)!
        let mut reasm = UdpVideoReassembler::default();
        let now = Instant::now();
        let mut recovered_frame = None;
        let mut recovered_flag = false;
        for (idx, dg) in dgrams.iter().enumerate() {
            if idx == 1 || idx == 5 {
                continue; // Simulate 25% random UDP packet loss (1 lost per parity block)
            }
            let (kind, plain) = open_host_datagram(&client_cipher, dg).unwrap();
            let out = reasm.push_datagram(kind, &plain, now);
            assert!(!out.loss_detected, "single-chunk-per-block loss must be masked by FEC");
            if out.fec_recovered {
                recovered_flag = true;
            }
            if let Some(done) = out.completed_frame {
                recovered_frame = Some(done);
            }
        }
        assert!(recovered_flag, "reassembler must report fec_recovered = true");
        assert_eq!(
            recovered_frame.expect("frame must complete with 2 lost chunks across 2 blocks"),
            orig_frame
        );
    }

    #[test]
    fn selective_nack_and_rtx_recover_missing_fragments_and_reject_stale_retransmits() {
        let (key, _, _) = generate_udp_session_key();
        let host_cipher = KrpUdpCipher::new(&key).unwrap();
        let client_cipher = KrpUdpCipher::new(&key).unwrap();

        // 5-chunk video frame sent with FEC=0 (clean-link suppressed mode)
        let orig_frame: Vec<u8> = (0..(4 * MAX_UDP_VIDEO_CHUNK + 600))
            .map(|i| ((i * 19 + 7) & 0xff) as u8)
            .collect();
        let now = Instant::now();
        let mut rtx_cache = UdpRtxSentCache::new(now);
        rtx_cache.record_sent_frame(12, Arc::from(orig_frame.as_slice()), now);
        let dgrams = fragment_and_seal_video_frame_with_fec(&host_cipher, 12, &orig_frame, 0).unwrap();
        assert_eq!(dgrams.len(), 5);

        // Drop chunk #1; deliver chunks 0, 2, 3, 4 -> chunk #3 triggers selective NACK for #1!
        let mut reasm = UdpVideoReassembler::default();
        let mut requested_nacks: Vec<(u32, Vec<u16>)> = Vec::new();
        for (idx, dg) in dgrams.iter().enumerate() {
            if idx == 1 {
                continue;
            }
            let (kind, plain) = open_host_datagram(&client_cipher, dg).unwrap();
            let out = reasm.push_datagram(kind, &plain, now);
            assert!(out.completed_frame.is_none());
            requested_nacks.extend(out.nack_requests);
        }
        assert_eq!(requested_nacks, vec![(12, vec![1])]);

        // Seal NACK on client -> decode on host -> fetch from RTX cache -> seal RTX -> complete frame!
        let nack_dgram = seal_client_video_nack(&client_cipher, 12, &[1]).unwrap();
        let (nack_kind, nack_plain) = host_cipher.open_datagram(DIR_CLIENT_TO_HOST, &nack_dgram).unwrap();
        assert_eq!(nack_kind, UDP_PKT_VIDEO_NACK);
        let (nack_seq, nack_idxs) = decode_video_nack_payload(&nack_plain).unwrap();
        assert_eq!((nack_seq, nack_idxs.as_slice()), (12, &[1u16][..]));

        let rtx_plain = rtx_cache
            .fetch_for_rtx(12, 1, now + Duration::from_millis(25))
            .expect("fresh fragment within 120ms and budget must be served");
        let rtx_dgram = host_cipher
            .seal_datagram(UDP_PKT_VIDEO_RTX, DIR_HOST_TO_CLIENT, &rtx_plain)
            .unwrap();
        let (rtx_kind, rtx_opened) = open_host_datagram(&client_cipher, &rtx_dgram).unwrap();
        assert_eq!(rtx_kind, UDP_PKT_VIDEO_RTX);
        let final_out = reasm.push_datagram(rtx_kind, &rtx_opened, now + Duration::from_millis(26));
        assert!(final_out.rtx_recovered);
        assert_eq!(final_out.completed_frame.unwrap(), orig_frame);

        // WAN RTT NACK (150ms <= 650ms) succeeds, whereas stale NACK (> 650ms) is rejected!
        assert!(
            rtx_cache
                .fetch_for_rtx(12, 0, now + Duration::from_millis(150))
                .is_some()
        );
        assert!(
            rtx_cache
                .fetch_for_rtx(12, 2, now + Duration::from_millis(700))
                .is_none()
        );
        assert_eq!(rtx_cache.late_rejected_count, 1);

        // Stateless Edge Echo response is strictly non-amplifying (28B <= 36B) and round-trips reflex IP:port
        let echo_req = build_edge_echo_request(0xDEAD_BEEF_CAFE_1234, 9876);
        assert_eq!(echo_req.len(), 36);
        let obs: SocketAddr = "198.51.100.44:61234".parse().unwrap();
        let echo_resp = build_edge_echo_response(&echo_req, obs).unwrap();
        assert_eq!(echo_resp.len(), 28);
        assert!(echo_resp.len() <= echo_req.len());
        let (ts, parsed_obs) = parse_edge_echo_response(&echo_resp, 0xDEAD_BEEF_CAFE_1234).unwrap();
        assert_eq!(ts, 9876);
        assert_eq!(parsed_obs, Some(obs));
    }

    #[test]
    fn tail_loss_probe_recovers_dropped_final_fragment_and_retries_lost_nack() {
        let (key, _, _) = generate_udp_session_key();
        let host_cipher = KrpUdpCipher::new(&key).unwrap();
        let client_cipher = KrpUdpCipher::new(&key).unwrap();

        // 4-chunk frame where ONLY the final trailing chunk (#3) is dropped by a router buffer tail-drop
        let orig_frame: Vec<u8> = (0..(3 * MAX_UDP_VIDEO_CHUNK + 520))
            .map(|i| ((i * 31 + 11) & 0xff) as u8)
            .collect();
        let t0 = Instant::now();
        let mut rtx_cache = UdpRtxSentCache::new(t0);
        rtx_cache.record_sent_frame(77, Arc::from(orig_frame.as_slice()), t0);
        let dgrams = fragment_and_seal_video_frame_with_fec(&host_cipher, 77, &orig_frame, 0).unwrap();
        assert_eq!(dgrams.len(), 4);

        let mut reasm = UdpVideoReassembler::default();
        for dg in &dgrams[..3] {
            let (kind, plain) = open_host_datagram(&client_cipher, dg).unwrap();
            let out = reasm.push_datagram(kind, &plain, t0);
            assert!(out.completed_frame.is_none());
            assert!(
                out.nack_requests.is_empty(),
                "trailing chunk #3 has no higher-numbered sibling to trigger gap NACK"
            );
        }
        assert!(reasm.has_inflight());

        // Too early (5ms < 18ms TLP window at 36ms RTT): no premature NACK
        assert!(
            reasm
                .poll_tail_loss_nacks(t0 + Duration::from_millis(5), 36)
                .is_empty()
        );

        // At +20ms (>= 18ms TLP window): emits immediate Tail-Loss Probe NACK for chunk #3 without waiting for frame 78!
        let tlp1 = reasm.poll_tail_loss_nacks(t0 + Duration::from_millis(20), 36);
        assert_eq!(tlp1, vec![(77, vec![3])]);

        // If the first NACK datagram itself was lost on Wi-Fi, 2nd-chance retry fires after
        // RTT-scaled backoff (`36 + 9 + 12 = 57ms` -> fires by +78ms, not prematurely at +62ms).
        assert!(
            reasm
                .poll_tail_loss_nacks(t0 + Duration::from_millis(62), 36)
                .is_empty()
        );
        let tlp2 = reasm.poll_tail_loss_nacks(t0 + Duration::from_millis(78), 36);
        assert_eq!(tlp2, vec![(77, vec![3])]);

        // Deliver RTX chunk #3 and verify zero-loss frame completion
        let rtx_plain = rtx_cache
            .fetch_for_rtx(77, 3, t0 + Duration::from_millis(81))
            .unwrap();
        let rtx_dgram = host_cipher
            .seal_datagram(UDP_PKT_VIDEO_RTX, DIR_HOST_TO_CLIENT, &rtx_plain)
            .unwrap();
        let (rtx_kind, rtx_opened) = open_host_datagram(&client_cipher, &rtx_dgram).unwrap();
        let done = reasm.push_datagram(rtx_kind, &rtx_opened, t0 + Duration::from_millis(82));
        assert!(done.rtx_recovered);
        assert_eq!(done.completed_frame.unwrap(), orig_frame);
        assert!(!reasm.has_inflight());
    }

    #[tokio::test]
    async fn one_way_udp_probe_never_activates_blackhole_until_rx_confirmed() {
        let mux = HostUdpMux::bind_matching(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0)
            .expect("bind loopback HostUdpMux");
        let (key, _, _) = generate_udp_session_key();
        let (handle, _urx) = mux.register_session(&key).expect("register_session");
        let client_cipher = KrpUdpCipher::new(&key).unwrap();
        let cli_sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let host_addr = SocketAddr::new(
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            mux.local_port,
        );

        // 1. Client sends unconfirmed probe (`rx_confirmed = false`): Host MUST echo `PROBE_ACK`
        //    yet keep `handle.is_active() == false` so video never blackholes on asymmetric VPNs!
        let probe0 = seal_client_probe_with_rx_state(&client_cipher, 100, false).unwrap();
        assert_eq!(probe0.len(), UDP_PROBE_WIRE_LEN);
        cli_sock.send_to(&probe0, host_addr).await.unwrap();
        let mut ack_buf = [0u8; 2048];
        let (n, _) = tokio::time::timeout(Duration::from_secs(1), cli_sock.recv_from(&mut ack_buf))
            .await
            .unwrap()
            .unwrap();
        let (kind, plain) = open_host_datagram(&client_cipher, &ack_buf[..n]).unwrap();
        assert_eq!(kind, UDP_PKT_PROBE_ACK);
        assert_eq!(u64::from_le_bytes(plain[..8].try_into().unwrap()), 100);
        assert!(
            !handle.is_active(),
            "one-way unconfirmed UDP probe must NOT hijack TCP video into a UDP blackhole"
        );

        // 2. Once Client confirms it received `PROBE_ACK` (`rx_confirmed = true`), Host activates UDP!
        let probe1 = seal_client_probe_with_rx_state(&client_cipher, 105, true).unwrap();
        cli_sock.send_to(&probe1, host_addr).await.unwrap();
        let (n2, _) = tokio::time::timeout(Duration::from_secs(1), cli_sock.recv_from(&mut ack_buf))
            .await
            .unwrap()
            .unwrap();
        let (kind2, _) = open_host_datagram(&client_cipher, &ack_buf[..n2]).unwrap();
        assert_eq!(kind2, UDP_PKT_PROBE_ACK);
        assert!(handle.is_active(), "bidirectional confirmation must activate HostUdpSessionHandle");
    }

    #[test]
    fn out_of_order_multichunk_wan_frames_complete_rtx_without_false_loss_or_pli() {
        let (key, _, _) = generate_udp_session_key();
        let host_cipher = KrpUdpCipher::new(&key).unwrap();
        let client_cipher = KrpUdpCipher::new(&key).unwrap();

        let t0 = Instant::now();
        let f100: Vec<u8> = (0..(3 * MAX_UDP_VIDEO_CHUNK + 500))
            .map(|i| ((i * 13 + 3) & 0xff) as u8)
            .collect();
        let f101: Vec<u8> = (0..(2 * MAX_UDP_VIDEO_CHUNK + 500))
            .map(|i| ((i * 17 + 5) & 0xff) as u8)
            .collect();
        let f102: Vec<u8> = (0..(MAX_UDP_VIDEO_CHUNK + 500))
            .map(|i| ((i * 23 + 9) & 0xff) as u8)
            .collect();

        let mut rtx_cache = UdpRtxSentCache::new(t0);
        rtx_cache.record_sent_frame(100, Arc::from(f100.as_slice()), t0);
        let d100 = fragment_and_seal_video_frame_with_fec(&host_cipher, 100, &f100, 0).unwrap();
        let d101 = fragment_and_seal_video_frame_with_fec(&host_cipher, 101, &f101, 0).unwrap();
        let d102 = fragment_and_seal_video_frame_with_fec(&host_cipher, 102, &f102, 0).unwrap();
        assert_eq!(d100.len(), 4);
        assert_eq!(d101.len(), 3);
        assert_eq!(d102.len(), 2);

        let mut reasm = UdpVideoReassembler::default();
        // Deliver frame 100 missing chunk #1 -> emits NACK (100, [1])
        let mut nacks = Vec::new();
        for (idx, dg) in d100.iter().enumerate() {
            if idx == 1 {
                continue;
            }
            let (kind, plain) = open_host_datagram(&client_cipher, dg).unwrap();
            let out = reasm.push_datagram(kind, &plain, t0);
            assert!(!out.loss_detected);
            nacks.extend(out.nack_requests);
        }
        assert_eq!(nacks, vec![(100, vec![1])]);

        // At +7ms and +14ms (144 FPS), multi-chunk frames 101 and 102 arrive intact BEFORE 35ms WAN RTX!
        let mut got101 = None;
        for dg in &d101 {
            let (kind, plain) = open_host_datagram(&client_cipher, dg).unwrap();
            let out = reasm.push_datagram(kind, &plain, t0 + Duration::from_millis(7));
            assert!(!out.loss_detected, "young in-flight frame 100 must NOT be evicted by frame 101");
            if let Some(f) = out.completed_frame {
                got101 = Some(f);
            }
        }
        assert_eq!(got101.unwrap(), f101);

        let mut got102 = None;
        for dg in &d102 {
            let (kind, plain) = open_host_datagram(&client_cipher, dg).unwrap();
            let out = reasm.push_datagram(kind, &plain, t0 + Duration::from_millis(14));
            assert!(!out.loss_detected, "young in-flight frame 100 must NOT be evicted by frame 102");
            if let Some(f) = out.completed_frame {
                got102 = Some(f);
            }
        }
        assert_eq!(got102.unwrap(), f102);

        // At +35ms (1 WAN RTT), RTX chunk (100, #1) arrives and completes frame 100 cleanly!
        let rtx_plain = rtx_cache
            .fetch_for_rtx(100, 1, t0 + Duration::from_millis(34))
            .unwrap();
        let rtx_dg = host_cipher
            .seal_datagram(UDP_PKT_VIDEO_RTX, DIR_HOST_TO_CLIENT, &rtx_plain)
            .unwrap();
        let (rtx_kind, rtx_opened) = open_host_datagram(&client_cipher, &rtx_dg).unwrap();
        let done100 = reasm.push_datagram(rtx_kind, &rtx_opened, t0 + Duration::from_millis(35));
        assert!(done100.rtx_recovered);
        assert!(!done100.loss_detected);
        assert_eq!(done100.completed_frame.unwrap(), f100);
        assert_eq!(reasm.last_completed_seq, 102);
        assert!(!reasm.has_inflight());
    }

    #[tokio::test]
    async fn host_udp_mux_migrates_peer_addr_on_authenticated_monotonic_nat_rebind_with_zero_interruption() {
        let mux = HostUdpMux::bind_matching(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0)
            .expect("bind loopback HostUdpMux");
        let (key, _, _) = generate_udp_session_key();
        let (handle, mut inbound_rx) = mux.register_session(&key).expect("register_session");
        let client_cipher = KrpUdpCipher::new(&key).unwrap();
        let host_addr = SocketAddr::new(
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            mux.local_port,
        );

        let sock_old = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr_old = sock_old.local_addr().unwrap();
        let sock_new = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr_new = sock_new.local_addr().unwrap();
        let sock_spoof = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();

        // 1. Activate session from `sock_old` (`seq = 1`).
        let p_init = seal_client_probe_with_rx_state(&client_cipher, 50, true).unwrap();
        sock_old.send_to(&p_init, host_addr).await.unwrap();
        let mut rx_buf = [0u8; 2048];
        let _ = tokio::time::timeout(Duration::from_secs(1), sock_old.recv_from(&mut rx_buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(handle.peer_addr(), Some(addr_old));
        assert!(handle.is_active());

        // Pre-seal `seq = 2` (simulating a delayed packet stuck on the old Wi-Fi queue) BEFORE
        // sealing `seq = 3` (which arrives first over the newly rebound cellular NAT mapping!).
        let delayed_old_pkt = seal_client_input_or_ack(&client_cipher, &[0x01, 0xAA]).unwrap();
        let migrated_new_pkt = seal_client_input_or_ack(&client_cipher, &[0x01, 0xBB]).unwrap();

        // 2. Forged/spoofed datagram from `sock_spoof` MUST be ignored without touching `peer_addr`.
        let mut forged = migrated_new_pkt.clone();
        let last = forged.len() - 1;
        forged[last] ^= 0xFF;
        sock_spoof.send_to(&forged, host_addr).await.unwrap();

        // 3. Authenticated datagram with monotonic `seq = 3 > max_rx_seq` from `sock_new` migrates
        //    `peer_addr` to `addr_new` atomically in 0ms!
        sock_new.send_to(&migrated_new_pkt, host_addr).await.unwrap();
        let got1 = tokio::time::timeout(Duration::from_secs(1), inbound_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got1, vec![0x01, 0xBB]);
        assert_eq!(handle.peer_addr(), Some(addr_new));
        assert!(handle.is_active());

        // 4. Late out-of-order `seq = 2 < max_rx_seq` arriving from `sock_old` is still delivered
        //    within the anti-replay window, yet MUST NOT roll `peer_addr` back to `addr_old`!
        sock_old.send_to(&delayed_old_pkt, host_addr).await.unwrap();
        let got2 = tokio::time::timeout(Duration::from_secs(1), inbound_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got2, vec![0x01, 0xAA]);
        assert_eq!(
            handle.peer_addr(),
            Some(addr_new),
            "out-of-order older packet from previous NAT port must never revert migrated peer_addr"
        );

        // 5. Non-stalled unconfirmed probe (`rx_confirmed = false`) while packets are actively
        //    flowing MUST NOT tear down the live UDP channel!
        let probe_unconfirmed = seal_client_probe_with_rx_state(&client_cipher, 90, false).unwrap();
        sock_new.send_to(&probe_unconfirmed, host_addr).await.unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(1), sock_new.recv_from(&mut rx_buf))
            .await
            .unwrap()
            .unwrap();
        assert!(
            handle.is_active(),
            "background unconfirmed probe on healthy active link must not disrupt KRP-UDP"
        );

        // 6. Subsequent video & audio frames flow straight to `sock_new` with 0ms interruption!
        assert!(handle.try_send_video_frame(1, &[0x10, 1, 2, 3, 4]).await);
        let (vn, _) = tokio::time::timeout(Duration::from_secs(1), sock_new.recv_from(&mut rx_buf))
            .await
            .unwrap()
            .unwrap();
        let (vkind, _) = open_host_datagram(&client_cipher, &rx_buf[..vn]).unwrap();
        assert_eq!(vkind, UDP_PKT_VIDEO_FRAG);

        assert!(handle.try_send_audio_frame(&[0x13, 9, 8, 7]).await);
        let (an, _) = tokio::time::timeout(Duration::from_secs(1), sock_new.recv_from(&mut rx_buf))
            .await
            .unwrap()
            .unwrap();
        let (akind, aplain) = open_host_datagram(&client_cipher, &rx_buf[..an]).unwrap();
        assert_eq!(akind, UDP_PKT_AUDIO_FRAME);
        assert_eq!(aplain, vec![0x13, 9, 8, 7]);
    }

    #[test]
    fn udp_fast_probe_coordinator_protects_live_channel_and_enforces_cooldown() {
        let mut coord =
            UdpFastProbeCoordinator::new(Duration::from_millis(2500), Duration::from_secs(4));
        let t0 = Instant::now();

        // Healthy active channel (`last_rx_age = 120ms < 2500ms`) refuses disruptive rebind
        assert!(!coord.try_begin_probe(true, Duration::from_millis(120), 0xAA01, t0));

        // Stalled or inactive channel starts probe; concurrent trigger while in-flight is deduplicated
        assert!(coord.try_begin_probe(false, Duration::from_secs(3), 0xAA01, t0));
        assert!(!coord.try_begin_probe(
            false,
            Duration::from_secs(3),
            0xAA01,
            t0 + Duration::from_millis(200),
        ));

        // Failed probe enters 4s cooldown unless OS route fingerprint changes
        coord.finish_probe(false, t0 + Duration::from_millis(300));
        assert!(!coord.try_begin_probe(
            false,
            Duration::from_secs(4),
            0xAA01,
            t0 + Duration::from_secs(2),
        ));
        assert!(
            coord.try_begin_probe(
                true,
                Duration::from_millis(50),
                0xBB02,
                t0 + Duration::from_secs(2),
            ),
            "OS NIC fingerprint transition must bypass cooldown immediately"
        );
        coord.finish_probe(true, t0 + Duration::from_millis(2100));
    }

    #[test]
    fn reassembler_accepts_restarted_sequence_after_background_pause_without_dropping_frames() {
        let mut reasm = UdpVideoReassembler::default();
        let t0 = Instant::now();

        let make_single_frag = |seq: u32, marker: u8| -> Vec<u8> {
            let mut plain = Vec::with_capacity(12);
            plain.extend_from_slice(&seq.to_le_bytes());
            plain.extend_from_slice(&0u16.to_le_bytes());
            plain.extend_from_slice(&1u16.to_le_bytes());
            plain.extend_from_slice(&[0xAA, 0xBB, marker, (seq & 0xFF) as u8]);
            plain
        };

        // 1. Advance active foreground stream to high sequence watermark `15_000`
        for seq in [14_998u32, 14_999, 15_000] {
            let pkt = make_single_frag(seq, 1);
            let out = reasm.push_datagram(UDP_PKT_VIDEO_FRAG, &pkt, t0);
            assert_eq!(
                out.completed_frame.as_deref(),
                Some(&[0xAA, 0xBB, 1, (seq & 0xFF) as u8][..])
            );
        }

        // Duplicate of `15_000` during active streaming is still dropped
        let dup = make_single_frag(15_000, 1);
        assert!(
            reasm
                .push_datagram(UDP_PKT_VIDEO_FRAG, &dup, t0 + Duration::from_millis(5))
                .completed_frame
                .is_none()
        );

        // 2. Host restarts stream sequence (`1, 2, 3`) after background UnsubscribeStream -> SubscribeStream
        //    (even before explicit `reset()`, sequence-restart detection MUST accept `seq = 1..=3`!)
        let t_resume = t0 + Duration::from_secs(120);
        for seq in [1u32, 2, 3] {
            let pkt = make_single_frag(seq, 2);
            let out = reasm.push_datagram(UDP_PKT_VIDEO_FRAG, &pkt, t_resume);
            assert_eq!(
                out.completed_frame.as_deref(),
                Some(&[0xAA, 0xBB, 2, seq as u8][..]),
                "restarted post-background sequence {seq} must never be dropped as duplicate of 15000"
            );
        }

        // 3. Explicit `reset()` also resets watermarks cleanly even from small sequences (`seq = 3 -> 1`)
        reasm.reset();
        let pkt1 = make_single_frag(1, 3);
        let out1 = reasm.push_datagram(
            UDP_PKT_VIDEO_FRAG,
            &pkt1,
            t_resume + Duration::from_millis(20),
        );
        assert_eq!(out1.completed_frame.as_deref(), Some(&[0xAA, 0xBB, 3, 1][..]));
    }

    #[tokio::test]
    async fn pmtu_1280_safe_960_chunks_1008_probe_legacy_1120_compat_and_64_nack_cutoff() {
        assert_eq!(MAX_UDP_VIDEO_CHUNK, 960);
        assert_eq!(UDP_PROBE_WIRE_LEN, 1008);

        let (key, _, _) = generate_udp_session_key();
        let host_cipher = KrpUdpCipher::new(&key).unwrap();
        let client_cipher = KrpUdpCipher::new(&key).unwrap();

        // 1. Outbound probes MUST be padded to 1008 bytes total wire length, while legacy 45B probes remain accepted
        let p_full = seal_client_probe(&client_cipher, 1234).unwrap();
        assert_eq!(p_full.len(), 1008);
        let p_state = seal_client_probe_with_rx_state(&client_cipher, 5678, false).unwrap();
        assert_eq!(p_state.len(), 1008);

        let mux = HostUdpMux::bind_matching(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0)
            .expect("bind loopback HostUdpMux");
        let (handle, _urx) = mux.register_session(&key).expect("register_session");
        let cli_sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let host_addr = SocketAddr::new(
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            mux.local_port,
        );
        let legacy_plain = [42, 0, 0, 0, 0, 0, 0, 0, 1u8];
        let legacy_probe = client_cipher
            .seal_datagram(UDP_PKT_PROBE, DIR_CLIENT_TO_HOST, &legacy_plain)
            .unwrap();
        assert_eq!(legacy_probe.len(), 45);
        cli_sock.send_to(&legacy_probe, host_addr).await.unwrap();
        let mut ack_buf = [0u8; 2048];
        let (ack_n, _) = tokio::time::timeout(Duration::from_secs(1), cli_sock.recv_from(&mut ack_buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ack_n, 45);
        assert!(handle.is_active());

        // 2. Outbound video fragments <= 1004B and FEC parity <= 1008B
        let big_frame: Vec<u8> = (0..10_000).map(|i| (i & 0xff) as u8).collect();
        let dgrams =
            fragment_and_seal_video_frame_with_fec(&host_cipher, 9, &big_frame, 4).unwrap();
        assert!(dgrams.iter().all(|d| d.len() <= 1008));

        // 3. Backward compatibility: legacy 1120B fragments + 1120B parity from v0.1.8.0081 host reassemble & FEC-recover cleanly
        let mut reasm = UdpVideoReassembler::default();
        let now = Instant::now();
        let c0 = vec![0xA1u8; 1120];
        let c1 = vec![0xB2u8; 1120];
        let xor_1120: Vec<u8> = c0.iter().zip(&c1).map(|(&a, &b)| a ^ b).collect();
        let len_xor_1120 = (c0.len() as u16) ^ (c1.len() as u16);
        let mut frag0_plain = Vec::with_capacity(8 + 1120);
        frag0_plain.extend_from_slice(&55u32.to_le_bytes());
        frag0_plain.extend_from_slice(&0u16.to_le_bytes());
        frag0_plain.extend_from_slice(&2u16.to_le_bytes());
        frag0_plain.extend_from_slice(&c0);
        assert!(reasm.push_datagram(UDP_PKT_VIDEO_FRAG, &frag0_plain, now).completed_frame.is_none());

        let mut parity_plain = Vec::with_capacity(12 + 1120);
        parity_plain.extend_from_slice(&55u32.to_le_bytes());
        parity_plain.extend_from_slice(&0u16.to_le_bytes());
        parity_plain.extend_from_slice(&2u16.to_le_bytes());
        parity_plain.push(2u8);
        parity_plain.push(0u8);
        parity_plain.extend_from_slice(&len_xor_1120.to_le_bytes());
        parity_plain.extend_from_slice(&xor_1120);
        let recovered = reasm.push_datagram(UDP_PKT_VIDEO_FEC_PARITY, &parity_plain, now);
        assert!(recovered.fec_recovered);
        let mut expected_legacy = c0;
        expected_legacy.extend_from_slice(&c1);
        assert_eq!(recovered.completed_frame.unwrap(), expected_legacy);

        // 4. Relaxed 64-fragment NACK cutoff: 40 missing fragments (> 24, <= 64) STILL emit TLP NACKs
        let mut hdr = Vec::with_capacity(16);
        hdr.extend_from_slice(&88u32.to_le_bytes());
        hdr.extend_from_slice(&0u16.to_le_bytes());
        hdr.extend_from_slice(&41u16.to_le_bytes());
        hdr.extend_from_slice(&[1, 2, 3, 4]);
        let _ = reasm.push_datagram(UDP_PKT_VIDEO_FRAG, &hdr, now);
        let tlp_nacks = reasm.poll_tail_loss_nacks(now + Duration::from_millis(30), 28);
        assert!(!tlp_nacks.is_empty(), "40 missing fragments (<= 64) must emit TLP NACKs");
    }

    #[test]
    fn host_udp_punch_skips_tcp_addrs_and_only_expands_indicated_stride() {
        let single_wan = vec![
            "203.0.113.10:55000".to_owned(),       // plain TCP candidate -> must be ignored
            "udp://203.0.113.10:40000".to_owned(), // single WAN UDP port -> exact only, no flood spray
            "udp://192.168.1.20:40001".to_owned(), // LAN UDP -> exact only
        ];
        let t1 = collect_host_udp_punch_targets(&single_wan, false);
        assert_eq!(
            t1,
            vec![
                "203.0.113.10:40000".parse().unwrap(),
                "192.168.1.20:40001".parse().unwrap(),
            ]
        );

        let stride_wan = vec![
            "203.0.113.10:55000".to_owned(),
            "udp://203.0.113.10:40000".to_owned(),
            "udp://203.0.113.10:40002".to_owned(),
        ];
        let t2 = collect_host_udp_punch_targets(&stride_wan, false);
        assert_eq!(t2[0], "203.0.113.10:40000".parse().unwrap());
        assert_eq!(t2[1], "203.0.113.10:40002".parse().unwrap());
        assert!(t2.contains(&"203.0.113.10:40001".parse().unwrap()));
        assert!(!t2.contains(&"203.0.113.10:55000".parse().unwrap()));
    }

    #[test]
    fn host_udp_punch_expands_negative_and_explicit_strides() {
        let wan_only = vec!["udp://203.0.113.10:40020".to_owned()];
        let hint = PeerNatHint {
            behavior: crate::preflight::NatBehaviorKind::SymmetricEasyDec,
            stride: -4,
            hairpin: crate::preflight::HairpinSupport::Unknown,
        };
        let targets = collect_host_udp_punch_targets_with_hint(&wan_only, false, Some(hint));
        assert_eq!(targets[0], "203.0.113.10:40020".parse().unwrap());
        assert!(targets.contains(&"203.0.113.10:40016".parse().unwrap()));
        assert!(targets.contains(&"203.0.113.10:40012".parse().unwrap()));
    }

    #[tokio::test]
    async fn outbound_client_stream_unregister_does_not_clobber_newer_registration() {
        let (mux, _accept_rx) = HostUdpMux::bind_matching_with_streams(
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            0,
        )
        .expect("bind HostUdpMux on loopback");
        let peer_sock = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind peer udp");
        let peer_addr = peer_sock.local_addr().expect("peer local addr");
        let mux_addr = SocketAddr::new(
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            mux.local_port,
        );

        let (reg_a, mut rx_a) = mux.register_outbound_client_stream(peer_addr);
        let (reg_b, mut rx_b) = mux.register_outbound_client_stream(peer_addr);
        assert_ne!(reg_a, reg_b);

        // Stale cleanup of stream A must NOT remove stream B for the same peer SocketAddr.
        mux.unregister_outbound_client_stream(peer_addr, reg_a);

        // Build a synthetic KRP-UDP non-stream packet (e.g., UDP_PKT_PROBE_ACK = 0x02) from peer_sock.
        let mut dgram = vec![0u8; 24];
        dgram[0..2].copy_from_slice(&KRP_UDP_MAGIC);
        dgram[2] = UDP_PKT_PROBE_ACK;
        peer_sock
            .send_to(&dgram, mux_addr)
            .expect("send synthetic datagram to mux");

        let received = tokio::time::timeout(Duration::from_secs(1), rx_b.recv())
            .await
            .expect("stream B recv timed out")
            .expect("stream B channel closed unexpectedly");
        assert_eq!(received, dgram);
        assert!(rx_a.try_recv().is_err());

        // Unregistering with the matching reg_b cleans up the slot cleanly.
        mux.unregister_outbound_client_stream(peer_addr, reg_b);
        assert!(
            mux.outbound_client_streams
                .lock()
                .expect("lock")
                .is_empty()
        );
    }

    #[test]
    fn rtt_aware_lan_pacing_gates_5ms_burst_on_srtt_under_15ms() {
        let (_, budget_low_rtt) = compute_udp_pacing_params(true, 4, 24_000_000, 150);
        assert_eq!(budget_low_rtt, Duration::from_millis(5));

        let (pace_hi_rtt, budget_hi_rtt) = compute_udp_pacing_params(true, 38, 12_000_000, 150);
        assert!(
            budget_hi_rtt >= Duration::from_millis(25) && budget_hi_rtt <= Duration::from_millis(45),
            "38ms RTT LAN must use smooth WAN-style pacing (25..=45ms), got {budget_hi_rtt:?}"
        );
        assert!(pace_hi_rtt >= 250);

        // On Linux with default `wmem_max=212992`, a 220 KiB burst (> actual_udp_sndbuf/2) on
        // a clean `<15ms` LAN engages high-speed micro-pacing capped at `10ms` (rather than WAN
        // `25..=45ms`) so 4K60 fits inside a single 16.6ms frame interval.
        let (pace_sndbuf, budget_sndbuf) =
            compute_udp_pacing_params_for_sndbuf(true, 2, 24_000_000, 200, 220 * 1024, 212_992);
        assert_eq!(budget_sndbuf, Duration::from_millis(10));
        assert!(pace_sndbuf >= 250);

        // Clean `<10ms` LAN with default Linux sndbuf uses tighter budget than `38ms` LAN or WAN.
        let (_, budget_10ms_lan) =
            compute_udp_pacing_params_for_sndbuf(true, 8, 24_000_000, 200, 220 * 1024, 212_992);
        assert_eq!(budget_10ms_lan, Duration::from_millis(10));
        let (_, budget_wan_sndbuf) =
            compute_udp_pacing_params_for_sndbuf(false, 2, 24_000_000, 200, 220 * 1024, 212_992);
        assert!(budget_wan_sndbuf >= Duration::from_millis(25));

        // 12 Mbps WAN/Tailscale stream paces near 1.08x target (12.96 Mbps -> ~3.73ms per 6-dgram burst)
        // instead of clamping at 900us and blasting at >140 Mbps.
        let (pace_wan_12m, budget_wan_12m) =
            compute_udp_pacing_params_for_sndbuf(false, 35, 12_000_000, 260, 260 * 1024, 212_992);
        assert!(
            (3_400..=4_100).contains(&pace_wan_12m),
            "expected ~3733us pacing interval for 12 Mbps WAN stream, got {pace_wan_12m}us"
        );
        assert!(
            budget_wan_12m >= Duration::from_millis(45)
                && budget_wan_12m <= Duration::from_millis(300),
            "expected WAN pacing budget scaled up to <=300ms, got {budget_wan_12m:?}"
        );

        // Unmeasured `srtt_ms == 0` (Frame 0/1 IDR on EasyTier/LAN/Wi-Fi) must NOT be treated
        // as a verified low-RTT LAN peer and must engage smooth WAN pacing instead of bursting.
        assert!(!is_verified_low_rtt_lan_peer(false, "127.0.0.1:48010", 0));
        assert!(is_verified_low_rtt_lan_peer(false, "127.0.0.1:48010", 4));
        assert!(is_verified_low_rtt_lan_peer(false, "host.local:48010", 4));
        assert!(!is_verified_low_rtt_lan_peer(false, "127.0.0.1:48010", 15));
        assert!(!is_verified_low_rtt_lan_peer(true, "127.0.0.1:48010", 4));
        assert!(!is_verified_low_rtt_lan_peer(false, "203.0.113.10:48010", 4));
        let (_, budget_unmeasured_srtt) =
            compute_udp_pacing_params_for_sndbuf_with_loss(true, 0, 12_000_000, 150, 180 * 1024, 212_992, false);
        assert!(
            budget_unmeasured_srtt >= Duration::from_millis(25),
            "srtt_ms == 0 must use smooth WAN-style pacing (>= 25ms), got {budget_unmeasured_srtt:?}"
        );
    }

    #[test]
    fn rtt_aware_lan_pacing_smooths_elevated_rtt_tun_bursts() {
        // Elevated-RTT SameLan (`srtt_ms = 16` / `23`, typical of Android/userspace TUN forwarding
        // or jittery Wi-Fi) must pace 8-dgram bursts cleanly at 24..=64 Mbps (>= 1ms per stride)
        // instead of clamping at 900us and blasting 32+ datagrams back-to-back into a TUN queue.
        let stride_16 = compute_udp_pacing_stride(true, 16, false, false);
        assert_eq!(stride_16, 8);
        let (pace_16_12m, budget_16_12m) = compute_udp_pacing_params(true, 16, 12_000_000, 80);
        assert!(
            (2_500..=2_800).contains(&pace_16_12m),
            "16ms LAN at 12 Mbps should pace ~2688us/8dgrams (~24 Mbps), got {pace_16_12m}us"
        );
        assert!(budget_16_12m >= Duration::from_millis(25));

        let (pace_23_24m, budget_23_24m) = compute_udp_pacing_params(true, 23, 24_000_000, 120);
        assert!(
            (1_650..=1_950).contains(&pace_23_24m),
            "23ms LAN at 24 Mbps should pace ~1792us/8dgrams (~36 Mbps), got {pace_23_24m}us"
        );
        assert!(budget_23_24m >= Duration::from_millis(25));

        // Even at high target bitrate (48 Mbps), elevated-RTT LAN stays capped at 64 Mbps (>= 1ms/stride)
        // so every 8-datagram burst actually yields/sleeps.
        let (pace_23_48m, _) = compute_udp_pacing_params(true, 23, 48_000_000, 120);
        assert!(
            (1_000..=1_100).contains(&pace_23_48m),
            "23ms LAN at 48 Mbps should stay bounded near 1008us/8dgrams (64 Mbps), got {pace_23_48m}us"
        );

        // Clean low-RTT LAN (`srtt_ms < 10`) stays 100% unchanged on the fast 16-dgram / 5ms path.
        assert_eq!(compute_udp_pacing_stride(true, 4, false, false), 16);
        assert_eq!(compute_udp_pacing_stride(true, 4, true, false), 32);
    }

    #[test]
    fn udp_weak_and_clear_media_modes_preserve_control_aead_and_block_relay_downgrade() {
        let (key, _sid, _) = generate_udp_session_key();
        let relay_cipher =
            KrpUdpCipher::new_with_mode(&key, kuku_proto::DirectCipherMode::None, true).unwrap();
        assert_eq!(
            relay_cipher.direct_cipher_mode(),
            kuku_proto::DirectCipherMode::Full
        );
        assert!(relay_cipher
            .set_direct_cipher_mode(kuku_proto::DirectCipherMode::Weak)
            .is_err());

        // Direct Weak mode: media uses b"KW" with 1-block 64B encrypted prefix + raw tail,
        // while C2H control/input ALWAYS stays b"KU" full AEAD.
        let host_tx =
            KrpUdpCipher::new_with_mode(&key, kuku_proto::DirectCipherMode::Weak, false).unwrap();
        let ctrl_rx =
            KrpUdpCipher::new_with_mode(&key, kuku_proto::DirectCipherMode::Weak, false).unwrap();
        let media_plain: Vec<u8> = (0..320u16).map(|i| (i & 0xFF) as u8).collect();
        let mut kw_pkt = host_tx
            .seal_media_datagram(UDP_PKT_VIDEO_FRAG, DIR_HOST_TO_CLIENT, &media_plain)
            .unwrap();
        assert_eq!(&kw_pkt[0..2], &KRP_UDP_WEAK_MAGIC);
        // Prefix [22..86] is encrypted; tail [22+64+16..] is raw unencrypted tail!
        assert_ne!(&kw_pkt[22..86], &media_plain[..64]);
        assert_eq!(&kw_pkt[22 + 64 + 16..], &media_plain[64..]);
        // Relay-locked receiver MUST drop b"KW"!
        assert!(relay_cipher
            .open_datagram_in_place(DIR_HOST_TO_CLIENT, &mut kw_pkt.clone())
            .is_none());
        let (kind, opened) = ctrl_rx
            .open_datagram_in_place(DIR_HOST_TO_CLIENT, &mut kw_pkt)
            .unwrap();
        assert_eq!(kind, UDP_PKT_VIDEO_FRAG);
        assert_eq!(opened, media_plain.as_slice());

        // C2H control packet even on Weak/None cipher MUST emit b"KU" full AEAD.
        let ctrl_input = ctrl_rx
            .seal_media_datagram(UDP_PKT_CTRL_INPUT, DIR_CLIENT_TO_HOST, &[1, 2, 3, 4])
            .unwrap();
        assert_eq!(&ctrl_input[0..2], &KRP_UDP_MAGIC);

        // Direct None mode: media uses b"KC" (20B header + 0 tag), rejected by Weak/Full receivers.
        host_tx
            .set_direct_cipher_mode(kuku_proto::DirectCipherMode::None)
            .unwrap();
        let mut kc_pkt = host_tx
            .seal_media_datagram(UDP_PKT_VIDEO_FRAG, DIR_HOST_TO_CLIENT, &media_plain)
            .unwrap();
        assert_eq!(&kc_pkt[0..2], &KRP_UDP_CLEAR_MAGIC);
        assert_eq!(kc_pkt.len(), 20 + media_plain.len());
        assert!(ctrl_rx
            .open_datagram_in_place(DIR_HOST_TO_CLIENT, &mut kc_pkt.clone())
            .is_none());
        ctrl_rx
            .set_direct_cipher_mode(kuku_proto::DirectCipherMode::None)
            .unwrap();
        let (kind2, opened2) = ctrl_rx
            .open_datagram_in_place(DIR_HOST_TO_CLIENT, &mut kc_pkt)
            .unwrap();
        assert_eq!(kind2, UDP_PKT_VIDEO_FRAG);
        assert_eq!(opened2, media_plain.as_slice());
    }

    #[test]
    fn udp_weak_and_clear_rx_shift_and_isolated_bounded_replay_guard() {
        let (key, _sid, _) = generate_udp_session_key();
        let host_tx =
            KrpUdpCipher::new_with_mode(&key, kuku_proto::DirectCipherMode::Weak, false).unwrap();
        let ctrl_rx =
            KrpUdpCipher::new_with_mode(&key, kuku_proto::DirectCipherMode::Weak, false).unwrap();

        // Test b"KW" in-place prefix shift for <64B, ==64B, and >64B payloads + auth tier flag.
        for sz in [17usize, 64usize, 180usize] {
            let payload: Vec<u8> = (0..sz).map(|i| ((i * 7 + 3) & 0xFF) as u8).collect();
            let mut pkt = host_tx
                .seal_media_datagram(UDP_PKT_VIDEO_FRAG, DIR_HOST_TO_CLIENT, &payload)
                .unwrap();
            assert_eq!(&pkt[0..2], &KRP_UDP_WEAK_MAGIC);
            let (kind, plain, is_auth) =
                open_host_datagram_in_place_with_auth(&ctrl_rx, &mut pkt).unwrap();
            assert_eq!(kind, UDP_PKT_VIDEO_FRAG);
            assert!(is_auth);
            assert_eq!(plain, payload.as_slice());
        }

        // Also test C2H b"KU" full auth tier reporting and direct None clear auth tier reporting.
        host_tx
            .set_direct_cipher_mode(kuku_proto::DirectCipherMode::None)
            .unwrap();
        ctrl_rx
            .set_direct_cipher_mode(kuku_proto::DirectCipherMode::None)
            .unwrap();
        let mut kc1 = host_tx
            .seal_media_datagram(UDP_PKT_VIDEO_FRAG, DIR_HOST_TO_CLIENT, &[9, 8, 7, 6])
            .unwrap();
        let (_, plain1, is_auth1) =
            open_host_datagram_in_place_with_auth(&ctrl_rx, &mut kc1).unwrap();
        assert!(!is_auth1);
        assert_eq!(plain1, &[9, 8, 7, 6]);

        // Spoofed b"KC" packet with huge forward seq jump (> MAX_CLEAR_UDP_FORWARD_JUMP = 65_536)
        // MUST be rejected and MUST NOT poison subsequent b"KC" or b"KU" packets.
        let mut spoofed = host_tx
            .seal_media_datagram(UDP_PKT_VIDEO_FRAG, DIR_HOST_TO_CLIENT, &[1, 2, 3, 4])
            .unwrap();
        let cur_seq = u64::from_le_bytes(spoofed[12..20].try_into().unwrap());
        spoofed[12..20].copy_from_slice(&(cur_seq + 100_000).to_le_bytes());
        assert!(open_host_datagram_in_place_with_auth(&ctrl_rx, &mut spoofed).is_none());

        // Bounded jump (<= 65_536) is accepted, and an authentic b"KU" packet still passes cleanly.
        let mut bounded = host_tx
            .seal_media_datagram(UDP_PKT_VIDEO_FRAG, DIR_HOST_TO_CLIENT, &[5, 6, 7, 8])
            .unwrap();
        bounded[12..20].copy_from_slice(&(cur_seq + 1000).to_le_bytes());
        let (_, plain_b, is_auth_b) =
            open_host_datagram_in_place_with_auth(&ctrl_rx, &mut bounded).unwrap();
        assert!(!is_auth_b);
        assert_eq!(plain_b, &[5, 6, 7, 8]);

        let mut ku_pkt = host_tx
            .seal_media_datagram(UDP_PKT_CTRL_INPUT, DIR_HOST_TO_CLIENT, &[0xCA, 0xFE])
            .unwrap();
        assert_eq!(&ku_pkt[0..2], &KRP_UDP_MAGIC);
        let (kind_ku, plain_ku, is_auth_ku) =
            open_host_datagram_in_place_with_auth(&ctrl_rx, &mut ku_pkt).unwrap();
        assert_eq!(kind_ku, UDP_PKT_CTRL_INPUT);
        assert!(is_auth_ku);
        assert_eq!(plain_ku, &[0xCA, 0xFE]);
    }

    #[test]
    fn lan_pacing_fast_path_tolerates_decode_rtt_and_keeps_confirmed_probe_compact() {
        // Routed-campus LAN with 22ms RTT must engage smooth pacing (>=25ms budget) instead of 5ms bursts.
        let (_, budget_22ms) = compute_udp_pacing_params(true, 22, 24_000_000, 150);
        assert!(
            budget_22ms >= Duration::from_millis(25),
            "22ms routed LAN must not use 5ms burst budget, got {budget_22ms:?}"
        );
        // Clean <=5ms wired LAN and small (<=64 dgrams) 6..=9ms Wi-Fi frames stay in the 5ms fast path,
        // while giant (>64 dgrams) 6..=9ms Wi-Fi IDRs pace smoothly over 12ms at 64 Mbps.
        let (_, budget_4ms) = compute_udp_pacing_params(true, 4, 24_000_000, 150);
        assert_eq!(budget_4ms, Duration::from_millis(5));
        let (_, budget_8ms_small) = compute_udp_pacing_params(true, 8, 24_000_000, 48);
        assert_eq!(budget_8ms_small, Duration::from_millis(5));
        let (_, budget_8ms_giant) = compute_udp_pacing_params(true, 8, 24_000_000, 150);
        assert_eq!(budget_8ms_giant, Duration::from_millis(12));

        // Initial unconfirmed PMTU probe keeps full UDP_PROBE_PLAIN_LEN echo; confirmed keepalive is 16B
        let mut probe_unconfirmed = vec![0u8; UDP_PROBE_PLAIN_LEN];
        probe_unconfirmed[8] = 0;
        assert_eq!(select_probe_ack_payload(&probe_unconfirmed).len(), UDP_PROBE_PLAIN_LEN);
        let mut probe_confirmed = vec![0u8; UDP_PROBE_PLAIN_LEN];
        probe_confirmed[8] = 1;
        assert_eq!(select_probe_ack_payload(&probe_confirmed).len(), 16);

        // Out-of-order legacy absolute pure-hover mouse packet is dropped, while clicks & newest stay
        let mut hover_pkt = [0u8; 11];
        hover_pkt[0] = kuku_proto::OP_INPUT_POINTER_MOUSE;
        assert!(should_drop_out_of_order_udp_ctrl(false, &hover_pkt));
        assert!(!should_drop_out_of_order_udp_ctrl(true, &hover_pkt));
        let mut click_pkt = hover_pkt;
        click_pkt[2] = 0x01;
        assert!(!should_drop_out_of_order_udp_ctrl(false, &click_pkt));
        let mut rel_pkt = hover_pkt;
        rel_pkt[1] = 1;
        assert!(!should_drop_out_of_order_udp_ctrl(false, &rel_pkt));

        // Dedicated hover sequence gate (`#101`): interleaved OP_VIDEO_ACK bursts never drop newer hover.
        let hover_seq = AtomicU64::new(u64::MAX);
        assert!(accept_hover_udp_seq(&hover_seq, 10));
        assert!(!accept_hover_udp_seq(&hover_seq, 10));
        assert!(!accept_hover_udp_seq(&hover_seq, 9));
        // Even if global wire_seq jumped to 500 via OP_VIDEO_ACK, hover seq 11 is accepted.
        assert!(accept_hover_udp_seq(&hover_seq, 11));

        // WAN pacing budget scales proportionally up to 300ms for large IDR bursts (`fb_23221c62`).
        let (_, wan_budget_large) = compute_udp_pacing_params(false, 45, 16_000_000, 240);
        assert!(
            wan_budget_large > Duration::from_millis(65)
                && wan_budget_large <= Duration::from_millis(300),
            "expected WAN IDR pacing budget in (65ms..=300ms), got {wan_budget_large:?}"
        );

        // Controller microphone uplink travels via UDP_PKT_CTRL_INPUT, which MUST stay Full AEAD b"KU".
        assert!(!is_udp_bulk_media_kind(UDP_PKT_CTRL_INPUT));
        assert!(is_udp_bulk_media_kind(UDP_PKT_AUDIO_FRAME));
    }

    #[test]
    fn high_rtt_udp_tlp_and_ooo_grace_scale_with_rtt() {
        assert_eq!(tlp_retry_delay_ms(5), 35);
        assert_eq!(tlp_retry_delay_ms(50), 74);
        assert_eq!(tlp_retry_delay_ms(100), 137);
        assert_eq!(tlp_retry_delay_ms(180), 180);

        assert_eq!(ooo_recovery_grace_ms(5), 220);
        assert_eq!(ooo_recovery_grace_ms(50), 220);
        assert_eq!(ooo_recovery_grace_ms(100), 260);
        assert_eq!(ooo_recovery_grace_ms(180), 420);

        assert_eq!(tlp_max_age_ms(5), 360);
        assert_eq!(tlp_max_age_ms(50), 360);
        assert_eq!(tlp_max_age_ms(100), 480);
        assert_eq!(tlp_max_age_ms(180), 600);
    }

    #[test]
    fn wan_udp_cache_ttl_exceeds_keepalive_and_invalidates_on_nic_change() {
        let non_empty = vec!["udp://203.0.113.10:45678".to_owned()];
        let forced_ttl = wan_udp_cache_ttl(&non_empty, true, 111, 111).unwrap();
        assert_eq!(forced_ttl, Duration::from_millis(1_500));
        assert_eq!(
            wan_udp_cache_ttl(&[], true, 111, 111),
            Some(Duration::from_millis(1_500))
        );
        let normal_ttl = wan_udp_cache_ttl(&non_empty, false, 111, 111).unwrap();
        assert_eq!(normal_ttl, Duration::from_secs(24));
        assert!(
            normal_ttl > HOST_WAN_UDP_KEEPALIVE_INTERVAL,
            "normal WAN UDP cache TTL ({normal_ttl:?}) must exceed keepalive interval ({HOST_WAN_UDP_KEEPALIVE_INTERVAL:?})"
        );
        assert_eq!(
            wan_udp_cache_ttl(&[], false, 111, 111),
            Some(Duration::from_secs(5))
        );
        assert_eq!(wan_udp_cache_ttl(&non_empty, true, 111, 222), None);
        assert_eq!(wan_udp_cache_ttl(&non_empty, false, 111, 222), None);
    }

    #[test]
    fn host_birthday_slot_enforces_per_ip_cooldown_concurrency_and_map_cap() {
        let mut map = HashMap::new();
        let active = std::sync::atomic::AtomicUsize::new(0);
        let t0 = Instant::now();
        let ip_a: std::net::IpAddr = "198.51.100.1".parse().unwrap();
        let ip_b: std::net::IpAddr = "198.51.100.2".parse().unwrap();
        let ip_c: std::net::IpAddr = "198.51.100.3".parse().unwrap();

        // First IP acquires slot 1.
        assert!(try_acquire_host_birthday_slot(ip_a, t0, &mut map, &active));
        assert_eq!(active.load(Ordering::Acquire), 1);

        // Same IP blocked within 2.5s cooldown.
        assert!(!try_acquire_host_birthday_slot(
            ip_a,
            t0 + Duration::from_millis(2_499),
            &mut map,
            &active
        ));
        assert_eq!(active.load(Ordering::Acquire), 1);

        // Different IP allowed simultaneously (slot 2).
        assert!(try_acquire_host_birthday_slot(ip_b, t0, &mut map, &active));
        assert_eq!(active.load(Ordering::Acquire), 2);

        // Third concurrent IP rejected by max concurrency cap of 2 without stamping cooldown.
        assert!(!try_acquire_host_birthday_slot(ip_c, t0, &mut map, &active));
        assert!(!map.contains_key(&ip_c));

        // Releasing one slot allows ip_c immediately.
        active.fetch_sub(1, Ordering::AcqRel);
        assert!(try_acquire_host_birthday_slot(ip_c, t0, &mut map, &active));
        assert_eq!(active.load(Ordering::Acquire), 2);

        // After 2.5s cooldown and releasing a slot, ip_a can re-acquire.
        active.fetch_sub(1, Ordering::AcqRel);
        assert!(try_acquire_host_birthday_slot(
            ip_a,
            t0 + Duration::from_millis(2_500),
            &mut map,
            &active
        ));

        // Map stays bounded at <= 64 entries under many distinct IPs.
        let mut bounded_map = HashMap::new();
        let bounded_active = std::sync::atomic::AtomicUsize::new(0);
        for i in 0..80u8 {
            let ip = std::net::IpAddr::V4(std::net::Ipv4Addr::new(203, 0, 113, i + 1));
            bounded_active.store(0, Ordering::Release);
            assert!(try_acquire_host_birthday_slot(
                ip,
                t0 + Duration::from_millis(u64::from(i) * 10),
                &mut bounded_map,
                &bounded_active
            ));
            assert!(bounded_map.len() <= HOST_BIRTHDAY_MAP_CAP);
        }
        assert_eq!(bounded_map.len(), HOST_BIRTHDAY_MAP_CAP);
        let oldest_evicted: std::net::IpAddr = "203.0.113.1".parse().unwrap();
        let newest_kept: std::net::IpAddr = "203.0.113.80".parse().unwrap();
        assert!(!bounded_map.contains_key(&oldest_evicted));
        assert!(bounded_map.contains_key(&newest_kept));
    }

    #[test]
    fn loss_gated_adaptive_fec_zero_overhead_on_delta_and_light_on_large_idr() {
        let delta_len = MAX_UDP_VIDEO_CHUNK * 10;
        let large_idr_len = MAX_UDP_VIDEO_CHUNK * 28;
        let just_below_idr_len = MAX_UDP_VIDEO_CHUNK * 28 - 1;

        // Zero measured loss (fec_group_size == 0) on WAN: 0% for deltas, 10 for >= 28-chunk IDR.
        assert_eq!(
            compute_effective_fec_group_size(false, true, false, delta_len, 0),
            0
        );
        assert_eq!(
            compute_effective_fec_group_size(false, true, false, just_below_idr_len, 0),
            0
        );
        assert_eq!(
            compute_effective_fec_group_size(false, true, false, large_idr_len, 0),
            10
        );

        // Clean low-RTT LAN stays untouched at 0.
        assert_eq!(
            compute_effective_fec_group_size(false, true, true, large_idr_len, 0),
            0
        );

        // Measured loss path (fec_group_size >= 2) unchanged.
        assert_eq!(
            compute_effective_fec_group_size(false, true, false, delta_len, 8),
            8
        );
        assert_eq!(
            compute_effective_fec_group_size(false, true, false, large_idr_len, 8),
            4
        );
        assert_eq!(
            compute_effective_fec_group_size(false, true, false, large_idr_len, 3),
            3
        );
        assert_eq!(
            compute_effective_fec_group_size(true, true, false, large_idr_len, 4),
            8
        );
        assert_eq!(
            compute_effective_fec_group_size(true, true, false, large_idr_len, 0),
            0
        );
    }

    #[test]
    fn wan_pacing_uses_108x_up_to_16mbps_and_125x_above() {
        let burst_bits = 6u64 * (UDP_PROBE_WIRE_LEN as u64) * 8;
        let (pace_10m, _) = compute_udp_pacing_params_for_sndbuf_with_loss(
            false,
            30,
            10_000_000,
            120,
            120 * UDP_PROBE_WIRE_LEN,
            212_992,
            false,
        );
        let expected_10m = ((burst_bits * 1_000_000) / 10_800_000).clamp(200, 8_000);
        assert_eq!(pace_10m, expected_10m);

        let (pace_16m, _) = compute_udp_pacing_params_for_sndbuf_with_loss(
            false,
            30,
            16_000_000,
            120,
            120 * UDP_PROBE_WIRE_LEN,
            212_992,
            false,
        );
        let expected_16m = ((burst_bits * 1_000_000) / 17_280_000).clamp(200, 8_000);
        assert_eq!(pace_16m, expected_16m);

        let (pace_20m, _) = compute_udp_pacing_params_for_sndbuf_with_loss(
            false,
            30,
            20_000_000,
            120,
            120 * UDP_PROBE_WIRE_LEN,
            212_992,
            false,
        );
        let expected_20m = ((burst_bits * 1_000_000) / 25_000_000).clamp(200, 8_000);
        assert_eq!(pace_20m, expected_20m);
        assert!(pace_16m > pace_20m);
    }

    #[test]
    fn punch_echo_registry_validates_tokens_legacy_ip_expiry_and_rate_limit() {
        let mut reg = PunchEchoRegistry::default();
        let t0 = Instant::now();
        let peer_a: SocketAddr = "198.51.100.10:40000".parse().unwrap();
        let peer_a_alt_port: SocketAddr = "198.51.100.10:40001".parse().unwrap();
        let peer_b: SocketAddr = "198.51.100.11:40001".parse().unwrap();
        let peer_legacy: SocketAddr = "198.51.100.20:41000".parse().unwrap();
        let peer_unknown: SocketAddr = "198.51.100.99:40002".parse().unwrap();

        // Unknown token/IP rejected.
        assert!(!reg.allow_echo(peer_unknown, 0xABCD, t0));
        assert!(!reg.allow_echo(peer_unknown, 0, t0));

        // Token-authenticated punch MUST NOT open the legacy `token == 0` IP hole.
        reg.register_punch(0x1122_3344_5566_7788, [peer_a.ip()], t0);
        assert!(!reg.allow_echo(peer_a, 0, t0));
        // Wrong non-zero token rejected even from punched IP.
        assert!(!reg.allow_echo(peer_a, 0x9999, t0));
        // Matching token works even from a different peer IP (symmetric NAT shift).
        assert!(reg.allow_echo(peer_b, 0x1122_3344_5566_7788, t0));
        // Source-port cycling from same IP is still rate-limited within < 25ms.
        assert!(reg.allow_echo(peer_a, 0x1122_3344_5566_7788, t0));
        assert!(!reg.allow_echo(
            peer_a_alt_port,
            0x1122_3344_5566_7788,
            t0 + Duration::from_millis(10)
        ));
        assert!(!reg.allow_echo(
            peer_a_alt_port,
            0x1122_3344_5566_7788,
            t0 + Duration::from_millis(24)
        ));
        assert!(reg.allow_echo(
            peer_a_alt_port,
            0x1122_3344_5566_7788,
            t0 + Duration::from_millis(25)
        ));

        // Explicit legacy `token == 0` punch authorizes that IP only.
        reg.register_punch(0, [peer_legacy.ip()], t0);
        assert!(reg.allow_echo(peer_legacy, 0, t0));
        assert!(!reg.allow_echo(peer_unknown, 0, t0));
        assert!(!reg.allow_echo(peer_legacy, 0, t0 + Duration::from_millis(24)));
        assert!(reg.allow_echo(peer_legacy, 0, t0 + Duration::from_millis(25)));

        // Capacity saturation rejects new echoes instead of evicting unexpired rate-limit entries.
        let mut sat = PunchEchoRegistry::default();
        let t_sat = t0 + Duration::from_secs(1);
        sat.register_punch(0xCAFE, [], t_sat);
        for i in 0..PUNCH_ECHO_CAP {
            let sa = SocketAddr::from(([198, 51, 100, (i as u8) + 1], 50000));
            assert!(sat.allow_echo(sa, 0xCAFE, t_sat));
        }
        let overflow: SocketAddr = "203.0.113.200:50000".parse().unwrap();
        assert!(!sat.allow_echo(overflow, 0xCAFE, t_sat + Duration::from_millis(10)));
        assert!(sat.allow_echo(overflow, 0xCAFE, t_sat + Duration::from_millis(25)));

        // Expiry after 12s TTL.
        assert!(!reg.allow_echo(peer_legacy, 0, t0 + Duration::from_secs(12)));
        assert!(!reg.allow_echo(
            peer_b,
            0x1122_3344_5566_7788,
            t0 + Duration::from_secs(12)
        ));
    }

    #[test]
    fn cap_birthday_role1_sockets_respects_nofile_headroom() {
        assert_eq!(cap_birthday_role1_sockets_for_nofile(96, Some(128)), 0);
        assert_eq!(cap_birthday_role1_sockets_for_nofile(96, Some(256)), 32);
        assert_eq!(cap_birthday_role1_sockets_for_nofile(160, Some(512)), 64);
        assert_eq!(cap_birthday_role1_sockets_for_nofile(96, Some(1024)), 96);
        assert_eq!(cap_birthday_role1_sockets_for_nofile(160, Some(1024)), 160);
        assert_eq!(cap_birthday_role1_sockets_for_nofile(160, None), 160);
    }

    #[test]
    fn lan_loss_active_backs_off_from_400mbps_burst_pacing() {
        let (pace_clean, budget_clean) = compute_udp_pacing_params_for_sndbuf_with_loss(
            true,
            2,
            24_000_000,
            200,
            220 * 1024,
            212_992,
            false,
        );
        let (pace_loss, budget_loss) = compute_udp_pacing_params_for_sndbuf_with_loss(
            true,
            2,
            24_000_000,
            200,
            220 * 1024,
            212_992,
            true,
        );
        assert_eq!(budget_clean, Duration::from_millis(10));
        assert_eq!(budget_loss, Duration::from_millis(25));
        assert!(
            pace_loss > pace_clean,
            "loss-active campus LAN pacing must slow down burst cadence (clean={pace_clean}us, loss={pace_loss}us)"
        );
        assert!((1_500..=4_500).contains(&pace_loss));

        // Non-loss path delegates identically
        let (pace_legacy, budget_legacy) = compute_udp_pacing_params_for_sndbuf(
            true,
            2,
            24_000_000,
            200,
            220 * 1024,
            212_992,
        );
        assert_eq!((pace_legacy, budget_legacy), (pace_clean, budget_clean));
    }

    #[test]
    fn lan_loss_active_smooth_pacing_at_9ms_and_16ms_and_fec_preservation() {
        // When LAN loss is active (`lan_loss_active == true`), both 9ms and 16ms LAN links MUST
        // pace smoothly at 1.25x target clamped to 16..40 Mbps with a real 25ms budget (stride=8).
        for srtt_ms in [9u32, 16u32] {
            assert_eq!(compute_udp_pacing_stride(true, srtt_ms, false, true), 8);
            let (pace_24m, budget_24m) = compute_udp_pacing_params_for_sndbuf_with_loss(
                true,
                srtt_ms,
                24_000_000,
                160,
                160 * 1024,
                212_992,
                true,
            );
            assert_eq!(budget_24m, Duration::from_millis(25));
            assert!(
                (2_000..=2_300).contains(&pace_24m),
                "srtt={srtt_ms}ms 24Mbps loss-active LAN should pace ~2150us (30Mbps), got {pace_24m}us"
            );

            let (pace_48m, budget_48m) = compute_udp_pacing_params_for_sndbuf_with_loss(
                true,
                srtt_ms,
                48_000_000,
                160,
                160 * 1024,
                212_992,
                true,
            );
            assert_eq!(budget_48m, Duration::from_millis(25));
            assert!(
                (1_550..=1_700).contains(&pace_48m),
                "srtt={srtt_ms}ms 48Mbps loss-active LAN should clamp at 40Mbps (~1612us), got {pace_48m}us"
            );
        }

        // `clean_low_rtt_lan = is_lan_peer && srtt_ms > 0 && srtt_ms < 10 && !lan_loss_active`:
        // when `lan_loss_active == true` at `srtt_ms = 9`, `clean_low_rtt_lan` is false so large
        // IDRs keep strengthened FEC (`<= 4`) instead of disabling speculative IDR FEC.
        let large_idr_len = MAX_UDP_VIDEO_CHUNK * 40;
        assert_eq!(
            compute_effective_fec_group_size(false, true, false, large_idr_len, 8),
            4
        );
    }

    #[test]
    fn wifi_lan_6_to_9ms_giant_idr_uses_12ms_64mbps_pacing_and_proactive_fec() {
        for srtt_ms in [6u32, 9u32] {
            assert_eq!(compute_udp_pacing_stride(true, srtt_ms, false, false), 12);
            let (pace_giant, budget_giant) = compute_udp_pacing_params(true, srtt_ms, 24_000_000, 150);
            assert_eq!(budget_giant, Duration::from_millis(12));
            assert!(
                (1_450..=1_600).contains(&pace_giant),
                "srtt={srtt_ms}ms Wi-Fi giant IDR should pace ~1512us/12dgrams (64 Mbps), got {pace_giant}us"
            );

            let (_, budget_small) = compute_udp_pacing_params(true, srtt_ms, 24_000_000, 64);
            assert_eq!(budget_small, Duration::from_millis(5));
        }

        // Ultra-clean <=5ms wired LAN keeps 16-dgram / 5ms budget and 0% speculative FEC even on giant IDRs.
        assert_eq!(compute_udp_pacing_stride(true, 4, false, false), 16);
        let (_, budget_wired) = compute_udp_pacing_params(true, 4, 24_000_000, 150);
        assert_eq!(budget_wired, Duration::from_millis(5));

        let below_giant = MAX_UDP_VIDEO_CHUNK * 48 - 1;
        let giant_idr = MAX_UDP_VIDEO_CHUNK * 48;
        assert_eq!(
            compute_effective_fec_group_size_for_srtt(false, true, true, 4, giant_idr, 0),
            0,
            "clean <5ms wired LAN must keep 0% speculative FEC"
        );
        for srtt_ms in [5u32, 6u32, 9u32] {
            assert_eq!(
                compute_effective_fec_group_size_for_srtt(false, true, true, srtt_ms, below_giant, 0),
                0,
                "srtt={srtt_ms}ms Wi-Fi LAN non-giant frames stay at 0% FEC"
            );
            assert_eq!(
                compute_effective_fec_group_size_for_srtt(false, true, true, srtt_ms, giant_idr, 0),
                10,
                "srtt={srtt_ms}ms Wi-Fi LAN giant (>=48-chunk) IDRs must keep 10% proactive FEC"
            );
            assert_eq!(
                compute_effective_fec_group_size_for_srtt(false, false, true, srtt_ms, giant_idr, 0),
                0,
                "FEC disabled profile must return 0"
            );
        }
    }

    #[tokio::test]
    async fn repeated_unconfirmed_probes_without_video_tx_clear_rx_confirmed() {
        let mux = HostUdpMux::bind_matching("127.0.0.1".parse().unwrap(), 0)
            .expect("bind HostUdpMux");
        let host_addr = mux.socket.local_addr().unwrap();
        let (key, _, _) = generate_udp_session_key();
        let (handle, _urx) = mux.register_session(&key).expect("register_session");
        let client_cipher = KrpUdpCipher::new(&key).unwrap();
        let client_sock = UdpSocket::bind("127.0.0.1:0").await.expect("bind client");
        let mut rx_buf = [0u8; 2048];

        // 1. Confirm session via `rx_ok = true`.
        let p_ok = seal_client_probe_with_rx_state(&client_cipher, 10, true).unwrap();
        client_sock.send_to(&p_ok, host_addr).await.unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(1), client_sock.recv_from(&mut rx_buf))
            .await
            .unwrap()
            .unwrap();
        assert!(handle.is_active());

        // 2. Single transient `rx_ok = false` probe right after confirmed flow MUST NOT tear down.
        let p_un1 = seal_client_probe_with_rx_state(&client_cipher, 20, false).unwrap();
        client_sock.send_to(&p_un1, host_addr).await.unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(1), client_sock.recv_from(&mut rx_buf))
            .await
            .unwrap()
            .unwrap();
        assert!(
            handle.is_active(),
            "single transient unconfirmed probe must preserve active handle"
        );

        // 3. Second consecutive `rx_ok = false` probe while host is NOT transmitting UDP video
        //    (`!has_recent_video_tx`) clears `rx_confirmed` so host stops blind UDP retries.
        let p_un2 = seal_client_probe_with_rx_state(&client_cipher, 30, false).unwrap();
        client_sock.send_to(&p_un2, host_addr).await.unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(1), client_sock.recv_from(&mut rx_buf))
            .await
            .unwrap()
            .unwrap();
        assert!(
            !handle.is_active(),
            "repeated unconfirmed probes without host UDP video TX must clear rx_confirmed"
        );

        // 4. Subsequent `rx_ok = true` cleanly re-confirms the handle.
        let p_ok2 = seal_client_probe_with_rx_state(&client_cipher, 40, true).unwrap();
        client_sock.send_to(&p_ok2, host_addr).await.unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(1), client_sock.recv_from(&mut rx_buf))
            .await
            .unwrap()
            .unwrap();
        assert!(handle.is_active());
    }

    #[test]
    fn large_4k_idr_udp_frag_cap_respects_peer_compat() {
        let (key, _, _) = generate_udp_session_key();
        let cipher = KrpUdpCipher::new(&key).unwrap();
        // ~1.75 MiB 4K@120fps IDR -> 1,910 fragments at 960B/chunk
        let big_idr = vec![0xABu8; 1_833_600];
        let total_frags = big_idr.len().div_ceil(MAX_UDP_VIDEO_CHUNK);
        assert_eq!(total_frags, 1910);
        // Legacy peer cap (1200) refuses oversized frame so older clients fall back cleanly to TCP.
        assert!(fragment_and_seal_video_frame_with_fec_capped(
            &cipher,
            7,
            &big_idr,
            0,
            LEGACY_MAX_VIDEO_FRAGS_PER_FRAME,
        )
        .is_none());
        // Opted-in receiver (2800) fragments and reassembles cleanly with zero data loss.
        let dgrams = fragment_and_seal_video_frame_with_fec_capped(
            &cipher,
            7,
            &big_idr,
            0,
            MAX_VIDEO_FRAGS_PER_FRAME,
        )
        .expect("4K IDR must fit within MAX_VIDEO_FRAGS_PER_FRAME=2800");
        assert_eq!(dgrams.len(), total_frags);

        let rx_cipher = KrpUdpCipher::new(&key).unwrap();
        let mut rx = UdpVideoReassembler::default();
        let now = Instant::now();
        let mut completed = None;
        for d in &dgrams {
            let (kind, plain) = rx_cipher.open_datagram(DIR_HOST_TO_CLIENT, d).unwrap();
            assert_eq!(kind, UDP_PKT_VIDEO_FRAG);
            let out = rx.push_data_fragment(&plain, false, now);
            if out.completed_frame.is_some() {
                completed = out.completed_frame;
            }
        }
        assert_eq!(completed.as_deref(), Some(big_idr.as_slice()));
    }

    #[test]
    fn select_wildcard_v4_bind_ifindex_pins_same_lan_and_public_under_tun() {
        // Without TUN active, never pin.
        assert_eq!(
            select_wildcard_v4_bind_ifindex_with(false, true, || Some(14), || Some(14)),
            None
        );
        assert_eq!(
            select_wildcard_v4_bind_ifindex_with(false, false, || Some(14), || Some(14)),
            None
        );
        // With TUN active, public egress uses primary physical NIC.
        assert_eq!(
            select_wildcard_v4_bind_ifindex_with(true, true, || Some(14), || None),
            Some(14)
        );
        // With TUN active, same-subnet LAN stays pinned on the physical NIC (no IP_BOUND_IF toggle).
        assert_eq!(
            select_wildcard_v4_bind_ifindex_with(true, false, || Some(99), || Some(14)),
            Some(14)
        );
        // With TUN active, overlay/non-LAN subnets (e.g. 100.64.x.x where LAN lookup returns None) stay unpinned.
        assert_eq!(
            select_wildcard_v4_bind_ifindex_with(true, false, || Some(99), || None),
            None
        );
        // Session TCP local-IP affinity (`preferred_ifindex = Some(en1 = 15)`) strictly overrides
        // primary NIC `en0 = 4` BOTH with and without TUN active so dual-NIC same-subnet replies
        // exit with the exact source IPv4 expected by the controller's `connect()`ed UDP socket.
        assert_eq!(
            select_wildcard_v4_bind_ifindex_for_session_with(
                false,
                false,
                Some(15),
                || Some(4),
                || Some(4),
            ),
            Some(15)
        );
        assert_eq!(
            select_wildcard_v4_bind_ifindex_for_session_with(
                true,
                false,
                Some(15),
                || Some(4),
                || Some(4),
            ),
            Some(15)
        );
        assert_eq!(
            select_wildcard_v4_bind_ifindex_for_session_with(
                false,
                false,
                None,
                || Some(4),
                || Some(4),
            ),
            None
        );
    }

    #[tokio::test]
    async fn post_tcp_udp_pinhole_burst_filters_invalid_targets_and_sends_h2c_probe() {
        assert!(!is_valid_pinhole_burst_target("127.0.0.1:80".parse().unwrap()));
        assert!(!is_valid_pinhole_burst_target("127.0.0.1:1023".parse().unwrap()));
        assert!(!is_valid_pinhole_burst_target("0.0.0.0:5000".parse().unwrap()));
        assert!(!is_valid_pinhole_burst_target("224.0.0.1:5000".parse().unwrap()));
        assert!(!is_valid_pinhole_burst_target("255.255.255.255:5000".parse().unwrap()));
        assert!(!is_valid_pinhole_burst_target("[::]:5000".parse().unwrap()));
        assert!(!is_valid_pinhole_burst_target("[ff02::1]:5000".parse().unwrap()));
        assert!(!is_valid_pinhole_burst_target("[fe80::1]:5000".parse().unwrap()));
        assert!(is_valid_pinhole_burst_target("127.0.0.1:1024".parse().unwrap()));

        let mux = HostUdpMux::bind_matching("127.0.0.1".parse().unwrap(), 0)
            .expect("bind loopback HostUdpMux");
        let rx = UdpSocket::bind("127.0.0.1:0").await.expect("bind rx");
        let rx_addr = rx.local_addr().unwrap();

        // Low port must be rejected without setting the per-IP cooldown.
        mux.send_post_tcp_udp_pinhole_burst("127.0.0.1:53".parse().unwrap());
        mux.send_post_tcp_udp_pinhole_burst(rx_addr);

        let mut buf = [0u8; 64];
        let (n, _) = tokio::time::timeout(Duration::from_millis(500), rx.recv_from(&mut buf))
            .await
            .expect("expected first pinhole probe")
            .expect("recv_from failed");
        assert_eq!(n, crate::udp_stream::HOLE_PUNCH_WIRE_LEN);
        assert_eq!(&buf[0..2], &KRP_UDP_MAGIC);
        assert_eq!(buf[2], crate::udp_stream::UDP_PKT_HOLE_PUNCH);
        assert_eq!(buf[3], 1, "post-TCP pinhole probe must set H2C flag");
        assert_eq!(
            crate::udp_stream::parse_hole_punch_probe_token(&buf[..n]),
            Some(0)
        );
    }

    #[tokio::test]
    async fn post_tcp_udp_pinhole_and_session_preferred_v4_ifindex_preserve_reply_affinity() {
        // Loopback destination must never pin a physical interface index even if preferred_ifindex is set.
        assert_eq!(
            compute_desired_wildcard_v4_ifindex(std::net::Ipv4Addr::LOCALHOST, Some(15)),
            0
        );
        let mux = HostUdpMux::bind_matching("0.0.0.0".parse().unwrap(), 0)
            .expect("bind wildcard HostUdpMux");
        let (key, _, _) = generate_udp_session_key();
        let (handle, _urx) = mux.register_session(&key).expect("register_session");
        assert_eq!(handle.preferred_v4_ifindex(), None);
        handle.set_preferred_v4_ifindex(Some(15));
        assert_eq!(handle.preferred_v4_ifindex(), Some(15));

        let client_sock = UdpSocket::bind("127.0.0.1:0").await.expect("bind client");
        let client_addr = client_sock.local_addr().unwrap();
        handle.preconfirm_peer(client_addr);
        assert!(handle.try_send_audio_frame(b"opus-test-frame").await);

        let mut rx_buf = [0u8; 256];
        let (n, _) = tokio::time::timeout(
            Duration::from_millis(500),
            client_sock.recv_from(&mut rx_buf),
        )
        .await
        .expect("expected audio datagram")
        .expect("recv_from");
        let rx_cipher = KrpUdpCipher::new(&key).unwrap();
        let (kind, plain) = rx_cipher
            .open_datagram(DIR_HOST_TO_CLIENT, &rx_buf[..n])
            .expect("decrypt audio datagram");
        assert_eq!(kind, UDP_PKT_AUDIO_FRAME);
        assert_eq!(plain, b"opus-test-frame");
    }

    #[tokio::test]
    async fn host_relay_udp_os_fallback_predicate_and_socket_swap_receives_bind_ack() {
        assert!(should_fallback_host_relay_udp_to_os_route(true, true, false));
        assert!(!should_fallback_host_relay_udp_to_os_route(true, true, true));
        assert!(!should_fallback_host_relay_udp_to_os_route(false, true, false));
        assert!(!should_fallback_host_relay_udp_to_os_route(true, false, false));

        // Spin up a local loopback mock relay UDP endpoint.
        let mock_relay = UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind mock relay udp");
        let relay_addr = mock_relay.local_addr().unwrap();
        let ws_url = format!("ws://{relay_addr}/v1/relay/test-sid?token=secret-tok");
        let mux = HostUdpMux::connect_relay_outbound_with_caps(&ws_url, None)
            .expect("connect_relay_outbound_with_caps");

        let orig_port = mux.active_socket().local_addr().unwrap().port();
        let fb_sock =
            bind_unpinned_relay_udp_socket(relay_addr).expect("bind unpinned fallback socket");
        let fb_port = fb_sock.local_addr().unwrap().port();
        assert_ne!(orig_port, fb_port);

        let (stop_tx, _stop_rx) = tokio::sync::watch::channel(false);
        mux.activate_relay_os_fallback_socket(Arc::clone(&fb_sock), Some(&stop_tx));
        assert_eq!(mux.active_socket().local_addr().unwrap().port(), fb_port);
        assert!(*stop_tx.borrow(), "fallback must signal old pinned rx loop to stop");

        // Send a BIND_ACK from the mock relay to the fallback socket and verify mux records it.
        mux.relay_bind_ack_seen.store(false, Ordering::Release);
        let mut ack = [0u8; 20];
        ack[0..2].copy_from_slice(&KRP_UDP_MAGIC);
        ack[2] = UDP_PKT_RELAY_BIND_ACK;
        mock_relay
            .send_to(&ack, SocketAddr::from(([127, 0, 0, 1], fb_port)))
            .await
            .expect("send mock BIND_ACK");
        tokio::time::timeout(Duration::from_millis(400), async {
            while !mux.relay_bind_ack_seen.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("mux must observe UDP_PKT_RELAY_BIND_ACK on fallback OS/TUN socket");
    }
}
