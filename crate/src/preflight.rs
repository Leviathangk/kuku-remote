//! Fast local UDP reachability preflight & NAT mapping classifier for `KuKu Remote`.
//!
//! Executes a sub-25ms local socket + kernel route preflight before starting UDP hole-punching or
//! `KRP-UDP` datagram probing so enterprise/campus firewalls that drop or forbid UDP sockets skip
//! futile multi-second UDP timeouts and converge immediately onto WebSocket/TCP relay paths.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

/// Local UDP stack & egress route availability discovered by [`execute_udp_preflight`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UdpPreflightState {
    /// Local UDP sockets bind cleanly, pass loopback datagrams, and have a valid external route.
    Available,
    /// Local UDP sockets work on `127.0.0.1` / LAN only (no external IPv4/IPv6 default UDP route).
    LoopbackOnly,
    /// OS sandbox or firewall policy blocks `AF_INET` UDP socket creation or `send_to`/`recv_from`.
    Blocked,
}

/// Observed NAT port-mapping behavior across multiple rendezvous / relay endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalNatKind {
    #[default]
    Unknown,
    /// Public `ip:port` stays stable across distinct external destinations — direct P2P hole-punch friendly.
    EndpointIndependentCone,
    /// Public port (or IP) varies per destination — direct P2P hole-punch unlikely against another Symmetric NAT.
    Symmetric,
    /// UDP egress unavailable.
    Blocked,
}

/// Fine-grained NAT mapping classification modeled after EasyTier's hole-punching engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NatBehaviorKind {
    #[default]
    Unknown,
    /// Public interface / 1:1 DMZ where external IP:port equals local IP:port.
    OpenInternet,
    /// Endpoint-independent Cone NAT (Full / Restricted / Port-Restricted).
    Cone,
    /// Symmetric NAT with predictable monotonically increasing port stride (`+1..=+64`).
    SymmetricEasyInc,
    /// Symmetric NAT with predictable monotonically decreasing port stride (`-64..=-1`).
    SymmetricEasyDec,
    /// Symmetric NAT with random / unpredictable external port allocation (requires Birthday Paradox).
    SymmetricHard,
    /// UDP egress blocked.
    Blocked,
}

impl NatBehaviorKind {
    pub fn as_wire_str(&self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::OpenInternet => "open",
            Self::Cone => "cone",
            Self::SymmetricEasyInc => "sym_inc",
            Self::SymmetricEasyDec => "sym_dec",
            Self::SymmetricHard => "sym_hard",
            Self::Blocked => "blocked",
        }
    }

    pub fn from_wire_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "open" | "open_internet" => Self::OpenInternet,
            "cone" => Self::Cone,
            "sym_inc" | "symmetric_easy_inc" => Self::SymmetricEasyInc,
            "sym_dec" | "symmetric_easy_dec" => Self::SymmetricEasyDec,
            "sym_hard" | "symmetric_hard" => Self::SymmetricHard,
            "blocked" => Self::Blocked,
            _ => Self::Unknown,
        }
    }

    pub fn is_symmetric(&self) -> bool {
        matches!(
            self,
            Self::SymmetricEasyInc | Self::SymmetricEasyDec | Self::SymmetricHard
        )
    }

    pub fn is_easy_cone(&self) -> bool {
        matches!(self, Self::OpenInternet | Self::Cone)
    }
}

/// Whether the local NAT gateway loops back packets addressed to our own public `WAN IP:port`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HairpinSupport {
    #[default]
    Unknown,
    Supported,
    Unsupported,
}

impl HairpinSupport {
    pub fn as_wire_str(&self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Supported => "yes",
            Self::Unsupported => "no",
        }
    }

    pub fn from_wire_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "yes" | "supported" | "true" | "1" => Self::Supported,
            "no" | "unsupported" | "false" | "0" => Self::Unsupported,
            _ => Self::Unknown,
        }
    }
}

/// Detailed NAT behavior + port stride + mapped WAN addresses discovered from STUN probes.
#[derive(Debug, Clone, Default)]
pub struct NatProbeReport {
    pub behavior: NatBehaviorKind,
    /// Signed port delta per new destination flow for `SymmetricEasyInc` / `SymmetricEasyDec`.
    pub stride: i16,
    pub mapped_addrs: Vec<SocketAddr>,
    pub hairpin: HairpinSupport,
}

/// Cached result of [`execute_udp_preflight`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UdpPreflightReport {
    pub state: UdpPreflightState,
    pub ipv4_route_ok: bool,
    pub ipv6_route_ok: bool,
    pub elapsed_us: u32,
}

impl UdpPreflightReport {
    /// Whether `KRP-UDP` datagrams are viable towards `peer_addr`.
    pub fn allows_peer(&self, peer_addr: SocketAddr) -> bool {
        match self.state {
            UdpPreflightState::Blocked => false,
            UdpPreflightState::Available => true,
            UdpPreflightState::LoopbackOnly => match peer_addr.ip() {
                IpAddr::V4(v4) => v4.is_loopback() || crate::ws::is_private_lan_ip(&IpAddr::V4(v4)),
                IpAddr::V6(v6) => v6.is_loopback() || crate::ws::is_private_lan_ip(&IpAddr::V6(v6)),
            },
        }
    }

    /// Whether WAN UDP hole-punch bursts should be attempted at all.
    pub fn allows_wan_punch(&self) -> bool {
        self.state == UdpPreflightState::Available
    }

    /// Whether UDP hole-punching is viable either over public WAN or via a private/local self-hosted relay.
    pub fn allows_punch_with_intranet(&self, allow_intranet_or_local: bool) -> bool {
        match self.state {
            UdpPreflightState::Available => true,
            UdpPreflightState::LoopbackOnly => allow_intranet_or_local,
            UdpPreflightState::Blocked => false,
        }
    }
}

static PREFLIGHT_CACHE: OnceLock<RwLock<Option<(UdpPreflightReport, Instant)>>> = OnceLock::new();
const PREFLIGHT_CACHE_TTL: Duration = Duration::from_secs(90);
const PREFLIGHT_NEGATIVE_CACHE_TTL: Duration = Duration::from_secs(3);

#[inline]
fn preflight_cache_ttl(state: UdpPreflightState) -> Duration {
    if state == UdpPreflightState::Available {
        PREFLIGHT_CACHE_TTL
    } else {
        PREFLIGHT_NEGATIVE_CACHE_TTL
    }
}

#[inline]
fn is_preflight_cache_fresh(state: UdpPreflightState, age: Duration) -> bool {
    age < preflight_cache_ttl(state)
}

/// Invalidates the cached UDP preflight report and STUN reflex mapping (called on Wi-Fi <-> cellular network transitions).
pub fn invalidate_udp_preflight_cache() {
    if let Some(lock) = PREFLIGHT_CACHE.get()
        && let Ok(mut guard) = lock.write() {
            *guard = None;
        }
    if let Some(lock) = STUN_CACHE.get()
        && let Ok(mut guard) = lock.write() {
            *guard = None;
        }
    if let Some(lock) = STUN_DNS_CACHE.get()
        && let Ok(mut guard) = lock.write() {
            *guard = None;
        }
    if let Some(lock) = STUN_SINGLEFLIGHT.get()
        && let Ok(mut guard) = lock.lock() {
            *guard = None;
        }
    if let Some(lock) = NAT_REPORT_CACHE.get()
        && let Ok(mut guard) = lock.write() {
            *guard = None;
        }
    if let Some(lock) = HAIRPIN_CACHE.get()
        && let Ok(mut guard) = lock.write() {
            *guard = None;
        }
}

/// Runs (or returns cached) sub-25ms local UDP capability & route preflight.
///
/// Zero external packets are transmitted onto the Internet:
/// 1. Verifies real kernel UDP `send_to` + `recv_from` over `127.0.0.1:0`,
/// 2. Queries kernel routing table for IPv4 (`1.1.1.1:443`) and IPv6 (`[2606:4700:4700::1111]:443`)
///    via UDP `connect()` + `local_addr()` (a pure local routing-table lookup with 0 wire packets).
pub fn execute_udp_preflight() -> UdpPreflightReport {
    let cache = PREFLIGHT_CACHE.get_or_init(|| RwLock::new(None));
    if let Ok(guard) = cache.read()
        && let Some((report, ts)) = *guard
        && is_preflight_cache_fresh(report.state, ts.elapsed())
    {
        return report;
    }

    let report = run_udp_preflight_uncached();
    if let Ok(mut guard) = cache.write() {
        *guard = Some((report, Instant::now()));
    }
    report
}

pub fn run_udp_preflight_uncached() -> UdpPreflightReport {
    let t0 = Instant::now();

    // Step 1: Verify local UDP bind + send/recv datagram round-trip on loopback.
    let loopback_ok = (|| -> Option<bool> {
        let rx_sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
        let rx_addr = rx_sock.local_addr().ok()?;
        let _ = rx_sock.set_read_timeout(Some(Duration::from_millis(20)));
        let tx_sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
        let _ = tx_sock.set_write_timeout(Some(Duration::from_millis(20)));
        let probe = *b"KUPF";
        if tx_sock.send_to(&probe, rx_addr).ok()? != probe.len() {
            return Some(false);
        }
        let mut buf = [0u8; 8];
        let (n, _) = rx_sock.recv_from(&mut buf).ok()?;
        Some(n == probe.len() && buf[..4] == probe)
    })()
    .unwrap_or(false);

    if !loopback_ok {
        return UdpPreflightReport {
            state: UdpPreflightState::Blocked,
            ipv4_route_ok: false,
            ipv6_route_ok: false,
            elapsed_us: t0.elapsed().as_micros().min(u32::MAX as u128) as u32,
        };
    }

    // Step 2: Pure kernel route lookup (0 wire packets) to detect external UDP route availability.
    let ipv4_route_ok = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .and_then(|s| {
            s.connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), 443))?;
            let local = s.local_addr()?;
            Ok(!local.ip().is_unspecified() && !local.ip().is_loopback())
        })
        .unwrap_or(false);

    let ipv6_route_ok = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0))
        .and_then(|s| {
            let target = Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111);
            s.connect(SocketAddr::new(IpAddr::V6(target), 443))?;
            let local = s.local_addr()?;
            Ok(!local.ip().is_unspecified() && !local.ip().is_loopback())
        })
        .unwrap_or(false);

    let state = if ipv4_route_ok || ipv6_route_ok {
        UdpPreflightState::Available
    } else {
        UdpPreflightState::LoopbackOnly
    };

    UdpPreflightReport {
        state,
        ipv4_route_ok,
        ipv6_route_ok,
        elapsed_us: t0.elapsed().as_micros().min(u32::MAX as u128) as u32,
    }
}

/// Classifies NAT mapping behavior given >= 2 externally observed `ip:port` reflex addresses
/// obtained from distinct rendezvous / relay endpoints using the same local UDP socket.
pub fn classify_nat_from_observed_endpoints(observed: &[SocketAddr]) -> LocalNatKind {
    if observed.len() < 2 {
        return LocalNatKind::Unknown;
    }
    let first = observed[0];
    if first.port() == 0 {
        return LocalNatKind::Unknown;
    }
    let all_identical = observed.iter().skip(1).all(|&addr| addr == first);
    if all_identical {
        LocalNatKind::EndpointIndependentCone
    } else {
        LocalNatKind::Symmetric
    }
}

/// Sub-classifies NAT port allocation behavior from STUN observations ordered strictly by probe send
/// sequence (`idx`), returning `(NatBehaviorKind, signed_stride)`.
pub fn classify_nat_behavior(
    observed_in_send_order: &[SocketAddr],
    local_port: u16,
    local_ips: &[IpAddr],
) -> (NatBehaviorKind, i16) {
    let indexed: Vec<(usize, SocketAddr)> =
        observed_in_send_order.iter().copied().enumerate().collect();
    classify_nat_behavior_indexed(&indexed, local_port, local_ips)
}

/// Classifies NAT mapping behavior using send-ordered `(probe_index, mapped_addr)` samples so
/// missing intermediate STUN responses normalize port deltas by `(idx_b - idx_a)`.
pub fn classify_nat_behavior_indexed(
    observed: &[(usize, SocketAddr)],
    local_port: u16,
    local_ips: &[IpAddr],
) -> (NatBehaviorKind, i16) {
    let valid: Vec<(usize, SocketAddr)> = observed
        .iter()
        .copied()
        .filter(|(_, sa)| !sa.ip().is_unspecified() && sa.port() > 0)
        .collect();
    if valid.is_empty() {
        return (NatBehaviorKind::Unknown, 0);
    }
    if valid.len() == 1 {
        let (_, sa) = valid[0];
        if local_port > 0 && sa.port() == local_port && local_ips.contains(&sa.ip()) {
            return (NatBehaviorKind::OpenInternet, 0);
        }
        return (NatBehaviorKind::Unknown, 0);
    }

    let (_, first) = valid[0];
    if valid.iter().skip(1).all(|&(_, sa)| sa == first) {
        if local_port > 0 && first.port() == local_port && local_ips.contains(&first.ip()) {
            return (NatBehaviorKind::OpenInternet, 0);
        }
        return (NatBehaviorKind::Cone, 0);
    }

    let first_ip = first.ip();
    if valid.iter().any(|(_, sa)| sa.ip() != first_ip) {
        if valid.len() >= 3 {
            let mut counts: std::collections::HashMap<SocketAddr, usize> =
                std::collections::HashMap::new();
            for &(_, sa) in &valid {
                *counts.entry(sa).or_insert(0) += 1;
            }
            if let Some((&consensus_sa, &cnt)) = counts.iter().max_by_key(|(_, c)| *c)
                && cnt >= 2
            {
                if local_port > 0
                    && consensus_sa.port() == local_port
                    && local_ips.contains(&consensus_sa.ip())
                {
                    return (NatBehaviorKind::OpenInternet, 0);
                }
                return (NatBehaviorKind::Cone, 0);
            }
        }
        return (NatBehaviorKind::SymmetricHard, 0);
    }

    if valid.len() >= 3 {
        let (i0, sa0) = valid[valid.len() - 3];
        let (i1, sa1) = valid[valid.len() - 2];
        let (i2, sa2) = valid[valid.len() - 1];
        let span1 = i1.saturating_sub(i0).min(16) as i32;
        let span2 = i2.saturating_sub(i1).min(16) as i32;
        if span1 > 0 && span2 > 0 {
            let p0 = i32::from(sa0.port());
            let p1 = i32::from(sa1.port());
            let p2 = i32::from(sa2.port());
            let total_d1 = p1 - p0;
            let total_d2 = p2 - p1;
            let step1 = total_d1 / span1;
            let step2 = total_d2 / span2;
            let exact1 = (total_d1 % span1) == 0;
            let exact2 = (total_d2 % span2) == 0;
            if exact1
                && exact2
                && step1 != 0
                && step2 != 0
                && step1.signum() == step2.signum()
                && step1.unsigned_abs() <= 64
                && step2.unsigned_abs() <= 64
                && (step2 - step1).unsigned_abs() <= 6
            {
                let eff = if step2.unsigned_abs() <= 32 {
                    step2
                } else {
                    (step1 + step2) / 2
                };
                if eff > 0 {
                    return (NatBehaviorKind::SymmetricEasyInc, eff as i16);
                } else if eff < 0 {
                    return (NatBehaviorKind::SymmetricEasyDec, eff as i16);
                }
            }
        }
        return (NatBehaviorKind::SymmetricHard, 0);
    }

    // Two samples on the same IPv4 with non-zero per-step port delta within [1..=32]
    let (i0, sa0) = valid[0];
    let (i1, sa1) = valid[1];
    let span = i1.saturating_sub(i0).min(16) as i32;
    if span > 0 {
        let total_d = i32::from(sa1.port()) - i32::from(sa0.port());
        if (total_d % span) == 0 {
            let d1 = total_d / span;
            if d1 != 0 && d1.unsigned_abs() <= 32 {
                if d1 > 0 {
                    return (NatBehaviorKind::SymmetricEasyInc, d1 as i16);
                }
                return (NatBehaviorKind::SymmetricEasyDec, d1 as i16);
            }
        }
    }
    (NatBehaviorKind::SymmetricHard, 0)
}

/// Generates predicted external ports for `SymmetricEasyInc` / `SymmetricEasyDec` NATs, including
/// tight `±1` jitter neighbors on the first two steps to absorb concurrent OS background flows.
pub fn generate_stride_predicted_ports(base_port: u16, stride: i16, count: usize) -> Vec<u16> {
    if stride == 0 || stride.unsigned_abs() > 64 || count == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(count + 4);
    let base = i32::from(base_port);
    let delta = i32::from(stride);
    for step in 1..=(count as i32) {
        let pred = base + delta * step;
        if (1024..=65535).contains(&pred) {
            let p = pred as u16;
            if !out.contains(&p) {
                out.push(p);
            }
        }
        if step <= 2 {
            for jitter in [-1i32, 1i32] {
                let jp = pred + jitter;
                if (1024..=65535).contains(&jp) {
                    let p = jp as u16;
                    if !out.contains(&p) {
                        out.push(p);
                    }
                }
            }
        }
    }
    out
}

/// Advances the stride anchor past any remaining unanswered in-flight STUN probes transmitted
/// after `last_observed_idx` so predicted ports target the peer's next NAT flow rather than
/// already-consumed STUN slots.
pub(crate) fn compute_stride_predicted_ports_after_batch(
    total_sent: usize,
    last_observed_idx: usize,
    last_port: u16,
    stride: i16,
    count: usize,
) -> Vec<u16> {
    if stride == 0 || stride.unsigned_abs() > 64 || count == 0 {
        return Vec::new();
    }
    let unacked_tail = total_sent.saturating_sub(1).saturating_sub(last_observed_idx) as i32;
    let anchor_raw = i32::from(last_port) + i32::from(stride) * unacked_tail;
    let anchor_port = anchor_raw.clamp(1024, 65535) as u16;
    generate_stride_predicted_ports(anchor_port, stride, count)
}

/// Generates distinct pseudo-random UDP target ports (`1024..=65535`) for Birthday Paradox hole
/// punching against `SymmetricHard` NATs, biasing ~85% into the peer's ephemeral allocation band.
pub fn generate_birthday_probe_ports(observed_port_hint: Option<u16>, count: usize) -> Vec<u16> {
    use rand::Rng;
    use std::collections::HashSet;

    if count == 0 {
        return Vec::new();
    }
    let band_lo: u16 = match observed_port_hint {
        Some(p) if p >= 49152 => 49152,
        Some(p) if p >= 32768 => 32768,
        Some(p) if p >= 10000 => 10000,
        _ => 1024,
    };
    let mut rng = rand::rng();
    let mut seen = HashSet::with_capacity(count);
    let mut out = Vec::with_capacity(count);
    let max_attempts = count.saturating_mul(8).max(64);
    for attempt in 0..max_attempts {
        if out.len() >= count {
            break;
        }
        let use_band = band_lo > 1024 && (attempt % 20) < 17;
        let p = if use_band {
            rng.random_range(band_lo..=65535u16)
        } else {
            rng.random_range(1024..=65535u16)
        };
        if seen.insert(p) {
            out.push(p);
        }
    }
    out
}

pub(crate) fn bind_physical_or_any_v4_udp_socket(local_port: u16) -> Option<tokio::net::UdpSocket> {
    let s = socket2::Socket::new(
        socket2::Domain::IPV4,
        socket2::Type::DGRAM,
        Some(socket2::Protocol::UDP),
    )
    .ok()?;
    let sref = socket2::SockRef::from(&s);
    crate::discovery::disable_windows_udp_connreset_raw(&sref);
    let _ = s.set_reuse_address(true);

    let mut bound = false;
    if let Some((local_ip, if_idx)) = crate::discovery::find_primary_physical_egress_v4_if_tun_active() {
        crate::discovery::bind_ipv4_socket_to_interface(&sref, if_idx);
        if local_port > 0 {
            let exact: SocketAddr = (local_ip, local_port).into();
            if s.bind(&exact.into()).is_ok() {
                bound = true;
            }
        }
        if !bound {
            let ephem: SocketAddr = (local_ip, 0).into();
            if s.bind(&ephem.into()).is_ok() {
                bound = true;
            }
        }
        if !bound {
            crate::discovery::bind_ipv4_socket_to_interface(&sref, None);
        }
    }
    if !bound && local_port > 0 {
        let any_port: SocketAddr = ([0, 0, 0, 0], local_port).into();
        if s.bind(&any_port.into()).is_ok() {
            bound = true;
        }
    }
    if !bound {
        let any_ephem: SocketAddr = ([0, 0, 0, 0], 0).into();
        s.bind(&any_ephem.into()).ok()?;
    }
    let std_s: std::net::UdpSocket = s.into();
    std_s.set_nonblocking(true).ok()?;
    tokio::net::UdpSocket::from_std(std_s).ok()
}

fn extract_ws_host_only(endpoint: &str) -> Option<&str> {
    let trimmed = endpoint
        .trim()
        .strip_prefix("wss://")
        .or_else(|| endpoint.trim().strip_prefix("ws://"))
        .or_else(|| endpoint.trim().strip_prefix("udp://"))
        .unwrap_or(endpoint.trim());
    let auth = trimmed.split(['/', '?']).next()?.trim();
    if auth.is_empty() || auth.starts_with('[') {
        return None;
    }
    let host = auth.rsplit_once(':').map(|(h, _)| h).unwrap_or(auth);
    (!host.is_empty() && !host.contains(':')).then_some(host)
}

/// Probes real end-to-end UDP datagram reachability, RTT (`ms`), and NAT port-mapping behavior
/// across up to 5 `kuku-relay` candidate URLs concurrently on a single shared UDP socket.
///
/// Uses stateless non-amplifying `UDP_PKT_EDGE_ECHO_REQ` (`36B -> 28B`) so UDP-blocked enterprise
/// networks fail fast within `timeout` (~65–140ms) and multi-node reflex ports classify Cone vs Symmetric NAT.
pub async fn probe_multi_edge_udp_and_nat(
    ws_urls: &[String],
    timeout: Duration,
) -> (Vec<(String, u32)>, LocalNatKind) {
    if ws_urls.is_empty() || !execute_udp_preflight().allows_wan_punch() {
        return (Vec::new(), LocalNatKind::Blocked);
    }
    let Some(sock) = bind_physical_or_any_v4_udp_socket(0) else {
        return (Vec::new(), LocalNatKind::Blocked);
    };
    let phys_bind = crate::discovery::find_primary_physical_egress_v4_if_tun_active();
    let t0 = Instant::now();
    let mut pending: Vec<(u64, String, SocketAddr, Instant)> = Vec::new();
    for (idx, url) in ws_urls.iter().take(16).enumerate() {
        let port = crate::udp_fast::parse_relay_ws_info(&format!(
            "{}/v1/relay/probe?token=x",
            url.trim().trim_end_matches('/')
        ))
        .map(|(_, p, _)| p)
        .unwrap_or(kuku_proto::RELAY_DEFAULT_NODE_PORT);
        let mut addr_opt = crate::udp_fast::resolve_udp_endpoint_addr(url, port)
            .filter(|sa| !crate::ws::is_fake_tun_ipv4(sa.ip()));
        if (addr_opt.is_none() || phys_bind.is_some())
            && let Some(host_only) = extract_ws_host_only(url)
            && crate::ws::is_domain_hostname(host_only)
        {
            let pb = phys_bind.unwrap_or((Ipv4Addr::UNSPECIFIED, None));
            if let Some(real_sa) = crate::ws::resolve_real_ipv4_via_physical_dns(
                host_only,
                port,
                pb,
                Duration::from_millis(90),
            )
            .await
            .into_iter()
            .next()
            {
                addr_opt = Some(real_sa);
            }
        }
        let Some(addr) = addr_opt else {
            continue;
        };
        if !addr.is_ipv4() || crate::ws::is_fake_tun_ipv4(addr.ip()) {
            continue;
        }
        let nonce = 0x4B55_4543_484F_0000u64 ^ ((idx as u64) + 1) ^ (t0.elapsed().as_nanos() as u64);
        let req = crate::udp_fast::build_edge_echo_request(nonce, 0);
        let sent_at = Instant::now();
        if sock.send_to(&req, addr).await.is_ok() {
            pending.push((nonce, url.clone(), addr, sent_at));
        }
    }
    if pending.is_empty() {
        return (Vec::new(), LocalNatKind::Unknown);
    }

    let mut rtts: Vec<(String, u32)> = Vec::with_capacity(pending.len());
    let mut reflex_addrs: Vec<(std::net::IpAddr, SocketAddr)> = Vec::with_capacity(pending.len());
    let deadline = tokio::time::Instant::now() + timeout;
    let mut buf = [0u8; 64];

    while rtts.len() < pending.len() {
        let step = tokio::select! {
            _ = tokio::time::sleep_until(deadline) => None,
            r = sock.recv_from(&mut buf) => Some(r),
        };
        let (n, peer) = match step {
            None => break,
            Some(Ok(pair)) => pair,
            Some(Err(e))
                if e.kind() == std::io::ErrorKind::ConnectionReset
                    || e.raw_os_error() == Some(10054) =>
            {
                continue;
            }
            Some(Err(_)) => break,
        };
        for &(nonce, ref url, target_addr, sent_at) in &pending {
            if rtts.iter().any(|(u, _)| u == url) {
                continue;
            }
            if let Some((_ts, reflex_opt)) =
                crate::udp_fast::parse_edge_echo_response(&buf[..n], nonce)
            {
                let rtt_ms = sent_at.elapsed().as_millis().clamp(1, 5000) as u32;
                rtts.push((url.clone(), rtt_ms));
                if let Some(reflex) = reflex_opt
                    && !reflex_addrs.iter().any(|(rip, _)| *rip == target_addr.ip() || *rip == peer.ip()) {
                        reflex_addrs.push((target_addr.ip(), reflex));
                    }
                break;
            }
        }
    }

    rtts.sort_by_key(|(_, r)| *r);
    let unique_observed: Vec<SocketAddr> = reflex_addrs.into_iter().map(|(_, obs)| obs).collect();
    let nat = classify_nat_from_observed_endpoints(&unique_observed);
    (rtts, nat)
}

const STUN_MAGIC_COOKIE: u32 = 0x2112_A442;
const STUN_BINDING_REQUEST: u16 = 0x0001;
const STUN_BINDING_RESPONSE: u16 = 0x0101;
const STUN_ATTR_MAPPED_ADDRESS: u16 = 0x0001;
const STUN_ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;
const STUN_ATTR_XOR_MAPPED_ADDRESS_ALT: u16 = 0x8020;

pub fn build_stun_binding_request(txid: &[u8; 12]) -> [u8; 20] {
    let mut pkt = [0u8; 20];
    pkt[0..2].copy_from_slice(&STUN_BINDING_REQUEST.to_be_bytes());
    pkt[2..4].copy_from_slice(&0u16.to_be_bytes());
    pkt[4..8].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
    pkt[8..20].copy_from_slice(txid);
    pkt
}

pub fn parse_stun_binding_response(pkt: &[u8], expected_txid: &[u8; 12]) -> Option<SocketAddr> {
    if pkt.len() < 20 {
        return None;
    }
    let msg_type = u16::from_be_bytes([pkt[0], pkt[1]]);
    let msg_len = u16::from_be_bytes([pkt[2], pkt[3]]) as usize;
    let cookie = u32::from_be_bytes([pkt[4], pkt[5], pkt[6], pkt[7]]);
    if msg_type != STUN_BINDING_RESPONSE
        || cookie != STUN_MAGIC_COOKIE
        || &pkt[8..20] != expected_txid
        || pkt.len() < 20 + msg_len
    {
        return None;
    }
    let body = &pkt[20..20 + msg_len];
    let mut off = 0usize;
    let mut fallback_mapped: Option<SocketAddr> = None;
    while off + 4 <= body.len() {
        let attr_type = u16::from_be_bytes([body[off], body[off + 1]]);
        let attr_len = u16::from_be_bytes([body[off + 2], body[off + 3]]) as usize;
        off += 4;
        if off + attr_len > body.len() {
            break;
        }
        let val = &body[off..off + attr_len];
        if (attr_type == STUN_ATTR_XOR_MAPPED_ADDRESS
            || attr_type == STUN_ATTR_XOR_MAPPED_ADDRESS_ALT)
            && val.len() >= 8
        {
            let family = val[1];
            let xport = u16::from_be_bytes([val[2], val[3]]) ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
            if family == 0x01 {
                let raw_ip =
                    u32::from_be_bytes([val[4], val[5], val[6], val[7]]) ^ STUN_MAGIC_COOKIE;
                return Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(raw_ip)), xport));
            } else if family == 0x02 && val.len() >= 20 {
                let mut mask = [0u8; 16];
                mask[0..4].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
                mask[4..16].copy_from_slice(expected_txid);
                let mut v6 = [0u8; 16];
                for i in 0..16 {
                    v6[i] = val[4 + i] ^ mask[i];
                }
                return Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(v6)), xport));
            }
        } else if attr_type == STUN_ATTR_MAPPED_ADDRESS && val.len() >= 8 {
            let family = val[1];
            let port = u16::from_be_bytes([val[2], val[3]]);
            if family == 0x01 {
                fallback_mapped = Some(SocketAddr::new(
                    IpAddr::V4(Ipv4Addr::new(val[4], val[5], val[6], val[7])),
                    port,
                ));
            }
        }
        let padded = (attr_len + 3) & !3;
        off += padded;
    }
    fallback_mapped
}

#[derive(Clone, Copy)]
struct StunCacheEntry {
    mapped: Option<SocketAddr>,
    recorded_at: Instant,
}

const STUN_POSITIVE_CACHE_TTL: Duration = Duration::from_secs(45);
const STUN_NEGATIVE_CACHE_TTL: Duration = Duration::from_secs(6);
const STUN_PUBLIC_IP_HINT_TTL: Duration = Duration::from_secs(180);
const STUN_DNS_CACHE_TTL: Duration = Duration::from_secs(300);

type StunFlightOutcome = Option<SocketAddr>;
type StunFlightReceiver = watch::Receiver<Option<StunFlightOutcome>>;
type StunFlightSlot = Mutex<Option<(u64, StunFlightReceiver)>>;
type StunDnsCacheValue = (Vec<String>, Vec<SocketAddr>, Instant);

static STUN_CACHE: OnceLock<RwLock<Option<StunCacheEntry>>> = OnceLock::new();
static STUN_DNS_CACHE: OnceLock<RwLock<Option<StunDnsCacheValue>>> = OnceLock::new();
static STUN_SINGLEFLIGHT: OnceLock<StunFlightSlot> = OnceLock::new();
static STUN_FLIGHT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
static SELF_HOSTED_STUN_ENDPOINTS: OnceLock<RwLock<Vec<String>>> = OnceLock::new();
static OFFICIAL_RELAY_STUN_ENDPOINTS: OnceLock<RwLock<Vec<String>>> = OnceLock::new();

type NatReportCacheSlot = RwLock<Option<(u64, NatProbeReport, Instant)>>;
type HairpinCacheSlot = RwLock<Option<(u64, IpAddr, HairpinSupport, Instant)>>;
static NAT_REPORT_CACHE: OnceLock<NatReportCacheSlot> = OnceLock::new();
static HAIRPIN_CACHE: OnceLock<HairpinCacheSlot> = OnceLock::new();

pub fn cache_nat_behavior_report(nic_hash: u64, report: NatProbeReport) {
    if let Ok(mut g) = NAT_REPORT_CACHE.get_or_init(|| RwLock::new(None)).write() {
        *g = Some((nic_hash, report, Instant::now()));
    }
}

pub fn cached_nat_behavior_report() -> Option<NatProbeReport> {
    let cur_nic = crate::discovery::cached_or_compute_local_nic_hash();
    let g = NAT_REPORT_CACHE.get()?.read().ok()?;
    let (nic, rep, ts) = g.as_ref()?;
    if *nic == cur_nic && ts.elapsed() < STUN_POSITIVE_CACHE_TTL {
        Some(rep.clone())
    } else {
        None
    }
}

pub fn cached_hairpin_support_for_ip(public_ip: IpAddr) -> HairpinSupport {
    let cur_nic = crate::discovery::cached_or_compute_local_nic_hash();
    let Some(lock) = HAIRPIN_CACHE.get() else {
        return HairpinSupport::Unknown;
    };
    let Ok(g) = lock.read() else {
        return HairpinSupport::Unknown;
    };
    if let Some((nic, ip, support, ts)) = g.as_ref()
        && *nic == cur_nic
        && *ip == public_ip
        && ts.elapsed() < Duration::from_secs(120)
    {
        *support
    } else {
        HairpinSupport::Unknown
    }
}

async fn probe_udp_hairpin_inner(
    sock: &tokio::net::UdpSocket,
    target_addr: SocketAddr,
    timeout: Duration,
) -> HairpinSupport {
    let token: u64 = {
        let r = rand::random::<u64>();
        if r == 0 { 1 } else { r }
    };
    let pkt1 = crate::udp_stream::build_hole_punch_probe_with_token(rand::random(), token);
    if sock.send_to(&pkt1, target_addr).await.is_err() {
        return HairpinSupport::Unsupported;
    }
    let start = tokio::time::Instant::now();
    let total_dur = timeout.clamp(Duration::from_millis(15), Duration::from_millis(250));
    let deadline = start + total_dur;
    let retry_at = start + (total_dur / 3).max(Duration::from_millis(10));
    let mut retried = false;
    let mut buf = [0u8; 256];
    loop {
        let step = tokio::select! {
            _ = tokio::time::sleep_until(deadline) => None,
            _ = tokio::time::sleep_until(retry_at), if !retried && retry_at < deadline => Some(Err(())),
            r = sock.recv_from(&mut buf) => Some(Ok(r)),
        };
        match step {
            None => return HairpinSupport::Unsupported,
            Some(Err(())) => {
                retried = true;
                let pkt2 = crate::udp_stream::build_hole_punch_probe_with_token(rand::random(), token);
                let _ = sock.send_to(&pkt2, target_addr).await;
            }
            Some(Ok(Ok((n, _src)))) => {
                if let Some(tok) = crate::udp_stream::parse_hole_punch_probe_token(&buf[..n])
                    && tok == token
                {
                    return HairpinSupport::Supported;
                }
            }
            Some(Ok(Err(e)))
                if e.kind() == std::io::ErrorKind::ConnectionReset
                    || e.raw_os_error() == Some(10054) =>
            {
                continue;
            }
            Some(Ok(Err(_))) => return HairpinSupport::Unsupported,
        }
    }
}

/// Actively tests whether our NAT gateway loops UDP datagrams back to `mapped_addr` (hairpinning).
/// Cached for 120s per `(nic_hash, public_ip)`; returns in `<2ms` when supported, `<=45ms` when not.
pub async fn probe_udp_hairpin_on_socket(
    sock: &tokio::net::UdpSocket,
    mapped_addr: SocketAddr,
    timeout: Duration,
) -> HairpinSupport {
    let IpAddr::V4(v4) = mapped_addr.ip() else {
        return HairpinSupport::Unknown;
    };
    if !crate::portmap::is_routable_wan_ipv4(v4) || mapped_addr.port() == 0 {
        return HairpinSupport::Unknown;
    }
    let cached = cached_hairpin_support_for_ip(mapped_addr.ip());
    if cached != HairpinSupport::Unknown {
        return cached;
    }
    let support = probe_udp_hairpin_inner(sock, mapped_addr, timeout).await;
    let cur_nic = crate::discovery::cached_or_compute_local_nic_hash();
    if let Ok(mut g) = HAIRPIN_CACHE.get_or_init(|| RwLock::new(None)).write() {
        *g = Some((cur_nic, mapped_addr.ip(), support, Instant::now()));
    }
    support
}

/// Extracts `host:port` (supporting bracketed IPv6 `[::1]:17690`) from a `ws://` / `wss://`
/// self-hosted relay URL when an explicit UDP/TCP port is present, so `kuku-relay`'s built-in
/// RFC 5389 STUN responder can be queried directly over the same port without public port 3478.
pub fn ws_url_to_stun_host_port(ws_url: &str) -> Option<String> {
    let trimmed = ws_url.trim();
    let without_scheme = trimmed
        .strip_prefix("wss://")
        .or_else(|| trimmed.strip_prefix("ws://"))
        .or_else(|| trimmed.strip_prefix("https://"))
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let authority = without_scheme.split(['/', '?']).next()?.trim();
    if authority.is_empty() {
        return None;
    }
    if let Some(after_bracket) = authority.strip_prefix('[') {
        let (v6_host, rest) = after_bracket.split_once("]:")?;
        let port: u16 = rest.parse().ok().filter(|&p| p > 0)?;
        Some(format!("[{v6_host}]:{port}"))
    } else {
        let (host, port_str) = authority.rsplit_once(':')?;
        if host.is_empty() || host.contains(':') {
            return None;
        }
        let port: u16 = port_str.parse().ok().filter(|&p| p > 0)?;
        Some(format!("{host}:{port}"))
    }
}

/// Converts an official `kuku-relay` `ws://`/`wss://` URL into its UDP STUN `host:port` endpoint.
/// Uses an explicit non-TLS port when present (e.g. `:17690`), or defaults `:443` / portless `wss://`
/// proxy URLs to `kuku_proto::RELAY_DEFAULT_NODE_PORT` (`17690/udp`).
pub fn ws_url_to_official_relay_stun_host_port(ws_url: &str) -> Option<String> {
    let trimmed = ws_url.trim();
    let without_scheme = trimmed
        .strip_prefix("wss://")
        .or_else(|| trimmed.strip_prefix("ws://"))
        .or_else(|| trimmed.strip_prefix("https://"))
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let authority = without_scheme.split(['/', '?']).next()?.trim();
    if authority.is_empty() {
        return None;
    }
    if let Some(after_bracket) = authority.strip_prefix('[') {
        let (v6_host, rest) = after_bracket.split_once(']')?;
        let explicit_port = rest
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .filter(|&p| p > 0 && p != 443 && p != 80);
        let port = explicit_port.unwrap_or(kuku_proto::RELAY_DEFAULT_NODE_PORT);
        return Some(format!("[{v6_host}]:{port}"));
    }
    let (host, explicit_port) = match authority.rsplit_once(':') {
        Some((h, p_str)) if !h.is_empty() && !h.contains(':') => {
            let p = p_str
                .parse::<u16>()
                .ok()
                .filter(|&n| n > 0 && n != 443 && n != 80);
            (h, p)
        }
        _ => (authority, None),
    };
    if host.is_empty() || host.contains(':') {
        return None;
    }
    let port = explicit_port.unwrap_or(kuku_proto::RELAY_DEFAULT_NODE_PORT);
    Some(format!("{host}:{port}"))
}

/// Registers configured self-hosted `kuku-relay` endpoints as auxiliary RFC 5389 STUN servers.
pub fn register_self_hosted_stun_ws_urls<'a, I>(urls: I)
where
    I: IntoIterator<Item = &'a str>,
{
    let lock = SELF_HOSTED_STUN_ENDPOINTS.get_or_init(|| RwLock::new(Vec::new()));
    let Ok(mut guard) = lock.write() else {
        return;
    };
    for u in urls {
        if let Some(hp) = ws_url_to_stun_host_port(u)
            && !guard.contains(&hp)
        {
            if guard.len() >= 8 {
                guard.remove(0);
            }
            guard.push(hp);
        }
    }
}

pub fn registered_self_hosted_stun_servers() -> Vec<String> {
    SELF_HOSTED_STUN_ENDPOINTS
        .get()
        .and_then(|lk| lk.read().ok())
        .map(|g| g.clone())
        .unwrap_or_default()
}

/// Registers low-RTT official `kuku-relay` endpoints as auxiliary RFC 5389 STUN servers.
pub fn register_official_relay_stun_ws_urls<'a, I>(urls: I)
where
    I: IntoIterator<Item = &'a str>,
{
    let mut next_eps: Vec<String> = Vec::new();
    for u in urls {
        if let Some(hp) = ws_url_to_official_relay_stun_host_port(u)
            && !next_eps.contains(&hp)
        {
            next_eps.push(hp);
            if next_eps.len() >= 3 {
                break;
            }
        }
    }
    if next_eps.is_empty() {
        return;
    }
    let lock = OFFICIAL_RELAY_STUN_ENDPOINTS.get_or_init(|| RwLock::new(Vec::new()));
    if let Ok(mut guard) = lock.write() {
        *guard = next_eps;
    }
}

pub fn registered_official_relay_stun_servers() -> Vec<String> {
    OFFICIAL_RELAY_STUN_ENDPOINTS
        .get()
        .and_then(|lk| lk.read().ok())
        .map(|g| g.clone())
        .unwrap_or_default()
}

/// Non-blocking 0ms read of the last STUN-discovered routable public IPv4 address (if fresh).
/// Used by `smart_connect` to distinguish true same-LAN from RFC1918 `/24` collisions across cities
/// without being fooled by HTTP system proxies.
pub fn cached_stun_public_ipv4() -> Option<Ipv4Addr> {
    let lock = STUN_CACHE.get()?;
    let guard = lock.read().ok()?;
    let entry = (*guard)?;
    if entry.recorded_at.elapsed() >= STUN_PUBLIC_IP_HINT_TTL {
        return None;
    }
    match entry.mapped?.ip() {
        IpAddr::V4(v4) if crate::portmap::is_routable_wan_ipv4(v4) => Some(v4),
        _ => None,
    }
}

const STUN_FALLBACK_PUBLIC_V4_LITERALS: [([u8; 4], u16); 2] = [
    ([162, 159, 207, 0], 3478),  // Cloudflare Anycast STUN (`stun.cloudflare.com`)
    ([74, 125, 250, 129], 19302), // Google Public STUN (`stun.l.google.com`)
];

/// Returns true iff `addr` is a publicly routable unicast IPv4 STUN endpoint, strictly rejecting
/// Fake-IP TUN (`198.18.0.0/15`), RFC1918 private LAN, CGNAT (`100.64.0.0/10`), loopback, and link-local.
#[inline]
pub(crate) fn is_valid_public_stun_server_addr(addr: SocketAddr) -> bool {
    match addr.ip() {
        IpAddr::V4(v4) => {
            addr.port() > 0
                && !crate::ws::is_fake_tun_ipv4(IpAddr::V4(v4))
                && crate::ws::is_public_unicast_ipv4(v4)
        }
        IpAddr::V6(_) => false,
    }
}

pub(crate) fn filter_public_stun_dns_addrs<I>(candidates: I) -> Vec<SocketAddr>
where
    I: IntoIterator<Item = SocketAddr>,
{
    let mut out = Vec::new();
    for sa in candidates {
        if is_valid_public_stun_server_addr(sa)
            && !out.iter().any(|existing: &SocketAddr| existing.ip() == sa.ip())
        {
            out.push(sa);
        }
    }
    out
}

/// Resolves an optional explicit self-hosted `kuku-relay` STUN `host:port` endpoint, permitting
/// loopback (`127.0.0.1`) and intranet literals while bypassing Fake-IP TUN (`198.18.0.0/15`) DNS.
pub(crate) async fn resolve_extra_stun_server_addr(ext: &str) -> Option<SocketAddr> {
    let clean = ext.trim();
    if clean.is_empty() {
        return None;
    }
    if let Ok(sa) = clean.parse::<SocketAddr>() {
        return (sa.is_ipv4() && sa.port() > 0 && !crate::ws::is_fake_tun_ipv4(sa.ip()))
            .then_some(sa);
    }
    let phys_bind = crate::discovery::find_primary_physical_egress_v4_if_tun_active();
    if let Some((h_only, p_str)) = clean.rsplit_once(':')
        && let Ok(port) = p_str.parse::<u16>()
        && port > 0
        && crate::ws::is_domain_hostname(h_only)
        && let Some(pb) = phys_bind
        && let Some(real_sa) = crate::ws::resolve_real_ipv4_via_physical_dns(
            h_only,
            port,
            pb,
            Duration::from_millis(100),
        )
        .await
        .into_iter()
        .next()
    {
        return Some(real_sa);
    }
    let os_resolved = tokio::time::timeout(Duration::from_millis(65), tokio::net::lookup_host(clean))
        .await
        .ok()
        .and_then(|r| r.ok())
        .and_then(|mut it| {
            it.find(|a| a.is_ipv4() && a.port() > 0 && !crate::ws::is_fake_tun_ipv4(a.ip()))
        });
    if os_resolved.is_some() {
        return os_resolved;
    }
    if let Some((h_only, p_str)) = clean.rsplit_once(':')
        && let Ok(port) = p_str.parse::<u16>()
        && port > 0
        && crate::ws::is_domain_hostname(h_only)
    {
        return crate::ws::resolve_real_ipv4_via_physical_dns(
            h_only,
            port,
            phys_bind.unwrap_or((Ipv4Addr::UNSPECIFIED, None)),
            Duration::from_millis(110),
        )
        .await
        .into_iter()
        .next();
    }
    None
}

/// Asynchronously pre-warms `STUN_DNS_CACHE` for the active STUN server list (defaulting to
/// `DynamicNetworkProfile::default().stun_servers`). Non-fatal, bounded in duration, and
/// single-flight throttled so overlapping callers do not trigger redundant DNS storms.
#[cfg_attr(not(feature = "cloud"), allow(dead_code))]
pub(crate) async fn prewarm_stun_dns_cache() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static PREWARM_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
    struct PrewarmGuard;
    impl Drop for PrewarmGuard {
        fn drop(&mut self) {
            PREWARM_IN_FLIGHT.store(false, Ordering::Release);
        }
    }
    if PREWARM_IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let _guard = PrewarmGuard;
    let prof = crate::net_profile::active_network_profile();
    if !prof.enable_stun_discovery {
        return;
    }
    let servers = if prof.stun_servers.is_empty() {
        kuku_proto::DynamicNetworkProfile::default().stun_servers
    } else {
        prof.stun_servers
    };
    let _ = tokio::time::timeout(
        Duration::from_millis(1200),
        resolve_stun_server_addrs(&servers),
    )
    .await;
}

pub(crate) async fn resolve_stun_server_addrs(stun_servers: &[String]) -> Vec<SocketAddr> {
    let key: Vec<String> = stun_servers.iter().take(6).cloned().collect();
    if key.is_empty() {
        return Vec::new();
    }
    let cache = STUN_DNS_CACHE.get_or_init(|| RwLock::new(None));
    if let Ok(guard) = cache.read()
        && let Some((ref cached_key, ref addrs, ts)) = *guard
        && *cached_key == key
        && ts.elapsed() < STUN_DNS_CACHE_TTL
        && !addrs.is_empty()
        && addrs.iter().all(|a| !crate::ws::is_fake_tun_ipv4(a.ip()))
    {
        return addrs.clone();
    }

    let phys_bind = crate::discovery::find_primary_physical_egress_v4_if_tun_active();
    let mut resolved = Vec::with_capacity(key.len());
    let mut dns_set = tokio::task::JoinSet::new();
    for host in &key {
        if let Ok(sa) = host.parse::<SocketAddr>() {
            if sa.is_ipv4()
                && sa.port() > 0
                && !crate::ws::is_fake_tun_ipv4(sa.ip())
                && !resolved.iter().any(|a: &SocketAddr| a.ip() == sa.ip())
            {
                resolved.push(sa);
            }
            continue;
        }
        let host_str = host.clone();
        dns_set.spawn(async move {
            let parsed_hp = host_str
                .rsplit_once(':')
                .and_then(|(h, p)| p.parse::<u16>().ok().filter(|&n| n > 0).map(|n| (h, n)));
            // When `tun_active == true`, query domestic physical DNS (`223.5.5.5` / `119.29.29.29`)
            // directly on the hardware NIC FIRST so `stun.qq.com` / `stun.miwifi.com` / `stun.chat.bilibili.com`
            // never get hijacked by `198.18.0.0/15` Fake-IP DNS or overseas split-horizon resolvers.
            if let (Some(pb), Some((h_only, port))) = (phys_bind, parsed_hp)
                && crate::ws::is_domain_hostname(h_only)
                && let Some(real_sa) = filter_public_stun_dns_addrs(
                    crate::ws::resolve_real_ipv4_via_physical_dns(
                        h_only,
                        port,
                        pb,
                        Duration::from_millis(250),
                    )
                    .await,
                )
                .into_iter()
                .next()
            {
                return Some(real_sa);
            }
            let os_cand = tokio::time::timeout(
                Duration::from_millis(250),
                tokio::net::lookup_host(host_str.as_str()),
            )
            .await
            .ok()
            .and_then(|r| r.ok())
            .and_then(|it| filter_public_stun_dns_addrs(it).into_iter().next());
            if os_cand.is_some() {
                return os_cand;
            }
            // Router-level or unrecognized Fake-IP DNS intercepted `lookup_host`: bypass via direct UDP DNS.
            if phys_bind.is_none()
                && let Some((h_only, port)) = parsed_hp
                && crate::ws::is_domain_hostname(h_only)
            {
                return filter_public_stun_dns_addrs(
                    crate::ws::resolve_real_ipv4_via_physical_dns(
                        h_only,
                        port,
                        (Ipv4Addr::UNSPECIFIED, None),
                        Duration::from_millis(250),
                    )
                    .await,
                )
                .into_iter()
                .next();
            }
            None
        });
    }
    while let Some(res) = dns_set.join_next().await {
        if let Ok(Some(addr)) = res
            && !resolved.iter().any(|a: &SocketAddr| a.ip() == addr.ip())
        {
            resolved.push(addr);
        }
    }
    if !resolved.is_empty() {
        if let Ok(mut guard) = cache.write() {
            *guard = Some((key, resolved.clone(), Instant::now()));
        }
        return resolved;
    }
    STUN_FALLBACK_PUBLIC_V4_LITERALS
        .into_iter()
        .map(|(oct, p)| SocketAddr::from((oct, p)))
        .collect()
}

struct StunSingleflightGuard {
    slot: &'static StunFlightSlot,
    flight_id: u64,
    tx: Option<watch::Sender<Option<StunFlightOutcome>>>,
}

impl StunSingleflightGuard {
    fn complete(mut self, result: Option<SocketAddr>) {
        if let Ok(mut g) = self.slot.lock()
            && g.as_ref().is_some_and(|(id, _)| *id == self.flight_id)
        {
            *g = None;
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(result));
        }
    }
}

impl Drop for StunSingleflightGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            if let Ok(mut g) = self.slot.lock()
                && g.as_ref().is_some_and(|(id, _)| *id == self.flight_id)
            {
                *g = None;
            }
            let _ = tx.send(Some(None));
        }
    }
}

/// Cancel-safe singleflight deduplicator: coalesces concurrent STUN probes onto a single UDP burst
/// while allowing each caller to enforce its own bounded `wait_timeout`.
async fn execute_stun_singleflight_with<F, Fut>(
    slot: &'static StunFlightSlot,
    cache: &'static RwLock<Option<StunCacheEntry>>,
    wait_timeout: Duration,
    runner: F,
) -> Option<SocketAddr>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Option<SocketAddr>> + Send + 'static,
{
    if let Ok(g) = cache.read()
        && let Some(entry) = *g
    {
        let ttl = if entry.mapped.is_some() {
            STUN_POSITIVE_CACHE_TTL
        } else {
            STUN_NEGATIVE_CACHE_TTL
        };
        if entry.recorded_at.elapsed() < ttl {
            return entry.mapped;
        }
    }

    let mut rx = {
        let mut guard = match slot.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some((_, ref existing_rx)) = *guard {
            existing_rx.clone()
        } else {
            let flight_id = STUN_FLIGHT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let (tx, rx) = watch::channel::<Option<Option<SocketAddr>>>(None);
            *guard = Some((flight_id, rx.clone()));
            let flight_guard = StunSingleflightGuard {
                slot,
                flight_id,
                tx: Some(tx),
            };
            tokio::spawn(async move {
                let mapped = runner().await;
                if let Ok(mut cg) = cache.write() {
                    *cg = Some(StunCacheEntry {
                        mapped,
                        recorded_at: Instant::now(),
                    });
                }
                flight_guard.complete(mapped);
            });
            rx
        }
    };

    if let Some(done) = *rx.borrow_and_update() {
        return done;
    }
    let wait_fut = async move {
        loop {
            if rx.changed().await.is_err() {
                return None;
            }
            if let Some(done) = *rx.borrow_and_update() {
                return done;
            }
        }
    };
    tokio::time::timeout(wait_timeout, wait_fut)
        .await
        .ok()
        .flatten()
}

/// Discovers the real direct ISP public `ip:port` on an EXISTING `tokio::net::UdpSocket`
/// so controller punch sockets preserve the exact 4-tuple NAT pinhole they just queried!
pub async fn discover_stun_on_udp_socket(
    sock: &tokio::net::UdpSocket,
    timeout: Duration,
) -> Option<SocketAddr> {
    discover_stun_on_udp_socket_with_extra(sock, None, timeout).await
}

/// Discovers the NAT-mapped `ip:port` on an EXISTING `tokio::net::UdpSocket`, querying an optional
/// self-hosted `kuku-relay` built-in STUN endpoint (`extra_stun_server`) in parallel with global STUN
/// servers so zero-login and intranet/port-3478-blocked networks still achieve 1-RTT UDP hole-punching.
pub async fn discover_stun_on_udp_socket_with_extra(
    sock: &tokio::net::UdpSocket,
    extra_stun_server: Option<&str>,
    timeout: Duration,
) -> Option<SocketAddr> {
    discover_stun_candidates_on_udp_socket_with_extra(sock, extra_stun_server, timeout)
        .await
        .into_iter()
        .next()
}

/// Discovers NAT-mapped `SocketAddr` candidates (including sequential port-stride predictions when
/// Probes up to 6 independent STUN servers on an existing UDP socket and produces a structured
/// [`NatProbeReport`] (fine-grained NAT behavior, signed stride, mapped addresses, and stride
/// predictions), breaking immediately once `Cone` is confirmed or waiting up to 65ms for a 3rd
/// observation whenever ports differ so `SymmetricEasyInc/Dec` vs `SymmetricHard` is accurately split.
pub async fn discover_stun_report_on_udp_socket_with_extra(
    sock: &tokio::net::UdpSocket,
    extra_stun_server: Option<&str>,
    timeout: Duration,
) -> NatProbeReport {
    let prof = crate::net_profile::active_network_profile();
    let u_preflight = execute_udp_preflight();
    if u_preflight.state == UdpPreflightState::Blocked {
        return NatProbeReport {
            behavior: NatBehaviorKind::Blocked,
            ..Default::default()
        };
    }
    if (!prof.enable_stun_discovery && extra_stun_server.is_none())
        || !u_preflight.allows_punch_with_intranet(extra_stun_server.is_some())
    {
        return NatProbeReport::default();
    }

    let mut extra_resolved: Option<SocketAddr> = None;
    if let Some(ext) = extra_stun_server.map(str::trim).filter(|s| !s.is_empty()) {
        extra_resolved = resolve_extra_stun_server_addr(ext).await;
    }

    let allow_loopback = extra_resolved.is_some_and(|sa| sa.ip().is_loopback());
    let stun_targets = if allow_loopback {
        // Loopback self-hosted relay (local test / local tunnel): query only the local relay STUN port.
        extra_resolved.into_iter().collect::<Vec<_>>()
    } else {
        let mut combined_hosts: Vec<String> = Vec::with_capacity(8);
        for sh_ep in registered_self_hosted_stun_servers() {
            if !combined_hosts.contains(&sh_ep) {
                combined_hosts.push(sh_ep);
            }
        }
        if prof.enable_stun_discovery {
            for s in &prof.stun_servers {
                if !combined_hosts.contains(s) {
                    combined_hosts.push(s.clone());
                }
            }
            for rel_ep in registered_official_relay_stun_servers() {
                if !combined_hosts.contains(&rel_ep) {
                    combined_hosts.push(rel_ep);
                }
            }
        }
        let mut targets = resolve_stun_server_addrs(&combined_hosts).await;
        if let Some(ext_sa) = extra_resolved
            && !targets.iter().any(|a| a.ip() == ext_sa.ip() && a.port() == ext_sa.port())
        {
            targets.insert(0, ext_sa);
        }
        targets
    };
    if stun_targets.is_empty() {
        return NatProbeReport::default();
    }
    let mut sent_reqs: Vec<(SocketAddr, [u8; 12], [u8; 20])> =
        Vec::with_capacity(stun_targets.len().min(6));
    for addr in stun_targets.into_iter().take(6) {
        let txid: [u8; 12] = rand::random();
        let req = build_stun_binding_request(&txid);
        if sock.send_to(&req, addr).await.is_ok() {
            sent_reqs.push((addr, txid, req));
        }
    }
    if sent_reqs.is_empty() {
        return NatProbeReport::default();
    }
    let hard_deadline = tokio::time::Instant::now()
        + timeout.clamp(Duration::from_millis(55), Duration::from_millis(500));
    let retransmit_at = tokio::time::Instant::now() + Duration::from_millis(90);
    let mut retransmitted = false;
    let mut current_deadline = hard_deadline;
    let mut observed: Vec<(usize, SocketAddr, bool)> = Vec::with_capacity(sent_reqs.len());
    let mut buf = [0u8; 256];
    loop {
        enum StunWaitStep {
            Timeout,
            Retransmit,
            Recv(std::io::Result<(usize, SocketAddr)>),
        }
        let step = tokio::select! {
            _ = tokio::time::sleep_until(current_deadline) => StunWaitStep::Timeout,
            _ = tokio::time::sleep_until(retransmit_at), if !retransmitted && retransmit_at < current_deadline => StunWaitStep::Retransmit,
            r = sock.recv_from(&mut buf) => StunWaitStep::Recv(r),
        };
        let (n, _) = match step {
            StunWaitStep::Timeout => break,
            StunWaitStep::Retransmit => {
                retransmitted = true;
                for (idx, (addr, _, req)) in sent_reqs.iter().enumerate() {
                    if !observed.iter().any(|(i, _, _)| *i == idx) {
                        let _ = sock.send_to(req, *addr).await;
                    }
                }
                continue;
            }
            StunWaitStep::Recv(Ok(pair)) => pair,
            StunWaitStep::Recv(Err(e))
                if e.kind() == std::io::ErrorKind::ConnectionReset
                    || e.raw_os_error() == Some(10054) =>
            {
                continue;
            }
            StunWaitStep::Recv(Err(_)) => break,
        };
        let matched = sent_reqs
            .iter()
            .enumerate()
            .find_map(|(idx, (_, txid, _))| {
                parse_stun_binding_response(&buf[..n], txid).map(|m| (idx, m))
            });
        if let Some((idx, mapped)) = matched
            && !mapped.ip().is_unspecified()
            && (!mapped.ip().is_loopback() || allow_loopback)
            && mapped.port() > 0
            && !observed.iter().any(|(i, _, _)| *i == idx)
        {
            if let IpAddr::V4(v4) = mapped.ip()
                && crate::portmap::is_routable_wan_ipv4(v4)
                && let Ok(mut g) = STUN_CACHE.get_or_init(|| RwLock::new(None)).write()
            {
                *g = Some(StunCacheEntry {
                    mapped: Some(mapped),
                    recorded_at: Instant::now(),
                });
            }
            observed.push((idx, mapped, retransmitted));
            if sent_reqs.len() <= 1 || observed.len() >= 3 {
                break;
            }
            if observed.len() == 1 {
                // Wait up to 120ms (clamped by hard_deadline) for a 2nd independent STUN observation
                // so Android mobile / Wi-Fi networks classify NAT behavior instead of staying Unknown.
                current_deadline =
                    hard_deadline.min(tokio::time::Instant::now() + Duration::from_millis(120));
            } else if observed.len() == 2 {
                // If both STUN servers match (`Cone`), finish immediately; if ports differ, give up to
                // 65ms (within hard_deadline) for a 3rd server to verify Inc/Dec stride vs Hard random!
                if observed[0].1 == observed[1].1 {
                    break;
                }
                current_deadline =
                    hard_deadline.min(tokio::time::Instant::now() + Duration::from_millis(65));
            }
        }
    }
    if observed.is_empty() {
        return NatProbeReport::default();
    }
    observed.sort_by_key(|(idx, _, _)| *idx);
    let ordered_addrs: Vec<SocketAddr> = observed.iter().map(|(_, sa, _)| *sa).collect();
    let mut indexed_for_stride: Vec<(usize, SocketAddr)> = observed
        .iter()
        .filter(|(_, _, is_retx)| !*is_retx)
        .map(|&(idx, sa, _)| (idx, sa))
        .collect();
    if indexed_for_stride.len() < 2 {
        indexed_for_stride = observed.iter().map(|&(idx, sa, _)| (idx, sa)).collect();
    }
    let local_port = sock.local_addr().map(|a| a.port()).unwrap_or(0);
    let local_ips: Vec<IpAddr> = crate::discovery::detect_local_lan_ips(0)
        .into_iter()
        .filter_map(|s| s.parse::<IpAddr>().ok())
        .collect();
    let (behavior, stride) =
        classify_nat_behavior_indexed(&indexed_for_stride, local_port, &local_ips);

    let mut out: Vec<SocketAddr> = Vec::with_capacity(8);
    for sa in &ordered_addrs {
        if !out.contains(sa) {
            out.push(*sa);
        }
    }
    if stride != 0
        && let Some(&(last_idx, last_sa, _)) = observed.last()
    {
        for p in compute_stride_predicted_ports_after_batch(
            sent_reqs.len(),
            last_idx,
            last_sa.port(),
            stride,
            5,
        ) {
            let cand = SocketAddr::new(last_sa.ip(), p);
            if !out.contains(&cand) {
                out.push(cand);
            }
        }
    }
    let hairpin = ordered_addrs
        .first()
        .map(|sa| cached_hairpin_support_for_ip(sa.ip()))
        .unwrap_or(HairpinSupport::Unknown);
    let report = NatProbeReport {
        behavior,
        stride,
        mapped_addrs: out,
        hairpin,
    };
    let cur_nic = crate::discovery::cached_or_compute_local_nic_hash();
    cache_nat_behavior_report(cur_nic, report.clone());
    report
}

/// Probes multiple independent STUN servers (adding at most a brief grace window if
/// `>= 2` distinct STUN servers reply) on an EXISTING `tokio::net::UdpSocket`.
pub async fn discover_stun_candidates_on_udp_socket_with_extra(
    sock: &tokio::net::UdpSocket,
    extra_stun_server: Option<&str>,
    timeout: Duration,
) -> Vec<SocketAddr> {
    discover_stun_report_on_udp_socket_with_extra(sock, extra_stun_server, timeout)
        .await
        .mapped_addrs
}

async fn run_stun_probe_once(
    local_port: u16,
    stun_servers: Arc<[String]>,
    eff_timeout: Duration,
) -> Option<SocketAddr> {
    let sock = bind_physical_or_any_v4_udp_socket(local_port)?;

    let stun_targets = resolve_stun_server_addrs(&stun_servers).await;
    if stun_targets.is_empty() {
        return None;
    }
    let txid: [u8; 12] = rand::random();
    let req = build_stun_binding_request(&txid);
    let mut sent_any = false;
    for addr in stun_targets {
        if sock.send_to(&req, addr).await.is_ok() {
            sent_any = true;
        }
    }
    if !sent_any {
        return None;
    }

    let deadline = tokio::time::Instant::now() + eff_timeout;
    let mut buf = [0u8; 256];
    loop {
        let step = tokio::select! {
            _ = tokio::time::sleep_until(deadline) => None,
            r = sock.recv_from(&mut buf) => Some(r),
        };
        let (n, _) = match step {
            None => break,
            Some(Ok(pair)) => pair,
            Some(Err(e))
                if e.kind() == std::io::ErrorKind::ConnectionReset
                    || e.raw_os_error() == Some(10054) =>
            {
                continue;
            }
            Some(Err(_)) => break,
        };
        if let Some(mapped) = parse_stun_binding_response(&buf[..n], &txid)
            && !mapped.ip().is_unspecified()
            && !mapped.ip().is_loopback()
            && !crate::ws::is_fake_tun_ipv4(mapped.ip())
            && mapped.port() > 0
        {
            return Some(mapped);
        }
    }
    None
}

/// Discovers the real direct ISP public `ip:port` via RFC 5389 UDP STUN,
/// driven dynamically by `DynamicNetworkProfile` (`stun_servers` + `enable_stun_discovery`).
/// Coalesces concurrent `local_port == 0` callers via singleflight deduplication so parallel tasks
/// share a single STUN burst rather than multiplying DNS/UDP packets.
pub async fn discover_stun_mapped_addr(local_port: u16, timeout: Duration) -> Option<SocketAddr> {
    let prof = crate::net_profile::active_network_profile();
    if !prof.enable_stun_discovery || !execute_udp_preflight().allows_wan_punch() {
        return None;
    }
    let prof_timeout = Duration::from_millis(prof.stun_timeout_ms.clamp(60, 1500) as u64);
    let eff_timeout = if timeout.is_zero() {
        prof_timeout
    } else {
        timeout.min(prof_timeout.max(Duration::from_millis(120)))
    };
    let servers: Arc<[String]> = Arc::from(prof.stun_servers);

    if local_port == 0 {
        let slot = STUN_SINGLEFLIGHT.get_or_init(|| Mutex::new(None));
        let cache = STUN_CACHE.get_or_init(|| RwLock::new(None));
        let flight_timeout = prof_timeout.max(Duration::from_millis(140));
        return execute_stun_singleflight_with(slot, cache, eff_timeout, move || {
            run_stun_probe_once(0, servers, flight_timeout)
        })
        .await;
    }

    run_stun_probe_once(local_port, servers, eff_timeout).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn udp_preflight_executes_quickly_and_allows_loopback() {
        let rep = run_udp_preflight_uncached();
        assert_ne!(rep.state, UdpPreflightState::Blocked);
        assert!(
            rep.allows_peer("127.0.0.1:17582".parse().unwrap()),
            "loopback peer must always be permitted when local UDP sockets work"
        );
        let loop_only = UdpPreflightReport {
            state: UdpPreflightState::LoopbackOnly,
            ipv4_route_ok: false,
            ipv6_route_ok: false,
            elapsed_us: 50,
        };
        assert!(loop_only.allows_peer("192.168.1.20:17582".parse().unwrap()));
        assert!(!loop_only.allows_peer("8.8.8.8:17582".parse().unwrap()));
        assert!(!loop_only.allows_wan_punch());

        let blocked = UdpPreflightReport {
            state: UdpPreflightState::Blocked,
            ipv4_route_ok: false,
            ipv6_route_ok: false,
            elapsed_us: 10,
        };
        assert!(!blocked.allows_peer("127.0.0.1:17582".parse().unwrap()));
        assert!(!blocked.allows_wan_punch());
    }

    #[test]
    fn nat_classifier_distinguishes_cone_and_symmetric_mappings() {
        let a: SocketAddr = "203.0.113.8:54321".parse().unwrap();
        let b: SocketAddr = "203.0.113.8:54321".parse().unwrap();
        let c: SocketAddr = "203.0.113.8:54999".parse().unwrap();

        assert_eq!(classify_nat_from_observed_endpoints(&[a]), LocalNatKind::Unknown);
        assert_eq!(
            classify_nat_from_observed_endpoints(&[a, b]),
            LocalNatKind::EndpointIndependentCone
        );
        assert_eq!(
            classify_nat_from_observed_endpoints(&[a, c]),
            LocalNatKind::Symmetric
        );
    }

    #[test]
    fn stun_rfc5389_xor_mapped_address_round_trips_ipv4_and_ipv6() {
        let txid = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let req = build_stun_binding_request(&txid);
        assert_eq!(&req[0..2], &[0x00, 0x01]);
        assert_eq!(&req[4..8], &[0x21, 0x12, 0xA4, 0x42]);
        assert_eq!(&req[8..20], &txid);

        // Build synthetic STUN Binding Success Response with XOR-MAPPED-ADDRESS IPv4 114.114.114.114:17582
        let port: u16 = 17582;
        let xport = port ^ 0x2112;
        let xip = u32::from(Ipv4Addr::new(114, 114, 114, 114)) ^ STUN_MAGIC_COOKIE;
        let mut resp = Vec::new();
        resp.extend_from_slice(&0x0101u16.to_be_bytes());
        resp.extend_from_slice(&12u16.to_be_bytes());
        resp.extend_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
        resp.extend_from_slice(&txid);
        resp.extend_from_slice(&0x0020u16.to_be_bytes());
        resp.extend_from_slice(&8u16.to_be_bytes());
        resp.push(0x00);
        resp.push(0x01);
        resp.extend_from_slice(&xport.to_be_bytes());
        resp.extend_from_slice(&xip.to_be_bytes());

        let parsed = parse_stun_binding_response(&resp, &txid).expect("valid STUN XOR-MAPPED v4");
        assert_eq!(parsed, "114.114.114.114:17582".parse::<SocketAddr>().unwrap());
    }

    #[tokio::test]
    async fn stun_singleflight_coalesces_concurrent_callers_and_caches_result() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        static TEST_SLOT: OnceLock<StunFlightSlot> = OnceLock::new();
        static TEST_CACHE: OnceLock<RwLock<Option<StunCacheEntry>>> = OnceLock::new();

        let slot = TEST_SLOT.get_or_init(|| Mutex::new(None));
        let cache = TEST_CACHE.get_or_init(|| RwLock::new(None));
        *cache.write().unwrap() = None;

        let invocations = Arc::new(AtomicUsize::new(0));
        let expected: SocketAddr = "203.0.113.77:51820".parse().unwrap();
        let mut set = tokio::task::JoinSet::new();
        for _ in 0..6 {
            let cnt = Arc::clone(&invocations);
            set.spawn(async move {
                execute_stun_singleflight_with(
                    slot,
                    cache,
                    Duration::from_millis(500),
                    move || async move {
                        cnt.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(35)).await;
                        Some(expected)
                    },
                )
                .await
            });
        }
        while let Some(joined) = set.join_next().await {
            assert_eq!(joined.unwrap(), Some(expected));
        }
        assert_eq!(
            invocations.load(Ordering::SeqCst),
            1,
            "6 concurrent STUN callers must share a single underlying STUN flight"
        );

        // Subsequent caller within positive TTL hits cache with 0 network probes
        let cnt2 = Arc::clone(&invocations);
        let cached_hit = execute_stun_singleflight_with(
            slot,
            cache,
            Duration::from_millis(100),
            move || async move {
                cnt2.fetch_add(1, Ordering::SeqCst);
                None
            },
        )
        .await;
        assert_eq!(cached_hit, Some(expected));
        assert_eq!(invocations.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn stun_dns_filter_rejects_fake_ip_rfc1918_cgnat_and_preserves_public_unicast() {
        let raw_dns = vec![
            "198.18.0.45:3478".parse::<SocketAddr>().unwrap(),
            "198.19.255.12:3478".parse::<SocketAddr>().unwrap(),
            "192.168.31.1:3478".parse::<SocketAddr>().unwrap(),
            "10.0.0.53:3478".parse::<SocketAddr>().unwrap(),
            "100.64.12.8:3478".parse::<SocketAddr>().unwrap(),
            "127.0.0.1:3478".parse::<SocketAddr>().unwrap(),
            "169.254.1.1:3478".parse::<SocketAddr>().unwrap(),
            "[2408:8220::1]:3478".parse::<SocketAddr>().unwrap(),
            "162.159.207.0:3478".parse::<SocketAddr>().unwrap(),
            "162.159.207.0:19302".parse::<SocketAddr>().unwrap(), // duplicate IP deduplicated
            "119.29.29.29:3478".parse::<SocketAddr>().unwrap(),
        ];
        let filtered = filter_public_stun_dns_addrs(raw_dns);
        assert_eq!(
            filtered,
            vec![
                "162.159.207.0:3478".parse::<SocketAddr>().unwrap(),
                "119.29.29.29:3478".parse::<SocketAddr>().unwrap(),
            ],
            "Fake-IP 198.18.0.0/15, RFC1918, CGNAT, and loopback must never enter STUN_DNS_CACHE"
        );
    }

    #[test]
    fn official_relay_stun_endpoint_derivation_defaults_to_relay_udp_port() {
        assert_eq!(
            ws_url_to_official_relay_stun_host_port("wss://relay-hk.kukuvm.com"),
            Some(format!(
                "relay-hk.kukuvm.com:{}",
                kuku_proto::RELAY_DEFAULT_NODE_PORT
            ))
        );
        assert_eq!(
            ws_url_to_official_relay_stun_host_port("wss://relay.example.com:443/v1/relay/abc"),
            Some(format!(
                "relay.example.com:{}",
                kuku_proto::RELAY_DEFAULT_NODE_PORT
            ))
        );
        assert_eq!(
            ws_url_to_official_relay_stun_host_port("wss://relay.example.com:17695"),
            Some("relay.example.com:17695".to_owned())
        );
        assert_eq!(
            ws_url_to_official_relay_stun_host_port("wss://[2001:db8::1]"),
            Some(format!(
                "[2001:db8::1]:{}",
                kuku_proto::RELAY_DEFAULT_NODE_PORT
            ))
        );
        register_official_relay_stun_ws_urls(["wss://relay-hk.kukuvm.com"]);
        assert!(
            registered_official_relay_stun_servers()
                .contains(&format!("relay-hk.kukuvm.com:{}", kuku_proto::RELAY_DEFAULT_NODE_PORT))
        );
    }

    #[test]
    fn classify_nat_behavior_distinguishes_open_cone_inc_dec_and_hard() {
        let pub_ip: IpAddr = "203.0.113.42".parse().unwrap();
        let lan_ip: IpAddr = "192.168.1.50".parse().unwrap();

        assert_eq!(
            classify_nat_behavior(&[], 40000, &[lan_ip]),
            (NatBehaviorKind::Unknown, 0)
        );
        assert_eq!(
            classify_nat_behavior(
                &[SocketAddr::new(pub_ip, 40000)],
                40000,
                &[pub_ip],
            ),
            (NatBehaviorKind::OpenInternet, 0)
        );
        assert_eq!(
            classify_nat_behavior(
                &[
                    SocketAddr::new(pub_ip, 45123),
                    SocketAddr::new(pub_ip, 45123),
                ],
                40000,
                &[lan_ip],
            ),
            (NatBehaviorKind::Cone, 0)
        );
        assert_eq!(
            classify_nat_behavior(
                &[
                    SocketAddr::new(pub_ip, 40000),
                    SocketAddr::new(pub_ip, 40002),
                    SocketAddr::new(pub_ip, 40004),
                ],
                40000,
                &[lan_ip],
            ),
            (NatBehaviorKind::SymmetricEasyInc, 2)
        );
        assert_eq!(
            classify_nat_behavior(
                &[
                    SocketAddr::new(pub_ip, 40010),
                    SocketAddr::new(pub_ip, 40007),
                    SocketAddr::new(pub_ip, 40004),
                ],
                40000,
                &[lan_ip],
            ),
            (NatBehaviorKind::SymmetricEasyDec, -3)
        );
        assert_eq!(
            classify_nat_behavior(
                &[
                    SocketAddr::new(pub_ip, 40000),
                    SocketAddr::new(pub_ip, 51234),
                    SocketAddr::new(pub_ip, 21000),
                ],
                40000,
                &[lan_ip],
            ),
            (NatBehaviorKind::SymmetricHard, 0)
        );
        // Split-tunnel VPN leak: 2 servers agree on physical Cone IP:port while 1 server
        // exited via a VPN IP -> consensus Cone (NOT SymmetricHard).
        let vpn_ip: IpAddr = "198.51.100.77".parse().unwrap();
        assert_eq!(
            classify_nat_behavior(
                &[
                    SocketAddr::new(pub_ip, 45123),
                    SocketAddr::new(vpn_ip, 52001),
                    SocketAddr::new(pub_ip, 45123),
                ],
                40000,
                &[lan_ip],
            ),
            (NatBehaviorKind::Cone, 0)
        );
    }

    #[test]
    fn stride_and_birthday_port_generators_respect_bounds_and_uniqueness() {
        let inc = generate_stride_predicted_ports(40000, 3, 4);
        assert!(!inc.is_empty());
        assert!(inc.contains(&40003));
        assert!(inc.contains(&40006));
        let mut inc_unique = std::collections::HashSet::new();
        for &p in &inc {
            assert!((1024..=65535).contains(&p));
            assert!(inc_unique.insert(p));
        }

        let dec = generate_stride_predicted_ports(40000, -4, 4);
        assert!(dec.contains(&39996));
        assert!(dec.contains(&39992));
        for &p in &dec {
            assert!((1024..=65535).contains(&p));
        }

        let low_clamp = generate_stride_predicted_ports(1026, -4, 3);
        for &p in &low_clamp {
            assert!((1024..=65535).contains(&p));
        }
        let high_clamp = generate_stride_predicted_ports(65533, 5, 3);
        for &p in &high_clamp {
            assert!((1024..=65535).contains(&p));
        }

        let bday = generate_birthday_probe_ports(Some(45000), 192);
        assert_eq!(bday.len(), 192);
        let uniq: std::collections::HashSet<u16> = bday.iter().copied().collect();
        assert_eq!(uniq.len(), 192);
        assert!(bday.iter().all(|&p| (1024..=65535).contains(&p)));
    }

    #[tokio::test]
    async fn probe_udp_hairpin_detects_loopback_support_and_timeout_unsupported() {
        let sock = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind loopback udp socket");
        let self_addr = sock.local_addr().unwrap();
        assert_eq!(
            probe_udp_hairpin_inner(&sock, self_addr, Duration::from_millis(80)).await,
            HairpinSupport::Supported
        );

        let silent_sink = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind silent sink udp socket");
        let sink_addr = silent_sink.local_addr().unwrap();
        assert_eq!(
            probe_udp_hairpin_inner(&sock, sink_addr, Duration::from_millis(35)).await,
            HairpinSupport::Unsupported
        );
    }

    #[test]
    fn classify_nat_behavior_indexed_handles_probe_gaps_and_min_stride_safely() {
        let pub_ip: IpAddr = "1.0.0.42".parse().unwrap();
        let lan_ip: IpAddr = "192.168.1.50".parse().unwrap();
        // Probe #1 timed out, #0, #2, #3 returned -> delta between #0 and #2 is 2 steps (+4 total = +2/step)
        let gapped = [
            (0usize, SocketAddr::new(pub_ip, 40000)),
            (2usize, SocketAddr::new(pub_ip, 40004)),
            (3usize, SocketAddr::new(pub_ip, 40006)),
        ];
        assert_eq!(
            classify_nat_behavior_indexed(&gapped, 40000, &[lan_ip]),
            (NatBehaviorKind::SymmetricEasyInc, 2)
        );
        assert!(generate_stride_predicted_ports(40000, i16::MIN, 4).is_empty());
    }

    #[test]
    fn stride_prediction_advances_past_inflight_unanswered_stun_probes() {
        // 6 STUN probes sent (indices 0..=5), last observed is idx=2 at port 40004 with stride +2:
        // unacked tail = 3 (indices 3, 4, 5) -> anchor = 40010 -> predicts starting at 40012.
        let inc = compute_stride_predicted_ports_after_batch(6, 2, 40004, 2, 5);
        assert_eq!(inc, generate_stride_predicted_ports(40010, 2, 5));
        assert!(inc.contains(&40012));

        // Negative stride -1: 5 sent, last observed idx=1 at port 40010:
        // unacked tail = 3 (indices 2, 3, 4) -> anchor = 40007 -> predicts starting at 40006.
        let dec = compute_stride_predicted_ports_after_batch(5, 1, 40010, -1, 5);
        assert_eq!(dec, generate_stride_predicted_ports(40007, -1, 5));
        assert!(dec.contains(&40006));

        // When the last transmitted probe itself replied (no unanswered tail), anchor stays unchanged.
        let no_tail = compute_stride_predicted_ports_after_batch(4, 3, 45000, 3, 5);
        assert_eq!(no_tail, generate_stride_predicted_ports(45000, 3, 5));

        assert!(compute_stride_predicted_ports_after_batch(4, 1, 40000, 0, 5).is_empty());
        assert!(compute_stride_predicted_ports_after_batch(4, 1, 40000, 2, 0).is_empty());
    }

    #[test]
    fn preflight_cache_uses_short_ttl_for_negative_states_and_90s_for_available() {
        assert_eq!(
            preflight_cache_ttl(UdpPreflightState::Available),
            Duration::from_secs(90)
        );
        assert_eq!(
            preflight_cache_ttl(UdpPreflightState::LoopbackOnly),
            Duration::from_secs(3)
        );
        assert_eq!(
            preflight_cache_ttl(UdpPreflightState::Blocked),
            Duration::from_secs(3)
        );

        // Positive Available state stays cached for 90s.
        assert!(is_preflight_cache_fresh(
            UdpPreflightState::Available,
            Duration::from_secs(30)
        ));
        assert!(!is_preflight_cache_fresh(
            UdpPreflightState::Available,
            Duration::from_secs(90)
        ));

        // Negative states expire after 3s so transient cellular/VPN handoff never poisons P2P for 90s.
        assert!(is_preflight_cache_fresh(
            UdpPreflightState::LoopbackOnly,
            Duration::from_secs(2)
        ));
        assert!(!is_preflight_cache_fresh(
            UdpPreflightState::LoopbackOnly,
            Duration::from_secs(3)
        ));
        assert!(is_preflight_cache_fresh(
            UdpPreflightState::Blocked,
            Duration::from_millis(2999)
        ));
        assert!(!is_preflight_cache_fresh(
            UdpPreflightState::Blocked,
            Duration::from_secs(3)
        ));
    }
}
