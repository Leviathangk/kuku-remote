//! Zero-configuration automatic router port mapping (`NAT-PMP` RFC 6886, `PCP` RFC 6887, and
//! `UPnP-IGD` `WANIPConnection` / `WANPPPConnection`) for `KuKu Remote` Direct P2P.
//!
//! Maps the host's `krp_port` (both TCP & UDP) on consumer/SOHO routers in `<120ms` with zero user
//! setup, turning NAT-ed Wi-Fi/Ethernet hosts into 1-RTT direct-connectable peers even when the
//! remote controller is on Symmetric 5G cellular.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

const NAT_PMP_PORT: u16 = 5351;
const LEASE_LIFETIME_SECS: u32 = 3600;
const SSDP_MULTICAST_V4: SocketAddr = SocketAddr::V4(std::net::SocketAddrV4::new(
    Ipv4Addr::new(239, 255, 255, 250),
    1900,
));

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PortMapSnapshot {
    pub external_ip: Option<Ipv4Addr>,
    pub external_tcp_port: Option<u16>,
    pub external_udp_port: Option<u16>,
    pub protocol: &'static str,
    pub updated_at: Option<Instant>,
}

impl PortMapSnapshot {
    pub fn advertised_wan_addrs(&self) -> Vec<String> {
        let Some(ip) = self.external_ip else {
            return Vec::new();
        };
        if !is_routable_wan_ipv4(ip) {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(2);
        if let Some(tp) = self.external_tcp_port.filter(|&p| p > 0) {
            out.push(SocketAddr::new(IpAddr::V4(ip), tp).to_string());
        }
        if let Some(up) = self.external_udp_port.filter(|&p| p > 0) {
            let u_str = format!("udp://{ip}:{up}");
            if !out.contains(&u_str) {
                out.push(u_str);
            }
        }
        out
    }
}

#[derive(Debug, Clone)]
enum ActiveMappingHandle {
    NatPmp {
        local_v4: Ipv4Addr,
        gateway: Ipv4Addr,
        internal_port: u16,
        ext_tcp: Option<u16>,
        ext_udp: Option<u16>,
    },
    Pcp {
        local_v4: Ipv4Addr,
        gateway: Ipv4Addr,
        internal_port: u16,
        nonce_udp: [u8; 12],
        nonce_tcp: [u8; 12],
        ext_tcp: Option<u16>,
        ext_udp: Option<u16>,
    },
    Upnp {
        igd_addr: SocketAddr,
        host_hdr: String,
        ctrl_path: String,
        svc_type: &'static str,
        ext_tcp: Option<u16>,
        ext_udp: Option<u16>,
    },
}

const EPHEMERAL_EXT_PORT_MIN: u16 = 32_768;
const EPHEMERAL_EXT_PORT_MAX: u16 = 60_999;

static PORTMAP_STATE: OnceLock<RwLock<PortMapSnapshot>> = OnceLock::new();
static PORTMAP_WAKE_NOTIFY: OnceLock<tokio::sync::Notify> = OnceLock::new();
static EPHEMERAL_EXT_PORT_CACHE: OnceLock<Mutex<Option<(u64, u16)>>> = OnceLock::new();
static LAST_ACTIVE_MAPPING: OnceLock<Mutex<Option<ActiveMappingHandle>>> = OnceLock::new();

fn roll_ephemeral_ext_port() -> u16 {
    let span = EPHEMERAL_EXT_PORT_MAX - EPHEMERAL_EXT_PORT_MIN + 1;
    EPHEMERAL_EXT_PORT_MIN + (rand::random::<u16>() % span)
}

fn update_cached_ephemeral_ext_port(nic_hash: u64, port: u16) {
    if (EPHEMERAL_EXT_PORT_MIN..=EPHEMERAL_EXT_PORT_MAX).contains(&port)
        && let Ok(mut g) = EPHEMERAL_EXT_PORT_CACHE
            .get_or_init(|| Mutex::new(None))
            .lock()
    {
        *g = Some((nic_hash, port));
    }
}

fn choose_suggested_external_port_with_cfg(
    cfg: &crate::p2p_config::LocalNetworkTransportConfig,
    nic_hash: u64,
    cache: &Mutex<Option<(u64, u16)>>,
) -> u16 {
    if cfg.external_wan_port > 0 {
        return cfg.external_wan_port;
    }
    if cfg.custom_p2p_port >= 1024 {
        return cfg.custom_p2p_port;
    }
    if let Ok(mut g) = cache.lock() {
        if let Some((cached_hash, port)) = *g
            && cached_hash == nic_hash
            && (EPHEMERAL_EXT_PORT_MIN..=EPHEMERAL_EXT_PORT_MAX).contains(&port)
        {
            return port;
        }
        let fresh = roll_ephemeral_ext_port();
        *g = Some((nic_hash, fresh));
        return fresh;
    }
    roll_ephemeral_ext_port()
}

pub(crate) fn choose_suggested_external_port(_krp_port: u16, nic_hash: u64) -> u16 {
    let cfg = crate::p2p_config::snapshot();
    let cache = EPHEMERAL_EXT_PORT_CACHE.get_or_init(|| Mutex::new(None));
    choose_suggested_external_port_with_cfg(&cfg, nic_hash, cache)
}

fn is_portmap_feature_enabled() -> bool {
    crate::net_profile::active_network_profile().enable_upnp_portmap
        || crate::p2p_config::is_local_upnp_enabled()
}

/// Wakes any running `spawn_router_port_mapper` task immediately (e.g. after toggling local UPnP
/// or changing `custom_p2p_port`).
pub fn trigger_portmap_refresh_now() {
    if let Some(n) = PORTMAP_WAKE_NOTIFY.get() {
        n.notify_waiters();
    }
}

/// Returns a concise human-readable summary of the active router port mapping (`ip:port (proto)`).
pub fn active_portmap_summary() -> Option<String> {
    if !is_portmap_feature_enabled() {
        return None;
    }
    let snap = PORTMAP_STATE
        .get()
        .and_then(|lk| lk.read().ok())
        .filter(|snap| {
            snap.updated_at
                .is_some_and(|ts| ts.elapsed() < Duration::from_secs(45 * 60))
        })?
        .clone();
    let ip = snap.external_ip.filter(|ip| is_routable_wan_ipv4(*ip))?;
    let port = snap.external_udp_port.or(snap.external_tcp_port)?;
    Some(format!("{ip}:{port} ({})", snap.protocol))
}

/// Returns currently active router-mapped WAN endpoints (`["ip:tcp_port", "udp://ip:udp_port"]`).
pub fn active_portmap_wan_addrs() -> Vec<String> {
    if !is_portmap_feature_enabled() {
        return Vec::new();
    }
    PORTMAP_STATE
        .get()
        .and_then(|lk| lk.read().ok())
        .filter(|snap| {
            snap.updated_at
                .is_some_and(|ts| ts.elapsed() < Duration::from_secs(45 * 60))
        })
        .map(|snap| snap.advertised_wan_addrs())
        .unwrap_or_default()
}

/// Non-blocking 0ms read of the active router-confirmed external public WAN IPv4 (if fresh).
pub fn active_portmap_external_ipv4() -> Option<Ipv4Addr> {
    if !is_portmap_feature_enabled() {
        return None;
    }
    PORTMAP_STATE
        .get()
        .and_then(|lk| lk.read().ok())
        .filter(|snap| {
            snap.updated_at
                .is_some_and(|ts| ts.elapsed() < Duration::from_secs(45 * 60))
        })
        .and_then(|snap| snap.external_ip)
        .filter(|&ip| is_routable_wan_ipv4(ip))
}

/// Non-blocking 0ms read of the active router-mapped external UDP port (if fresh).
pub fn active_portmap_external_udp_port() -> Option<u16> {
    if !is_portmap_feature_enabled() {
        return None;
    }
    PORTMAP_STATE
        .get()
        .and_then(|lk| lk.read().ok())
        .filter(|snap| {
            snap.updated_at
                .is_some_and(|ts| ts.elapsed() < Duration::from_secs(45 * 60))
        })
        .and_then(|snap| snap.external_udp_port)
        .filter(|&p| p > 0)
}

/// Non-blocking 0ms read of the active router-mapped external TCP port (if fresh).
pub fn active_portmap_external_tcp_port() -> Option<u16> {
    if !is_portmap_feature_enabled() {
        return None;
    }
    PORTMAP_STATE
        .get()
        .and_then(|lk| lk.read().ok())
        .filter(|snap| {
            snap.updated_at
                .is_some_and(|ts| ts.elapsed() < Duration::from_secs(45 * 60))
        })
        .and_then(|snap| snap.external_tcp_port)
        .filter(|&p| p > 0)
}

/// Clears cached router port-mapping state after an OS network switch so stale home-router WAN IPs
/// are never advertised or matched on a new network.
pub fn invalidate_portmap_cache() {
    if let Some(lk) = PORTMAP_STATE.get()
        && let Ok(mut g) = lk.write()
    {
        *g = PortMapSnapshot::default();
    }
    if let Some(lk) = EPHEMERAL_EXT_PORT_CACHE.get()
        && let Ok(mut g) = lk.lock()
    {
        *g = None;
    }
}

/// Returns true only for publicly routable unicast IPv4 addresses (rejecting RFC1918, loopback,
/// link-local, CGNAT `100.64.0.0/10`, and Fake-IP `198.18.0.0/15` double-NAT WAN addresses).
pub fn is_routable_wan_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    if ip.is_private()
        || ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
    {
        return false;
    }
    if o[0] == 100 && (64..=127).contains(&o[1]) {
        return false;
    }
    if o[0] == 198 && (o[1] == 18 || o[1] == 19) {
        return false;
    }
    if o[0] >= 240 {
        return false;
    }
    true
}

fn is_strict_private_gateway_v4(ip: Ipv4Addr) -> bool {
    ip.is_private() && !crate::discovery::is_cgnat_or_sdwan_ipv4(ip)
}

/// Encodes a 12-byte RFC 6886 NAT-PMP port mapping request (`op = 1` UDP, `op = 2` TCP).
pub fn encode_nat_pmp_map_request(
    is_tcp: bool,
    internal_port: u16,
    suggested_ext_port: u16,
    lifetime_secs: u32,
) -> [u8; 12] {
    let mut pkt = [0u8; 12];
    pkt[0] = 0; // version 0
    pkt[1] = if is_tcp { 2 } else { 1 };
    pkt[4..6].copy_from_slice(&internal_port.to_be_bytes());
    pkt[6..8].copy_from_slice(&suggested_ext_port.to_be_bytes());
    pkt[8..12].copy_from_slice(&lifetime_secs.to_be_bytes());
    pkt
}

/// Parses a 12-byte RFC 6886 NAT-PMP external IPv4 response (`op = 128`).
pub fn parse_nat_pmp_external_ip_response(pkt: &[u8]) -> Option<Ipv4Addr> {
    if pkt.len() < 12 || pkt[0] != 0 || pkt[1] != 128 {
        return None;
    }
    let result_code = u16::from_be_bytes([pkt[2], pkt[3]]);
    if result_code != 0 {
        return None;
    }
    let ip = Ipv4Addr::new(pkt[8], pkt[9], pkt[10], pkt[11]);
    is_routable_wan_ipv4(ip).then_some(ip)
}

/// Parses a 16-byte RFC 6886 NAT-PMP mapping response (`op = 129` UDP, `op = 130` TCP).
pub fn parse_nat_pmp_map_response(
    pkt: &[u8],
    is_tcp: bool,
    expected_internal_port: u16,
) -> Option<u16> {
    let expected_op = if is_tcp { 130u8 } else { 129u8 };
    if pkt.len() < 16 || pkt[0] != 0 || pkt[1] != expected_op {
        return None;
    }
    let result_code = u16::from_be_bytes([pkt[2], pkt[3]]);
    let internal_port = u16::from_be_bytes([pkt[8], pkt[9]]);
    let ext_port = u16::from_be_bytes([pkt[10], pkt[11]]);
    let lifetime = u32::from_be_bytes([pkt[12], pkt[13], pkt[14], pkt[15]]);
    if result_code != 0 || internal_port != expected_internal_port || ext_port == 0 || lifetime == 0 {
        return None;
    }
    Some(ext_port)
}

/// Encodes a 60-byte RFC 6887 PCP v2 `MAP` request (`opcode = 1`).
pub fn encode_pcp_map_request(
    local_ip: Ipv4Addr,
    nonce: &[u8; 12],
    is_tcp: bool,
    internal_port: u16,
    suggested_ext_port: u16,
    lifetime_secs: u32,
) -> [u8; 60] {
    let mut pkt = [0u8; 60];
    pkt[0] = 2; // PCP version 2
    pkt[1] = 1; // MAP opcode (R=0)
    pkt[4..8].copy_from_slice(&lifetime_secs.to_be_bytes());
    // Client IPv4-mapped IPv6 (`::ffff:a.b.c.d`) at bytes 8..24
    pkt[18] = 0xff;
    pkt[19] = 0xff;
    pkt[20..24].copy_from_slice(&local_ip.octets());
    // MAP Opcode-specific payload at bytes 24..60
    pkt[24..36].copy_from_slice(nonce);
    pkt[36] = if is_tcp { 6 } else { 17 }; // IANA TCP=6, UDP=17
    pkt[40..42].copy_from_slice(&internal_port.to_be_bytes());
    pkt[42..44].copy_from_slice(&suggested_ext_port.to_be_bytes());
    // Suggested External IP (`::ffff:0.0.0.0`)
    pkt[54] = 0xff;
    pkt[55] = 0xff;
    pkt
}

/// Parses a 60-byte RFC 6887 PCP v2 `MAP` response (`opcode = 0x81`, `result = 0`).
pub fn parse_pcp_map_response(
    pkt: &[u8],
    expected_nonce: &[u8; 12],
    is_tcp: bool,
    expected_internal_port: u16,
) -> Option<(Ipv4Addr, u16)> {
    if pkt.len() < 60 || pkt[0] != 2 || pkt[1] != 0x81 || pkt[3] != 0 {
        return None;
    }
    let expected_proto = if is_tcp { 6u8 } else { 17u8 };
    if &pkt[24..36] != expected_nonce || pkt[36] != expected_proto {
        return None;
    }
    let internal_port = u16::from_be_bytes([pkt[40], pkt[41]]);
    let assigned_port = u16::from_be_bytes([pkt[42], pkt[43]]);
    if internal_port != expected_internal_port || assigned_port == 0 {
        return None;
    }
    // Assigned External IPv4-mapped IPv6 (`::ffff:a.b.c.d`) at bytes 44..60
    if pkt[44..54] != [0u8; 10] || pkt[54] != 0xff || pkt[55] != 0xff {
        return None;
    }
    let ext_ip = Ipv4Addr::new(pkt[56], pkt[57], pkt[58], pkt[59]);
    is_routable_wan_ipv4(ext_ip).then_some((ext_ip, assigned_port))
}

fn discover_candidate_gateways_and_local_v4() -> (Option<Ipv4Addr>, Vec<Ipv4Addr>) {
    let mut gateways: Vec<Ipv4Addr> = Vec::new();
    let mut primary_local: Option<Ipv4Addr> = None;

    #[cfg(any(target_os = "linux", target_os = "android"))]
    if let Ok(routes) = std::fs::read_to_string("/proc/net/route") {
        for line in routes.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() >= 3
                && cols[1] == "00000000"
                && let Ok(gw_le) = u32::from_str_radix(cols[2], 16)
            {
                let b = gw_le.to_le_bytes();
                let gw = Ipv4Addr::new(b[0], b[1], b[2], b[3]);
                if is_strict_private_gateway_v4(gw) && !gateways.contains(&gw) {
                    gateways.push(gw);
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Foundation::ERROR_BUFFER_OVERFLOW;
        use windows::Win32::NetworkManagement::IpHelper::{
            GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
            GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
        };
        use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
        use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

        let flags = GAA_FLAG_INCLUDE_GATEWAYS
            | GAA_FLAG_SKIP_ANYCAST
            | GAA_FLAG_SKIP_MULTICAST
            | GAA_FLAG_SKIP_DNS_SERVER;
        let mut buf_len: u32 = 16 * 1024;
        let mut aligned: Vec<u64> = vec![0u64; (buf_len as usize).div_ceil(8)];
        unsafe {
            let mut rc = GetAdaptersAddresses(
                AF_INET.0 as u32,
                flags,
                None,
                Some(aligned.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
                &mut buf_len,
            );
            if rc == ERROR_BUFFER_OVERFLOW.0 && buf_len > 0 && buf_len <= 4 * 1024 * 1024 {
                aligned.resize((buf_len as usize).div_ceil(8), 0);
                rc = GetAdaptersAddresses(
                    AF_INET.0 as u32,
                    flags,
                    None,
                    Some(aligned.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
                    &mut buf_len,
                );
            }
            if rc == 0 {
                let mut cur: *const IP_ADAPTER_ADDRESSES_LH =
                    aligned.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
                let mut ad_guard = 0usize;
                while !cur.is_null() && ad_guard < 128 {
                    ad_guard += 1;
                    let ad = &*cur;
                    if ad.OperStatus == IfOperStatusUp {
                        let mut gw_ptr = ad.FirstGatewayAddress.cast_const();
                        let mut gw_guard = 0usize;
                        while !gw_ptr.is_null() && gw_guard < 16 {
                            gw_guard += 1;
                            let gwa = &*gw_ptr;
                            let sa_ptr = gwa.Address.lpSockaddr;
                            if !sa_ptr.is_null()
                                && (*sa_ptr).sa_family == AF_INET
                                && gwa.Address.iSockaddrLength >= size_of::<SOCKADDR_IN>() as i32
                            {
                                let sin = &*(sa_ptr as *const SOCKADDR_IN);
                                let gw = Ipv4Addr::from(u32::from_be(sin.sin_addr.S_un.S_addr));
                                if is_strict_private_gateway_v4(gw) && !gateways.contains(&gw) {
                                    gateways.push(gw);
                                }
                            }
                            gw_ptr = gwa.Next.cast_const();
                        }
                    }
                    cur = ad.Next.cast_const();
                }
            }
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        // Verified against macOS SDK <net/route.h> & <sys/sysctl.h>:
        // sizeof(struct rt_msghdr) == 92, rtm_flags at 8, rtm_addrs at 12.
        const CTL_NET_DARWIN: libc::c_int = 4;
        const NET_RT_FLAGS_DARWIN: libc::c_int = 2;
        const RTF_UP_DARWIN: i32 = 0x1;
        const RTF_GATEWAY_DARWIN: i32 = 0x2;
        const RTA_DST_DARWIN: i32 = 0x1;
        const RTA_GATEWAY_DARWIN: i32 = 0x2;
        const RT_MSGHDR_LEN: usize = 92;

        let mut mib = [
            CTL_NET_DARWIN,
            libc::PF_ROUTE,
            0,
            libc::AF_INET,
            NET_RT_FLAGS_DARWIN,
            RTF_GATEWAY_DARWIN,
        ];
        let mut needed: libc::size_t = 0;
        unsafe {
            if libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                std::ptr::null_mut(),
                &mut needed,
                std::ptr::null_mut(),
                0,
            ) == 0
                && needed > 0
                && needed <= 512 * 1024
            {
                let alloc_len = needed.saturating_add(4096);
                let mut buf = vec![0u8; alloc_len];
                let mut actual = alloc_len;
                if libc::sysctl(
                    mib.as_mut_ptr(),
                    mib.len() as libc::c_uint,
                    buf.as_mut_ptr().cast::<libc::c_void>(),
                    &mut actual,
                    std::ptr::null_mut(),
                    0,
                ) == 0
                {
                    let valid_len = actual.min(buf.len());
                    let mut off = 0usize;
                    while off + RT_MSGHDR_LEN <= valid_len {
                        let msglen = u16::from_ne_bytes([buf[off], buf[off + 1]]) as usize;
                        if msglen < RT_MSGHDR_LEN || off + msglen > valid_len {
                            break;
                        }
                        let rtm_flags = i32::from_ne_bytes([
                            buf[off + 8],
                            buf[off + 9],
                            buf[off + 10],
                            buf[off + 11],
                        ]);
                        let rtm_addrs = i32::from_ne_bytes([
                            buf[off + 12],
                            buf[off + 13],
                            buf[off + 14],
                            buf[off + 15],
                        ]);
                        let need_flags = RTF_UP_DARWIN | RTF_GATEWAY_DARWIN;
                        let need_addrs = RTA_DST_DARWIN | RTA_GATEWAY_DARWIN;
                        if (rtm_flags & need_flags) == need_flags
                            && (rtm_addrs & need_addrs) == need_addrs
                        {
                            let dst_off = off + RT_MSGHDR_LEN;
                            let msg_end = off + msglen;
                            if dst_off + 2 <= msg_end {
                                let dst_len = buf[dst_off] as usize;
                                let dst_fam = buf[dst_off + 1];
                                let is_default_dst = if dst_len == 0 {
                                    true
                                } else if dst_fam == libc::AF_INET as u8 && dst_off + 8 <= msg_end {
                                    buf[dst_off + 4..dst_off + 8] == [0, 0, 0, 0]
                                } else {
                                    false
                                };
                                if is_default_dst {
                                    let dst_step = if dst_len == 0 {
                                        4
                                    } else {
                                        (dst_len + 3) & !3
                                    };
                                    let gw_off = dst_off + dst_step;
                                    if gw_off + 8 <= msg_end
                                        && buf[gw_off] as usize >= 8
                                        && buf[gw_off + 1] == libc::AF_INET as u8
                                    {
                                        let gw = Ipv4Addr::new(
                                            buf[gw_off + 4],
                                            buf[gw_off + 5],
                                            buf[gw_off + 6],
                                            buf[gw_off + 7],
                                        );
                                        if is_strict_private_gateway_v4(gw)
                                            && !gateways.contains(&gw)
                                        {
                                            gateways.push(gw);
                                        }
                                    }
                                }
                            }
                        }
                        off += msglen;
                    }
                }
            }
        }
    }

    for addr_s in crate::discovery::detect_local_lan_ips(0) {
        let Ok(sa) = addr_s.parse::<SocketAddr>() else {
            continue;
        };
        let IpAddr::V4(v4) = sa.ip() else {
            continue;
        };
        if !is_strict_private_gateway_v4(v4) {
            continue;
        }
        if primary_local.is_none() {
            primary_local = Some(v4);
        }
        let o = v4.octets();
        for host_byte in [1u8, 254u8] {
            let cand = Ipv4Addr::new(o[0], o[1], o[2], host_byte);
            if cand != v4 && !gateways.contains(&cand) {
                gateways.push(cand);
            }
        }
    }

    (primary_local, gateways)
}

fn udp_exchange_with_retry<T>(
    sock: &UdpSocket,
    payload: &[u8],
    gw_addr: SocketAddr,
    expected_gw: Ipv4Addr,
    mut parse: impl FnMut(&[u8]) -> Option<T>,
) -> Option<T> {
    let mut buf = [0u8; 128];
    for timeout_ms in [100u64, 180u64] {
        let _ = sock.set_read_timeout(Some(Duration::from_millis(timeout_ms)));
        let _ = sock.send_to(payload, gw_addr);
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        while Instant::now() < deadline {
            let Ok((n, src)) = sock.recv_from(&mut buf) else {
                break;
            };
            if src.ip() != IpAddr::V4(expected_gw) {
                continue;
            }
            if let Some(val) = parse(&buf[..n]) {
                return Some(val);
            }
        }
    }
    None
}

fn try_nat_pmp_or_pcp(
    local_v4: Ipv4Addr,
    gateway: Ipv4Addr,
    krp_port: u16,
    suggested_ext_port: u16,
) -> Option<(PortMapSnapshot, ActiveMappingHandle)> {
    let sock = UdpSocket::bind((local_v4, 0)).ok()?;
    let _ = sock.set_write_timeout(Some(Duration::from_millis(100)));
    let gw_addr = SocketAddr::new(IpAddr::V4(gateway), NAT_PMP_PORT);

    // 1. Try NAT-PMP (RFC 6886)
    if let Some(ext_ip) = udp_exchange_with_retry(
        &sock,
        &[0u8, 0u8],
        gw_addr,
        gateway,
        parse_nat_pmp_external_ip_response,
    ) {
        let udp_req =
            encode_nat_pmp_map_request(false, krp_port, suggested_ext_port, LEASE_LIFETIME_SECS);
        let ext_udp = udp_exchange_with_retry(&sock, &udp_req, gw_addr, gateway, |pkt| {
            parse_nat_pmp_map_response(pkt, false, krp_port)
        });

        let tcp_req =
            encode_nat_pmp_map_request(true, krp_port, suggested_ext_port, LEASE_LIFETIME_SECS);
        let ext_tcp = udp_exchange_with_retry(&sock, &tcp_req, gw_addr, gateway, |pkt| {
            parse_nat_pmp_map_response(pkt, true, krp_port)
        });

        if ext_tcp.is_some() || ext_udp.is_some() {
            return Some((
                PortMapSnapshot {
                    external_ip: Some(ext_ip),
                    external_tcp_port: ext_tcp,
                    external_udp_port: ext_udp,
                    protocol: "nat-pmp",
                    updated_at: Some(Instant::now()),
                },
                ActiveMappingHandle::NatPmp {
                    local_v4,
                    gateway,
                    internal_port: krp_port,
                    ext_tcp,
                    ext_udp,
                },
            ));
        }
    }

    // 2. Try PCP v2 (RFC 6887)
    let nonce_udp: [u8; 12] = rand::random();
    let pcp_udp = encode_pcp_map_request(
        local_v4,
        &nonce_udp,
        false,
        krp_port,
        suggested_ext_port,
        LEASE_LIFETIME_SECS,
    );
    let mut pcp_ip: Option<Ipv4Addr> = None;
    let mut pcp_ext_udp: Option<u16> = None;
    if let Some((ip, port)) = udp_exchange_with_retry(&sock, &pcp_udp, gw_addr, gateway, |pkt| {
        parse_pcp_map_response(pkt, &nonce_udp, false, krp_port)
    }) {
        pcp_ip = Some(ip);
        pcp_ext_udp = Some(port);
    }
    let nonce_tcp: [u8; 12] = rand::random();
    let pcp_tcp = encode_pcp_map_request(
        local_v4,
        &nonce_tcp,
        true,
        krp_port,
        suggested_ext_port,
        LEASE_LIFETIME_SECS,
    );
    let mut pcp_ext_tcp: Option<u16> = None;
    if let Some((ip, port)) = udp_exchange_with_retry(&sock, &pcp_tcp, gw_addr, gateway, |pkt| {
        parse_pcp_map_response(pkt, &nonce_tcp, true, krp_port)
    }) {
        pcp_ip = pcp_ip.or(Some(ip));
        pcp_ext_tcp = Some(port);
    }
    if let Some(ext_ip) = pcp_ip.filter(|_| pcp_ext_tcp.is_some() || pcp_ext_udp.is_some()) {
        return Some((
            PortMapSnapshot {
                external_ip: Some(ext_ip),
                external_tcp_port: pcp_ext_tcp,
                external_udp_port: pcp_ext_udp,
                protocol: "pcp",
                updated_at: Some(Instant::now()),
            },
            ActiveMappingHandle::Pcp {
                local_v4,
                gateway,
                internal_port: krp_port,
                nonce_udp,
                nonce_tcp,
                ext_tcp: pcp_ext_tcp,
                ext_udp: pcp_ext_udp,
            },
        ));
    }
    None
}

fn parse_http_url_private_v4(raw_url: &str) -> Option<(SocketAddr, String, String)> {
    let rest = raw_url.trim().strip_prefix("http://")?;
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host_str, port) = match authority.split_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok()?),
        None => (authority, 80u16),
    };
    let ip: Ipv4Addr = host_str.parse().ok()?;
    if !is_strict_private_gateway_v4(ip) || port == 0 {
        return None;
    }
    Some((
        SocketAddr::new(IpAddr::V4(ip), port),
        authority.to_owned(),
        path.to_owned(),
    ))
}

fn tiny_lan_http_request(
    addr: SocketAddr,
    host_hdr: &str,
    method: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
    body: &str,
) -> Option<(u16, String)> {
    let IpAddr::V4(v4) = addr.ip() else {
        return None;
    };
    if !is_strict_private_gateway_v4(v4) {
        return None;
    }
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(220)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(350)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host_hdr}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        req.push_str(k);
        req.push_str(": ");
        req.push_str(v);
        req.push_str("\r\n");
    }
    req.push_str("\r\n");
    req.push_str(body);
    stream.write_all(req.as_bytes()).ok()?;
    let mut resp_bytes = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                resp_bytes.extend_from_slice(&chunk[..n]);
                if resp_bytes.len() >= 65_536 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&resp_bytes);
    let (hdr_part, body_part) = text
        .split_once("\r\n\r\n")
        .or_else(|| text.split_once("\n\n"))?;
    let status = hdr_part
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .parse::<u16>()
        .ok()?;
    Some((status, body_part.to_owned()))
}

pub(crate) fn extract_xml_tag_value<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    if let Some(start) = xml.find(&open) {
        let val_start = start + open.len();
        if let Some(end_rel) = xml[val_start..].find(&close) {
            return Some(xml[val_start..val_start + end_rel].trim());
        }
    }
    // Also match namespace-prefixed tags like `<u:NewExternalIPAddress>...</u:NewExternalIPAddress>`
    let suffix_open = format!(":{tag}>");
    let pos = xml.find(&suffix_open)?;
    let val_start = pos + suffix_open.len();
    let close_suffix = format!(":{tag}>");
    let end_tag = xml[val_start..].find(&close_suffix)?;
    let slash_pos = xml[val_start..val_start + end_tag].rfind("</")?;
    Some(xml[val_start..val_start + slash_pos].trim())
}

pub(crate) fn parse_upnp_error_code(xml: &str) -> Option<u16> {
    extract_xml_tag_value(xml, "errorCode")?.parse::<u16>().ok()
}

fn extract_upnp_service_control(desc_xml: &str, base_path: &str) -> Option<(&'static str, String)> {
    for svc in [
        "urn:schemas-upnp-org:service:WANIPConnection:2",
        "urn:schemas-upnp-org:service:WANIPConnection:1",
        "urn:schemas-upnp-org:service:WANPPPConnection:1",
    ] {
        if let Some(idx) = desc_xml.find(svc) {
            let tail = &desc_xml[idx..];
            let scope = match tail.find("</service>") {
                Some(end) => &tail[..end],
                None => tail,
            };
            if let Some(ctrl_raw) = extract_xml_tag_value(scope, "controlURL") {
                if ctrl_raw.starts_with("http://") {
                    if let Some((_, _, p)) = parse_http_url_private_v4(ctrl_raw) {
                        return Some((svc, p));
                    }
                } else if ctrl_raw.starts_with('/') {
                    return Some((svc, ctrl_raw.to_owned()));
                } else {
                    let prefix = match base_path.rfind('/') {
                        Some(slash) => &base_path[..=slash],
                        None => "/",
                    };
                    return Some((svc, format!("{prefix}{ctrl_raw}")));
                }
            }
        }
    }
    None
}

fn try_upnp_igd(
    local_v4: Ipv4Addr,
    krp_port: u16,
    suggested_ext_port: u16,
    nic_hash: u64,
) -> Option<(PortMapSnapshot, ActiveMappingHandle)> {
    let sock = UdpSocket::bind((local_v4, 0)).ok()?;
    let _ = sock.set_read_timeout(Some(Duration::from_millis(160)));
    for st in [
        "urn:schemas-upnp-org:service:WANIPConnection:2",
        "urn:schemas-upnp-org:service:WANIPConnection:1",
        "urn:schemas-upnp-org:service:WANPPPConnection:1",
        "urn:schemas-upnp-org:device:InternetGatewayDevice:2",
        "urn:schemas-upnp-org:device:InternetGatewayDevice:1",
    ] {
        let msearch = format!(
            "M-SEARCH * HTTP/1.1\r\n\
             HOST: 239.255.255.250:1900\r\n\
             MAN: \"ssdp:discover\"\r\n\
             MX: 1\r\n\
             ST: {st}\r\n\r\n"
        );
        let _ = sock.send_to(msearch.as_bytes(), SSDP_MULTICAST_V4);
    }

    let mut location_url: Option<String> = None;
    let mut buf = [0u8; 2048];
    let deadline = Instant::now() + Duration::from_millis(650);
    while Instant::now() < deadline {
        let (n, src) = match sock.recv_from(&mut buf) {
            Ok(pair) => pair,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(_) => break,
        };
        let IpAddr::V4(src_v4) = src.ip() else {
            continue;
        };
        if !is_strict_private_gateway_v4(src_v4) {
            continue;
        }
        let resp = String::from_utf8_lossy(&buf[..n]);
        for line in resp.lines() {
            if let Some((k, v)) = line.split_once(':')
                && k.trim().eq_ignore_ascii_case("location")
            {
                location_url = Some(v.trim().to_owned());
                break;
            }
        }
        if location_url.is_some() {
            break;
        }
    }

    let loc = location_url?;
    let (igd_addr, host_hdr, desc_path) = parse_http_url_private_v4(&loc)?;
    let (status, desc_xml) = tiny_lan_http_request(igd_addr, &host_hdr, "GET", &desc_path, &[], "")?;
    if status != 200 {
        return None;
    }
    let (svc_type, ctrl_path) = extract_upnp_service_control(&desc_xml, &desc_path)?;

    // 1. Query external WAN IPv4
    let get_ip_soap = format!(
        "<?xml version=\"1.0\"?>\
         <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
         <s:Body><u:GetExternalIPAddress xmlns:u=\"{svc_type}\"></u:GetExternalIPAddress></s:Body>\
         </s:Envelope>"
    );
    let get_ip_action = format!("\"{svc_type}#GetExternalIPAddress\"");
    let (ip_status, ip_xml) = tiny_lan_http_request(
        igd_addr,
        &host_hdr,
        "POST",
        &ctrl_path,
        &[
            ("Content-Type", "text/xml; charset=\"utf-8\""),
            ("SOAPAction", &get_ip_action),
        ],
        &get_ip_soap,
    )?;
    if ip_status != 200 {
        return None;
    }
    let ext_ip: Ipv4Addr = extract_xml_tag_value(&ip_xml, "NewExternalIPAddress")?
        .parse()
        .ok()?;
    if !is_routable_wan_ipv4(ext_ip) {
        return None;
    }

    let map_proto = |proto: &str, start_ext_port: u16| -> Option<u16> {
        let mut candidate_port = start_ext_port;
        let mut lease_secs = LEASE_LIFETIME_SECS;
        let mut permanent_retried = false;
        let mut conflict_retries = 0usize;
        let action = format!("\"{svc_type}#AddPortMapping\"");

        loop {
            let soap = format!(
                "<?xml version=\"1.0\"?>\
                 <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
                 <s:Body><u:AddPortMapping xmlns:u=\"{svc_type}\">\
                 <NewRemoteHost></NewRemoteHost>\
                 <NewExternalPort>{candidate_port}</NewExternalPort>\
                 <NewProtocol>{proto}</NewProtocol>\
                 <NewInternalPort>{krp_port}</NewInternalPort>\
                 <NewInternalClient>{local_v4}</NewInternalClient>\
                 <NewEnabled>1</NewEnabled>\
                 <NewPortMappingDescription>KuKu Remote P2P</NewPortMappingDescription>\
                 <NewLeaseDuration>{lease_secs}</NewLeaseDuration>\
                 </u:AddPortMapping></s:Body></s:Envelope>"
            );
            let (st_code, resp_xml) = tiny_lan_http_request(
                igd_addr,
                &host_hdr,
                "POST",
                &ctrl_path,
                &[
                    ("Content-Type", "text/xml; charset=\"utf-8\""),
                    ("SOAPAction", &action),
                ],
                &soap,
            )?;
            if (200..300).contains(&st_code) {
                if candidate_port != start_ext_port {
                    update_cached_ephemeral_ext_port(nic_hash, candidate_port);
                }
                return Some(candidate_port);
            }
            match parse_upnp_error_code(&resp_xml) {
                Some(725) if !permanent_retried => {
                    lease_secs = 0;
                    permanent_retried = true;
                }
                Some(718) if conflict_retries < 3 => {
                    conflict_retries += 1;
                    candidate_port = roll_ephemeral_ext_port();
                }
                _ => return None,
            }
        }
    };

    let mapped_udp = map_proto("UDP", suggested_ext_port);
    let tcp_start = mapped_udp.unwrap_or(suggested_ext_port);
    let mapped_tcp = map_proto("TCP", tcp_start);
    if mapped_tcp.is_none() && mapped_udp.is_none() {
        return None;
    }
    Some((
        PortMapSnapshot {
            external_ip: Some(ext_ip),
            external_tcp_port: mapped_tcp,
            external_udp_port: mapped_udp,
            protocol: "upnp-igd",
            updated_at: Some(Instant::now()),
        },
        ActiveMappingHandle::Upnp {
            igd_addr,
            host_hdr,
            ctrl_path,
            svc_type,
            ext_tcp: mapped_tcp,
            ext_udp: mapped_udp,
        },
    ))
}

fn best_effort_unmap_last_mapping_blocking() {
    let Some(handle) = LAST_ACTIVE_MAPPING
        .get()
        .and_then(|lk| lk.lock().ok())
        .and_then(|mut g| g.take())
    else {
        return;
    };
    match handle {
        ActiveMappingHandle::NatPmp {
            local_v4,
            gateway,
            internal_port,
            ext_tcp,
            ext_udp,
        } => {
            if let Ok(sock) = UdpSocket::bind((local_v4, 0)) {
                let _ = sock.set_write_timeout(Some(Duration::from_millis(80)));
                let gw_addr = SocketAddr::new(IpAddr::V4(gateway), NAT_PMP_PORT);
                if ext_udp.is_some() {
                    let req = encode_nat_pmp_map_request(false, internal_port, 0, 0);
                    let _ = sock.send_to(&req, gw_addr);
                }
                if ext_tcp.is_some() {
                    let req = encode_nat_pmp_map_request(true, internal_port, 0, 0);
                    let _ = sock.send_to(&req, gw_addr);
                }
            }
        }
        ActiveMappingHandle::Pcp {
            local_v4,
            gateway,
            internal_port,
            nonce_udp,
            nonce_tcp,
            ext_tcp,
            ext_udp,
        } => {
            if let Ok(sock) = UdpSocket::bind((local_v4, 0)) {
                let _ = sock.set_write_timeout(Some(Duration::from_millis(80)));
                let gw_addr = SocketAddr::new(IpAddr::V4(gateway), NAT_PMP_PORT);
                if let Some(ep) = ext_udp {
                    let req =
                        encode_pcp_map_request(local_v4, &nonce_udp, false, internal_port, ep, 0);
                    let _ = sock.send_to(&req, gw_addr);
                }
                if let Some(ep) = ext_tcp {
                    let req =
                        encode_pcp_map_request(local_v4, &nonce_tcp, true, internal_port, ep, 0);
                    let _ = sock.send_to(&req, gw_addr);
                }
            }
        }
        ActiveMappingHandle::Upnp {
            igd_addr,
            host_hdr,
            ctrl_path,
            svc_type,
            ext_tcp,
            ext_udp,
        } => {
            let action = format!("\"{svc_type}#DeletePortMapping\"");
            for (proto, ext_port) in [("UDP", ext_udp), ("TCP", ext_tcp)] {
                let Some(ep) = ext_port else {
                    continue;
                };
                let soap = format!(
                    "<?xml version=\"1.0\"?>\
                     <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
                     <s:Body><u:DeletePortMapping xmlns:u=\"{svc_type}\">\
                     <NewRemoteHost></NewRemoteHost>\
                     <NewExternalPort>{ep}</NewExternalPort>\
                     <NewProtocol>{proto}</NewProtocol>\
                     </u:DeletePortMapping></s:Body></s:Envelope>"
                );
                let _ = tiny_lan_http_request(
                    igd_addr,
                    &host_hdr,
                    "POST",
                    &ctrl_path,
                    &[
                        ("Content-Type", "text/xml; charset=\"utf-8\""),
                        ("SOAPAction", &action),
                    ],
                    &soap,
                );
            }
        }
    }
}

/// Runs one bounded synchronous router port-mapping pass (`NAT-PMP` -> `PCP` -> `UPnP-IGD`).
pub fn refresh_router_port_mapping_blocking(krp_port: u16) -> Option<PortMapSnapshot> {
    if krp_port == 0 || !is_portmap_feature_enabled() {
        best_effort_unmap_last_mapping_blocking();
        if let Some(lk) = PORTMAP_STATE.get()
            && let Ok(mut g) = lk.write()
        {
            *g = PortMapSnapshot::default();
        }
        return None;
    }
    let (Some(local_v4), gateways) = discover_candidate_gateways_and_local_v4() else {
        return None;
    };
    let nic_hash = crate::discovery::cached_or_compute_local_nic_hash();
    let suggested_ext_port = choose_suggested_external_port(krp_port, nic_hash);
    let mut winner: Option<(PortMapSnapshot, ActiveMappingHandle)> = None;
    for gw in gateways.into_iter().take(4) {
        if let Some(res) = try_nat_pmp_or_pcp(local_v4, gw, krp_port, suggested_ext_port) {
            winner = Some(res);
            break;
        }
    }
    if winner.is_none() {
        winner = try_upnp_igd(local_v4, krp_port, suggested_ext_port, nic_hash);
    }
    if let Some((ref snap, ref handle)) = winner {
        let lock = PORTMAP_STATE.get_or_init(|| RwLock::new(PortMapSnapshot::default()));
        if let Ok(mut g) = lock.write() {
            *g = snap.clone();
        }
        let handle_lock = LAST_ACTIVE_MAPPING.get_or_init(|| Mutex::new(None));
        if let Ok(mut g) = handle_lock.lock() {
            *g = Some(handle.clone());
        }
    }
    winner.map(|(snap, _)| snap)
}

/// Spawns a background router port-mapping lease maintainer (`NAT-PMP` / `PCP` / `UPnP-IGD`)
/// tied to the host server's `shutdown_rx` lifecycle.
pub fn spawn_router_port_mapper(
    krp_port: u16,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) {
    if krp_port == 0 {
        return;
    }
    let wake_notify = PORTMAP_WAKE_NOTIFY.get_or_init(tokio::sync::Notify::new);
    crate::spawn_detached("kuku-portmap", async move {
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            let _ = tokio::task::spawn_blocking(move || refresh_router_port_mapping_blocking(krp_port))
                .await;
            tokio::select! {
                res = shutdown_rx.changed() => {
                    if res.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = wake_notify.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(20 * 60)) => {}
            }
        }
        let _ = tokio::task::spawn_blocking(best_effort_unmap_last_mapping_blocking).await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nat_pmp_and_pcp_wire_codecs_roundtrip_and_reject_private_wan_ips() {
        // 1. NAT-PMP External IP + Mapping response
        let mut ext_ip_resp = [0u8; 12];
        ext_ip_resp[0] = 0;
        ext_ip_resp[1] = 128;
        ext_ip_resp[8..12].copy_from_slice(&[203, 0, 113, 42]);
        assert_eq!(
            parse_nat_pmp_external_ip_response(&ext_ip_resp),
            Some(Ipv4Addr::new(203, 0, 113, 42))
        );
        // Double-NAT RFC1918 or CGNAT external IP must be rejected as non-routable WAN
        ext_ip_resp[8..12].copy_from_slice(&[100, 64, 12, 5]);
        assert_eq!(parse_nat_pmp_external_ip_response(&ext_ip_resp), None);

        let req = encode_nat_pmp_map_request(true, 17582, 17582, 3600);
        assert_eq!(req[0], 0);
        assert_eq!(req[1], 2);
        let mut map_resp = [0u8; 16];
        map_resp[0] = 0;
        map_resp[1] = 130;
        map_resp[8..10].copy_from_slice(&17582u16.to_be_bytes());
        map_resp[10..12].copy_from_slice(&27582u16.to_be_bytes());
        map_resp[12..16].copy_from_slice(&3600u32.to_be_bytes());
        assert_eq!(parse_nat_pmp_map_response(&map_resp, true, 17582), Some(27582));

        // 2. PCP v2 MAP request & response
        let nonce = [7u8; 12];
        let pcp_req = encode_pcp_map_request(
            Ipv4Addr::new(192, 168, 1, 20),
            &nonce,
            false,
            17582,
            17582,
            3600,
        );
        assert_eq!(pcp_req[0], 2);
        assert_eq!(pcp_req[1], 1);
        assert_eq!(pcp_req[36], 17);

        let mut pcp_resp = [0u8; 60];
        pcp_resp[0] = 2;
        pcp_resp[1] = 0x81;
        pcp_resp[24..36].copy_from_slice(&nonce);
        pcp_resp[36] = 17;
        pcp_resp[40..42].copy_from_slice(&17582u16.to_be_bytes());
        pcp_resp[42..44].copy_from_slice(&31000u16.to_be_bytes());
        pcp_resp[54] = 0xff;
        pcp_resp[55] = 0xff;
        pcp_resp[56..60].copy_from_slice(&[198, 51, 100, 99]);
        assert_eq!(
            parse_pcp_map_response(&pcp_resp, &nonce, false, 17582),
            Some((Ipv4Addr::new(198, 51, 100, 99), 31000))
        );

        // 3. UPnP XML extraction & advertised WAN formatting
        let xml = r#"<s:Body><u:GetExternalIPAddressResponse><NewExternalIPAddress>198.51.100.77</NewExternalIPAddress></u:GetExternalIPAddressResponse></s:Body>"#;
        assert_eq!(
            extract_xml_tag_value(xml, "NewExternalIPAddress"),
            Some("198.51.100.77")
        );
        let snap = PortMapSnapshot {
            external_ip: Some(Ipv4Addr::new(198, 51, 100, 77)),
            external_tcp_port: Some(17582),
            external_udp_port: Some(17582),
            protocol: "upnp-igd",
            updated_at: Some(Instant::now()),
        };
        assert_eq!(
            snap.advertised_wan_addrs(),
            vec!["198.51.100.77:17582".to_owned(), "udp://198.51.100.77:17582".to_owned()]
        );
    }

    #[test]
    fn parse_upnp_error_code_handles_plain_namespaced_and_missing_tags() {
        assert_eq!(
            parse_upnp_error_code(
                r#"<s:Fault><detail><UPnPError><errorCode>725</errorCode><errorDescription>OnlyPermanentLeasesSupported</errorDescription></UPnPError></detail></s:Fault>"#
            ),
            Some(725)
        );
        assert_eq!(
            parse_upnp_error_code(
                r#"<s:Fault><detail><u:UPnPError><u:errorCode>718</u:errorCode></u:UPnPError></detail></s:Fault>"#
            ),
            Some(718)
        );
        assert_eq!(
            parse_upnp_error_code(r#"<s:Fault><errorCode>notanumber</errorCode></s:Fault>"#),
            None
        );
        assert_eq!(parse_upnp_error_code(r#"<s:Body/>"#), None);
    }

    #[test]
    fn choose_suggested_external_port_honors_overrides_and_caches_ephemeral_per_nic() {
        let cache = Mutex::new(None);
        let mut cfg = crate::p2p_config::LocalNetworkTransportConfig::default();

        // Unconfigured -> random ephemeral port in 32768..=60999, cached for same nic_hash.
        let p1 = choose_suggested_external_port_with_cfg(&cfg, 0x1111, &cache);
        assert!((EPHEMERAL_EXT_PORT_MIN..=EPHEMERAL_EXT_PORT_MAX).contains(&p1));
        assert_eq!(choose_suggested_external_port_with_cfg(&cfg, 0x1111, &cache), p1);

        // Explicit custom_p2p_port takes precedence over ephemeral rolling.
        cfg.custom_p2p_port = 27582;
        assert_eq!(choose_suggested_external_port_with_cfg(&cfg, 0x1111, &cache), 27582);

        // Explicit external_wan_port takes highest precedence.
        cfg.external_wan_port = 39999;
        assert_eq!(choose_suggested_external_port_with_cfg(&cfg, 0x1111, &cache), 39999);
    }

    #[test]
    fn active_portmap_external_ports_return_fresh_mapped_values() {
        let lock = PORTMAP_STATE.get_or_init(|| RwLock::new(PortMapSnapshot::default()));
        if let Ok(mut g) = lock.write() {
            *g = PortMapSnapshot {
                external_ip: Some(Ipv4Addr::new(198, 51, 100, 77)),
                external_tcp_port: Some(41234),
                external_udp_port: Some(41235),
                protocol: "upnp-igd",
                updated_at: Some(Instant::now()),
            };
        }
        assert_eq!(active_portmap_external_tcp_port(), Some(41234));
        assert_eq!(active_portmap_external_udp_port(), Some(41235));
    }
}
