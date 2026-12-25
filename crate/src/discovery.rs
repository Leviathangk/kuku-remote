//! Zero-configuration LAN UDP beacon & active probe discovery (`docs/08` §5.1 Tier 0).
//!
//! Allows `apps/kuku-remote` (on Windows, Linux, macOS, iOS, Android) and `KuKuVM` to discover
//! online hosts and physical Android phone agents on the same Wi-Fi/Ethernet subnet in < 300ms.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kuku_proto::{DEFAULT_DISCOVERY_UDP_PORT, LanDiscoveryBeacon};
use serde::{Deserialize, Serialize};
use tokio::net::UdpSocket;
use tokio::sync::watch;

const DISCOVERY_PROBE_MAGIC: &[u8] = b"KUKU_REMOTE_DISCOVER_V1";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoveredPeer {
    pub addr: String,
    pub beacon: LanDiscoveryBeacon,
}

#[derive(Debug, Clone, Default)]
pub struct WolSendReport {
    pub normalized_macs: Vec<String>,
    pub packets_sent: usize,
    pub destinations: Vec<String>,
}

/// Disables Windows Winsock `SIO_UDP_CONNRESET` so ICMP `Port Unreachable` packets never queue
/// spurious `WSAECONNRESET` (`10054`) errors on unconnected UDP sockets.
pub fn disable_windows_udp_connreset_raw(sock_ref: &socket2::SockRef<'_>) {
    #[cfg(target_os = "windows")]
    unsafe {
        use std::ffi::c_void;
        use std::os::windows::io::AsRawSocket;
        #[link(name = "ws2_32")]
        unsafe extern "system" {
            fn WSAIoctl(
                s: usize,
                dw_io_control_code: u32,
                lpv_in_buffer: *const c_void,
                cb_in_buffer: u32,
                lpv_out_buffer: *mut c_void,
                cb_out_buffer: u32,
                lpcb_bytes_returned: *mut u32,
                lp_overlapped: *mut c_void,
                lp_completion_routine: *const c_void,
            ) -> i32;
        }
        const SIO_UDP_CONNRESET_CODE: u32 = 0x9800_000C;
        let enable: u32 = 0;
        let mut bytes_returned: u32 = 0;
        let _ = WSAIoctl(
            sock_ref.as_raw_socket() as usize,
            SIO_UDP_CONNRESET_CODE,
            (&enable as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
            std::ptr::null_mut(),
            0,
            &mut bytes_returned,
            std::ptr::null_mut(),
            std::ptr::null(),
        );
    }
    #[cfg(not(target_os = "windows"))]
    let _ = sock_ref;
}

/// Convenience wrapper applying [`disable_windows_udp_connreset_raw`] to a `tokio::net::UdpSocket`.
pub fn disable_windows_udp_connreset_tokio(sock: &UdpSocket) {
    let sock_ref = socket2::SockRef::from(sock);
    disable_windows_udp_connreset_raw(&sock_ref);
}

fn bind_reusable_lan_udp_listener(port: u16) -> Option<UdpSocket> {
    for candidate in [port, port.saturating_add(1)] {
        let Ok(sock) = socket2::Socket::new(
            socket2::Domain::IPV4,
            socket2::Type::DGRAM,
            Some(socket2::Protocol::UDP),
        ) else {
            continue;
        };
        let sock_ref = socket2::SockRef::from(&sock);
        disable_windows_udp_connreset_raw(&sock_ref);
        let _ = sock.set_reuse_address(true);
        #[cfg(unix)]
        let _ = sock.set_reuse_port(true);
        let _ = sock.set_broadcast(true);
        let _ = sock.set_nonblocking(true);
        let sa = SocketAddr::from(([0, 0, 0, 0], candidate));
        if sock.bind(&sa.into()).is_ok() {
            let std_sock: std::net::UdpSocket = sock.into();
            if let Ok(u) = UdpSocket::from_std(std_sock) {
                return Some(u);
            }
        }
    }
    None
}

/// Applies OS-native kernel outbound NIC pinning (`IP_BOUND_IF` on macOS/iOS, `IP_UNICAST_IF` on
/// Windows and Linux/Android — neither of which requires root/Administrator privileges!) plus
/// source IPv4 binding so LAN TCP/UDP traffic bypasses userspace proxy TUNs (`utun`/`Wintun`/`tun0`)
/// directly onto the hardware wire. Passing `None` or `Some(0)` clears any prior interface pin.
pub fn bind_ipv4_socket_to_interface(
    sock_ref: &socket2::SockRef<'_>,
    if_idx: Option<u32>,
) {
    let idx = if_idx.unwrap_or(0);
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let _ = sock_ref.bind_device_by_index_v4(std::num::NonZeroU32::new(idx));
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    unsafe {
        use std::os::fd::AsRawFd;
        const LINUX_IP_UNICAST_IF: libc::c_int = 50;
        let idx_be = idx.to_be();
        let _ = libc::setsockopt(
            sock_ref.as_raw_fd(),
            libc::IPPROTO_IP,
            LINUX_IP_UNICAST_IF,
            (&idx_be as *const u32).cast::<libc::c_void>(),
            std::mem::size_of::<u32>() as libc::socklen_t,
        );
    }
    #[cfg(target_os = "windows")]
    unsafe {
        use std::os::windows::io::AsRawSocket;
        use windows::Win32::Networking::WinSock::{
            IP_UNICAST_IF, IPPROTO_IP, SOCKET, setsockopt,
        };
        let idx_be = idx.to_be_bytes();
        let _ = setsockopt(
            SOCKET(sock_ref.as_raw_socket() as usize),
            IPPROTO_IP.0,
            IP_UNICAST_IF,
            Some(&idx_be),
        );
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "linux",
        target_os = "android",
        target_os = "windows"
    )))]
    let _ = (sock_ref, idx);
}

/// Applies OS-native kernel outbound IPv6 NIC pinning (`IPV6_BOUND_IF = 125` on macOS/iOS,
/// `IPV6_UNICAST_IF = 76` on Linux/Android, and `IPV6_UNICAST_IF = 31` in host byte order on Windows)
/// so global-unicast IPv6 P2P TCP/UDP sockets bypass userspace Fake-IP / TUN routes directly onto
/// the physical ISP IPv6 interface. Passing `None` or `Some(0)` clears any prior interface pin.
pub fn bind_ipv6_socket_to_interface(
    sock_ref: &socket2::SockRef<'_>,
    if_idx: Option<u32>,
) {
    let idx = if_idx.unwrap_or(0);
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    unsafe {
        use std::os::fd::AsRawFd;
        const APPLE_IPV6_BOUND_IF: libc::c_int = 125;
        let _ = libc::setsockopt(
            sock_ref.as_raw_fd(),
            libc::IPPROTO_IPV6,
            APPLE_IPV6_BOUND_IF,
            (&idx as *const u32).cast::<libc::c_void>(),
            std::mem::size_of::<u32>() as libc::socklen_t,
        );
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    unsafe {
        use std::os::fd::AsRawFd;
        const LINUX_IPV6_UNICAST_IF: libc::c_int = 76;
        let idx_be = idx.to_be();
        let _ = libc::setsockopt(
            sock_ref.as_raw_fd(),
            libc::IPPROTO_IPV6,
            LINUX_IPV6_UNICAST_IF,
            (&idx_be as *const u32).cast::<libc::c_void>(),
            std::mem::size_of::<u32>() as libc::socklen_t,
        );
    }
    #[cfg(target_os = "windows")]
    unsafe {
        use std::os::windows::io::AsRawSocket;
        use windows::Win32::Networking::WinSock::{SOCKET, setsockopt};
        const WIN_IPPROTO_IPV6: i32 = 41;
        const WIN_IPV6_UNICAST_IF: i32 = 31;
        // Winsock `IPV6_UNICAST_IF` requires host byte order (unlike `IP_UNICAST_IF` network byte order).
        let idx_ne = idx.to_ne_bytes();
        let _ = setsockopt(
            SOCKET(sock_ref.as_raw_socket() as usize),
            WIN_IPPROTO_IPV6,
            WIN_IPV6_UNICAST_IF,
            Some(&idx_ne),
        );
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "linux",
        target_os = "android",
        target_os = "windows"
    )))]
    let _ = (sock_ref, idx);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhysicalLanIfaceV4 {
    pub ip: std::net::Ipv4Addr,
    pub mask: std::net::Ipv4Addr,
    pub if_idx: Option<u32>,
}

/// Enumerates all active non-TUN physical Ethernet/Wi-Fi IPv4 LAN interfaces (up to 12 NICs),
/// ordered with primary gateway/Ethernet/Wi-Fi adapters first.
pub fn collect_all_physical_lan_ifaces_v4() -> Vec<PhysicalLanIfaceV4> {
    #[cfg(unix)]
    {
        let (entries, tun_detected) = collect_unix_ipv4_ifaces_and_tun_state();
        let has_hw_172_19 = entries.iter().any(|e| {
            !e.is_p2p
                && !is_virtual_unix_iface_name(&e.name)
                && !is_mobile_cellular_unix_iface_name(&e.name)
                && is_physical_unix_lan_iface_name(&e.name)
                && is_clash_or_singbox_tun_ipv4(e.ip)
        });
        let def_gw = default_ipv4_gateway_iface_or_ip();
        let mut ranked: Vec<(u8, PhysicalLanIfaceV4)> = Vec::new();
        for e in entries {
            let is_tun_v4 =
                tun_detected && !has_hw_172_19 && is_clash_or_singbox_tun_ipv4(e.ip);
            if !e.is_p2p
                && !is_virtual_unix_iface_name(&e.name)
                && !is_mobile_cellular_unix_iface_name(&e.name)
                && !is_tun_v4
                && is_usable_lan_ipv4(e.ip)
                && e.ip.is_private()
                && !is_cgnat_or_sdwan_ipv4(e.ip)
            {
                let rank = unix_physical_lan_iface_rank(&e, def_gw.as_ref());
                let mask = if u32::from_be_bytes(e.mask.octets()) == 0 {
                    std::net::Ipv4Addr::new(255, 255, 255, 0)
                } else {
                    e.mask
                };
                ranked.push((
                    rank,
                    PhysicalLanIfaceV4 {
                        ip: e.ip,
                        mask,
                        if_idx: e.if_idx,
                    },
                ));
            }
        }
        ranked.sort_by_key(|(r, _)| *r);
        let mut out: Vec<PhysicalLanIfaceV4> = Vec::with_capacity(ranked.len().min(12));
        for (_, item) in ranked {
            if !out.iter().any(|x| x.ip == item.ip) {
                out.push(item);
                if out.len() >= 12 {
                    break;
                }
            }
        }
        out
    }
    #[cfg(target_os = "windows")]
    {
        let mut adapters: Vec<WinIpv4AdapterEntry> = collect_windows_ipv4_adapters()
            .into_iter()
            .filter(|a| {
                !a.is_virtual
                    && !a.is_tun_proxy
                    && is_usable_lan_ipv4(a.ip)
                    && a.ip.is_private()
                    && !is_cgnat_or_sdwan_ipv4(a.ip)
            })
            .collect();
        adapters.sort_by_key(|a| (!a.has_gateway, a.ipv4_metric));
        let mut out: Vec<PhysicalLanIfaceV4> = Vec::with_capacity(adapters.len().min(12));
        for ad in adapters {
            if !out.iter().any(|x| x.ip == ad.ip) {
                let mask = if u32::from_be_bytes(ad.mask.octets()) == 0 {
                    std::net::Ipv4Addr::new(255, 255, 255, 0)
                } else {
                    ad.mask
                };
                out.push(PhysicalLanIfaceV4 {
                    ip: ad.ip,
                    mask,
                    if_idx: (ad.if_index > 0).then_some(ad.if_index),
                });
                if out.len() >= 12 {
                    break;
                }
            }
        }
        out
    }
    #[cfg(all(not(unix), not(target_os = "windows")))]
    {
        Vec::new()
    }
}

/// Computes directed subnet broadcast IPv4 addresses for `(ip, mask)` — both the exact CIDR
/// broadcast `(ip | !mask)` (critical for `/16`, `/20`, `/22`, `/23` LANs) and the `/24` `.255`
/// broadcast so devices on non-`/24` or split-mask routers all receive LAN discovery probes.
pub fn subnet_broadcasts_v4(
    ip: std::net::Ipv4Addr,
    mask: std::net::Ipv4Addr,
) -> Vec<std::net::Ipv4Addr> {
    let mut out = Vec::with_capacity(2);
    let ip_u32 = u32::from_be_bytes(ip.octets());
    let mask_u32 = u32::from_be_bytes(mask.octets());
    if mask_u32 != 0 && mask_u32 != 0xFFFF_FFFF {
        let cidr_bcast = std::net::Ipv4Addr::from((ip_u32 & mask_u32) | !mask_u32);
        if !cidr_bcast.is_unspecified() && cidr_bcast != ip {
            out.push(cidr_bcast);
        }
    }
    let o = ip.octets();
    let slash24_bcast = std::net::Ipv4Addr::new(o[0], o[1], o[2], 255);
    if slash24_bcast != ip && !out.contains(&slash24_bcast) {
        out.push(slash24_bcast);
    }
    out
}

#[cfg(any(
    target_os = "macos",
    target_os = "linux",
    target_os = "android",
    target_os = "windows",
    test
))]
fn is_valid_arp_neighbor_for_ifaces(
    ip: std::net::Ipv4Addr,
    ifaces: &[PhysicalLanIfaceV4],
) -> bool {
    if ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_link_local()
        || !ip.is_private()
        || is_cgnat_or_sdwan_ipv4(ip)
    {
        return false;
    }
    let o = ip.octets();
    if o[3] == 0 || o[3] == 255 {
        return false;
    }
    let ip_u32 = u32::from_be_bytes(o);
    for iface in ifaces {
        if ip == iface.ip {
            return false;
        }
        let local_u32 = u32::from_be_bytes(iface.ip.octets());
        let raw_mask = u32::from_be_bytes(iface.mask.octets());
        let mask_u32 = if raw_mask == 0 { 0xFFFF_FF00 } else { raw_mask };
        let net_u32 = local_u32 & mask_u32;
        let bcast_u32 = net_u32 | !mask_u32;
        if (ip_u32 & mask_u32) == net_u32 && ip_u32 != net_u32 && ip_u32 != bcast_u32 {
            return true;
        }
    }
    false
}

/// Zero-subprocess OS kernel ARP cache reader (`sysctl PF_ROUTE RTF_LLINFO` on macOS,
/// `/proc/net/arp` on Linux/Android, `GetIpNetTable` via `iphlpapi` on Windows).
/// Returns up to 48 live private-LAN IPv4 neighbors on active physical NIC subnets so unicast UDP
/// probes find same-LAN peers even when Wi-Fi AP isolation blocks broadcast or Cloud `lan_addrs` is stale.
pub fn read_local_arp_lan_neighbors_v4(ifaces: &[PhysicalLanIfaceV4]) -> Vec<std::net::Ipv4Addr> {
    if ifaces.is_empty() {
        return Vec::new();
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let mut out = Vec::new();
        if let Ok(text) = std::fs::read_to_string("/proc/net/arp") {
            for line in text.lines().skip(1) {
                let mut cols = line.split_whitespace();
                let Some(ip_str) = cols.next() else {
                    continue;
                };
                let _hw_type = cols.next();
                let flags = cols.next().unwrap_or("");
                if flags == "0x0" {
                    continue;
                }
                if let Ok(ip) = ip_str.parse::<std::net::Ipv4Addr>()
                    && is_valid_arp_neighbor_for_ifaces(ip, ifaces)
                    && !out.contains(&ip)
                {
                    out.push(ip);
                    if out.len() >= 48 {
                        break;
                    }
                }
            }
        }
        out
    }
    #[cfg(target_os = "macos")]
    {
        const CTL_NET_MACOS: libc::c_int = 4;
        const NET_RT_FLAGS_MACOS: libc::c_int = 2;
        const RTF_LLINFO_MACOS: libc::c_int = 0x400;
        const RT_MSGHDR_LEN: usize = 92;
        const AF_LINK_MACOS: u8 = 18;

        let mut out = Vec::new();
        let mut mib = [
            CTL_NET_MACOS,
            libc::PF_ROUTE,
            0,
            libc::AF_INET,
            NET_RT_FLAGS_MACOS,
            RTF_LLINFO_MACOS,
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
            ) != 0
                || needed == 0
                || needed > 1024 * 1024
            {
                return out;
            }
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
            ) != 0
            {
                return out;
            }
            let valid_len = actual.min(buf.len());
            let mut off = 0usize;
            while off + RT_MSGHDR_LEN + 16 <= valid_len {
                let msglen = u16::from_ne_bytes([buf[off], buf[off + 1]]) as usize;
                if msglen < RT_MSGHDR_LEN + 16 || off + msglen > valid_len {
                    break;
                }
                let sin_off = off + RT_MSGHDR_LEN;
                let sin_len = buf[sin_off] as usize;
                let sin_family = buf[sin_off + 1];
                if sin_family == libc::AF_INET as u8 && sin_len >= 16 {
                    let ip = std::net::Ipv4Addr::new(
                        buf[sin_off + 4],
                        buf[sin_off + 5],
                        buf[sin_off + 6],
                        buf[sin_off + 7],
                    );
                    let rounded_sin = (sin_len + 3) & !3;
                    let sdl_off = sin_off + rounded_sin;
                    let has_resolved_mac = if sdl_off + 8 <= off + msglen
                        && buf[sdl_off + 1] == AF_LINK_MACOS
                    {
                        buf[sdl_off + 6] > 0
                    } else {
                        true
                    };
                    if has_resolved_mac
                        && is_valid_arp_neighbor_for_ifaces(ip, ifaces)
                        && !out.contains(&ip)
                    {
                        out.push(ip);
                        if out.len() >= 48 {
                            break;
                        }
                    }
                }
                off += msglen;
            }
        }
        out
    }
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct MibIpNetRowRaw {
            dw_index: u32,
            dw_phys_addr_len: u32,
            b_phys_addr: [u8; 8],
            dw_addr: u32,
            dw_type: u32,
        }
        #[link(name = "iphlpapi")]
        unsafe extern "system" {
            fn GetIpNetTable(
                p_ip_net_table: *mut u8,
                pdw_size: *mut u32,
                b_order: i32,
            ) -> u32;
        }
        let mut out = Vec::new();
        unsafe {
            let mut size: u32 = 0;
            let _ = GetIpNetTable(std::ptr::null_mut(), &mut size, 0);
            if !(4..=2 * 1024 * 1024).contains(&size) {
                return out;
            }
            let alloc_u32 = ((size as usize) + 256).div_ceil(4);
            let mut words = vec![0u32; alloc_u32];
            let mut cap_bytes = (words.len() * 4) as u32;
            if GetIpNetTable(words.as_mut_ptr().cast::<u8>(), &mut cap_bytes, 0) != 0 {
                return out;
            }
            let num_entries = (words[0] as usize).min(2048);
            let row_bytes = std::mem::size_of::<MibIpNetRowRaw>();
            let max_fit = ((cap_bytes as usize).saturating_sub(4)) / row_bytes;
            let count = num_entries.min(max_fit);
            let rows_ptr = words.as_ptr().add(1).cast::<MibIpNetRowRaw>();
            for idx in 0..count {
                let row = std::ptr::read_unaligned(rows_ptr.add(idx));
                if (row.dw_type == 3 || row.dw_type == 4) && row.dw_phys_addr_len > 0 {
                    let ip = std::net::Ipv4Addr::from(u32::from_be(row.dw_addr));
                    if is_valid_arp_neighbor_for_ifaces(ip, ifaces) && !out.contains(&ip) {
                        out.push(ip);
                        if out.len() >= 48 {
                            break;
                        }
                    }
                }
            }
        }
        out
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "linux",
        target_os = "android",
        target_os = "windows"
    )))]
    {
        let _ = ifaces;
        Vec::new()
    }
}

/// Binds a broadcast-capable non-blocking UDP socket pinned directly to `iface` (`IP_BOUND_IF` /
/// `IP_UNICAST_IF` + source IPv4 bind) so LAN probes and LAN UDP hole-punches bypass VPN/TUN interfaces.
pub fn bind_physical_lan_udp_for_iface(iface: &PhysicalLanIfaceV4) -> Option<UdpSocket> {
    let sock = socket2::Socket::new(
        socket2::Domain::IPV4,
        socket2::Type::DGRAM,
        Some(socket2::Protocol::UDP),
    )
    .ok()?;
    let _ = sock.set_broadcast(true);
    let _ = sock.set_nonblocking(true);
    let sock_ref = socket2::SockRef::from(&sock);
    disable_windows_udp_connreset_raw(&sock_ref);
    let allow_if_pin = !cfg!(target_os = "android") || !is_any_tun_adapter_active();
    if allow_if_pin {
        bind_ipv4_socket_to_interface(&sock_ref, iface.if_idx);
    }
    let bind_sa = SocketAddr::from((iface.ip, 0));
    sock.bind(&bind_sa.into()).ok()?;
    let std_sock: std::net::UdpSocket = sock.into();
    UdpSocket::from_std(std_sock).ok()
}

fn bind_all_physical_lan_probe_udps() -> Vec<(PhysicalLanIfaceV4, UdpSocket)> {
    let ifaces = collect_all_physical_lan_ifaces_v4();
    let mut out = Vec::with_capacity(ifaces.len());
    for iface in ifaces {
        if let Some(sock) = bind_physical_lan_udp_for_iface(&iface) {
            out.push((iface, sock));
        }
    }
    out
}

fn iface_matches_target_v4(iface: &PhysicalLanIfaceV4, target: std::net::Ipv4Addr) -> bool {
    let local_u32 = u32::from_be_bytes(iface.ip.octets());
    let target_u32 = u32::from_be_bytes(target.octets());
    let raw_mask = u32::from_be_bytes(iface.mask.octets());
    let mask_u32 = if raw_mask == 0 { 0xFFFF_FF00 } else { raw_mask };
    (local_u32 & mask_u32) == (target_u32 & mask_u32)
}

async fn recv_any_lan_probe_udp(
    wildcard: &UdpSocket,
    phys_socks: &[(PhysicalLanIfaceV4, UdpSocket)],
) -> std::io::Result<(Vec<u8>, SocketAddr)> {
    let mut buf = [0u8; 2048];
    std::future::poll_fn(|cx| {
        let mut rbuf = tokio::io::ReadBuf::new(&mut buf);
        if let std::task::Poll::Ready(res) = wildcard.poll_recv_from(cx, &mut rbuf) {
            return std::task::Poll::Ready(res.map(|addr| (rbuf.filled().to_vec(), addr)));
        }
        for (_, ps) in phys_socks {
            let mut pbuf = tokio::io::ReadBuf::new(&mut buf);
            if let std::task::Poll::Ready(res) = ps.poll_recv_from(cx, &mut pbuf) {
                return std::task::Poll::Ready(res.map(|addr| (pbuf.filled().to_vec(), addr)));
            }
        }
        std::task::Poll::Pending
    })
    .await
}

/// Spawns a responder on `0.0.0.0:discovery_port` (`SO_REUSEADDR` + `SO_REUSEPORT` so `KuKuVM` and
/// `KuKu Remote` coexist on the same host) that replies to `KUKU_REMOTE_DISCOVER_V1` UDP probes
/// and periodically announces presence on all physical LAN NIC subnet broadcasts.
pub fn spawn_lan_discovery_responder(
    discovery_port: u16,
    beacon_provider: Arc<dyn Fn() -> LanDiscoveryBeacon + Send + Sync>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    crate::spawn_detached("kuku-krp-discovery", async move {
        let Some(sock) = bind_reusable_lan_udp_listener(discovery_port) else {
            tracing::debug!("LAN discovery responder could not bind 0.0.0.0:{discovery_port}");
            return;
        };
        let mut buf = [0u8; 1024];

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                recv = sock.recv_from(&mut buf) => {
                    if let Ok((len, peer)) = recv
                        && buf[..len].starts_with(DISCOVERY_PROBE_MAGIC) {
                            let beacon = beacon_provider();
                            if let Ok(json) = serde_json::to_vec(&beacon) {
                                let sent_ok = sock.send_to(&json, peer).await.is_ok();
                                if let std::net::IpAddr::V4(peer_v4) = peer.ip()
                                    && peer_v4.is_private()
                                    && (!sent_ok || find_primary_physical_egress_v4_if_tun_active().is_some())
                                {
                                    let ifaces = collect_all_physical_lan_ifaces_v4();
                                    let mut matched_exact = false;
                                    for iface in &ifaces {
                                        if iface_matches_target_v4(iface, peer_v4)
                                            && let Some(ps) = bind_physical_lan_udp_for_iface(iface)
                                        {
                                            let _ = ps.send_to(&json, peer).await;
                                            matched_exact = true;
                                        }
                                    }
                                    if !matched_exact
                                        && let Some(peer_class) = rfc1918_campus_class_id(peer_v4)
                                        && find_local_virtual_nic_bind_v4(peer_v4).is_none()
                                    {
                                        for iface in &ifaces {
                                            if rfc1918_campus_class_id(iface.ip) == Some(peer_class)
                                                && let Some(ps) = bind_physical_lan_udp_for_iface(iface)
                                            {
                                                let _ = ps.send_to(&json, peer).await;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                }
            }
        }
    });
}

/// Collects directed subnet broadcast IPv4 addresses `(ip | !mask)` for active non-proxy virtual
/// LAN / SD-WAN interfaces (e.g. EasyTier, ZeroTier, WireGuard, Radmin) configured with an RFC1918
/// private prefix in `/16..=/30` so UDP `17588` LAN discovery reaches virtual-LAN subnets.
pub fn collect_virtual_lan_broadcast_targets_v4() -> Vec<std::net::Ipv4Addr> {
    #[cfg(unix)]
    {
        let mut out = Vec::new();
        let (entries, tun_detected) = collect_unix_ipv4_ifaces_and_tun_state();
        for e in entries {
            let lower_name = e.name.to_ascii_lowercase();
            let is_sdwan_overlay = is_sdwan_overlay_unix_iface_name(&lower_name);
            let is_excluded_container = [
                "docker", "podman", "veth", "cni", "flannel", "cali", "cilium", "awdl", "llw",
                "anpi",
            ]
            .iter()
            .any(|pfx| lower_name.starts_with(pfx));
            if (e.is_p2p || is_virtual_unix_iface_name(&e.name) || is_sdwan_overlay)
                && !is_mobile_cellular_unix_iface_name(&e.name)
                && !is_excluded_container
                && (!is_tun_proxy_unix_iface_name(&e.name) || is_sdwan_overlay)
                && !(tun_detected && is_clash_or_singbox_tun_ipv4(e.ip))
                && is_usable_lan_ipv4(e.ip)
                && e.ip.is_private()
            {
                let ip_u32 = u32::from_be_bytes(e.ip.octets());
                let mask_u32 = u32::from_be_bytes(e.mask.octets());
                let prefix_len = mask_u32.leading_ones();
                if mask_u32 != 0 && mask_u32 != 0xFFFF_FFFF && (16..=30).contains(&prefix_len) {
                    let bcast = std::net::Ipv4Addr::from(ip_u32 | !mask_u32);
                    if !bcast.is_unspecified() && bcast != e.ip && !out.contains(&bcast) {
                        out.push(bcast);
                        if out.len() >= 8 {
                            break;
                        }
                    }
                }
            }
        }
        out
    }
    #[cfg(target_os = "windows")]
    {
        let mut out = Vec::new();
        for ad in collect_windows_ipv4_adapters() {
            if ad.is_virtual
                && !ad.is_tun_proxy
                && is_usable_lan_ipv4(ad.ip)
                && ad.ip.is_private()
            {
                let ip_u32 = u32::from_be_bytes(ad.ip.octets());
                let mask_u32 = u32::from_be_bytes(ad.mask.octets());
                let prefix_len = mask_u32.leading_ones();
                if mask_u32 != 0 && mask_u32 != 0xFFFF_FFFF && (16..=30).contains(&prefix_len) {
                    let bcast = std::net::Ipv4Addr::from(ip_u32 | !mask_u32);
                    if !bcast.is_unspecified() && bcast != ad.ip && !out.contains(&bcast) {
                        out.push(bcast);
                        if out.len() >= 8 {
                            break;
                        }
                    }
                }
            }
        }
        out
    }
    #[cfg(all(not(unix), not(target_os = "windows")))]
    {
        Vec::new()
    }
}

async fn emit_lan_discovery_probe_wave(
    wildcard: &UdpSocket,
    phys_socks: &[(PhysicalLanIfaceV4, UdpSocket)],
    ports: [u16; 2],
    unicast_hints: &[std::net::Ipv4Addr],
    arp_neighbors: &[std::net::Ipv4Addr],
    allow_overlay: bool,
) {
    let virtual_bcasts = if allow_overlay {
        collect_virtual_lan_broadcast_targets_v4()
    } else {
        Vec::new()
    };
    for target_port in ports {
        let _ = wildcard
            .send_to(DISCOVERY_PROBE_MAGIC, ("127.0.0.1", target_port))
            .await;

        // 1. Explicit hint LAN IPs (survives AP broadcast isolation & multi-VLAN L3 routing).
        // Overlay/Tailscale IPs (e.g. 100.64.0.0/10) must NOT be sent through sockets pinned to
        // physical LAN adapters (`phys_socks`), which blackhole overlay traffic; send them via
        // the OS-routed `wildcard` socket instead (#71).
        for &v4 in unicast_hints {
            let is_overlay_v4 = is_cgnat_or_sdwan_ipv4(v4)
                || crate::vault::is_overlay_ip(std::net::IpAddr::V4(v4));
            if !is_overlay_v4 {
                let mut sent_phys = false;
                for (iface, ps) in phys_socks {
                    if iface_matches_target_v4(iface, v4) {
                        let _ = ps.send_to(DISCOVERY_PROBE_MAGIC, (v4, target_port)).await;
                        sent_phys = true;
                    }
                }
                if !sent_phys {
                    for (_, ps) in phys_socks {
                        let _ = ps.send_to(DISCOVERY_PROBE_MAGIC, (v4, target_port)).await;
                    }
                }
            }
            let _ = wildcard
                .send_to(DISCOVERY_PROBE_MAGIC, (v4, target_port))
                .await;
        }

        // 2. Live OS ARP neighbor unicast sweep (finds peers even when AP isolation drops broadcast
        //    AND Cloud `lan_addrs` is empty or stale after DHCP lease change)
        for &arp_v4 in arp_neighbors {
            if unicast_hints.contains(&arp_v4) {
                continue;
            }
            let mut sent_phys = false;
            for (iface, ps) in phys_socks {
                if iface_matches_target_v4(iface, arp_v4) {
                    let _ = ps
                        .send_to(DISCOVERY_PROBE_MAGIC, (arp_v4, target_port))
                        .await;
                    sent_phys = true;
                }
            }
            if !sent_phys {
                let _ = wildcard
                    .send_to(DISCOVERY_PROBE_MAGIC, (arp_v4, target_port))
                    .await;
            }
        }

        // 3. Exact CIDR directed broadcasts + /24 broadcasts + 255.255.255.255 across EVERY physical NIC
        for (iface, ps) in phys_socks {
            for bcast in subnet_broadcasts_v4(iface.ip, iface.mask) {
                let _ = ps
                    .send_to(DISCOVERY_PROBE_MAGIC, (bcast, target_port))
                    .await;
                let _ = wildcard
                    .send_to(DISCOVERY_PROBE_MAGIC, (bcast, target_port))
                    .await;
            }
            let _ = ps
                .send_to(DISCOVERY_PROBE_MAGIC, ("255.255.255.255", target_port))
                .await;
        }
        for &virt_bcast in &virtual_bcasts {
            let _ = wildcard
                .send_to(DISCOVERY_PROBE_MAGIC, (virt_bcast, target_port))
                .await;
        }
        let _ = wildcard
            .send_to(DISCOVERY_PROBE_MAGIC, ("255.255.255.255", target_port))
            .await;
    }
}

#[cfg(test)]
pub(crate) fn extract_lan_unicast_hint_v4s(
    unicast_hints: &[String],
    tun_active: bool,
) -> Vec<std::net::Ipv4Addr> {
    extract_lan_unicast_hint_v4s_with_policy(unicast_hints, tun_active, true)
}

#[cfg(test)]
pub(crate) fn extract_lan_unicast_hint_v4s_with_policy(
    unicast_hints: &[String],
    tun_active: bool,
    allow_overlay: bool,
) -> Vec<std::net::Ipv4Addr> {
    let state = cached_local_172_19_nic_state();
    extract_lan_unicast_hint_v4s_with_context(
        unicast_hints,
        tun_active,
        allow_overlay,
        &state.phys_ifaces,
        &state.tun_ips,
    )
}

pub(crate) fn extract_lan_unicast_hint_v4s_with_context(
    unicast_hints: &[String],
    tun_active: bool,
    allow_overlay: bool,
    phys_ifaces: &[PhysicalLanIfaceV4],
    tun_172_19_ips: &[std::net::Ipv4Addr],
) -> Vec<std::net::Ipv4Addr> {
    let mut hint_v4s: Vec<std::net::Ipv4Addr> = Vec::new();
    for raw in unicast_hints {
        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();
        let stripped = if lower.starts_with("udp://") || lower.starts_with("tcp://") {
            trimmed[6..].trim()
        } else {
            trimmed
        };
        if stripped.is_empty() {
            continue;
        }
        let ip_opt = if let Ok(sa) = stripped.parse::<SocketAddr>() {
            Some(sa.ip())
        } else if let Ok(ip) = stripped.parse::<std::net::IpAddr>() {
            Some(ip)
        } else if let Some((host, _)) = stripped.rsplit_once(':')
            && !host.contains(':')
        {
            host.trim().parse::<std::net::IpAddr>().ok()
        } else {
            None
        };
        let Some(ip) = ip_opt else {
            continue;
        };
        if let std::net::IpAddr::V4(v4) = ip.to_canonical()
            && !v4.is_loopback()
            && !v4.is_link_local()
            && !v4.is_unspecified()
            && !is_clash_tun_ipv4_rejected_with_context(
                v4,
                tun_active,
                phys_ifaces,
                tun_172_19_ips,
                &[],
            )
            && (v4.is_private()
                || (allow_overlay
                    && (is_cgnat_or_sdwan_ipv4(v4)
                        || crate::vault::is_overlay_ip(std::net::IpAddr::V4(v4)))))
            && (allow_overlay || !crate::vault::is_overlay_ip(std::net::IpAddr::V4(v4)))
            && !hint_v4s.contains(&v4)
        {
            hint_v4s.push(v4);
            if hint_v4s.len() >= 64 {
                break;
            }
        }
    }
    hint_v4s
}

/// Actively probes `127.0.0.1`, all physical Ethernet/Wi-Fi NIC CIDR broadcasts, live OS ARP
/// neighbors, and optional unicast LAN/CGNAT `unicast_hints` (for cross-subnet routed campus LANs
/// such as `10.0.x.x <-> 10.1.x.x`) on `DEFAULT_DISCOVERY_UDP_PORT` (`+1`), returning all unique
/// responding `KuKuVM` hosts and `kuku-remote` agents within `timeout_ms`, optionally ignoring
/// beacons emitted by `exclude_host_id` and gating virtual/overlay probes via `allow_overlay`.
pub async fn scan_lan_peers_with_hints_excluding_self_with_policy(
    discovery_port: u16,
    timeout_ms: u64,
    unicast_hints: &[String],
    exclude_host_id: Option<&str>,
    allow_overlay: bool,
) -> Vec<DiscoveredPeer> {
    let clean_exclude = exclude_host_id.map(str::trim).filter(|s| !s.is_empty());
    let port = if discovery_port == 0 {
        DEFAULT_DISCOVERY_UDP_PORT
    } else {
        discovery_port
    };
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0").await else {
        return Vec::new();
    };
    disable_windows_udp_connreset_tokio(&sock);
    let _ = sock.set_broadcast(true);
    let phys_socks = bind_all_physical_lan_probe_udps();
    let ifaces: Vec<PhysicalLanIfaceV4> = phys_socks.iter().map(|(i, _)| *i).collect();
    let arp_neighbors = read_local_arp_lan_neighbors_v4(&ifaces);
    let state_172_19 = cached_local_172_19_nic_state();
    let mut hint_phys_ifaces = ifaces.clone();
    for iface in &state_172_19.phys_ifaces {
        if !hint_phys_ifaces.iter().any(|existing| existing.ip == iface.ip) {
            hint_phys_ifaces.push(*iface);
        }
    }
    let hint_v4s = extract_lan_unicast_hint_v4s_with_context(
        unicast_hints,
        is_any_tun_adapter_active(),
        allow_overlay,
        &hint_phys_ifaces,
        &state_172_19.tun_ips,
    );
    let ports = [port, port.saturating_add(1)];

    emit_lan_discovery_probe_wave(
        &sock,
        &phys_socks,
        ports,
        &hint_v4s,
        &arp_neighbors,
        allow_overlay,
    )
    .await;

    let mut by_host_id: HashMap<String, DiscoveredPeer> = HashMap::new();
    let clamped_ms = timeout_ms.clamp(80, 3_000);
    let mut deadline = Instant::now() + Duration::from_millis(clamped_ms);
    let has_overlay_hints = allow_overlay
        && hint_v4s.iter().any(|&v4| {
            is_cgnat_or_sdwan_ipv4(v4) || crate::vault::is_overlay_ip(std::net::IpAddr::V4(v4))
        });
    let mut second_wave_at = if clamped_ms >= 110 {
        Some(Instant::now() + Duration::from_millis(55))
    } else {
        None
    };
    // Cross-LAN Tailscale/WireGuard handshakes woken by wave 1 typically finish in 120–200ms,
    // dropping wave 2 (55ms) in WireGuard's staging queue; send a 3rd wave at 220ms for overlay
    // hints so remote-LAN Tailscale peers answer reliably (#71).
    let mut third_wave_at = if has_overlay_hints && clamped_ms >= 320 {
        Some(Instant::now() + Duration::from_millis(220))
    } else {
        None
    };
    let mut tightened_after_hit = false;

    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        if let Some(sw) = second_wave_at
            && now >= sw
        {
            second_wave_at = None;
            emit_lan_discovery_probe_wave(
                &sock,
                &phys_socks,
                ports,
                &hint_v4s,
                &arp_neighbors,
                allow_overlay,
            )
            .await;
        }
        if let Some(tw) = third_wave_at
            && now >= tw
        {
            third_wave_at = None;
            let overlay_only: Vec<std::net::Ipv4Addr> = hint_v4s
                .iter()
                .copied()
                .filter(|&v4| {
                    is_cgnat_or_sdwan_ipv4(v4)
                        || crate::vault::is_overlay_ip(std::net::IpAddr::V4(v4))
                })
                .collect();
            for target_port in ports {
                for &ov in &overlay_only {
                    let _ = sock.send_to(DISCOVERY_PROBE_MAGIC, (ov, target_port)).await;
                }
            }
        }
        let mut wait_until = deadline;
        if let Some(sw) = second_wave_at
            && sw < wait_until
        {
            wait_until = sw;
        }
        if let Some(tw) = third_wave_at
            && tw < wait_until
        {
            wait_until = tw;
        }
        let rem = wait_until.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            continue;
        }
        let recv_res = tokio::time::timeout(rem, recv_any_lan_probe_udp(&sock, &phys_socks)).await;
        match recv_res {
            Ok(Ok((payload, src_addr))) => {
                if let Ok(beacon) = serde_json::from_slice::<LanDiscoveryBeacon>(&payload) {
                    if clean_exclude
                        .is_some_and(|ex| beacon.host_id.trim().eq_ignore_ascii_case(ex))
                    {
                        continue;
                    }
                    let src_ip = src_addr.ip();
                    if !allow_overlay && crate::vault::is_overlay_ip(src_ip) {
                        continue;
                    }
                    let connect_addr = SocketAddr::new(src_ip, beacon.krp_port).to_string();
                    // Prefer non-loopback physical LAN address over loopback or virtual overlay
                    // (e.g. Tailscale 100.64/10) when multiple paths reply for the same host_id.
                    let replace = by_host_id
                        .get(&beacon.host_id)
                        .map(|prev| should_replace_discovered_peer_addr(&prev.addr, src_ip))
                        .unwrap_or(true);
                    if replace {
                        by_host_id.insert(
                            beacon.host_id.clone(),
                            DiscoveredPeer {
                                addr: connect_addr,
                                beacon,
                            },
                        );
                    }
                    // Once a non-loopback remote peer responds, collect stragglers (longer grace
                    // when overlay/Tailscale hints exist so cross-LAN DERP replies aren't truncated).
                    if !tightened_after_hit && !src_ip.to_canonical().is_loopback() {
                        tightened_after_hit = true;
                        let grace_ms = if has_overlay_hints { 650 } else { 450 };
                        deadline = deadline.min(Instant::now() + Duration::from_millis(grace_ms));
                    }
                }
            }
            // Windows WSAECONNRESET / ICMP Port Unreachable from probing loopback or closed hosts
            // triggers transient recv_from errors; keep listening until deadline expires.
            Ok(Err(_)) => continue,
            Err(_) => continue,
        }
    }

    let mut out: Vec<DiscoveredPeer> = by_host_id.into_values().collect();
    out.sort_by(|a, b| a.beacon.host_name.cmp(&b.beacon.host_name));
    out
}

/// Scans for local peers using explicit unicast hints and excludes `exclude_host_id`.
pub async fn scan_lan_peers_with_hints_excluding_self(
    discovery_port: u16,
    timeout_ms: u64,
    unicast_hints: &[String],
    exclude_host_id: Option<&str>,
) -> Vec<DiscoveredPeer> {
    scan_lan_peers_with_hints_excluding_self_with_policy(
        discovery_port,
        timeout_ms,
        unicast_hints,
        exclude_host_id,
        true,
    )
    .await
}

/// Actively probes `127.0.0.1`, all physical Ethernet/Wi-Fi NIC CIDR broadcasts, live OS ARP
/// neighbors, and optional unicast LAN/CGNAT `unicast_hints` (for cross-subnet routed campus LANs
/// such as `10.0.x.x <-> 10.1.x.x`) on `DEFAULT_DISCOVERY_UDP_PORT` (`+1`), returning all unique
/// responding `KuKuVM` hosts and `kuku-remote` agents within `timeout_ms`.
pub async fn scan_lan_peers_with_hints(
    discovery_port: u16,
    timeout_ms: u64,
    unicast_hints: &[String],
) -> Vec<DiscoveredPeer> {
    scan_lan_peers_with_hints_excluding_self(discovery_port, timeout_ms, unicast_hints, None).await
}

/// Actively probes `127.0.0.1`, all physical Ethernet/Wi-Fi NIC CIDR broadcasts, and live OS ARP
/// neighbors on `DEFAULT_DISCOVERY_UDP_PORT` (`+1`), returning all unique responding `KuKuVM` hosts
/// and `kuku-remote` agents within `timeout_ms`.
pub async fn scan_lan_peers(discovery_port: u16, timeout_ms: u64) -> Vec<DiscoveredPeer> {
    scan_lan_peers_with_hints(discovery_port, timeout_ms, &[]).await
}

/// Ultra-fast (`1–4ms` on Wi-Fi/Ethernet) targeted multi-NIC LAN discovery probe for `target_device_id`.
/// Sweeps `hint_lan_addrs`, live OS kernel ARP neighbors across ALL physical Ethernet/Wi-Fi adapters
/// (piercing AP-isolated Wi-Fi and stale Cloud `lan_addrs`), and exact CIDR subnet broadcasts,
/// returning the live `ip:krp_port` immediately when `beacon.host_id == target_device_id` responds!
pub async fn probe_lan_peer_instant(
    target_device_id: &str,
    hint_lan_addrs: &[String],
    timeout_ms: u64,
) -> Option<String> {
    let clean_target = target_device_id.trim();
    if clean_target.is_empty() {
        return None;
    }
    let port = DEFAULT_DISCOVERY_UDP_PORT;
    let sock = UdpSocket::bind("0.0.0.0:0").await.ok()?;
    disable_windows_udp_connreset_tokio(&sock);
    let _ = sock.set_broadcast(true);

    let mut hint_v4s: Vec<std::net::Ipv4Addr> = Vec::new();
    for hint in hint_lan_addrs {
        let stripped = hint.trim().strip_prefix("udp://").unwrap_or(hint.trim());
        if let Ok(sa) = stripped.parse::<SocketAddr>()
            && let std::net::IpAddr::V4(v4) = sa.ip()
            && (v4.is_private() || v4.is_loopback() || is_cgnat_or_sdwan_ipv4(v4))
            && !hint_v4s.contains(&v4)
        {
            hint_v4s.push(v4);
        }
    }
    let first_hint_v4 = hint_v4s
        .iter()
        .copied()
        .find(|v4| v4.is_private())
        .or_else(|| hint_v4s.iter().copied().find(|v4| is_cgnat_or_sdwan_ipv4(*v4)));
    let phys_socks = bind_all_physical_lan_probe_udps();
    let ifaces: Vec<PhysicalLanIfaceV4> = phys_socks.iter().map(|(i, _)| *i).collect();
    let arp_neighbors = read_local_arp_lan_neighbors_v4(&ifaces);
    let ports = [port, port.saturating_add(1)];

    emit_lan_discovery_probe_wave(&sock, &phys_socks, ports, &hint_v4s, &arp_neighbors, true).await;

    let clamped_ms = timeout_ms.clamp(20, 600);
    let mut deadline = Instant::now() + Duration::from_millis(clamped_ms);
    let mut overlay_fallback: Option<String> = None;
    let mut second_wave_at = if clamped_ms >= 90 {
        Some(Instant::now() + Duration::from_millis(45))
    } else {
        None
    };

    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        if let Some(sw) = second_wave_at
            && now >= sw
        {
            second_wave_at = None;
            emit_lan_discovery_probe_wave(
                &sock,
                &phys_socks,
                ports,
                &hint_v4s,
                &arp_neighbors,
                true,
            )
            .await;
        }
        let wait_until = match second_wave_at {
            Some(sw) if sw < deadline => sw,
            _ => deadline,
        };
        let rem = wait_until.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            continue;
        }
        let recv_res = tokio::time::timeout(rem, recv_any_lan_probe_udp(&sock, &phys_socks)).await;
        match recv_res {
            Ok(Ok((payload, src_addr))) => {
                if let Ok(beacon) = serde_json::from_slice::<LanDiscoveryBeacon>(&payload)
                    && beacon.host_id.trim() == clean_target
                    && beacon.krp_port > 0
                {
                    let ip = if src_addr.ip().is_loopback() {
                        first_hint_v4
                            .map(std::net::IpAddr::V4)
                            .unwrap_or_else(|| src_addr.ip())
                    } else {
                        src_addr.ip()
                    };
                    let addr_str = SocketAddr::new(ip, beacon.krp_port).to_string();
                    if !crate::vault::is_overlay_ip(ip) {
                        return Some(addr_str);
                    }
                    // Warm Tailscale/overlay replies can arrive 1-2ms ahead of physical LAN on
                    // reconnect; hold briefly (80ms) so physical LAN wins deterministically.
                    if overlay_fallback.is_none() {
                        overlay_fallback = Some(addr_str);
                        deadline = deadline.min(Instant::now() + Duration::from_millis(80));
                    }
                }
            }
            Ok(Err(_)) => continue,
            Err(_) => continue,
        }
    }
    overlay_fallback
}

/// Returns `true` when `new_ip` should replace `prev_addr` in LAN peer discovery:
/// always prefer non-loopback physical LAN over loopback and virtual overlay IPs
/// (such as Tailscale `100.64.0.0/10` or `fd7a:115c::/32`).
#[inline]
pub(crate) fn should_replace_discovered_peer_addr(
    prev_addr: &str,
    new_ip: std::net::IpAddr,
) -> bool {
    if prev_addr.starts_with("127.") {
        return true;
    }
    let prev_is_overlay = prev_addr
        .parse::<SocketAddr>()
        .map(|sa| crate::vault::is_overlay_ip(sa.ip()))
        .unwrap_or(false);
    prev_is_overlay && !crate::vault::is_overlay_ip(new_ip)
}

#[cfg(any(unix, test))]
fn is_virtual_unix_iface_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "utun", "tun", "tap", "ppp", "ipsec", "cscotun", "gpd", "svpn", "gif", "stf", "wg",
        "tailscale", "zt", "easytier", "et_", "et-", "radmin", "mihomo", "clash", "meta", "sing",
        "nekobox", "docker", "podman", "veth", "br-", "virbr", "lxdbr", "lxcbr", "incusbr", "cni",
        "flannel", "cali", "cilium", "vmnet", "vmenet", "vboxnet", "bridge", "awdl", "llw",
        "anpi",
    ]
    .iter()
    .any(|pfx| lower.starts_with(pfx))
}

#[cfg(any(unix, test))]
fn is_sdwan_overlay_unix_iface_name(lower_name: &str) -> bool {
    let lower = lower_name.trim().to_ascii_lowercase();
    if [
        "clash",
        "mihomo",
        "sing",
        "nekobox",
        "meta",
        "ipsec",
        "cscotun",
        "gpd",
        "svpn",
        "ppp",
        "v2ray",
        "xray",
        "hysteria",
        "shadowsocks",
        "outline",
        "surge",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return false;
    }
    [
        "easytier",
        "et_",
        "et-",
        "tailscale",
        "wg",
        "zt",
        "radmin",
        "utun",
        "tun",
        "tap",
    ]
    .iter()
    .any(|pfx| lower.starts_with(pfx))
}

#[cfg(any(unix, test))]
fn is_tun_proxy_unix_iface_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "utun", "tun", "ppp", "ipsec", "cscotun", "gpd", "svpn", "mihomo", "clash", "meta",
        "sing", "nekobox",
    ]
    .iter()
    .any(|pfx| lower.starts_with(pfx))
}

#[cfg(unix)]
fn is_physical_unix_lan_iface_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("en")
        || lower.starts_with("eth")
        || lower.starts_with("wl")
        || lower.starts_with("swlan")
        || lower.starts_with("rndis")
        || lower.starts_with("ncm")
        || lower.starts_with("usb")
        || (lower.starts_with("ap")
            && lower.len() > 2
            && lower[2..].bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple_cfnetwork {
    use std::ffi::{CStr, c_void};

    type CFTypeRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFIndex = isize;
    type CFTypeID = usize;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_SINT64_TYPE: CFIndex = 4;

    #[link(name = "CFNetwork", kind = "framework")]
    unsafe extern "C" {
        fn CFNetworkCopySystemProxySettings() -> CFDictionaryRef;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: CFTypeRef);
        fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
        fn CFDictionaryGetTypeID() -> CFTypeID;
        fn CFDictionaryGetCount(the_dict: CFDictionaryRef) -> CFIndex;
        fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: *const c_void) -> *const c_void;
        fn CFDictionaryGetKeysAndValues(
            the_dict: CFDictionaryRef,
            keys: *mut *const c_void,
            values: *mut *const c_void,
        );
        fn CFStringGetTypeID() -> CFTypeID;
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            c_str: *const libc::c_char,
            encoding: u32,
        ) -> CFStringRef;
        fn CFStringGetCString(
            the_string: CFStringRef,
            buffer: *mut libc::c_char,
            buffer_size: CFIndex,
            encoding: u32,
        ) -> u8;
        fn CFNumberGetTypeID() -> CFTypeID;
        fn CFNumberGetValue(
            number: CFTypeRef,
            the_type: CFIndex,
            value_ptr: *mut c_void,
        ) -> u8;
        fn CFBooleanGetTypeID() -> CFTypeID;
        fn CFBooleanGetValue(boolean: CFTypeRef) -> u8;
    }

    struct OwnedCfRef(CFTypeRef);

    impl Drop for OwnedCfRef {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    CFRelease(self.0);
                }
            }
        }
    }

    unsafe fn create_cf_key(c_str: &CStr) -> Option<OwnedCfRef> {
        let ptr = unsafe {
            CFStringCreateWithCString(std::ptr::null(), c_str.as_ptr(), K_CF_STRING_ENCODING_UTF8)
        };
        (!ptr.is_null()).then_some(OwnedCfRef(ptr))
    }

    unsafe fn cf_value_is_nonzero(val: CFTypeRef) -> bool {
        if val.is_null() {
            return false;
        }
        unsafe {
            let tid = CFGetTypeID(val);
            if tid == CFNumberGetTypeID() {
                let mut num: i64 = 0;
                CFNumberGetValue(
                    val,
                    K_CF_NUMBER_SINT64_TYPE,
                    (&mut num as *mut i64).cast::<c_void>(),
                ) != 0
                    && num != 0
            } else if tid == CFBooleanGetTypeID() {
                CFBooleanGetValue(val) != 0
            } else {
                false
            }
        }
    }

    unsafe fn dict_has_any_proxy_enabled(dict: CFDictionaryRef, enable_keys: &[OwnedCfRef]) -> bool {
        if dict.is_null() || unsafe { CFGetTypeID(dict) != CFDictionaryGetTypeID() } {
            return false;
        }
        for key in enable_keys {
            let val = unsafe { CFDictionaryGetValue(dict, key.0) };
            if unsafe { cf_value_is_nonzero(val) } {
                return true;
            }
        }
        false
    }

    pub(super) fn query_proxy_or_scoped_vpn(check_scoped_vpn_ifaces: bool) -> bool {
        unsafe {
            let root = OwnedCfRef(CFNetworkCopySystemProxySettings());
            if root.0.is_null() || CFGetTypeID(root.0) != CFDictionaryGetTypeID() {
                return false;
            }
            let enable_cstrs: [&CStr; 4] = [
                c"HTTPEnable",
                c"HTTPSEnable",
                c"SOCKSEnable",
                c"ProxyAutoConfigEnable",
            ];
            let mut enable_keys = Vec::with_capacity(4);
            for cs in enable_cstrs {
                if let Some(k) = create_cf_key(cs) {
                    enable_keys.push(k);
                }
            }
            if dict_has_any_proxy_enabled(root.0, &enable_keys) {
                return true;
            }
            let Some(scoped_key) = create_cf_key(c"__SCOPED__") else {
                return false;
            };
            let scoped = CFDictionaryGetValue(root.0, scoped_key.0);
            if scoped.is_null() || CFGetTypeID(scoped) != CFDictionaryGetTypeID() {
                return false;
            }
            let count = CFDictionaryGetCount(scoped);
            if !(1..=128).contains(&count) {
                return false;
            }
            let n = count as usize;
            let mut keys: Vec<*const c_void> = vec![std::ptr::null(); n];
            let mut vals: Vec<*const c_void> = vec![std::ptr::null(); n];
            CFDictionaryGetKeysAndValues(scoped, keys.as_mut_ptr(), vals.as_mut_ptr());
            let str_tid = CFStringGetTypeID();
            for (&key_ptr, &val_ptr) in keys.iter().zip(vals.iter()) {
                if dict_has_any_proxy_enabled(val_ptr, &enable_keys) {
                    return true;
                }
                if check_scoped_vpn_ifaces
                    && !key_ptr.is_null()
                    && CFGetTypeID(key_ptr) == str_tid
                {
                    let mut buf = [0 as libc::c_char; 64];
                    if CFStringGetCString(
                        key_ptr,
                        buf.as_mut_ptr(),
                        buf.len() as CFIndex,
                        K_CF_STRING_ENCODING_UTF8,
                    ) != 0
                    {
                        let iface = CStr::from_ptr(buf.as_ptr())
                            .to_string_lossy()
                            .to_ascii_lowercase();
                        // Do NOT match bare `utun*` keys without proxy enabled because iOS 17/18
                        // always registers system `utun0` in `__SCOPED__`.
                        if ["ipsec", "ppp", "tap", "tun"]
                            .iter()
                            .any(|pfx| iface.starts_with(pfx))
                        {
                            return true;
                        }
                    }
                }
            }
            false
        }
    }
}

/// Queries Darwin `CFNetworkCopySystemProxySettings()` (both macOS and iOS) to detect active OS
/// HTTP / HTTPS / SOCKS / PAC system proxies configured by GUI clients (Clash/Surge/Shadowrocket/Quantumult).
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn has_apple_cfnetwork_system_proxy() -> bool {
    apple_cfnetwork::query_proxy_or_scoped_vpn(false)
}

#[cfg(target_os = "ios")]
fn has_ios_cfnetwork_vpn_or_proxy() -> bool {
    apple_cfnetwork::query_proxy_or_scoped_vpn(true)
}

/// Returns `true` when `name` is an Android/Linux/iOS WWAN mobile cellular interface
/// (`rmnet*`, `v4-rmnet*`, `ccmni*`, `v4-ccmni*`, `pdp_ip*`, `clat*`, `wwan*`).
///
/// Cellular interfaces remain eligible as primary physical WAN egress to bypass an active VPN
/// `tun0`/`utun*` when Wi-Fi/Ethernet is absent, while being strictly excluded from local L2 LAN
/// broadcast discovery and RFC1918 subnet matching.
pub fn is_mobile_cellular_unix_iface_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    [
        "rmnet",
        "v4-rmnet",
        "ccmni",
        "v4-ccmni",
        "pdp_ip",
        "clat",
        "wwan",
    ]
    .iter()
    .any(|pfx| lower.starts_with(pfx))
}

/// Returns `true` when `ip` sits in `172.19.0.0/16` (the default Clash/Mihomo/sing-box TUN pool).
#[inline]
pub(crate) fn is_clash_or_singbox_tun_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 172 && o[1] == 19
}

#[derive(Debug, Clone, Default)]
struct Local17219NicState {
    tun_active: bool,
    phys_ifaces: Vec<PhysicalLanIfaceV4>,
    tun_ips: Vec<std::net::Ipv4Addr>,
}

static LOCAL_172_19_NIC_STATE_CACHE: std::sync::OnceLock<
    std::sync::Mutex<Option<(Instant, Local17219NicState)>>,
> = std::sync::OnceLock::new();

fn compute_local_172_19_nic_state() -> Local17219NicState {
    #[cfg(unix)]
    {
        let (entries, tun_detected) = collect_unix_ipv4_ifaces_and_tun_state();
        let mut phys_ifaces = Vec::new();
        let mut tun_ips = Vec::new();
        for e in entries {
            if !is_clash_or_singbox_tun_ipv4(e.ip) {
                continue;
            }
            if !e.is_p2p
                && !is_virtual_unix_iface_name(&e.name)
                && !is_mobile_cellular_unix_iface_name(&e.name)
                && is_physical_unix_lan_iface_name(&e.name)
            {
                let mask = if u32::from_be_bytes(e.mask.octets()) == 0 {
                    std::net::Ipv4Addr::new(255, 255, 255, 0)
                } else {
                    e.mask
                };
                if !phys_ifaces.iter().any(|p: &PhysicalLanIfaceV4| p.ip == e.ip) {
                    phys_ifaces.push(PhysicalLanIfaceV4 {
                        ip: e.ip,
                        mask,
                        if_idx: e.if_idx,
                    });
                }
            } else if (e.is_p2p
                || is_tun_proxy_unix_iface_name(&e.name)
                || is_virtual_unix_iface_name(&e.name))
                && !tun_ips.contains(&e.ip)
            {
                tun_ips.push(e.ip);
            }
        }
        Local17219NicState {
            tun_active: tun_detected,
            phys_ifaces,
            tun_ips,
        }
    }
    #[cfg(target_os = "windows")]
    {
        let (adapters, _, tun_flag) = collect_windows_adapters();
        let tun_active = tun_flag || adapters.iter().any(|a| a.is_tun_proxy);
        let mut phys_ifaces = Vec::new();
        let mut tun_ips = Vec::new();
        for ad in adapters {
            if !is_clash_or_singbox_tun_ipv4(ad.ip) {
                continue;
            }
            if !ad.is_virtual && !ad.is_tun_proxy {
                let mask = if u32::from_be_bytes(ad.mask.octets()) == 0 {
                    std::net::Ipv4Addr::new(255, 255, 255, 0)
                } else {
                    ad.mask
                };
                if !phys_ifaces.iter().any(|p: &PhysicalLanIfaceV4| p.ip == ad.ip) {
                    phys_ifaces.push(PhysicalLanIfaceV4 {
                        ip: ad.ip,
                        mask,
                        if_idx: (ad.if_index > 0).then_some(ad.if_index),
                    });
                }
            } else if (ad.is_tun_proxy || ad.is_virtual) && !tun_ips.contains(&ad.ip) {
                tun_ips.push(ad.ip);
            }
        }
        Local17219NicState {
            tun_active,
            phys_ifaces,
            tun_ips,
        }
    }
    #[cfg(all(not(unix), not(target_os = "windows")))]
    {
        Local17219NicState::default()
    }
}

fn cached_local_172_19_nic_state() -> Local17219NicState {
    let cache = LOCAL_172_19_NIC_STATE_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((ts, ref cached)) = *guard
        && ts.elapsed() < TUN_PHYS_EGRESS_CACHE_TTL
    {
        return cached.clone();
    }
    let state = compute_local_172_19_nic_state();
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((Instant::now(), state.clone()));
    }
    state
}

/// Returns `true` when `v4` (`172.19.*.*`) should be filtered out as a Clash/sing-box TUN
/// address given explicit `tun_active` state, physical non-TUN `172.19.*.*` interfaces,
/// local TUN-owned `172.19.*.*` IPs, and optional local non-TUN `/24` LAN prefixes.
pub(crate) fn is_clash_tun_ipv4_rejected_with_context(
    v4: std::net::Ipv4Addr,
    tun_active: bool,
    phys_ifaces: &[PhysicalLanIfaceV4],
    tun_172_19_ips: &[std::net::Ipv4Addr],
    local_non_tun_v4_prefixes: &[[u8; 3]],
) -> bool {
    if !is_clash_or_singbox_tun_ipv4(v4) || !tun_active {
        return false;
    }
    if tun_172_19_ips.contains(&v4) && !phys_ifaces.iter().any(|iface| iface.ip == v4) {
        return true;
    }
    if phys_ifaces
        .iter()
        .any(|iface| is_clash_or_singbox_tun_ipv4(iface.ip) && iface_matches_target_v4(iface, v4))
    {
        return false;
    }
    if phys_ifaces
        .iter()
        .any(|iface| is_clash_or_singbox_tun_ipv4(iface.ip))
    {
        return false;
    }
    if local_non_tun_v4_prefixes
        .iter()
        .any(|pfx| pfx[0] == 172 && pfx[1] == 19)
    {
        return false;
    }
    true
}

/// Returns `true` when `v4` (`172.19.*.*`) is an unowned Clash/sing-box TUN address on the
/// live local host (i.e. `tun_active == true` and either `v4` is owned by a local TUN/virtual
/// interface or no physical non-TUN NIC on this host owns a `172.19.*.*` LAN interface).
pub(crate) fn is_active_clash_tun_ipv4(v4: std::net::Ipv4Addr) -> bool {
    if !is_clash_or_singbox_tun_ipv4(v4) {
        return false;
    }
    let state = cached_local_172_19_nic_state();
    is_clash_tun_ipv4_rejected_with_context(
        v4,
        state.tun_active,
        &state.phys_ifaces,
        &state.tun_ips,
        &[],
    )
}

/// Variant of [`is_active_clash_tun_ipv4`] for `cloud.rs` candidate filtering that also honors
/// caller-supplied `local_non_tun_v4_prefixes` while still rejecting any `172.19.*.*` IP
/// explicitly assigned to a local TUN/virtual interface.
pub(crate) fn is_clash_tun_ipv4_for_local_prefixes(
    v4: std::net::Ipv4Addr,
    tun_active: bool,
    local_non_tun_v4_prefixes: &[[u8; 3]],
) -> bool {
    if !is_clash_or_singbox_tun_ipv4(v4) || !tun_active {
        return false;
    }
    let state = cached_local_172_19_nic_state();
    is_clash_tun_ipv4_rejected_with_context(
        v4,
        tun_active,
        &state.phys_ifaces,
        &state.tun_ips,
        local_non_tun_v4_prefixes,
    )
}

/// Returns `true` when `v4` (`172.19.*.*`) is explicitly assigned to a local TUN/virtual
/// interface (and NOT to any physical non-TUN NIC on this host).
pub(crate) fn is_local_tun_owned_172_19_ipv4(v4: std::net::Ipv4Addr) -> bool {
    if !is_clash_or_singbox_tun_ipv4(v4) {
        return false;
    }
    let state = cached_local_172_19_nic_state();
    state.tun_ips.contains(&v4) && !state.phys_ifaces.iter().any(|iface| iface.ip == v4)
}

#[derive(Debug, Clone, Default)]
struct LocalTunInterfaceState {
    tun_active: bool,
    tun_ips: Vec<std::net::IpAddr>,
    phys_v4_ips: Vec<std::net::Ipv4Addr>,
}

static LOCAL_TUN_INTERFACE_STATE_CACHE: std::sync::OnceLock<
    std::sync::Mutex<Option<(Instant, LocalTunInterfaceState)>>,
> = std::sync::OnceLock::new();

fn compute_local_tun_interface_state() -> LocalTunInterfaceState {
    #[cfg(unix)]
    {
        let (entries, tun_detected) = collect_unix_ipv4_ifaces_and_tun_state();
        let mut tun_ips = Vec::new();
        let mut phys_v4_ips = Vec::new();
        for e in entries {
            let is_phys_lan = !e.is_p2p
                && !is_virtual_unix_iface_name(&e.name)
                && !is_mobile_cellular_unix_iface_name(&e.name);
            if is_phys_lan {
                if !phys_v4_ips.contains(&e.ip) {
                    phys_v4_ips.push(e.ip);
                }
            } else {
                let o = e.ip.octets();
                let is_tun_range = (o[0] == 198 && (o[1] == 18 || o[1] == 19))
                    || is_clash_or_singbox_tun_ipv4(e.ip);
                if is_tun_proxy_unix_iface_name(&e.name)
                    || (e.is_p2p && is_virtual_unix_iface_name(&e.name))
                    || (tun_detected && is_tun_range)
                {
                    let ip = std::net::IpAddr::V4(e.ip);
                    if !tun_ips.contains(&ip) {
                        tun_ips.push(ip);
                    }
                }
            }
        }
        LocalTunInterfaceState {
            tun_active: tun_detected,
            tun_ips,
            phys_v4_ips,
        }
    }
    #[cfg(target_os = "windows")]
    {
        let (adapters, _, tun_flag) = collect_windows_adapters();
        let tun_active = tun_flag || adapters.iter().any(|a| a.is_tun_proxy);
        let mut tun_ips = Vec::new();
        let mut phys_v4_ips = Vec::new();
        for ad in adapters {
            if !ad.is_virtual && !ad.is_tun_proxy {
                if !phys_v4_ips.contains(&ad.ip) {
                    phys_v4_ips.push(ad.ip);
                }
            } else {
                let o = ad.ip.octets();
                let is_tun_range = (o[0] == 198 && (o[1] == 18 || o[1] == 19))
                    || is_clash_or_singbox_tun_ipv4(ad.ip);
                if ad.is_tun_proxy || (tun_active && ad.is_virtual && is_tun_range) {
                    let ip = std::net::IpAddr::V4(ad.ip);
                    if !tun_ips.contains(&ip) {
                        tun_ips.push(ip);
                    }
                }
            }
        }
        LocalTunInterfaceState {
            tun_active,
            tun_ips,
            phys_v4_ips,
        }
    }
    #[cfg(all(not(unix), not(target_os = "windows")))]
    {
        LocalTunInterfaceState::default()
    }
}

fn cached_local_tun_interface_state() -> LocalTunInterfaceState {
    let cache = LOCAL_TUN_INTERFACE_STATE_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((ts, ref cached)) = *guard
        && ts.elapsed() < TUN_PHYS_EGRESS_CACHE_TTL
    {
        return cached.clone();
    }
    let state = compute_local_tun_interface_state();
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((Instant::now(), state.clone()));
    }
    state
}

/// Pure, OS-independent helper checking whether `ip` belongs to a local TUN/proxy interface
/// (either explicitly listed in `local_tun_ips`, or sitting inside active Clash/Sing-box/Fake-IP
/// TUN ranges when `tun_active == true` and not owned by a physical LAN interface).
pub(crate) fn is_local_tun_interface_ip_with(
    ip: std::net::IpAddr,
    tun_active: bool,
    local_tun_ips: &[std::net::IpAddr],
    local_phys_v4_ips: &[std::net::Ipv4Addr],
) -> bool {
    let ip = ip.to_canonical();
    if ip.is_loopback() || ip.is_unspecified() {
        return false;
    }
    if let std::net::IpAddr::V4(v4) = ip
        && local_phys_v4_ips.contains(&v4)
    {
        return false;
    }
    if local_tun_ips.contains(&ip) {
        return true;
    }
    if !tun_active {
        return false;
    }
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            (o[0] == 198 && (o[1] == 18 || o[1] == 19)) || is_clash_or_singbox_tun_ipv4(v4)
        }
        std::net::IpAddr::V6(v6) => {
            let segs = v6.segments();
            segs[0] == 0xfc00 || (segs[0] == 0xfdfe && segs[1] == 0xdcba)
        }
    }
}

/// Returns `true` when `ip` matches a local VPN/proxy TUN interface address (e.g. Android `tun0`
/// `10.x.x.x`/`172.19.x.x`/`198.18.x.x`, Clash/Sing-box/Wintun, or active Fake-IP TUN ranges).
pub(crate) fn is_local_tun_interface_ip(ip: std::net::IpAddr) -> bool {
    let state = cached_local_tun_interface_state();
    is_local_tun_interface_ip_with(ip, state.tun_active, &state.tun_ips, &state.phys_v4_ips)
}

#[cfg(any(target_os = "windows", test))]
fn prefix_len_to_ipv4_mask(prefix_len: u8) -> std::net::Ipv4Addr {
    if prefix_len == 0 {
        std::net::Ipv4Addr::new(0, 0, 0, 0)
    } else if prefix_len >= 32 {
        std::net::Ipv4Addr::new(255, 255, 255, 255)
    } else {
        std::net::Ipv4Addr::from((!0u32) << (32 - prefix_len))
    }
}

#[cfg(any(target_os = "windows", test))]
fn is_explicit_sdwan_adapter_name(desc_lower: &str, friendly_lower: &str) -> bool {
    let combined_has = |pat: &str| desc_lower.contains(pat) || friendly_lower.contains(pat);
    [
        "easytier",
        "et_",
        "et-",
        "tailscale",
        "zerotier",
        "wireguard",
        "radmin",
        "hamachi",
    ]
    .iter()
    .any(|k| combined_has(k))
}

#[cfg(any(target_os = "windows", test))]
fn classify_windows_adapter_names(is_hw_type: bool, desc_lower: &str, friendly_lower: &str) -> (bool, bool) {
    let combined_has = |pat: &str| desc_lower.contains(pat) || friendly_lower.contains(pat);
    let is_tun_proxy = [
        "clash",
        "mihomo",
        "sing-tun",
        "singtun",
        "singbox",
        "sing-box",
        "nekobox",
        "nekoray",
        "hiddify",
        "karing",
        "surfboard",
        "sstap",
        "netch",
        "tun2socks",
        "flclash",
        "verge",
        "meta",
        "v2ray",
        "xray",
        "hysteria",
        "shadowsocks",
        "outline",
        "netfilter",
        "uu ",
        "uubooster",
        "leigod",
        "xunyou",
        "qiyou",
    ]
    .iter()
    .any(|k| combined_has(k));
    let is_virtual = !is_hw_type
        || is_tun_proxy
        || [
            "wintun",
            "easytier",
            "et_",
            "et-",
            "tap-",
            "wireguard",
            "tailscale",
            "zerotier",
            "radmin",
            "hamachi",
            "hyper-v",
            "vethernet",
            "wsl",
            "vmware",
            "virtualbox",
            "vbox",
            "npcap",
            "loopback",
            "sangfor",
            "trusttun",
            "astrill",
            "openvpn",
            "anyconnect",
            "fortissl",
            "bluetooth",
            "ndiswan",
            "teredo",
            "6to4",
            "isatap",
            "vpn",
            "tunnel",
            "virtual",
        ]
        .iter()
        .any(|k| combined_has(k));
    (is_virtual, is_tun_proxy)
}

#[cfg(target_os = "windows")]
#[derive(Debug, Clone)]
struct WinIpv4AdapterEntry {
    if_index: u32,
    ip: std::net::Ipv4Addr,
    mask: std::net::Ipv4Addr,
    has_gateway: bool,
    ipv4_metric: u32,
    is_virtual: bool,
    is_tun_proxy: bool,
    is_overlay_p2p: bool,
}

#[cfg(target_os = "windows")]
unsafe fn pwstr_to_string_lossy(p: windows::core::PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    unsafe {
        while *p.0.add(len) != 0 && len < 512 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p.0, len))
            .trim()
            .to_owned()
    }
}

#[cfg(target_os = "windows")]
#[derive(Debug, Clone)]
struct WinIpv6AdapterEntry {
    if_index: u32,
    ip: std::net::Ipv6Addr,
    has_gateway: bool,
    ipv6_metric: u32,
    is_physical: bool,
}

#[cfg(target_os = "windows")]
fn collect_windows_adapters() -> (Vec<WinIpv4AdapterEntry>, Vec<WinIpv6AdapterEntry>, bool) {
    let (v4_out, v6_out, any_tun_proxy, _) = collect_windows_adapters_full();
    (v4_out, v6_out, any_tun_proxy)
}

#[cfg(target_os = "windows")]
fn collect_windows_adapters_full() -> (
    Vec<WinIpv4AdapterEntry>,
    Vec<WinIpv6AdapterEntry>,
    bool,
    Vec<String>,
) {
    use windows::Win32::Foundation::ERROR_BUFFER_OVERFLOW;
    use windows::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
        GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IF_TYPE_IEEE80211, IF_TYPE_IEEE8023AD_LAG,
        IP_ADAPTER_ADDRESSES_LH, MIB_IF_TYPE_ETHERNET,
    };
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::{
        AF_INET, AF_INET6, AF_UNSPEC, IpDadStatePreferred, SOCKADDR_IN, SOCKADDR_IN6,
    };

    let mut v4_out = Vec::new();
    let mut v6_out = Vec::new();
    let mut macs_out = Vec::new();
    let mut any_tun_proxy = false;
    let flags = GAA_FLAG_INCLUDE_GATEWAYS
        | GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_DNS_SERVER;
    let mut buf_len: u32 = 32 * 1024;
    let mut aligned: Vec<u64> = vec![0u64; (buf_len as usize).div_ceil(8)];
    unsafe {
        let mut rc = GetAdaptersAddresses(
            AF_UNSPEC.0 as u32,
            flags,
            None,
            Some(aligned.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
            &mut buf_len,
        );
        if rc == ERROR_BUFFER_OVERFLOW.0 && buf_len > 0 && buf_len <= 4 * 1024 * 1024 {
            aligned.resize((buf_len as usize).div_ceil(8), 0);
            rc = GetAdaptersAddresses(
                AF_UNSPEC.0 as u32,
                flags,
                None,
                Some(aligned.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
                &mut buf_len,
            );
        }
        if rc != 0 {
            return (v4_out, v6_out, false, macs_out);
        }
        let mut cur: *const IP_ADAPTER_ADDRESSES_LH =
            aligned.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        let mut ad_guard = 0usize;
        while !cur.is_null() && ad_guard < 128 {
            ad_guard += 1;
            let ad = &*cur;
            if ad.OperStatus == IfOperStatusUp {
                let desc = pwstr_to_string_lossy(ad.Description).to_ascii_lowercase();
                let friendly = pwstr_to_string_lossy(ad.FriendlyName).to_ascii_lowercase();
                let has_gateway = !ad.FirstGatewayAddress.is_null();
                let is_hw_type = matches!(
                    ad.IfType,
                    MIB_IF_TYPE_ETHERNET | IF_TYPE_IEEE80211 | IF_TYPE_IEEE8023AD_LAG
                );
                let (is_virtual, is_tun_proxy) =
                    classify_windows_adapter_names(is_hw_type, &desc, &friendly);
                if is_tun_proxy {
                    any_tun_proxy = true;
                }
                if is_hw_type && !is_virtual {
                    let mac_slice =
                        &ad.PhysicalAddress[..ad.PhysicalAddressLength.min(8) as usize];
                    if mac_slice.len() == 6 {
                        let mac_bytes = [
                            mac_slice[0],
                            mac_slice[1],
                            mac_slice[2],
                            mac_slice[3],
                            mac_slice[4],
                            mac_slice[5],
                        ];
                        let formatted = kuku_proto::cloud::format_wol_mac(mac_bytes);
                        if kuku_proto::cloud::parse_unicast_wol_mac(&formatted).is_some() {
                            macs_out.push(formatted);
                        }
                    }
                }
                let if_index = ad.Anonymous1.Anonymous.IfIndex;

                let v4_start_idx = v4_out.len();
                let v6_start_idx = v6_out.len();
                let mut adapter_has_fake_tun_ip = false;
                let mut uni = ad.FirstUnicastAddress.cast_const();
                let mut uni_guard = 0usize;
                while !uni.is_null() && uni_guard < 64 {
                    uni_guard += 1;
                    let u = &*uni;
                    let sa_ptr = u.Address.lpSockaddr;
                    if !sa_ptr.is_null() {
                        let fam = (*sa_ptr).sa_family;
                        if fam == AF_INET && u.Address.iSockaddrLength >= size_of::<SOCKADDR_IN>() as i32 {
                            let sin = &*(sa_ptr as *const SOCKADDR_IN);
                            let ip = std::net::Ipv4Addr::from(u32::from_be(sin.sin_addr.S_un.S_addr));
                            if !ip.is_unspecified() && !ip.is_loopback() {
                                let o = ip.octets();
                                let fake_tun = o[0] == 198 && (o[1] == 18 || o[1] == 19);
                                let clash_sing_tun = !is_hw_type
                                    && !is_explicit_sdwan_adapter_name(&desc, &friendly)
                                    && is_clash_or_singbox_tun_ipv4(ip);
                                if fake_tun || clash_sing_tun {
                                    any_tun_proxy = true;
                                }
                                if fake_tun {
                                    adapter_has_fake_tun_ip = true;
                                }
                                let mask = prefix_len_to_ipv4_mask(u.OnLinkPrefixLength);
                                let is_overlay_p2p =
                                    is_explicit_sdwan_adapter_name(&desc, &friendly)
                                        || !is_hw_type
                                        || ["wintun", "tap", "tun"]
                                            .iter()
                                            .any(|k| desc.contains(k) || friendly.contains(k));
                                v4_out.push(WinIpv4AdapterEntry {
                                    if_index,
                                    ip,
                                    mask,
                                    has_gateway,
                                    ipv4_metric: ad.Ipv4Metric,
                                    is_virtual: is_virtual
                                        || fake_tun
                                        || clash_sing_tun
                                        || is_cgnat_or_sdwan_ipv4(ip),
                                    is_tun_proxy: is_tun_proxy || fake_tun || clash_sing_tun,
                                    is_overlay_p2p,
                                });
                            }
                        } else if fam == AF_INET6
                            && u.Address.iSockaddrLength >= size_of::<SOCKADDR_IN6>() as i32
                            && u.DadState == IpDadStatePreferred
                        {
                            let sin6 = &*(sa_ptr as *const SOCKADDR_IN6);
                            let v6 = std::net::Ipv6Addr::from(sin6.sin6_addr.u.Byte);
                            let scope = sin6.Anonymous.sin6_scope_id;
                            let segs = v6.segments();
                            if segs[0] == 0xfc00 || (segs[0] == 0xfdfe && segs[1] == 0xdcba) {
                                any_tun_proxy = true;
                                adapter_has_fake_tun_ip = true;
                            }
                            if scope == 0 && is_usable_direct_ipv6(v6) && !is_tun_proxy {
                                let is_overlay_v6 = segs[0] == 0xfd7a && segs[1] == 0x115c;
                                if !is_virtual || is_overlay_v6 {
                                    v6_out.push(WinIpv6AdapterEntry {
                                        if_index,
                                        ip: v6,
                                        has_gateway,
                                        ipv6_metric: ad.Ipv6Metric,
                                        is_physical: !is_virtual,
                                    });
                                }
                            }
                        }
                    }
                    uni = u.Next.cast_const();
                }
                if adapter_has_fake_tun_ip {
                    any_tun_proxy = true;
                    for entry in &mut v4_out[v4_start_idx..] {
                        entry.is_virtual = true;
                        entry.is_tun_proxy = true;
                    }
                    v6_out.truncate(v6_start_idx);
                }
            }
            cur = ad.Next.cast_const();
        }
    }
    (v4_out, v6_out, any_tun_proxy, macs_out)
}

#[cfg(target_os = "windows")]
fn collect_windows_ipv4_adapters() -> Vec<WinIpv4AdapterEntry> {
    collect_windows_adapters().0
}

#[cfg(any(unix, test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct UnixIpv4IfaceEntry {
    name: String,
    ip: std::net::Ipv4Addr,
    mask: std::net::Ipv4Addr,
    if_idx: Option<u32>,
    is_p2p: bool,
}

#[cfg(any(unix, test))]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct DefaultIpv4GatewayHint {
    if_idx: Option<u32>,
    if_name: Option<String>,
    gateway_ip: Option<std::net::Ipv4Addr>,
}

#[cfg(unix)]
const DEFAULT_IPV4_GATEWAY_CACHE_TTL: Duration = Duration::from_secs(5);

#[cfg(unix)]
#[allow(clippy::type_complexity)]
static DEFAULT_IPV4_GATEWAY_CACHE: std::sync::OnceLock<
    std::sync::Mutex<Option<(Instant, Option<DefaultIpv4GatewayHint>)>>,
> = std::sync::OnceLock::new();

#[cfg(any(unix, test))]
#[cfg_attr(
    not(any(target_os = "macos", target_os = "ios", test)),
    allow(dead_code)
)]
fn parse_macos_pf_route_default_v4_buf<F>(
    buf: &[u8],
    resolve_ifname: F,
) -> Option<DefaultIpv4GatewayHint>
where
    F: Fn(u32) -> Option<String>,
{
    const RTF_UP_DARWIN: i32 = 0x1;
    const RTF_GATEWAY_DARWIN: i32 = 0x2;
    const RTF_HOST_DARWIN: i32 = 0x4;
    const RTF_REJECT_DARWIN: i32 = 0x8;
    const RTF_BLACKHOLE_DARWIN: i32 = 0x1000;
    const RTF_IFSCOPE_DARWIN: i32 = 0x100_0000;
    const RTF_CONDEMNED_DARWIN: i32 = 0x200_0000;
    const RTF_DEAD_DARWIN: i32 = 0x2000_0000;
    const RTA_DST_DARWIN: i32 = 0x1;
    const RTA_GATEWAY_DARWIN: i32 = 0x2;
    const RTA_NETMASK_DARWIN: i32 = 0x4;
    const RT_MSGHDR_LEN: usize = 92;
    const AF_INET_U8: u8 = 2;

    let mut best: Option<(u8, DefaultIpv4GatewayHint)> = None;
    let mut off = 0usize;
    while off + RT_MSGHDR_LEN <= buf.len() {
        let msglen = u16::from_ne_bytes([buf[off], buf[off + 1]]) as usize;
        if msglen < RT_MSGHDR_LEN || off + msglen > buf.len() {
            break;
        }
        let rtm_index = u16::from_ne_bytes([buf[off + 4], buf[off + 5]]) as u32;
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
        let bad_flags = RTF_HOST_DARWIN
            | RTF_REJECT_DARWIN
            | RTF_BLACKHOLE_DARWIN
            | RTF_CONDEMNED_DARWIN
            | RTF_DEAD_DARWIN;
        if (rtm_flags & need_flags) == need_flags
            && (rtm_flags & bad_flags) == 0
            && (rtm_addrs & RTA_DST_DARWIN) != 0
        {
            let mut sa_off = off + RT_MSGHDR_LEN;
            let msg_end = off + msglen;
            let mut dst_is_zero = false;
            let mut mask_is_zero = (rtm_addrs & RTA_NETMASK_DARWIN) == 0;
            let mut gw_v4: Option<std::net::Ipv4Addr> = None;
            for bit_idx in 0..8 {
                let flag = 1i32 << bit_idx;
                if (rtm_addrs & flag) == 0 {
                    continue;
                }
                if sa_off >= msg_end {
                    dst_is_zero = false;
                    break;
                }
                let sa_len = buf[sa_off] as usize;
                if sa_off + sa_len > msg_end {
                    dst_is_zero = false;
                    break;
                }
                let sa_fam = if sa_len >= 2 { buf[sa_off + 1] } else { 0 };
                match flag {
                    RTA_DST_DARWIN => {
                        if sa_len == 0 {
                            dst_is_zero = true;
                        } else if sa_fam == AF_INET_U8 && sa_len >= 8 {
                            dst_is_zero = buf[sa_off + 4..sa_off + 8] == [0, 0, 0, 0];
                        }
                    }
                    RTA_GATEWAY_DARWIN => {
                        if sa_fam == AF_INET_U8 && sa_len >= 8 {
                            let gw = std::net::Ipv4Addr::new(
                                buf[sa_off + 4],
                                buf[sa_off + 5],
                                buf[sa_off + 6],
                                buf[sa_off + 7],
                            );
                            if !gw.is_unspecified() {
                                gw_v4 = Some(gw);
                            }
                        }
                    }
                    RTA_NETMASK_DARWIN => {
                        // XNU radix netmask sockaddrs trim trailing zero bytes (`sa_len == 0` or `<= 4`
                        // for `0.0.0.0/0`, vs `sa_len >= 5` with `0x80` for `0.0.0.0/1` VPN routes).
                        if sa_len <= 4 {
                            mask_is_zero = true;
                        } else {
                            let end_addr = (sa_off + sa_len).min(sa_off + 8);
                            mask_is_zero = buf[sa_off + 4..end_addr].iter().all(|&b| b == 0);
                        }
                    }
                    _ => {}
                }
                let step = if sa_len == 0 { 4 } else { (sa_len + 3) & !3 };
                sa_off = (sa_off + step).min(msg_end);
            }
            if dst_is_zero && mask_is_zero {
                let if_idx = (rtm_index > 0).then_some(rtm_index);
                let if_name = if_idx.and_then(&resolve_ifname);
                let is_tun_or_virt = if_name
                    .as_deref()
                    .is_some_and(|n| is_virtual_unix_iface_name(n) || is_tun_proxy_unix_iface_name(n));
                if !is_tun_or_virt && (if_idx.is_some() || gw_v4.is_some()) {
                    let is_cellular = if_name
                        .as_deref()
                        .is_some_and(is_mobile_cellular_unix_iface_name);
                    let is_ifscoped = (rtm_flags & RTF_IFSCOPE_DARWIN) != 0;
                    let tier = match (is_cellular, is_ifscoped) {
                        (false, false) => 0u8,
                        (false, true) => 1u8,
                        (true, false) => 2u8,
                        (true, true) => 3u8,
                    };
                    if best.as_ref().is_none_or(|(b_tier, _)| tier < *b_tier) {
                        best = Some((
                            tier,
                            DefaultIpv4GatewayHint {
                                if_idx,
                                if_name,
                                gateway_ip: gw_v4,
                            },
                        ));
                        if tier == 0 {
                            break;
                        }
                    }
                }
            }
        }
        off += msglen;
    }
    best.map(|(_, hint)| hint)
}

#[cfg(any(unix, test))]
#[cfg_attr(
    not(any(target_os = "linux", target_os = "android", test)),
    allow(dead_code)
)]
fn parse_linux_proc_net_route_default_v4<F>(
    content: &str,
    resolve_ifidx: F,
) -> Option<DefaultIpv4GatewayHint>
where
    F: Fn(&str) -> Option<u32>,
{
    struct LinuxRouteCandidate<'a> {
        key: (u8, u8, u32),
        iface: &'a str,
        gateway_ip: Option<std::net::Ipv4Addr>,
    }
    let mut best: Option<LinuxRouteCandidate<'_>> = None;
    for line in content.lines() {
        let mut cols = line.split_whitespace();
        let (
            Some(iface),
            Some(dest),
            Some(gw_hex),
            Some(flags_hex),
            Some(_refcnt),
            Some(_use),
            Some(metric_str),
            Some(mask_hex),
        ) = (
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
        )
        else {
            continue;
        };
        if !dest.eq_ignore_ascii_case("00000000") || !mask_hex.eq_ignore_ascii_case("00000000") {
            continue;
        }
        let Ok(flags) = u32::from_str_radix(flags_hex, 16) else {
            continue;
        };
        if (flags & 0x1) == 0 {
            continue;
        }
        if is_virtual_unix_iface_name(iface) || is_tun_proxy_unix_iface_name(iface) {
            continue;
        }
        let is_cellular = u8::from(is_mobile_cellular_unix_iface_name(iface));
        let no_gw_flag = u8::from((flags & 0x2) == 0);
        let metric = metric_str.parse::<u32>().unwrap_or(u32::MAX);
        let gw_v4 = u32::from_str_radix(gw_hex, 16)
            .ok()
            .map(|raw| std::net::Ipv4Addr::from(raw.to_ne_bytes()))
            .filter(|ip| !ip.is_unspecified());
        let key = (is_cellular, no_gw_flag, metric);
        if best.as_ref().is_none_or(|b| key < b.key) {
            best = Some(LinuxRouteCandidate {
                key,
                iface,
                gateway_ip: gw_v4,
            });
        }
    }
    best.map(|cand| DefaultIpv4GatewayHint {
        if_idx: resolve_ifidx(cand.iface),
        if_name: Some(cand.iface.to_owned()),
        gateway_ip: cand.gateway_ip,
    })
}

#[cfg(unix)]
fn query_default_ipv4_gateway_uncached() -> Option<DefaultIpv4GatewayHint> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        use std::ffi::CStr;
        const CTL_NET_DARWIN: libc::c_int = 4;
        const NET_RT_FLAGS_DARWIN: libc::c_int = 2;
        const RTF_GATEWAY_DARWIN: libc::c_int = 0x2;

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
                    return parse_macos_pf_route_default_v4_buf(&buf[..valid_len], |idx| {
                        let mut name_buf = [0 as libc::c_char; libc::IFNAMSIZ];
                        let ptr = libc::if_indextoname(idx, name_buf.as_mut_ptr());
                        if ptr.is_null() {
                            None
                        } else {
                            Some(CStr::from_ptr(ptr).to_string_lossy().into_owned())
                        }
                    });
                }
            }
        }
        None
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let txt = std::fs::read_to_string("/proc/net/route").ok()?;
        parse_linux_proc_net_route_default_v4(&txt, |iface| {
            let c_name = std::ffi::CString::new(iface).ok()?;
            let idx = unsafe { libc::if_nametoindex(c_name.as_ptr()) };
            (idx > 0).then_some(idx)
        })
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "linux",
        target_os = "android"
    )))]
    {
        None
    }
}

#[cfg(unix)]
fn default_ipv4_gateway_iface_or_ip() -> Option<DefaultIpv4GatewayHint> {
    let cache = DEFAULT_IPV4_GATEWAY_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((ts, ref cached)) = *guard
        && ts.elapsed() < DEFAULT_IPV4_GATEWAY_CACHE_TTL
    {
        return cached.clone();
    }
    let computed = query_default_ipv4_gateway_uncached();
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((Instant::now(), computed.clone()));
    }
    computed
}

#[cfg(any(unix, test))]
fn unix_iface_matches_default_gateway(
    e: &UnixIpv4IfaceEntry,
    gw: Option<&DefaultIpv4GatewayHint>,
) -> bool {
    let Some(h) = gw else {
        return false;
    };
    if let (Some(h_idx), Some(e_idx)) = (
        h.if_idx.filter(|&i| i > 0),
        e.if_idx.filter(|&i| i > 0),
    ) {
        return h_idx == e_idx;
    }
    if let Some(h_name) = h.if_name.as_deref().filter(|s| !s.is_empty()) {
        return e.name == h_name;
    }
    if let Some(gw_ip) = h.gateway_ip {
        let local_u32 = u32::from_be_bytes(e.ip.octets());
        let raw_mask = u32::from_be_bytes(e.mask.octets());
        let mask_u32 = if raw_mask == 0 { 0xFFFF_FF00 } else { raw_mask };
        return (local_u32 & mask_u32) == (u32::from_be_bytes(gw_ip.octets()) & mask_u32);
    }
    false
}

#[cfg(any(unix, test))]
fn unix_physical_lan_iface_rank(
    e: &UnixIpv4IfaceEntry,
    gw: Option<&DefaultIpv4GatewayHint>,
) -> u8 {
    let is_hw_lan_name =
        e.name.starts_with("en") || e.name.starts_with("eth") || e.name.starts_with("wl");
    let is_def_gw = unix_iface_matches_default_gateway(e, gw);
    match (is_def_gw, is_hw_lan_name) {
        (true, true) => 0,
        (true, false) => 1,
        (false, true) => 2,
        (false, false) => 3,
    }
}

/// Queries active IPv4 interfaces on Unix (`macOS`, `iOS`, `Linux`, `Android`).
///
/// Critical Android 11–16 (`targetSdk >= 30`) fix: Bionic's `getifaddrs()` uses Netlink
/// `RTM_GETLINK`, which Android SELinux blocks with `EACCES` for non-system apps! Whenever
/// `getifaddrs()` fails or yields zero physical interfaces on Android/Linux, we fall back to
/// unprivileged `AF_INET` `ioctl(SIOCGIFFLAGS / SIOCGIFADDR / SIOCGIFNETMASK)` + `if_nametoindex`,
/// which is 100% permitted by Android SELinux and lets `IP_UNICAST_IF` (`oif wlan0`) hit Android
/// `ip rule 17000` ahead of global `VpnService` `tun0` (`ip rule 24000`)!
#[cfg(unix)]
#[allow(clippy::type_complexity)]
static UNIX_IPV4_IFACES_CACHE: std::sync::OnceLock<
    std::sync::Mutex<Option<(Instant, Vec<UnixIpv4IfaceEntry>, bool)>>,
> = std::sync::OnceLock::new();

#[cfg(unix)]
fn collect_unix_ipv4_ifaces_and_tun_state() -> (Vec<UnixIpv4IfaceEntry>, bool) {
    let cache = UNIX_IPV4_IFACES_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((ts, ref entries, tun_detected)) = *guard
        && ts.elapsed() < TUN_PHYS_EGRESS_CACHE_TTL
    {
        return (entries.clone(), tun_detected);
    }
    let result = collect_unix_ipv4_ifaces_and_tun_state_uncached();
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((Instant::now(), result.0.clone(), result.1));
    }
    result
}

#[cfg(unix)]
fn collect_unix_ipv4_ifaces_and_tun_state_uncached() -> (Vec<UnixIpv4IfaceEntry>, bool) {
    use std::ffi::CStr;
    let mut entries: Vec<UnixIpv4IfaceEntry> = Vec::new();
    let mut tun_detected = false;
    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    unsafe {
        if libc::getifaddrs(&mut ifap) == 0 && !ifap.is_null() {
            let mut cur = ifap;
            while !cur.is_null() {
                let ifa = &*cur;
                let flags = ifa.ifa_flags as i32;
                let is_up = (flags & libc::IFF_UP) != 0;
                let is_loopback = (flags & libc::IFF_LOOPBACK) != 0;
                let is_p2p = (flags & libc::IFF_POINTOPOINT) != 0;
                if is_up && !is_loopback {
                    let name = if ifa.ifa_name.is_null() {
                        String::new()
                    } else {
                        CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned()
                    };
                    let lower_name = name.to_ascii_lowercase();
                    if lower_name.starts_with("ipsec") || lower_name.starts_with("ppp") {
                        tun_detected = true;
                    }
                    if !ifa.ifa_addr.is_null() {
                        if (*ifa.ifa_addr).sa_family as i32 == libc::AF_INET {
                            let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                            let ip = std::net::Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                            let o = ip.octets();
                            if (o[0] == 198 && (o[1] == 18 || o[1] == 19))
                                || is_tun_proxy_unix_iface_name(&name)
                                || (is_clash_or_singbox_tun_ipv4(ip)
                                    && (is_p2p || is_virtual_unix_iface_name(&name)))
                            {
                                tun_detected = true;
                            }
                            let mask = if !ifa.ifa_netmask.is_null()
                                && (*ifa.ifa_netmask).sa_family as i32 == libc::AF_INET
                            {
                                let msin = &*(ifa.ifa_netmask as *const libc::sockaddr_in);
                                std::net::Ipv4Addr::from(u32::from_be(msin.sin_addr.s_addr))
                            } else {
                                std::net::Ipv4Addr::new(255, 255, 255, 0)
                            };
                            let if_idx = if !ifa.ifa_name.is_null() {
                                let idx = libc::if_nametoindex(ifa.ifa_name);
                                (idx > 0).then_some(idx)
                            } else {
                                None
                            };
                            entries.push(UnixIpv4IfaceEntry {
                                name,
                                ip,
                                mask,
                                if_idx,
                                is_p2p,
                            });
                        } else if (*ifa.ifa_addr).sa_family as i32 == libc::AF_INET6 {
                            let sin6 = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                            let v6 = std::net::Ipv6Addr::from(sin6.sin6_addr.s6_addr);
                            let segs = v6.segments();
                            let is_fake_v6 =
                                segs[0] == 0xfc00 || (segs[0] == 0xfdfe && segs[1] == 0xdcba);
                            let is_routed_v6 = !v6.is_loopback()
                                && !v6.is_unspecified()
                                && (segs[0] & 0xffc0) != 0xfe80;
                            if is_fake_v6
                                || (is_routed_v6 && is_tun_proxy_unix_iface_name(&name))
                                || (!cfg!(any(target_os = "macos", target_os = "ios"))
                                    && lower_name.starts_with("tun"))
                            {
                                tun_detected = true;
                            }
                        } else if !cfg!(any(target_os = "macos", target_os = "ios"))
                            && is_p2p
                            && lower_name.starts_with("tun")
                        {
                            tun_detected = true;
                        }
                    }
                }
                cur = ifa.ifa_next;
            }
            libc::freeifaddrs(ifap);
        }
    }

    #[cfg(target_os = "ios")]
    if !tun_detected && has_ios_cfnetwork_vpn_or_proxy() {
        tun_detected = true;
    }

    #[cfg(any(target_os = "android", target_os = "linux"))]
    if !entries.iter().any(|e| {
        !e.is_p2p
            && is_usable_lan_ipv4(e.ip)
            && !is_cgnat_or_sdwan_ipv4(e.ip)
            && !is_virtual_unix_iface_name(&e.name)
            && !is_mobile_cellular_unix_iface_name(&e.name)
    }) {
        const SIOCGIFFLAGS: u32 = 0x8913;
        const SIOCGIFADDR: u32 = 0x8915;
        const SIOCGIFNETMASK: u32 = 0x891b;
        const CAND_NAMES: &[&str] = &[
            "wlan0",
            "wlan1",
            "wlan2",
            "eth0",
            "eth1",
            "swlan0",
            "ap0",
            "rndis0",
            "ncm0",
            "usb0",
            "rmnet_data0",
            "rmnet_data1",
            "rmnet_data2",
            "rmnet_data3",
            "rmnet0",
            "rmnet1",
            "v4-rmnet_data0",
            "v4-rmnet_data1",
            "ccmni0",
            "ccmni1",
            "ccmni2",
            "wwan0",
            "clat4",
            "clat",
            "tun0",
            "tun1",
            "tun2",
            "tun3",
            "tun4",
            "ppp0",
            "wg0",
            "tailscale0",
        ];
        unsafe {
            let fd = libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
            if fd >= 0 {
                for &cand in CAND_NAMES {
                    let mut c_name = [0u8; 17];
                    let bytes = cand.as_bytes();
                    if bytes.is_empty() || bytes.len() >= 16 {
                        continue;
                    }
                    c_name[..bytes.len()].copy_from_slice(bytes);

                    let mut ifr_flags = [0u8; 40];
                    ifr_flags[..bytes.len()].copy_from_slice(bytes);
                    if libc::ioctl(fd, SIOCGIFFLAGS as _, ifr_flags.as_mut_ptr()) != 0 {
                        continue;
                    }
                    let flags = i16::from_ne_bytes([ifr_flags[16], ifr_flags[17]]) as i32;
                    let is_up = (flags & libc::IFF_UP) != 0;
                    let is_loopback = (flags & libc::IFF_LOOPBACK) != 0;
                    let is_p2p = (flags & libc::IFF_POINTOPOINT) != 0;
                    if !is_up || is_loopback {
                        continue;
                    }
                    if cand.starts_with("tun") || cand.starts_with("ppp") {
                        tun_detected = true;
                    }

                    let mut ifr_addr = [0u8; 40];
                    ifr_addr[..bytes.len()].copy_from_slice(bytes);
                    if libc::ioctl(fd, SIOCGIFADDR as _, ifr_addr.as_mut_ptr()) != 0 {
                        continue;
                    }
                    let fam = u16::from_ne_bytes([ifr_addr[16], ifr_addr[17]]) as i32;
                    if fam != libc::AF_INET {
                        continue;
                    }
                    let ip = std::net::Ipv4Addr::new(
                        ifr_addr[20],
                        ifr_addr[21],
                        ifr_addr[22],
                        ifr_addr[23],
                    );
                    let o = ip.octets();
                    if o[0] == 198 && (o[1] == 18 || o[1] == 19) {
                        tun_detected = true;
                    }

                    let mut ifr_mask = [0u8; 40];
                    ifr_mask[..bytes.len()].copy_from_slice(bytes);
                    let mask = if libc::ioctl(fd, SIOCGIFNETMASK as _, ifr_mask.as_mut_ptr()) == 0 {
                        std::net::Ipv4Addr::new(
                            ifr_mask[20],
                            ifr_mask[21],
                            ifr_mask[22],
                            ifr_mask[23],
                        )
                    } else {
                        std::net::Ipv4Addr::new(255, 255, 255, 0)
                    };

                    let raw_idx = libc::if_nametoindex(c_name.as_ptr().cast::<libc::c_char>());
                    let if_idx = (raw_idx > 0).then_some(raw_idx);
                    if !entries.iter().any(|e| e.name == cand && e.ip == ip) {
                        entries.push(UnixIpv4IfaceEntry {
                            name: cand.to_owned(),
                            ip,
                            mask,
                            if_idx,
                            is_p2p,
                        });
                    }
                }
                let _ = libc::close(fd);
            }
        }
    }

    (entries, tun_detected)
}

const TUN_PHYS_EGRESS_CACHE_TTL: Duration = Duration::from_millis(2_000);

#[allow(clippy::type_complexity)]
static PRIMARY_PHYS_EGRESS_V4_CACHE: std::sync::OnceLock<
    std::sync::Mutex<Option<(Instant, Option<(std::net::Ipv4Addr, Option<u32>, bool)>)>>,
> = std::sync::OnceLock::new();

#[allow(clippy::type_complexity)]
static PRIMARY_PHYS_EGRESS_V6_CACHE: std::sync::OnceLock<
    std::sync::Mutex<Option<(Instant, Option<(std::net::Ipv6Addr, Option<u32>)>)>>,
> = std::sync::OnceLock::new();

static TUN_ADAPTER_ACTIVE_CACHE: std::sync::OnceLock<
    std::sync::Mutex<Option<(Instant, bool)>>,
> = std::sync::OnceLock::new();

/// Returns `true` when an active userspace VPN / proxy TUN adapter (`tun*`, `utun*` with routed IP,
/// `Wintun`, `Clash`, `Mihomo`, `Sing-box`, `198.18.0.0/15` Fake-IP, etc.) is present on the host.
pub fn is_any_tun_adapter_active() -> bool {
    let cache = TUN_ADAPTER_ACTIVE_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((ts, cached)) = *guard
        && ts.elapsed() < TUN_PHYS_EGRESS_CACHE_TTL
    {
        return cached;
    }

    #[cfg(unix)]
    let active = collect_unix_ipv4_ifaces_and_tun_state().1;
    #[cfg(target_os = "windows")]
    let active = {
        let (adapters, _, tun_flag) = collect_windows_adapters();
        tun_flag || adapters.iter().any(|a| a.is_tun_proxy)
    };
    #[cfg(all(not(unix), not(target_os = "windows")))]
    let active = false;

    if let Ok(mut guard) = cache.lock() {
        *guard = Some((Instant::now(), active));
    }
    active
}

/// Selects physical egress IPv4 for a target IP, preventing cellular WWAN interfaces from
/// ever being bound for private RFC1918 LAN targets.
#[inline]
pub(crate) fn select_physical_egress_v4_for_target(
    egress: Option<(std::net::Ipv4Addr, Option<u32>, bool)>,
    target: std::net::Ipv4Addr,
) -> Option<(std::net::Ipv4Addr, Option<u32>)> {
    let (ip, idx, is_cellular) = egress?;
    if is_cellular && target.is_private() {
        return None;
    }
    Some((ip, idx))
}

fn cached_primary_physical_egress_v4_with_cellular()
-> Option<(std::net::Ipv4Addr, Option<u32>, bool)> {
    let cache = PRIMARY_PHYS_EGRESS_V4_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((ts, cached)) = *guard
        && ts.elapsed() < TUN_PHYS_EGRESS_CACHE_TTL
    {
        return cached;
    }

    fn compute_phys_v4() -> Option<(std::net::Ipv4Addr, Option<u32>, bool)> {
        #[cfg(unix)]
        {
            let (entries, tun_detected) = collect_unix_ipv4_ifaces_and_tun_state();
            if !tun_detected {
                return None;
            }
            let def_gw = default_ipv4_gateway_iface_or_ip();
            let mut best_phys: Option<(u8, std::net::Ipv4Addr, Option<u32>, bool)> = None;
            for e in entries {
                let is_cellular = is_mobile_cellular_unix_iface_name(&e.name);
                if (!e.is_p2p || is_cellular)
                    && is_usable_lan_ipv4(e.ip)
                    && (is_cellular || !is_cgnat_or_sdwan_ipv4(e.ip))
                    && !is_virtual_unix_iface_name(&e.name)
                {
                    let rank = if is_cellular {
                        if unix_iface_matches_default_gateway(&e, def_gw.as_ref()) {
                            4u8
                        } else {
                            5u8
                        }
                    } else {
                        unix_physical_lan_iface_rank(&e, def_gw.as_ref())
                    };
                    if best_phys.as_ref().is_none_or(|(r, _, _, _)| rank < *r) {
                        best_phys = Some((rank, e.ip, e.if_idx, is_cellular));
                    }
                }
            }
            best_phys.map(|(_, ip, idx, is_cellular)| (ip, idx, is_cellular))
        }
        #[cfg(target_os = "windows")]
        {
            let (adapters, _, tun_flag) = collect_windows_adapters();
            let tun_detected = tun_flag || adapters.iter().any(|a| a.is_tun_proxy);
            if !tun_detected {
                return None;
            }
            adapters
                .into_iter()
                .filter(|a| !a.is_virtual && is_usable_lan_ipv4(a.ip) && !is_cgnat_or_sdwan_ipv4(a.ip))
                .min_by_key(|a| (if a.has_gateway { 0u8 } else { 1u8 }, a.ipv4_metric))
                .map(|a| (a.ip, (a.if_index > 0).then_some(a.if_index), false))
        }
        #[cfg(all(not(unix), not(target_os = "windows")))]
        {
            None
        }
    }
    let computed = compute_phys_v4();

    if let Ok(mut guard) = cache.lock() {
        *guard = Some((Instant::now(), computed));
    }
    computed
}

/// When a userspace VPN/Proxy TUN interface (`utun*` / `tun*` / `Wintun` / `198.18.0.0/15` Fake-IP TUN)
/// is active on the host, returns the primary physical Ethernet/Wi-Fi (or mobile cellular WWAN when
/// Wi-Fi/Ethernet is offline) NIC `(local_ipv4, optional_ifindex)`.
pub fn find_primary_physical_egress_v4_if_tun_active() -> Option<(std::net::Ipv4Addr, Option<u32>)> {
    cached_primary_physical_egress_v4_with_cellular().map(|(ip, idx, _)| (ip, idx))
}

/// Target-aware variant of [`find_primary_physical_egress_v4_if_tun_active`]: never returns a
/// cellular WWAN interface for private RFC1918 LAN targets.
pub fn find_primary_physical_egress_v4_for_target_if_tun_active(
    target: std::net::Ipv4Addr,
) -> Option<(std::net::Ipv4Addr, Option<u32>)> {
    select_physical_egress_v4_for_target(cached_primary_physical_egress_v4_with_cellular(), target)
}

/// When a userspace VPN/Proxy TUN interface (`utun*` / `tun*` / `Wintun` / Fake-IP TUN) is active,
/// returns the primary physical Ethernet/Wi-Fi NIC's Global Unicast IPv6 `(local_ipv6, optional_ifindex)`
/// so outbound IPv6 P2P TCP/UDP sockets bind directly to the ISP IPv6 interface instead of TUN routes.
pub fn find_primary_physical_egress_v6_if_tun_active() -> Option<(std::net::Ipv6Addr, Option<u32>)> {
    let cache = PRIMARY_PHYS_EGRESS_V6_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((ts, cached)) = *guard
        && ts.elapsed() < TUN_PHYS_EGRESS_CACHE_TTL
    {
        return cached;
    }

    fn compute_phys_v6() -> Option<(std::net::Ipv6Addr, Option<u32>)> {
        #[cfg(unix)]
        {
            use std::ffi::CStr;
            let (_, mut tun_detected) = collect_unix_ipv4_ifaces_and_tun_state();
            let mut best_phys: Option<(u8, std::net::Ipv6Addr, Option<u32>)> = None;
            let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
            unsafe {
                if libc::getifaddrs(&mut ifap) == 0 && !ifap.is_null() {
                    let mut cur = ifap;
                    while !cur.is_null() {
                        let ifa = &*cur;
                        let flags = ifa.ifa_flags as i32;
                        let is_up = (flags & libc::IFF_UP) != 0;
                        let is_loopback = (flags & libc::IFF_LOOPBACK) != 0;
                        let is_p2p = (flags & libc::IFF_POINTOPOINT) != 0;
                        if is_up && !is_loopback {
                            let name = if ifa.ifa_name.is_null() {
                                String::new()
                            } else {
                                CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned()
                            };
                            let lower_name = name.to_ascii_lowercase();
                            if lower_name.starts_with("ipsec")
                                || lower_name.starts_with("ppp")
                                || (!cfg!(any(target_os = "macos", target_os = "ios"))
                                    && is_p2p
                                    && lower_name.starts_with("tun"))
                            {
                                tun_detected = true;
                            }
                            if !ifa.ifa_addr.is_null()
                                && (*ifa.ifa_addr).sa_family as i32 == libc::AF_INET6
                            {
                                let sin6 = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                                let v6 = std::net::Ipv6Addr::from(sin6.sin6_addr.s6_addr);
                                let segs = v6.segments();
                                let is_fake_v6 = segs[0] == 0xfc00
                                    || (segs[0] == 0xfdfe && segs[1] == 0xdcba);
                                let is_routed_v6 = !v6.is_loopback()
                                    && !v6.is_unspecified()
                                    && (segs[0] & 0xffc0) != 0xfe80;
                                if is_fake_v6
                                    || (is_routed_v6 && is_tun_proxy_unix_iface_name(&name))
                                {
                                    tun_detected = true;
                                }
                                let is_cellular = is_mobile_cellular_unix_iface_name(&name);
                                if (!is_p2p || is_cellular)
                                    && sin6.sin6_scope_id == 0
                                    && is_global_unicast_ipv6(v6)
                                    && !is_virtual_unix_iface_name(&name)
                                {
                                    let rank = if is_cellular {
                                        2u8
                                    } else if name.starts_with("en")
                                        || name.starts_with("eth")
                                        || name.starts_with("wl")
                                    {
                                        0u8
                                    } else {
                                        1u8
                                    };
                                    let if_idx = if !ifa.ifa_name.is_null() {
                                        let idx = libc::if_nametoindex(ifa.ifa_name);
                                        (idx > 0).then_some(idx)
                                    } else {
                                        None
                                    };
                                    if best_phys.as_ref().is_none_or(|(r, _, _)| rank < *r) {
                                        best_phys = Some((rank, v6, if_idx));
                                    }
                                }
                            }
                        }
                        cur = ifa.ifa_next;
                    }
                    libc::freeifaddrs(ifap);
                }
            }

            #[cfg(target_os = "ios")]
            if !tun_detected && has_ios_cfnetwork_vpn_or_proxy() {
                tun_detected = true;
            }

            #[cfg(any(target_os = "linux", target_os = "android"))]
            if best_phys.is_none()
                && tun_detected
                && let Ok(inet6_txt) = std::fs::read_to_string("/proc/net/if_inet6")
            {
                for line in inet6_txt.lines() {
                    let mut cols = line.split_whitespace();
                    let (Some(hex_ip), Some(hex_idx), Some(_plen), Some(hex_scope), Some(hex_flags), Some(name)) = (
                        cols.next(),
                        cols.next(),
                        cols.next(),
                        cols.next(),
                        cols.next(),
                        cols.next(),
                    ) else {
                        continue;
                    };
                    if hex_ip.len() != 32 || is_virtual_unix_iface_name(name) {
                        continue;
                    }
                    let scope = u8::from_str_radix(hex_scope, 16).unwrap_or(0xff);
                    let ifa_flags = u8::from_str_radix(hex_flags, 16).unwrap_or(0xff);
                    // Require global scope (0x00) and skip tentative/deprecated/failed DAD (0xe0).
                    if scope != 0 || (ifa_flags & 0xe0) != 0 {
                        continue;
                    }
                    let mut oct = [0u8; 16];
                    let mut ok_hex = true;
                    for (i, slot) in oct.iter_mut().enumerate() {
                        match u8::from_str_radix(&hex_ip[i * 2..i * 2 + 2], 16) {
                            Ok(b) => *slot = b,
                            Err(_) => {
                                ok_hex = false;
                                break;
                            }
                        }
                    }
                    if !ok_hex {
                        continue;
                    }
                    let v6 = std::net::Ipv6Addr::from(oct);
                    if !is_global_unicast_ipv6(v6) {
                        continue;
                    }
                    let idx_opt = u32::from_str_radix(hex_idx, 16)
                        .ok()
                        .filter(|&n| n > 0);
                    let rank = if is_mobile_cellular_unix_iface_name(name) {
                        2u8
                    } else if name.starts_with("eth")
                        || name.starts_with("wl")
                        || name.starts_with("en")
                    {
                        0u8
                    } else {
                        1u8
                    };
                    if best_phys.as_ref().is_none_or(|(r, _, _)| rank < *r) {
                        best_phys = Some((rank, v6, idx_opt));
                    }
                }
            }

            if !tun_detected {
                None
            } else {
                best_phys.map(|(_, ip, idx)| (ip, idx))
            }
        }
        #[cfg(target_os = "windows")]
        {
            let (v4_adapters, v6_adapters, tun_flag) = collect_windows_adapters();
            let tun_detected = tun_flag || v4_adapters.iter().any(|a| a.is_tun_proxy);
            if !tun_detected {
                return None;
            }
            v6_adapters
                .into_iter()
                .filter(|a| a.is_physical && is_global_unicast_ipv6(a.ip))
                .min_by_key(|a| (if a.has_gateway { 0u8 } else { 1u8 }, a.ipv6_metric))
                .map(|a| (a.ip, (a.if_index > 0).then_some(a.if_index)))
        }
        #[cfg(all(not(unix), not(target_os = "windows")))]
        {
            None
        }
    }
    let computed = compute_phys_v6();

    if let Ok(mut guard) = cache.lock() {
        *guard = Some((Instant::now(), computed));
    }
    computed
}

/// Finds the local **physical** NIC `(local_ipv4, optional_ifindex)` on the same subnet as `peer_v4`
/// across macOS (`IP_BOUND_IF`), Windows (`IP_UNICAST_IF`), and Linux (`IP_UNICAST_IF`), so outbound
/// LAN TCP/UDP sockets bind directly to Ethernet/Wi-Fi and bypass userspace proxy TUN interfaces.
pub fn find_local_physical_lan_bind_v4(
    peer_v4: std::net::Ipv4Addr,
) -> Option<(std::net::Ipv4Addr, Option<u32>)> {
    let po = peer_v4.octets();
    if peer_v4.is_loopback()
        || (!peer_v4.is_private() && !peer_v4.is_link_local())
        || (po[0] == 198 && (po[1] == 18 || po[1] == 19))
        || is_cgnat_or_sdwan_ipv4(peer_v4)
    {
        return None;
    }
    #[cfg(unix)]
    {
        let peer_u32 = u32::from_be_bytes(po);
        let (entries, tun_detected) = collect_unix_ipv4_ifaces_and_tun_state();
        let def_gw = default_ipv4_gateway_iface_or_ip();
        let mut found: Option<(u8, std::net::Ipv4Addr, Option<u32>)> = None;
        for e in entries {
            let is_hw_lan_name =
                e.name.starts_with("en") || e.name.starts_with("eth") || e.name.starts_with("wl");
            let is_tun_v4 =
                tun_detected && !is_hw_lan_name && is_clash_or_singbox_tun_ipv4(e.ip);
            if !e.is_p2p
                && !is_virtual_unix_iface_name(&e.name)
                && !is_mobile_cellular_unix_iface_name(&e.name)
                && !is_tun_v4
                && (is_usable_lan_ipv4(e.ip) || (peer_v4.is_link_local() && e.ip.is_link_local()))
            {
                let local_u32 = u32::from_be_bytes(e.ip.octets());
                let raw_mask = u32::from_be_bytes(e.mask.octets());
                let mask_u32 = if raw_mask == 0 {
                    if e.ip.is_link_local() {
                        0xFFFF_0000
                    } else {
                        0xFFFF_FF00
                    }
                } else {
                    raw_mask
                };
                if (local_u32 & mask_u32) == (peer_u32 & mask_u32) {
                    let rank = unix_physical_lan_iface_rank(&e, def_gw.as_ref());
                    if found.as_ref().is_none_or(|(r, _, _)| rank < *r) {
                        found = Some((rank, e.ip, e.if_idx));
                    }
                }
            }
        }
        found.map(|(_, ip, idx)| (ip, idx))
    }
    #[cfg(target_os = "windows")]
    {
        let peer_u32 = u32::from_be_bytes(po);
        let mut best: Option<WinIpv4AdapterEntry> = None;
        for ad in collect_windows_ipv4_adapters() {
            if !ad.is_virtual
                && !ad.is_tun_proxy
                && (is_usable_lan_ipv4(ad.ip) || (peer_v4.is_link_local() && ad.ip.is_link_local()))
            {
                let local_u32 = u32::from_be_bytes(ad.ip.octets());
                let mask_u32 = u32::from_be_bytes(ad.mask.octets());
                if mask_u32 != 0 && (local_u32 & mask_u32) == (peer_u32 & mask_u32) {
                    let take = best.as_ref().is_none_or(|b| {
                        (!ad.has_gateway, ad.ipv4_metric) < (!b.has_gateway, b.ipv4_metric)
                    });
                    if take {
                        best = Some(ad);
                    }
                }
            }
        }
        best.map(|ad| (ad.ip, (ad.if_index > 0).then_some(ad.if_index)))
    }
    #[cfg(all(not(unix), not(target_os = "windows")))]
    {
        None
    }
}

/// Returns the OS interface index (`if_nametoindex` / Windows `IfIndex`) when `local_ip` matches
/// an active local physical non-TUN IPv4 interface on this machine, so `HostUdpMux` can pin reply
/// datagrams (`IP_BOUND_IF` / `IP_UNICAST_IF`) to the exact NIC on which a TCP KRP session arrived.
pub fn find_local_physical_iface_index_for_local_v4(
    local_ip: std::net::Ipv4Addr,
) -> Option<u32> {
    if local_ip.is_unspecified()
        || local_ip.is_loopback()
        || local_ip.is_multicast()
        || local_ip.is_broadcast()
    {
        return None;
    }
    let o = local_ip.octets();
    if (o[0] == 198 && (o[1] == 18 || o[1] == 19)) || is_cgnat_or_sdwan_ipv4(local_ip) {
        return None;
    }
    #[cfg(unix)]
    {
        let (entries, tun_detected) = collect_unix_ipv4_ifaces_and_tun_state();
        for e in entries {
            let is_hw_lan_name =
                e.name.starts_with("en") || e.name.starts_with("eth") || e.name.starts_with("wl");
            let is_tun_v4 =
                tun_detected && !is_hw_lan_name && is_clash_or_singbox_tun_ipv4(e.ip);
            if e.ip == local_ip
                && !e.is_p2p
                && !is_virtual_unix_iface_name(&e.name)
                && !is_mobile_cellular_unix_iface_name(&e.name)
                && !is_tun_v4
                && (is_usable_lan_ipv4(e.ip) || e.ip.is_link_local())
                && let Some(idx) = e.if_idx.filter(|&i| i > 0)
            {
                return Some(idx);
            }
        }
        None
    }
    #[cfg(target_os = "windows")]
    {
        for ad in collect_windows_ipv4_adapters() {
            if ad.ip == local_ip
                && !ad.is_virtual
                && !ad.is_tun_proxy
                && (is_usable_lan_ipv4(ad.ip) || ad.ip.is_link_local())
                && ad.if_index > 0
            {
                return Some(ad.if_index);
            }
        }
        None
    }
    #[cfg(all(not(unix), not(target_os = "windows")))]
    {
        None
    }
}

/// Finds a matching **virtual / SD-WAN / VPN** NIC (`100.64.0.0/10` overlay mesh, virtual L2/L3 adapter,
/// or corporate SD-WAN) on the same subnet as `peer_v4` so connections seamlessly fall back to
/// virtual-NIC P2P whenever physical-NIC direct reachability is unavailable.
pub fn find_local_virtual_nic_bind_v4(
    peer_v4: std::net::Ipv4Addr,
) -> Option<(std::net::Ipv4Addr, Option<u32>)> {
    if peer_v4.is_loopback() || peer_v4.is_broadcast() || !is_usable_lan_ipv4(peer_v4) {
        return None;
    }
    #[cfg(unix)]
    {
        let peer_u32 = u32::from_be_bytes(peer_v4.octets());
        let (entries, tun_detected) = collect_unix_ipv4_ifaces_and_tun_state();
        for e in entries {
            let lower_name = e.name.to_ascii_lowercase();
            let is_sdwan_overlay = is_sdwan_overlay_unix_iface_name(&lower_name);
            if (e.is_p2p || is_virtual_unix_iface_name(&e.name) || is_sdwan_overlay)
                && !is_mobile_cellular_unix_iface_name(&e.name)
                && (!is_tun_proxy_unix_iface_name(&e.name) || is_sdwan_overlay)
                && !(tun_detected && is_clash_or_singbox_tun_ipv4(e.ip))
                && is_usable_lan_ipv4(e.ip)
            {
                let local_u32 = u32::from_be_bytes(e.ip.octets());
                let raw_m = u32::from_be_bytes(e.mask.octets());
                let mask_u32 = if raw_m == 0
                    || (raw_m == 0xFFFF_FFFF
                        && (is_cgnat_or_sdwan_ipv4(e.ip) || (e.is_p2p && e.ip.is_private())))
                {
                    if is_cgnat_or_sdwan_ipv4(e.ip) {
                        0xFFC0_0000 // RFC 6598 100.64.0.0/10 overlay point-to-point
                    } else {
                        0xFFFF_FF00
                    }
                } else {
                    raw_m
                };
                if mask_u32.leading_ones() >= 8 && (local_u32 & mask_u32) == (peer_u32 & mask_u32)
                {
                    return Some((e.ip, e.if_idx));
                }
            }
        }
        None
    }
    #[cfg(target_os = "windows")]
    {
        let peer_u32 = u32::from_be_bytes(peer_v4.octets());
        for ad in collect_windows_ipv4_adapters() {
            if ad.is_virtual && !ad.is_tun_proxy && is_usable_lan_ipv4(ad.ip) {
                let local_u32 = u32::from_be_bytes(ad.ip.octets());
                let raw_mask = u32::from_be_bytes(ad.mask.octets());
                let mask_u32 = if raw_mask == 0xFFFF_FFFF
                    && (is_cgnat_or_sdwan_ipv4(ad.ip)
                        || (ad.is_overlay_p2p && ad.ip.is_private()))
                {
                    if is_cgnat_or_sdwan_ipv4(ad.ip) {
                        0xFFC0_0000
                    } else {
                        0xFFFF_FF00
                    }
                } else {
                    raw_mask
                };
                if mask_u32.leading_ones() >= 8 && (local_u32 & mask_u32) == (peer_u32 & mask_u32)
                {
                    return Some((ad.ip, (ad.if_index > 0).then_some(ad.if_index)));
                }
            }
        }
        None
    }
    #[cfg(all(not(unix), not(target_os = "windows")))]
    {
        None
    }
}

fn is_usable_lan_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let o = ip.octets();
    if ip.is_loopback() || ip.is_unspecified() || ip.is_link_local() || ip.is_multicast() {
        return false;
    }
    // Exclude RFC 2544 benchmarking / Fake-IP TUN proxy pool (198.18.0.0/15).
    if o[0] == 198 && (o[1] == 18 || o[1] == 19) {
        return false;
    }
    true
}

pub fn is_cgnat_or_sdwan_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 100 && (64..=127).contains(&o[1])
}

/// Returns `true` when `ip` sits in Radmin VPN's `26.0.0.0/8` virtual pool and matches a local
/// virtual NIC on this host.
pub fn is_virtual_nic_owned_radmin_ipv4(ip: std::net::Ipv4Addr) -> bool {
    ip.octets()[0] == 26 && find_local_virtual_nic_bind_v4(ip).is_some()
}

/// Returns the L3-routed campus/enterprise RFC1918 class identifier (`10` for `10.0.0.0/8`,
/// `172` for `172.16.0.0/12` excluding common Clash/sing-box TUN `172.19.0.0/16`).
#[inline]
pub fn rfc1918_campus_class_id(ip: std::net::Ipv4Addr) -> Option<u8> {
    let o = ip.octets();
    if o[0] == 10 {
        Some(10)
    } else if o[0] == 172 && (16..=31).contains(&o[1]) && o[1] != 19 {
        Some(172)
    } else {
        None
    }
}

/// Returns `true` when outbound sockets to `v4` (public unicast OR L3-routed private RFC1918
/// campus addresses not belonging to an explicit virtual NIC or unowned VPN TUN pool) should bind
/// to the primary physical egress NIC whenever a userspace VPN/proxy TUN adapter is active.
pub fn should_bypass_tun_for_v4(v4: std::net::Ipv4Addr) -> bool {
    if crate::ws::is_public_unicast_ipv4(v4) {
        return true;
    }
    let state = cached_local_172_19_nic_state();
    should_bypass_tun_for_v4_with_context(
        v4,
        state.tun_active,
        &state.phys_ifaces,
        &state.tun_ips,
        find_local_virtual_nic_bind_v4(v4).is_some(),
    )
}

pub(crate) fn should_bypass_tun_for_v4_with_context(
    v4: std::net::Ipv4Addr,
    tun_active: bool,
    phys_ifaces: &[PhysicalLanIfaceV4],
    tun_172_19_ips: &[std::net::Ipv4Addr],
    has_virtual_route: bool,
) -> bool {
    if crate::ws::is_public_unicast_ipv4(v4) {
        return true;
    }
    let o = v4.octets();
    v4.is_private()
        && !v4.is_loopback()
        && !v4.is_link_local()
        && !(o[0] == 198 && (o[1] == 18 || o[1] == 19))
        && !is_cgnat_or_sdwan_ipv4(v4)
        && !is_clash_tun_ipv4_rejected_with_context(v4, tun_active, phys_ifaces, tun_172_19_ips, &[])
        && !has_virtual_route
}

/// Returns true when `ip` belongs to a virtual mesh overlay ULA (`fd7a:115c:a1e0::/48` or valid
/// non-FakeIP `fd00::/8` ULA).
pub fn is_overlay_ula_ipv6(ip: std::net::Ipv6Addr) -> bool {
    if !is_usable_direct_ipv6(ip) {
        return false;
    }
    (ip.segments()[0] & 0xff00) == 0xfd00
}

/// Computes a deterministic, port-insensitive 64-bit FNV-1a fingerprint over normalized local NIC IPs.
/// Ephemeral port changes (`192.168.1.5:0` vs `192.168.1.5:51234`) produce the exact same hash,
/// while switching Wi-Fi, cellular, IPv6, or virtual overlay interfaces changes the hash immediately.
pub fn compute_local_nic_fingerprint(local_addrs: &[String]) -> u64 {
    let mut ips: Vec<String> = Vec::with_capacity(local_addrs.len());
    for raw in local_addrs {
        let trimmed = raw.trim().strip_prefix("udp://").unwrap_or(raw.trim());
        let ip_opt = if let Ok(sa) = trimmed.parse::<SocketAddr>() {
            Some(sa.ip().to_string())
        } else if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
            Some(ip.to_string())
        } else {
            None
        };
        if let Some(ip_str) = ip_opt
            && !ips.contains(&ip_str)
        {
            ips.push(ip_str);
        }
    }
    ips.sort_unstable();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for ip in &ips {
        for &b in ip.as_bytes() {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash ^= u64::from(b'|');
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

static NIC_HASH_CACHE: std::sync::OnceLock<std::sync::RwLock<Option<(u64, Instant)>>> =
    std::sync::OnceLock::new();

/// Returns the current local NIC IPv4/IPv6 fingerprint hash, cached for 5s to avoid
/// repeating OS interface enumeration during NAT/hairpin cache lookups.
pub fn cached_or_compute_local_nic_hash() -> u64 {
    let lock = NIC_HASH_CACHE.get_or_init(|| std::sync::RwLock::new(None));
    if let Ok(guard) = lock.read()
        && let Some((cached_hash, ts)) = *guard
        && ts.elapsed() < Duration::from_secs(5)
    {
        return cached_hash;
    }
    let fresh = compute_local_nic_fingerprint(&detect_local_lan_ips(0));
    if let Ok(mut guard) = lock.write() {
        *guard = Some((fresh, Instant::now()));
    }
    fresh
}

/// Returns true when `ip` is a routable Global Unicast IPv6 (`2000::/3`, excluding documentation
/// `2001:db8::/32` and legacy 6to4/Teredo tunnels) or Unique Local IPv6 (`fc00::/7` virtual mesh ULA).
pub fn is_usable_direct_ipv6(ip: std::net::Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || ip.to_ipv4_mapped().is_some() {
        return false;
    }
    let segs = ip.segments();
    // Exclude link-local fe80::/10 (requires interface zone index, unroutable across peers)
    if (segs[0] & 0xffc0) == 0xfe80 {
        return false;
    }
    // Exclude documentation 2001:db8::/32, Teredo 2001:0000::/32, and legacy 6to4 2002::/16
    if (segs[0] == 0x2001 && (segs[1] == 0x0db8 || segs[1] == 0x0000)) || segs[0] == 0x2002 {
        return false;
    }
    // Exclude Fake-IPv6 proxy pools (`fc00::/18`, commonly `fdfe:dcba:9876::/48` or `fc00::/64`)
    // while keeping overlay mesh ULA (`fd7a:115c:a1e0::/48`) and standard `fd00::/8` LAN ULA.
    if segs[0] == 0xfc00 || (segs[0] == 0xfdfe && segs[1] == 0xdcba) {
        return false;
    }
    let is_global = (segs[0] & 0xe000) == 0x2000;
    let is_ula = (segs[0] & 0xff00) == 0xfd00;
    is_global || is_ula
}

/// Returns true strictly for routable ISP Global Unicast IPv6 (`2000::/3`, excluding documentation
/// `2001:db8::/32`, Teredo `2001:0000::/32`, legacy 6to4 `2002::/16`, link-local, and ULA `fc00::/7`).
pub fn is_global_unicast_ipv6(ip: std::net::Ipv6Addr) -> bool {
    is_usable_direct_ipv6(ip) && (ip.segments()[0] & 0xe000) == 0x2000
}

const LOCAL_LAN_RAW_IPS_CACHE_TTL: Duration = Duration::from_millis(10_000);

#[allow(clippy::type_complexity)]
static LOCAL_LAN_RAW_IPS_CACHE: std::sync::OnceLock<
    std::sync::Mutex<Option<(Instant, Vec<std::net::IpAddr>)>>,
> = std::sync::OnceLock::new();

#[allow(clippy::type_complexity)]
static LOCAL_GLOBAL_IPV6_PREFIXES_CACHE: std::sync::OnceLock<
    std::sync::RwLock<Option<(Instant, Vec<[u16; 4]>)>>,
> = std::sync::OnceLock::new();

#[allow(clippy::type_complexity)]
static GLOBAL_DIRECT_IPV6_CACHE: std::sync::OnceLock<
    std::sync::RwLock<Option<(u64, Instant, Vec<std::net::Ipv6Addr>)>>,
> = std::sync::OnceLock::new();

#[cfg(unix)]
fn is_pppoe_unix_iface_name(name: &str) -> bool {
    name.trim().to_ascii_lowercase().starts_with("ppp")
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn query_darwin_ipv6_addr_flags(if_name: &str, v6: std::net::Ipv6Addr) -> Option<i32> {
    // Verified against macOS SDK <netinet6/in6_var.h>:
    // sizeof(struct in6_ifreq) == 288, SIOCGIFAFLAG_IN6 == 0xc1206949,
    // ifr_name at offset 0 (IFNAMSIZ = 16), ifru_addr / ifru_flags6 at offset 16.
    const SIOCGIFAFLAG_IN6: libc::c_ulong = 0xc120_6949;
    let name_bytes = if_name.as_bytes();
    if name_bytes.is_empty() || name_bytes.len() >= 16 {
        return None;
    }
    unsafe {
        let fd = libc::socket(libc::AF_INET6, libc::SOCK_DGRAM, 0);
        if fd < 0 {
            return None;
        }
        let _ = libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        let mut req = [0u8; 288];
        req[..name_bytes.len()].copy_from_slice(name_bytes);
        let mut sin6: libc::sockaddr_in6 = std::mem::zeroed();
        sin6.sin6_len = std::mem::size_of::<libc::sockaddr_in6>() as u8;
        sin6.sin6_family = libc::AF_INET6 as libc::sa_family_t;
        sin6.sin6_addr.s6_addr = v6.octets();
        std::ptr::copy_nonoverlapping(
            (&sin6 as *const libc::sockaddr_in6).cast::<u8>(),
            req.as_mut_ptr().add(16),
            std::mem::size_of::<libc::sockaddr_in6>(),
        );
        let rc = libc::ioctl(fd, SIOCGIFAFLAG_IN6, req.as_mut_ptr());
        let _ = libc::close(fd);
        if rc != 0 {
            return None;
        }
        Some(i32::from_ne_bytes([req[16], req[17], req[18], req[19]]))
    }
}

#[cfg(any(target_os = "linux", target_os = "android", test))]
fn is_allowed_global_direct_v6_iface_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() || lower == "lo" {
        return false;
    }
    // Reject VPN/proxy TUN, overlay mesh, container, and link-only interfaces while allowing
    // physical Ethernet/Wi-Fi, mobile cellular (`rmnet*`, `ccmni*`, `wwan*`, `pdp_ip*`),
    // and PPPoE (`ppp*`).
    let rejected_prefixes = [
        "dummy", "utun", "tun", "tap", "wg", "tailscale", "zt", "easytier", "et_", "et-",
        "radmin", "ipsec", "cscotun", "gpd", "svpn", "gif", "stf", "mihomo", "clash", "meta",
        "sing", "nekobox", "docker", "podman", "veth", "br-", "virbr", "lxdbr", "lxcbr",
        "incusbr", "cni", "flannel", "cali", "cilium", "vmnet", "vmenet", "vboxnet", "bridge",
        "awdl", "llw", "anpi",
    ];
    !rejected_prefixes.iter().any(|pfx| lower.starts_with(pfx))
}

#[cfg(any(target_os = "linux", target_os = "android", test))]
fn parse_proc_net_if_inet6_global_direct_with_seen(
    content: &str,
) -> (Vec<std::net::Ipv6Addr>, Vec<std::net::Ipv6Addr>) {
    // Reject IFA_F_DEPRECATED (0x20), IFA_F_TENTATIVE (0x40), and IFA_F_DADFAILED (0x08).
    const IFA_F_BAD_MASK: u8 = 0x20 | 0x40 | 0x08;
    const IFA_F_PERMANENT: u8 = 0x80;

    let mut seen: Vec<std::net::Ipv6Addr> = Vec::new();
    let mut ranked: Vec<(u8, u8, std::net::Ipv6Addr)> = Vec::new();
    for line in content.lines() {
        let mut cols = line.split_whitespace();
        let (
            Some(hex_ip),
            Some(_hex_idx),
            Some(_plen),
            Some(hex_scope),
            Some(hex_flags),
            Some(name),
        ) = (
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
        )
        else {
            continue;
        };
        if hex_ip.len() != 32 {
            continue;
        }
        let mut oct = [0u8; 16];
        let mut ok_hex = true;
        for (i, slot) in oct.iter_mut().enumerate() {
            match u8::from_str_radix(&hex_ip[i * 2..i * 2 + 2], 16) {
                Ok(b) => *slot = b,
                Err(_) => {
                    ok_hex = false;
                    break;
                }
            }
        }
        if !ok_hex {
            continue;
        }
        let v6 = std::net::Ipv6Addr::from(oct);
        if !seen.contains(&v6) {
            seen.push(v6);
        }
        let Ok(scope) = u8::from_str_radix(hex_scope, 16) else {
            continue;
        };
        let Ok(ifa_flags) = u8::from_str_radix(hex_flags, 16) else {
            continue;
        };
        // Require global scope (0x00) and reject deprecated/tentative/DAD-failed entries.
        if scope != 0x00 || (ifa_flags & IFA_F_BAD_MASK) != 0 {
            continue;
        }
        if !is_allowed_global_direct_v6_iface_name(name)
            || !is_global_unicast_ipv6(v6)
            || !is_usable_direct_ipv6(v6)
        {
            continue;
        }
        let non_permanent_rank = u8::from((ifa_flags & IFA_F_PERMANENT) == 0);
        let lower = name.trim().to_ascii_lowercase();
        let iface_rank = if is_mobile_cellular_unix_iface_name(&lower) {
            1u8
        } else if lower.starts_with("ppp") {
            2u8
        } else {
            0u8
        };
        ranked.push((non_permanent_rank, iface_rank, v6));
    }
    ranked.sort_by_key(|(perm, iface_r, _)| (*perm, *iface_r));
    let mut deduped: Vec<std::net::IpAddr> = Vec::with_capacity(ranked.len());
    for (_, _, v6) in ranked {
        let ip = std::net::IpAddr::V6(v6);
        if !deduped.contains(&ip) {
            deduped.push(ip);
        }
    }
    let capped = cap_ipv6_ips_per_64_prefix(deduped, 2)
        .into_iter()
        .filter_map(|ip| match ip {
            std::net::IpAddr::V6(v6) => Some(v6),
            std::net::IpAddr::V4(_) => None,
        })
        .collect();
    (capped, seen)
}

#[cfg(test)]
pub(crate) fn parse_proc_net_if_inet6_global_direct(content: &str) -> Vec<std::net::Ipv6Addr> {
    parse_proc_net_if_inet6_global_direct_with_seen(content).0
}

#[cfg(unix)]
fn collect_unix_global_direct_ipv6_raw() -> Vec<std::net::Ipv6Addr> {
    use std::ffi::CStr;

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    const IN6_IFF_BAD_MASK: i32 = 0x0001 | 0x0002 | 0x0004 | 0x0008 | 0x0010;
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    const IN6_IFF_TEMPORARY: i32 = 0x0080;

    let mut ranked: Vec<(u8, u8, std::net::Ipv6Addr)> = Vec::new();
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let proc_seen: Vec<std::net::Ipv6Addr> = match std::fs::read_to_string("/proc/net/if_inet6") {
        Ok(inet6_txt) => {
            let (proc_addrs, seen) = parse_proc_net_if_inet6_global_direct_with_seen(&inet6_txt);
            for v6 in proc_addrs {
                ranked.push((0, 0, v6));
            }
            seen
        }
        Err(_) => Vec::new(),
    };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let proc_seen: Vec<std::net::Ipv6Addr> = Vec::new();

    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    unsafe {
        if libc::getifaddrs(&mut ifap) == 0 && !ifap.is_null() {
            let mut cur = ifap;
            while !cur.is_null() {
                let ifa = &*cur;
                let flags = ifa.ifa_flags as i32;
                let is_up = (flags & libc::IFF_UP) != 0;
                let is_loopback = (flags & libc::IFF_LOOPBACK) != 0;
                let is_p2p = (flags & libc::IFF_POINTOPOINT) != 0;
                if is_up
                    && !is_loopback
                    && !ifa.ifa_addr.is_null()
                    && (*ifa.ifa_addr).sa_family as i32 == libc::AF_INET6
                {
                    let name = if ifa.ifa_name.is_null() {
                        String::new()
                    } else {
                        CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned()
                    };
                    let is_cellular = is_mobile_cellular_unix_iface_name(&name);
                    let is_pppoe = is_pppoe_unix_iface_name(&name);
                    let is_rejected_virtual = is_virtual_unix_iface_name(&name) && !is_pppoe;
                    if !is_rejected_virtual && (!is_p2p || is_cellular || is_pppoe) {
                        let sin6 = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                        let v6 = std::net::Ipv6Addr::from(sin6.sin6_addr.s6_addr);
                        if sin6.sin6_scope_id == 0
                            && is_global_unicast_ipv6(v6)
                            && is_usable_direct_ipv6(v6)
                            && !proc_seen.contains(&v6)
                        {
                            #[cfg(any(target_os = "macos", target_os = "ios"))]
                            let (skip, temp_rank) =
                                match query_darwin_ipv6_addr_flags(&name, v6) {
                                    Some(in6_flags) => (
                                        (in6_flags & IN6_IFF_BAD_MASK) != 0,
                                        u8::from((in6_flags & IN6_IFF_TEMPORARY) != 0),
                                    ),
                                    None => (false, 0u8),
                                };
                            #[cfg(not(any(target_os = "macos", target_os = "ios")))]
                            let (skip, temp_rank) = (false, 1u8);

                            if !skip {
                                let iface_rank = if is_cellular {
                                    1u8
                                } else if is_pppoe {
                                    2u8
                                } else {
                                    0u8
                                };
                                ranked.push((temp_rank, iface_rank, v6));
                            }
                        }
                    }
                }
                cur = ifa.ifa_next;
            }
            libc::freeifaddrs(ifap);
        }
    }

    ranked.sort_by_key(|(temp_r, iface_r, _)| (*temp_r, *iface_r));
    let mut deduped: Vec<std::net::IpAddr> = Vec::with_capacity(ranked.len());
    for (_, _, v6) in ranked {
        let ip = std::net::IpAddr::V6(v6);
        if !deduped.contains(&ip) {
            deduped.push(ip);
        }
    }
    cap_ipv6_ips_per_64_prefix(deduped, 2)
        .into_iter()
        .filter_map(|ip| match ip {
            std::net::IpAddr::V6(v6) => Some(v6),
            std::net::IpAddr::V4(_) => None,
        })
        .collect()
}

#[cfg(target_os = "windows")]
fn collect_windows_global_direct_ipv6_raw() -> Vec<std::net::Ipv6Addr> {
    use windows::Win32::Foundation::ERROR_BUFFER_OVERFLOW;
    use windows::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        GetAdaptersAddresses, IF_TYPE_IEEE80211, IF_TYPE_IEEE8023AD_LAG, IF_TYPE_PPP,
        IF_TYPE_WWANPP, IF_TYPE_WWANPP2, IP_ADAPTER_ADDRESSES_LH, MIB_IF_TYPE_ETHERNET,
    };
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::{AF_INET6, IpDadStatePreferred, SOCKADDR_IN6};

    let mut ranked: Vec<(u8, u32, std::net::Ipv6Addr)> = Vec::new();
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut buf_len: u32 = 32 * 1024;
    let mut aligned: Vec<u64> = vec![0u64; (buf_len as usize).div_ceil(8)];
    unsafe {
        let mut rc = GetAdaptersAddresses(
            AF_INET6.0 as u32,
            flags,
            None,
            Some(aligned.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
            &mut buf_len,
        );
        if rc == ERROR_BUFFER_OVERFLOW.0 && buf_len > 0 && buf_len <= 4 * 1024 * 1024 {
            aligned.resize((buf_len as usize).div_ceil(8), 0);
            rc = GetAdaptersAddresses(
                AF_INET6.0 as u32,
                flags,
                None,
                Some(aligned.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
                &mut buf_len,
            );
        }
        if rc != 0 {
            return Vec::new();
        }
        let mut cur: *const IP_ADAPTER_ADDRESSES_LH =
            aligned.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        let mut ad_guard = 0usize;
        while !cur.is_null() && ad_guard < 128 {
            ad_guard += 1;
            let ad = &*cur;
            if ad.OperStatus == IfOperStatusUp {
                let desc = pwstr_to_string_lossy(ad.Description).to_ascii_lowercase();
                let friendly = pwstr_to_string_lossy(ad.FriendlyName).to_ascii_lowercase();
                let is_hw_type = matches!(
                    ad.IfType,
                    MIB_IF_TYPE_ETHERNET | IF_TYPE_IEEE80211 | IF_TYPE_IEEE8023AD_LAG
                );
                let is_ppp_or_wwan =
                    matches!(ad.IfType, IF_TYPE_PPP | IF_TYPE_WWANPP | IF_TYPE_WWANPP2);
                let (is_virtual, is_tun_proxy) =
                    classify_windows_adapter_names(is_hw_type, &desc, &friendly);
                let has_vpn_kw = [
                    "wintun",
                    "wireguard",
                    "tailscale",
                    "zerotier",
                    "easytier",
                    "openvpn",
                    "anyconnect",
                    "fortissl",
                    "sangfor",
                    "trusttun",
                    "astrill",
                    "teredo",
                    "6to4",
                    "isatap",
                ]
                .iter()
                .any(|k| desc.contains(k) || friendly.contains(k));
                let allowed_adapter = !is_tun_proxy
                    && !has_vpn_kw
                    && ((is_hw_type && !is_virtual) || is_ppp_or_wwan);
                if allowed_adapter {
                    let start_idx = ranked.len();
                    let mut adapter_has_fake_tun_v6 = false;
                    let mut uni = ad.FirstUnicastAddress.cast_const();
                    let mut uni_guard = 0usize;
                    while !uni.is_null() && uni_guard < 64 {
                        uni_guard += 1;
                        let u = &*uni;
                        let sa_ptr = u.Address.lpSockaddr;
                        if !sa_ptr.is_null()
                            && (*sa_ptr).sa_family == AF_INET6
                            && u.Address.iSockaddrLength >= size_of::<SOCKADDR_IN6>() as i32
                        {
                            let sin6 = &*(sa_ptr as *const SOCKADDR_IN6);
                            let v6 = std::net::Ipv6Addr::from(sin6.sin6_addr.u.Byte);
                            let segs = v6.segments();
                            if segs[0] == 0xfc00 || (segs[0] == 0xfdfe && segs[1] == 0xdcba) {
                                adapter_has_fake_tun_v6 = true;
                                break;
                            }
                            if u.DadState == IpDadStatePreferred
                                && sin6.Anonymous.sin6_scope_id == 0
                                && is_global_unicast_ipv6(v6)
                                && is_usable_direct_ipv6(v6)
                            {
                                let prio = if is_hw_type { 0u8 } else { 1u8 };
                                ranked.push((prio, ad.Ipv6Metric, v6));
                            }
                        }
                        uni = u.Next.cast_const();
                    }
                    if adapter_has_fake_tun_v6 {
                        ranked.truncate(start_idx);
                    }
                }
            }
            cur = ad.Next.cast_const();
        }
    }
    ranked.sort_by_key(|(prio, metric, _)| (*prio, *metric));
    let mut deduped: Vec<std::net::IpAddr> = Vec::with_capacity(ranked.len());
    for (_, _, v6) in ranked {
        let ip = std::net::IpAddr::V6(v6);
        if !deduped.contains(&ip) {
            deduped.push(ip);
        }
    }
    cap_ipv6_ips_per_64_prefix(deduped, 2)
        .into_iter()
        .filter_map(|ip| match ip {
            std::net::IpAddr::V6(v6) => Some(v6),
            std::net::IpAddr::V4(_) => None,
        })
        .collect()
}

/// Detects directly routable Global Unicast IPv6 addresses (`2000::/3`, excluding documentation,
/// Teredo, 6to4, Fake-IPv6, link-local, ULA, and VPN/TUN interfaces) across physical Ethernet/Wi-Fi,
/// mobile cellular (`pdp_ip*`, `rmnet*`, `ccmni*`, `wwan*`), and PPPoE (`ppp*`) interfaces.
///
/// Separate from [`detect_local_lan_ips`] so LAN discovery and `is_lan_only_allowed_ip` security
/// boundaries remain untouched. Cached for 5s keyed by the local NIC fingerprint hash.
pub fn detect_global_direct_ipv6_raw() -> Vec<std::net::Ipv6Addr> {
    let nic_hash = cached_or_compute_local_nic_hash();
    let cache = GLOBAL_DIRECT_IPV6_CACHE.get_or_init(|| std::sync::RwLock::new(None));
    if let Ok(guard) = cache.read()
        && let Some((cached_hash, ts, ref ips)) = *guard
        && cached_hash == nic_hash
        && ts.elapsed() < Duration::from_secs(5)
    {
        return ips.clone();
    }

    #[cfg(unix)]
    let mut raw = collect_unix_global_direct_ipv6_raw();
    #[cfg(target_os = "windows")]
    let mut raw = collect_windows_global_direct_ipv6_raw();
    #[cfg(all(not(unix), not(target_os = "windows")))]
    let mut raw: Vec<std::net::Ipv6Addr> = Vec::new();

    if raw.is_empty() && !is_any_tun_adapter_active() {
        for v6_probe in [
            SocketAddr::from(([0x2400, 0x3200, 0, 0, 0, 0, 0, 1], 443)),
            SocketAddr::from(([0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111], 443)),
        ] {
            if let Some(v6) = probe_udp_route_v6(v6_probe)
                && is_global_unicast_ipv6(v6)
                && is_usable_direct_ipv6(v6)
                && !raw.contains(&v6)
            {
                raw.push(v6);
            }
        }
    }

    if let Ok(mut guard) = cache.write() {
        *guard = Some((nic_hash, Instant::now(), raw.clone()));
    }
    raw
}

/// Formats [`detect_global_direct_ipv6_raw`] results as `"[ipv6]:port"` endpoint strings.
pub fn detect_global_direct_ipv6_ips(port: u16) -> Vec<String> {
    detect_global_direct_ipv6_raw()
        .into_iter()
        .map(|v6| SocketAddr::new(IpAddr::V6(v6), port).to_string())
        .collect()
}

/// Invalidates the process-wide `detect_local_lan_ips` raw IP cache, `/64` IPv6 prefix cache,
/// and physical egress NIC caches so interface transitions immediately re-query OS network adapters.
pub fn invalidate_local_lan_ip_cache() {
    if let Some(lock) = LOCAL_LAN_RAW_IPS_CACHE.get()
        && let Ok(mut g) = lock.lock()
    {
        *g = None;
    }
    if let Some(v6_lock) = LOCAL_GLOBAL_IPV6_PREFIXES_CACHE.get()
        && let Ok(mut w) = v6_lock.write()
    {
        *w = None;
    }
    if let Some(gv6_lock) = GLOBAL_DIRECT_IPV6_CACHE.get()
        && let Ok(mut w) = gv6_lock.write()
    {
        *w = None;
    }
    if let Some(e4_lock) = PRIMARY_PHYS_EGRESS_V4_CACHE.get()
        && let Ok(mut g) = e4_lock.lock()
    {
        *g = None;
    }
    if let Some(e6_lock) = PRIMARY_PHYS_EGRESS_V6_CACHE.get()
        && let Ok(mut g) = e6_lock.lock()
    {
        *g = None;
    }
    if let Some(tun_lock) = TUN_ADAPTER_ACTIVE_CACHE.get()
        && let Ok(mut g) = tun_lock.lock()
    {
        *g = None;
    }
    if let Some(lock_172_19) = LOCAL_172_19_NIC_STATE_CACHE.get()
        && let Ok(mut g) = lock_172_19.lock()
    {
        *g = None;
    }
    #[cfg(unix)]
    if let Some(u4_lock) = UNIX_IPV4_IFACES_CACHE.get()
        && let Ok(mut g) = u4_lock.lock()
    {
        *g = None;
    }
    #[cfg(unix)]
    if let Some(gw_lock) = DEFAULT_IPV4_GATEWAY_CACHE.get()
        && let Ok(mut g) = gw_lock.lock()
    {
        *g = None;
    }
    if let Some(h_lock) = NIC_HASH_CACHE.get()
        && let Ok(mut w) = h_lock.write()
    {
        *w = None;
    }
}

fn probe_udp_route_v4(target: SocketAddr) -> Option<std::net::Ipv4Addr> {
    let sock = std::net::UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], 0))).ok()?;
    sock.connect(target).ok()?;
    match sock.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(v4) if is_usable_lan_ipv4(v4) => Some(v4),
        _ => None,
    }
}

fn probe_udp_route_v6(target: SocketAddr) -> Option<std::net::Ipv6Addr> {
    let sock = std::net::UdpSocket::bind(SocketAddr::from(([0u16; 8], 0))).ok()?;
    sock.connect(target).ok()?;
    match sock.local_addr().ok()?.ip() {
        std::net::IpAddr::V6(v6) if is_usable_direct_ipv6(v6) => Some(v6),
        _ => None,
    }
}

fn probe_fallback_udp_routes(
    raw_ips: &mut Vec<std::net::IpAddr>,
    excluded_v4s: &[std::net::Ipv4Addr],
    excluded_v6s: &[std::net::Ipv6Addr],
) {
    let tun_active = is_any_tun_adapter_active();
    let has_phys_172_19 = raw_ips.iter().any(|ip| {
        matches!(ip, std::net::IpAddr::V4(ip4) if is_clash_or_singbox_tun_ipv4(*ip4))
    });
    for (probe, is_wan_default_probe) in [
        (SocketAddr::from(([192, 168, 255, 254], 1)), false),
        (SocketAddr::from(([10, 255, 255, 254], 1)), false),
        (SocketAddr::from(([223, 5, 5, 5], 80)), true),
        (SocketAddr::from(([8, 8, 8, 8], 80)), true),
    ] {
        if tun_active && is_wan_default_probe {
            continue;
        }
        if let Some(v4) = probe_udp_route_v4(probe)
            && is_usable_lan_ipv4(v4)
            && !excluded_v4s.contains(&v4)
            && !(tun_active && !has_phys_172_19 && is_clash_or_singbox_tun_ipv4(v4))
        {
            let ip = std::net::IpAddr::V4(v4);
            if !raw_ips.contains(&ip) {
                raw_ips.push(ip);
            }
        }
    }

    for v6_probe in [
        SocketAddr::from(([0x2400, 0x3200, 0, 0, 0, 0, 0, 1], 53)),
        SocketAddr::from(([0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111], 53)),
    ] {
        if let Some(v6) = probe_udp_route_v6(v6_probe) {
            if excluded_v6s.contains(&v6) {
                continue;
            }
            let is_overlay_v6 = v6.segments()[0] == 0xfd7a && v6.segments()[1] == 0x115c;
            if tun_active && !is_global_unicast_ipv6(v6) && !is_overlay_v6 {
                continue;
            }
            let ip = std::net::IpAddr::V6(v6);
            if !raw_ips.contains(&ip) {
                raw_ips.push(ip);
            }
        }
    }
}

#[cfg(unix)]
fn collect_unix_lan_raw_ips() -> Vec<std::net::IpAddr> {
    use std::ffi::CStr;
    let mut candidates: Vec<((u8, u8), std::net::IpAddr)> = Vec::new();
    let mut excluded_v4s: Vec<std::net::Ipv4Addr> = Vec::new();
    let mut excluded_v6s: Vec<std::net::Ipv6Addr> = Vec::new();
    let (v4_entries, tun_detected) = collect_unix_ipv4_ifaces_and_tun_state();
    let def_gw = default_ipv4_gateway_iface_or_ip();
    let has_hw_172_19 = v4_entries.iter().any(|e| {
        !e.is_p2p
            && !is_virtual_unix_iface_name(&e.name)
            && !is_mobile_cellular_unix_iface_name(&e.name)
            && is_physical_unix_lan_iface_name(&e.name)
            && is_clash_or_singbox_tun_ipv4(e.ip)
    });
    for e in v4_entries {
        let lower_name = e.name.to_ascii_lowercase();
        let is_physical_iface = is_physical_unix_lan_iface_name(&e.name);
        let is_cellular_iface = is_mobile_cellular_unix_iface_name(&e.name);
        let is_leaked_clash_tun = is_clash_or_singbox_tun_ipv4(e.ip)
            && (is_tun_proxy_unix_iface_name(&e.name)
                || e.is_p2p
                || is_virtual_unix_iface_name(&e.name)
                || (tun_detected && !has_hw_172_19));
        let is_sdwan_overlay = is_sdwan_overlay_unix_iface_name(&lower_name)
            && (e.ip.is_private() || is_cgnat_or_sdwan_ipv4(e.ip))
            && !is_leaked_clash_tun;
        let is_excluded_virtual = (is_tun_proxy_unix_iface_name(&e.name) && !is_sdwan_overlay)
            || [
                "docker", "podman", "veth", "cni", "flannel", "cali", "cilium", "awdl", "llw",
                "anpi",
            ]
            .iter()
            .any(|pfx| lower_name.starts_with(pfx));

        if is_cellular_iface
            || is_excluded_virtual
            || is_leaked_clash_tun
            || (e.is_p2p && !is_sdwan_overlay)
        {
            if !excluded_v4s.contains(&e.ip) {
                excluded_v4s.push(e.ip);
            }
            continue;
        }

        if is_usable_lan_ipv4(e.ip) {
            let prio = if e.is_p2p || is_sdwan_overlay {
                2
            } else {
                match (
                    e.ip.is_private(),
                    is_physical_iface,
                    lower_name.starts_with("bridge"),
                ) {
                    (true, true, false) => 0,
                    (true, false, false) => 1,
                    (true, _, true) => 3,
                    (false, true, false) => 2,
                    (false, _, _) => 4,
                }
            };
            let gw_sub = if unix_iface_matches_default_gateway(&e, def_gw.as_ref()) {
                0u8
            } else {
                1u8
            };
            candidates.push(((prio, gw_sub), std::net::IpAddr::V4(e.ip)));
        }
    }

    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    unsafe {
        if libc::getifaddrs(&mut ifap) == 0 && !ifap.is_null() {
            let mut cur = ifap;
            while !cur.is_null() {
                let ifa = &*cur;
                let flags = ifa.ifa_flags as i32;
                let is_up = (flags & libc::IFF_UP) != 0;
                let is_loopback = (flags & libc::IFF_LOOPBACK) != 0;
                let is_p2p = (flags & libc::IFF_POINTOPOINT) != 0;
                if is_up
                    && !is_loopback
                    && !ifa.ifa_addr.is_null()
                    && (*ifa.ifa_addr).sa_family as i32 == libc::AF_INET6
                {
                    let name = if ifa.ifa_name.is_null() {
                        String::new()
                    } else {
                        CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned()
                    };
                    let is_physical_iface = name.starts_with("en")
                        || name.starts_with("eth")
                        || name.starts_with("wlan")
                        || name.starts_with("wl");
                    let sin6 = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                    let v6 = std::net::Ipv6Addr::from(sin6.sin6_addr.s6_addr);
                    let is_overlay_v6 = v6.segments()[0] == 0xfd7a && v6.segments()[1] == 0x115c;
                    let is_non_tun_ula = !is_overlay_v6
                        && !is_global_unicast_ipv6(v6)
                        && !is_virtual_unix_iface_name(&name)
                        && !is_mobile_cellular_unix_iface_name(&name)
                        && !is_p2p;
                    let allow_v6 = (is_global_unicast_ipv6(v6)
                        && !is_p2p
                        && !is_virtual_unix_iface_name(&name)
                        && !is_mobile_cellular_unix_iface_name(&name))
                        || is_overlay_v6
                        || is_non_tun_ula;
                    if allow_v6 {
                        if sin6.sin6_scope_id == 0 && is_usable_direct_ipv6(v6) {
                            let prio = if is_physical_iface { 2 } else { 3 };
                            candidates.push(((prio, 1u8), std::net::IpAddr::V6(v6)));
                        }
                    } else if !excluded_v6s.contains(&v6) {
                        excluded_v6s.push(v6);
                    }
                }
                cur = ifa.ifa_next;
            }
            libc::freeifaddrs(ifap);
        }
    }
    candidates.sort_by_key(|(prio, _)| *prio);
    let mut out = Vec::new();
    for (_, ip) in candidates {
        if !out.contains(&ip) {
            out.push(ip);
        }
    }
    if out.is_empty() {
        probe_fallback_udp_routes(&mut out, &excluded_v4s, &excluded_v6s);
    }
    out
}

#[cfg(not(unix))]
fn resolve_hostname_fallback_ips(excluded_v4s: &[std::net::Ipv4Addr]) -> Vec<std::net::IpAddr> {
    use std::net::ToSocketAddrs;
    let mut win_candidates: Vec<(u8, u32, std::net::IpAddr)> = Vec::new();
    if let Ok(host) = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")) {
        let clean = host.trim();
        if !clean.is_empty()
            && let Ok(resolved) = (clean, 0u16).to_socket_addrs()
        {
            for sa in resolved {
                match sa.ip() {
                    std::net::IpAddr::V4(v4)
                        if is_usable_lan_ipv4(v4) && !excluded_v4s.contains(&v4) =>
                    {
                        let o = v4.octets();
                        let is_virtual_bridge =
                            o[0] == 172 && (16..=31).contains(&o[1]) && o[3] == 1;
                        let prio = match (o[0], is_virtual_bridge) {
                            (192, false) => 1,
                            (10, false) => 2,
                            (172, false) => 3,
                            (100, false) if is_cgnat_or_sdwan_ipv4(v4) => 2,
                            (_, true) => 4,
                            _ => 3,
                        };
                        win_candidates.push((prio, 500, std::net::IpAddr::V4(v4)));
                    }
                    std::net::IpAddr::V6(v6) if is_usable_direct_ipv6(v6) => {
                        win_candidates.push((2, 500, std::net::IpAddr::V6(v6)));
                    }
                    _ => {}
                }
            }
        }
    }
    win_candidates.sort_by_key(|(p, m, _)| (*p, *m));
    let mut list = Vec::new();
    for (_, _, ip) in win_candidates {
        if !list.contains(&ip) {
            list.push(ip);
        }
    }
    list
}

#[cfg(target_os = "windows")]
fn collect_windows_lan_raw_ips() -> Vec<std::net::IpAddr> {
    let mut win_candidates: Vec<(u8, u32, std::net::IpAddr)> = Vec::new();
    let mut tun_proxy_v4s: Vec<std::net::Ipv4Addr> = Vec::new();
    let (v4_adapters, v6_adapters, any_tun_proxy) = collect_windows_adapters();
    for ad in v4_adapters {
        if ad.is_tun_proxy {
            tun_proxy_v4s.push(ad.ip);
            continue;
        }
        if is_usable_lan_ipv4(ad.ip) {
            let prio = match (!ad.is_virtual, ad.has_gateway) {
                (true, true) => 0u8,
                (true, false) => 1u8,
                (false, _) => 2u8,
            };
            win_candidates.push((prio, ad.ipv4_metric, std::net::IpAddr::V4(ad.ip)));
        }
    }
    for v6_ad in v6_adapters {
        let prio = if v6_ad.is_physical { 2u8 } else { 3u8 };
        win_candidates.push((prio, v6_ad.ipv6_metric, std::net::IpAddr::V6(v6_ad.ip)));
    }
    win_candidates.sort_by_key(|(p, m, _)| (*p, *m));
    let mut raw_ips = Vec::with_capacity(win_candidates.len());
    for (_, _, ip) in win_candidates {
        if !raw_ips.contains(&ip) {
            raw_ips.push(ip);
        }
    }

    if !raw_ips.is_empty() {
        // Fast path: adapters enumerated cleanly — skip blocking COMPUTERNAME DNS/LLMNR/NetBIOS
        // resolution and run at most 1 IPv4 route probe (+ 1 IPv6 probe only when IPv6 exists)
        // to promote the active primary egress IP.
        if let Some(v4) = probe_udp_route_v4(SocketAddr::from(([1, 1, 1, 1], 80)))
            && !tun_proxy_v4s.contains(&v4)
        {
            let target_ip = std::net::IpAddr::V4(v4);
            if let Some(pos) = raw_ips.iter().position(|&ip| ip == target_ip) {
                if pos > 0 {
                    let ip = raw_ips.remove(pos);
                    raw_ips.insert(0, ip);
                }
            } else if !any_tun_proxy {
                raw_ips.insert(0, target_ip);
            }
        }
        if raw_ips.iter().any(std::net::IpAddr::is_ipv6)
            && let Some(v6) = probe_udp_route_v6(SocketAddr::from((
                [0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111],
                80,
            )))
        {
            let target_ip = std::net::IpAddr::V6(v6);
            let first_v6_idx = raw_ips
                .iter()
                .position(std::net::IpAddr::is_ipv6)
                .unwrap_or(0);
            if let Some(pos) = raw_ips.iter().position(|&ip| ip == target_ip) {
                if pos > first_v6_idx {
                    let ip = raw_ips.remove(pos);
                    raw_ips.insert(first_v6_idx, ip);
                }
            } else if !any_tun_proxy {
                raw_ips.insert(first_v6_idx, target_ip);
            }
        }
        raw_ips
    } else {
        let mut fallback = resolve_hostname_fallback_ips(&tun_proxy_v4s);
        probe_fallback_udp_routes(&mut fallback, &tun_proxy_v4s, &[]);
        fallback
    }
}

#[cfg(all(not(unix), not(target_os = "windows")))]
fn collect_non_unix_fallback_lan_raw_ips() -> Vec<std::net::IpAddr> {
    let mut raw_ips = resolve_hostname_fallback_ips(&[]);
    probe_fallback_udp_routes(&mut raw_ips, &[], &[]);
    raw_ips
}

fn cap_ipv6_ips_per_64_prefix(
    ips: Vec<std::net::IpAddr>,
    max_per_prefix: usize,
) -> Vec<std::net::IpAddr> {
    let limit = max_per_prefix.max(1);
    let mut counts: HashMap<[u16; 4], usize> = HashMap::new();
    let mut out = Vec::with_capacity(ips.len());
    for ip in ips {
        if let std::net::IpAddr::V6(v6) = ip {
            let segs = v6.segments();
            let prefix = [segs[0], segs[1], segs[2], segs[3]];
            let entry = counts.entry(prefix).or_insert(0);
            if *entry >= limit {
                continue;
            }
            *entry += 1;
        }
        out.push(ip);
    }
    out
}

/// Uses a shorter TTL when only IPv6 addresses are present so Android SLAAC-before-DHCPv4
/// Wi-Fi reconnect windows pick up the IPv4 lease quickly instead of freezing for 10s.
#[inline]
pub(crate) fn local_lan_raw_ips_cache_ttl(ips: &[std::net::IpAddr]) -> Duration {
    if ips.iter().any(|ip| ip.is_ipv4()) {
        LOCAL_LAN_RAW_IPS_CACHE_TTL
    } else {
        Duration::from_millis(1_500)
    }
}

fn detect_local_lan_raw_ips() -> Vec<std::net::IpAddr> {
    let lock = LOCAL_LAN_RAW_IPS_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(guard) = lock.lock()
        && let Some((cached_at, ref ips)) = *guard
        && !ips.is_empty()
        && cached_at.elapsed() < local_lan_raw_ips_cache_ttl(ips)
    {
        return ips.clone();
    }

    #[cfg(unix)]
    let raw = collect_unix_lan_raw_ips();
    #[cfg(target_os = "windows")]
    let raw = collect_windows_lan_raw_ips();
    #[cfg(all(not(unix), not(target_os = "windows")))]
    let raw = collect_non_unix_fallback_lan_raw_ips();

    let capped = cap_ipv6_ips_per_64_prefix(raw, 2);
    if !capped.is_empty()
        && let Ok(mut guard) = lock.lock()
    {
        *guard = Some((Instant::now(), capped.clone()));
    }
    capped
}

/// Detects the machine's active non-loopback, non-FakeIP LAN IPv4 (`"{ip}:{krp_port}"`) and
/// routable Global/ULA IPv6 (`"[{ipv6}]:{krp_port}"`) addresses, prioritizing physical Wi-Fi/Ethernet
/// interfaces followed by native ISP IPv6 and virtual overlay P2P addresses.
pub fn detect_local_lan_ips(krp_port: u16) -> Vec<String> {
    detect_local_lan_raw_ips()
        .into_iter()
        .map(|ip| SocketAddr::new(ip, krp_port).to_string())
        .collect()
}

/// Caps IPv6 endpoint strings (`"[v6]:port"` or `"udp://[v6]:port"`) to at most `max_per_prefix`
/// addresses per `/64` prefix while leaving all IPv4 candidates untouched. Prevents macOS/Windows
/// SLAAC temporary privacy extensions (8+ rotating IPv6 addresses on the same `/64` LAN) from
/// exploding candidate lists and exhausting `KrpServer` pre-auth concurrency slots.
pub fn cap_ipv6_addrs_per_64_prefix(addrs: Vec<String>, max_per_prefix: usize) -> Vec<String> {
    let limit = max_per_prefix.max(1);
    let mut counts: HashMap<[u16; 4], usize> = HashMap::new();
    let mut out = Vec::with_capacity(addrs.len());
    for addr in addrs {
        let stripped = addr.trim().strip_prefix("udp://").unwrap_or(addr.trim());
        if let Ok(sa) = stripped.parse::<SocketAddr>()
            && let std::net::IpAddr::V6(v6) = sa.ip()
        {
            let segs = v6.segments();
            let prefix = [segs[0], segs[1], segs[2], segs[3]];
            let entry = counts.entry(prefix).or_insert(0);
            if *entry >= limit {
                continue;
            }
            *entry += 1;
        }
        out.push(addr);
    }
    out
}

fn collect_local_non_tun_lan_ipv6_prefixes_64() -> Vec<[u16; 4]> {
    let mut prefixes: Vec<[u16; 4]> = Vec::new();
    #[cfg(unix)]
    {
        use std::ffi::CStr;
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        unsafe {
            if libc::getifaddrs(&mut ifap) == 0 && !ifap.is_null() {
                let mut cur = ifap;
                while !cur.is_null() {
                    let ifa = &*cur;
                    let flags = ifa.ifa_flags as i32;
                    let is_up = (flags & libc::IFF_UP) != 0;
                    let is_loopback = (flags & libc::IFF_LOOPBACK) != 0;
                    let is_p2p = (flags & libc::IFF_POINTOPOINT) != 0;
                    if is_up
                        && !is_loopback
                        && !is_p2p
                        && !ifa.ifa_addr.is_null()
                        && (*ifa.ifa_addr).sa_family as i32 == libc::AF_INET6
                    {
                        let name = if ifa.ifa_name.is_null() {
                            String::new()
                        } else {
                            CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned()
                        };
                        if !is_virtual_unix_iface_name(&name)
                            && !is_mobile_cellular_unix_iface_name(&name)
                        {
                            let sin6 = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                            let v6 = std::net::Ipv6Addr::from(sin6.sin6_addr.s6_addr);
                            let s = v6.segments();
                            if sin6.sin6_scope_id == 0
                                && is_usable_direct_ipv6(v6)
                                && !(s[0] == 0xfd7a && s[1] == 0x115c)
                            {
                                let p = [s[0], s[1], s[2], s[3]];
                                if !prefixes.contains(&p) {
                                    prefixes.push(p);
                                }
                            }
                        }
                    }
                    cur = ifa.ifa_next;
                }
                libc::freeifaddrs(ifap);
            }
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        if prefixes.is_empty()
            && let Ok(inet6_txt) = std::fs::read_to_string("/proc/net/if_inet6")
        {
            for line in inet6_txt.lines() {
                let mut cols = line.split_whitespace();
                let (
                    Some(hex_ip),
                    Some(_hex_idx),
                    Some(_plen),
                    Some(hex_scope),
                    Some(hex_flags),
                    Some(name),
                ) = (
                    cols.next(),
                    cols.next(),
                    cols.next(),
                    cols.next(),
                    cols.next(),
                    cols.next(),
                )
                else {
                    continue;
                };
                if hex_ip.len() != 32
                    || is_virtual_unix_iface_name(name)
                    || is_mobile_cellular_unix_iface_name(name)
                {
                    continue;
                }
                let scope = u8::from_str_radix(hex_scope, 16).unwrap_or(0xff);
                let ifa_flags = u8::from_str_radix(hex_flags, 16).unwrap_or(0xff);
                // Reject deprecated (0x20), tentative (0x40), and DAD-failed (0x08) addresses
                // while keeping permanent/static (0x80) IPv6 addresses.
                if scope != 0 || (ifa_flags & 0x68) != 0 {
                    continue;
                }
                let mut oct = [0u8; 16];
                let mut ok_hex = true;
                for (i, slot) in oct.iter_mut().enumerate() {
                    match u8::from_str_radix(&hex_ip[i * 2..i * 2 + 2], 16) {
                        Ok(b) => *slot = b,
                        Err(_) => {
                            ok_hex = false;
                            break;
                        }
                    }
                }
                if !ok_hex {
                    continue;
                }
                let v6 = std::net::Ipv6Addr::from(oct);
                let s = v6.segments();
                if is_usable_direct_ipv6(v6) && !(s[0] == 0xfd7a && s[1] == 0x115c) {
                    let p = [s[0], s[1], s[2], s[3]];
                    if !prefixes.contains(&p) {
                        prefixes.push(p);
                    }
                }
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        let (_, v6_adapters, _) = collect_windows_adapters();
        for ad in v6_adapters {
            let s = ad.ip.segments();
            if ad.is_physical
                && is_usable_direct_ipv6(ad.ip)
                && !(s[0] == 0xfd7a && s[1] == 0x115c)
            {
                let p = [s[0], s[1], s[2], s[3]];
                if !prefixes.contains(&p) {
                    prefixes.push(p);
                }
            }
        }
    }
    #[cfg(all(not(unix), not(target_os = "windows")))]
    {
        for ip in detect_local_lan_raw_ips() {
            if let std::net::IpAddr::V6(v6) = ip
                && is_usable_direct_ipv6(v6)
            {
                let s = v6.segments();
                if !(s[0] == 0xfd7a && s[1] == 0x115c) {
                    let p = [s[0], s[1], s[2], s[3]];
                    if !prefixes.contains(&p) {
                        prefixes.push(p);
                    }
                }
            }
        }
    }
    prefixes
}

fn cached_local_global_ipv6_prefixes_64() -> Vec<[u16; 4]> {
    let lock = LOCAL_GLOBAL_IPV6_PREFIXES_CACHE.get_or_init(|| std::sync::RwLock::new(None));
    if let Ok(g) = lock.read()
        && let Some((cached_at, ref prefixes)) = *g
        && cached_at.elapsed() < Duration::from_secs(3)
    {
        return prefixes.clone();
    }
    let prefixes = collect_local_non_tun_lan_ipv6_prefixes_64();
    if let Ok(mut w) = lock.write() {
        *w = Some((Instant::now(), prefixes.clone()));
    }
    prefixes
}

#[cfg(test)]
fn is_ipv4_on_local_lan_with_context(
    v4: std::net::Ipv4Addr,
    has_phys_subnet_match: bool,
    has_virtual_route: bool,
    phys_ifaces: &[PhysicalLanIfaceV4],
    raw_ips: &[std::net::IpAddr],
    tun_active: bool,
) -> bool {
    is_ipv4_on_local_lan_with_tun_context(
        v4,
        has_phys_subnet_match,
        has_virtual_route,
        phys_ifaces,
        raw_ips,
        tun_active,
        &[],
    )
}

fn is_ipv4_on_local_lan_with_tun_context(
    v4: std::net::Ipv4Addr,
    has_phys_subnet_match: bool,
    has_virtual_route: bool,
    phys_ifaces: &[PhysicalLanIfaceV4],
    raw_ips: &[std::net::IpAddr],
    tun_active: bool,
    tun_172_19_ips: &[std::net::Ipv4Addr],
) -> bool {
    if v4.is_loopback() {
        return true;
    }
    let o = v4.octets();
    if (o[0] == 198 && (o[1] == 18 || o[1] == 19)) || is_cgnat_or_sdwan_ipv4(v4) {
        return false;
    }
    if !v4.is_private() && !v4.is_link_local() {
        return false;
    }
    if tun_active
        && is_clash_or_singbox_tun_ipv4(v4)
        && tun_172_19_ips.contains(&v4)
        && !phys_ifaces.iter().any(|iface| iface.ip == v4)
    {
        return false;
    }
    if has_phys_subnet_match {
        return true;
    }
    if has_virtual_route {
        return false;
    }
    let raw_172_19_prefixes: Vec<[u8; 3]> = if phys_ifaces.is_empty() {
        raw_ips
            .iter()
            .filter_map(|ip| match ip {
                std::net::IpAddr::V4(local_v4)
                    if is_clash_or_singbox_tun_ipv4(*local_v4)
                        && !tun_172_19_ips.contains(local_v4) =>
                {
                    let lo = local_v4.octets();
                    Some([lo[0], lo[1], lo[2]])
                }
                _ => None,
            })
            .collect()
    } else {
        Vec::new()
    };
    if is_clash_tun_ipv4_rejected_with_context(
        v4,
        tun_active,
        phys_ifaces,
        tun_172_19_ips,
        &raw_172_19_prefixes,
    ) {
        return false;
    }
    if let Some(peer_class) = rfc1918_campus_class_id(v4) {
        if !phys_ifaces.is_empty() {
            return phys_ifaces
                .iter()
                .any(|iface| rfc1918_campus_class_id(iface.ip) == Some(peer_class));
        }
        return raw_ips.iter().any(|ip| match ip {
            std::net::IpAddr::V4(local_v4) => {
                let is_tun_v4 = is_clash_tun_ipv4_rejected_with_context(
                    *local_v4,
                    tun_active,
                    phys_ifaces,
                    tun_172_19_ips,
                    &raw_172_19_prefixes,
                );
                !is_cgnat_or_sdwan_ipv4(*local_v4)
                    && !is_tun_v4
                    && (rfc1918_campus_class_id(*local_v4) == Some(peer_class)
                        || local_v4.octets()[..3] == o[..3])
            }
            std::net::IpAddr::V6(_) => false,
        });
    }
    if phys_ifaces.is_empty() {
        return raw_ips.iter().any(|ip| match ip {
            std::net::IpAddr::V4(local_v4) => {
                let is_tun_v4 = is_clash_tun_ipv4_rejected_with_context(
                    *local_v4,
                    tun_active,
                    phys_ifaces,
                    tun_172_19_ips,
                    &raw_172_19_prefixes,
                );
                !is_cgnat_or_sdwan_ipv4(*local_v4)
                    && !is_tun_v4
                    && local_v4.octets()[..3] == o[..3]
            }
            std::net::IpAddr::V6(_) => false,
        });
    }
    false
}

pub fn is_ipv4_on_local_lan(v4: std::net::Ipv4Addr) -> bool {
    if v4.is_loopback() {
        return true;
    }
    let state = cached_local_172_19_nic_state();
    let tun_active = state.tun_active || is_any_tun_adapter_active();
    let has_phys_subnet_match = find_local_physical_lan_bind_v4(v4).is_some();
    let has_virtual_route = !has_phys_subnet_match && find_local_virtual_nic_bind_v4(v4).is_some();
    let phys_ifaces = if has_phys_subnet_match || has_virtual_route {
        Vec::new()
    } else {
        collect_all_physical_lan_ifaces_v4()
    };
    let raw_ips = if !has_phys_subnet_match && !has_virtual_route && phys_ifaces.is_empty() {
        detect_local_lan_raw_ips()
    } else {
        Vec::new()
    };
    is_ipv4_on_local_lan_with_tun_context(
        v4,
        has_phys_subnet_match,
        has_virtual_route,
        &phys_ifaces,
        &raw_ips,
        tun_active,
        &state.tun_ips,
    )
}

/// Returns `true` when `endpoint` is a direct local physical-LAN connection (loopback, `.local` mDNS,
/// IPv6 link-local `fe80::/10`, RFC1918/link-local IPv4 matching an active non-TUN non-cellular
/// physical LAN subnet, or Global/ULA IPv6 sharing a `/64` prefix with an active non-TUN local NIC).
/// Relay tunnels (`via_relay == true` or `/v1/relay` URLs), VPN TUN subnets (`198.18.0.0/15`,
/// `172.19.0.0/16`), mobile carrier CGNAT (`100.64.0.0/10` / cellular `10.x`), and `fd7a:115c::/32`
/// SD-WAN overlays return `false`.
pub fn is_endpoint_on_local_lan(endpoint: &str, via_relay: bool) -> bool {
    if via_relay {
        return false;
    }
    let trimmed = endpoint.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("/v1/relay") || lower.contains("/v1/self-relay") {
        return false;
    }
    let without_scheme = lower
        .strip_prefix("udp://")
        .or_else(|| lower.strip_prefix("tcp://"))
        .or_else(|| lower.strip_prefix("ws://"))
        .or_else(|| lower.strip_prefix("wss://"))
        .or_else(|| lower.strip_prefix("http://"))
        .or_else(|| lower.strip_prefix("https://"))
        .unwrap_or(lower.as_str());
    let authority = without_scheme
        .split(['/', '?'])
        .next()
        .unwrap_or("")
        .trim();
    if authority.is_empty() {
        return false;
    }

    let ip_opt = if let Ok(sa) = authority.parse::<SocketAddr>() {
        Some(sa.ip())
    } else if authority.starts_with('[')
        && let Some(end) = authority.find(']')
    {
        let bracket_inner = authority[1..end].split('%').next().unwrap_or("");
        bracket_inner.parse::<std::net::IpAddr>().ok()
    } else if let Ok(ip) = authority.split('%').next().unwrap_or("").parse::<std::net::IpAddr>() {
        Some(ip)
    } else {
        let host_only = match authority.rsplit_once(':') {
            Some((h, _)) if !h.contains(':') => h,
            _ => authority,
        };
        if host_only == "localhost" || host_only.ends_with(".local") {
            return true;
        }
        host_only.parse::<std::net::IpAddr>().ok()
    };

    ip_opt.is_some_and(|ip| match ip.to_canonical() {
        IpAddr::V4(v4) => is_ipv4_on_local_lan(v4),
        IpAddr::V6(v6) => is_ipv6_on_local_lan(v6),
    })
}

pub(crate) fn is_ipv6_on_local_lan(v6: std::net::Ipv6Addr) -> bool {
    is_ipv6_on_local_lan_with_prefixes(v6, &cached_local_global_ipv6_prefixes_64())
}

pub(crate) fn is_ipv6_on_local_lan_with_prefixes(
    v6: std::net::Ipv6Addr,
    local_prefixes: &[[u16; 4]],
) -> bool {
    if v6.is_loopback() || v6.is_unicast_link_local() {
        return true;
    }
    let s = v6.segments();
    is_usable_direct_ipv6(v6)
        && !(s[0] == 0xfd7a && s[1] == 0x115c)
        && local_prefixes.contains(&[s[0], s[1], s[2], s[3]])
}

/// Check the selected source as well as the destination so a VPN route overlapping a
/// physical subnet does not inherit its LAN label. Shared UDP sockets can bind to ANY.
pub(crate) fn is_local_socket_peer(peer: IpAddr, local: Option<IpAddr>) -> bool {
    if peer.is_loopback() {
        return true;
    }
    match peer {
        IpAddr::V4(v4) => {
            if !is_local_tun_owned_172_19_ipv4(v4)
                && find_local_physical_lan_bind_v4(v4)
                    .is_some_and(|(ip, _)| local.is_none_or(|src| src == IpAddr::V4(ip)))
            {
                return true;
            }
            if !is_cgnat_or_sdwan_ipv4(v4)
                && !is_active_clash_tun_ipv4(v4)
                && find_local_virtual_nic_bind_v4(v4).is_none()
            {
                if let Some(peer_class) = rfc1918_campus_class_id(v4) {
                    return collect_all_physical_lan_ifaces_v4().iter().any(|iface| {
                        rfc1918_campus_class_id(iface.ip) == Some(peer_class)
                            && local.is_none_or(|src| src == IpAddr::V4(iface.ip))
                    });
                }
                if is_clash_or_singbox_tun_ipv4(v4) {
                    return collect_all_physical_lan_ifaces_v4().iter().any(|iface| {
                        is_clash_or_singbox_tun_ipv4(iface.ip)
                            && local.is_none_or(|src| src == IpAddr::V4(iface.ip))
                    });
                }
            }
            false
        }
        IpAddr::V6(v6) => {
            let source_matches = local.is_none_or(|src| {
                matches!(src, IpAddr::V6(ip) if ip.octets()[..8] == v6.octets()[..8])
            });
            is_ipv6_on_local_lan(v6) && (v6.is_unicast_link_local() || source_matches)
        }
    }
}

/// Structured physical network adapter metadata for host-side Wake-on-LAN configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhysicalNicWolCandidate {
    pub id: String,
    pub display_name: String,
    pub mac: String,
    pub ipv4: Option<String>,
    pub broadcast_addr: Option<String>,
    pub is_wireless: bool,
    pub is_up: bool,
}

#[cfg(target_os = "windows")]
fn collect_windows_physical_wol_candidates() -> Vec<PhysicalNicWolCandidate> {
    use windows::Win32::Foundation::ERROR_BUFFER_OVERFLOW;
    use windows::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
        GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IF_TYPE_IEEE80211, IF_TYPE_IEEE8023AD_LAG,
        IP_ADAPTER_ADDRESSES_LH, MIB_IF_TYPE_ETHERNET,
    };
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::{AF_INET, AF_UNSPEC, SOCKADDR_IN};

    let mut out = Vec::new();
    let flags = GAA_FLAG_INCLUDE_GATEWAYS
        | GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_DNS_SERVER;
    let mut buf_len: u32 = 32 * 1024;
    let mut aligned: Vec<u64> = vec![0u64; (buf_len as usize).div_ceil(8)];
    unsafe {
        let mut rc = GetAdaptersAddresses(
            AF_UNSPEC.0 as u32,
            flags,
            None,
            Some(aligned.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
            &mut buf_len,
        );
        if rc == ERROR_BUFFER_OVERFLOW.0 && buf_len > 0 && buf_len <= 4 * 1024 * 1024 {
            aligned.resize((buf_len as usize).div_ceil(8), 0);
            rc = GetAdaptersAddresses(
                AF_UNSPEC.0 as u32,
                flags,
                None,
                Some(aligned.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
                &mut buf_len,
            );
        }
        if rc != 0 {
            return out;
        }
        let mut cur: *const IP_ADAPTER_ADDRESSES_LH =
            aligned.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        let mut ad_guard = 0usize;
        while !cur.is_null() && ad_guard < 128 {
            ad_guard += 1;
            let ad = &*cur;
            let is_hw_type = matches!(
                ad.IfType,
                MIB_IF_TYPE_ETHERNET | IF_TYPE_IEEE80211 | IF_TYPE_IEEE8023AD_LAG
            );
            let desc_orig = pwstr_to_string_lossy(ad.Description);
            let friendly_orig = pwstr_to_string_lossy(ad.FriendlyName);
            let desc = desc_orig.to_ascii_lowercase();
            let friendly = friendly_orig.to_ascii_lowercase();
            let (is_virtual, is_tun_proxy) =
                classify_windows_adapter_names(is_hw_type, &desc, &friendly);
            if is_hw_type && !is_virtual && !is_tun_proxy {
                let mac_slice = &ad.PhysicalAddress[..ad.PhysicalAddressLength.min(8) as usize];
                if mac_slice.len() == 6 {
                    let mac_bytes = [
                        mac_slice[0],
                        mac_slice[1],
                        mac_slice[2],
                        mac_slice[3],
                        mac_slice[4],
                        mac_slice[5],
                    ];
                    let formatted = kuku_proto::cloud::format_wol_mac(mac_bytes);
                    if kuku_proto::cloud::parse_unicast_wol_mac(&formatted).is_some()
                        && !out.iter().any(|c: &PhysicalNicWolCandidate| c.mac == formatted)
                    {
                        let mut ipv4 = None;
                        let mut broadcast_addr = None;
                        let mut uni = ad.FirstUnicastAddress.cast_const();
                        let mut uni_guard = 0usize;
                        while !uni.is_null() && uni_guard < 64 {
                            uni_guard += 1;
                            let u = &*uni;
                            let sa_ptr = u.Address.lpSockaddr;
                            if !sa_ptr.is_null()
                                && (*sa_ptr).sa_family == AF_INET
                                && u.Address.iSockaddrLength >= size_of::<SOCKADDR_IN>() as i32
                            {
                                let sin = &*(sa_ptr as *const SOCKADDR_IN);
                                let ip = std::net::Ipv4Addr::from(u32::from_be(
                                    sin.sin_addr.S_un.S_addr,
                                ));
                                if is_usable_lan_ipv4(ip) && !is_cgnat_or_sdwan_ipv4(ip) {
                                    let mask_raw = prefix_len_to_ipv4_mask(u.OnLinkPrefixLength);
                                    let mask = if u32::from(mask_raw) == 0 {
                                        std::net::Ipv4Addr::new(255, 255, 255, 0)
                                    } else {
                                        mask_raw
                                    };
                                    ipv4 = Some(ip.to_string());
                                    if u32::from(mask) != 0xFFFF_FFFF {
                                        let bcast = std::net::Ipv4Addr::from(
                                            u32::from(ip) | !u32::from(mask),
                                        );
                                        if !bcast.is_unspecified() && bcast != ip {
                                            broadcast_addr = Some(bcast.to_string());
                                        }
                                    }
                                    break;
                                }
                            }
                            uni = u.Next.cast_const();
                        }
                        let id = if friendly_orig.trim().is_empty() {
                            desc_orig.trim().to_owned()
                        } else {
                            friendly_orig.trim().to_owned()
                        };
                        let display_name = if desc_orig.trim().is_empty()
                            || desc_orig.trim().eq_ignore_ascii_case(&id)
                        {
                            id.clone()
                        } else {
                            format!("{id} ({})", desc_orig.trim())
                        };
                        out.push(PhysicalNicWolCandidate {
                            id,
                            display_name,
                            mac: formatted,
                            ipv4,
                            broadcast_addr,
                            is_wireless: ad.IfType == IF_TYPE_IEEE80211,
                            is_up: ad.OperStatus == IfOperStatusUp,
                        });
                    }
                }
            }
            cur = ad.Next.cast_const();
        }
    }
    out
}

#[cfg(target_os = "macos")]
fn parse_macos_hardware_ports_map(
    stdout: &str,
) -> std::collections::HashMap<String, (String, bool)> {
    let mut map = std::collections::HashMap::new();
    let mut cur_port: Option<String> = None;
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Hardware Port:") {
            cur_port = Some(rest.trim().to_owned());
        } else if let Some(rest) = trimmed.strip_prefix("Device:") {
            let dev = rest.trim().to_owned();
            if !dev.is_empty() {
                let port_name = cur_port.clone().unwrap_or_else(|| dev.clone());
                let lower = port_name.to_ascii_lowercase();
                let is_wireless = lower.contains("wi-fi")
                    || lower.contains("wifi")
                    || lower.contains("airport")
                    || lower.contains("wireless");
                map.insert(dev, (port_name, is_wireless));
            }
        }
    }
    map
}

/// Enumerates physical hardware network interfaces with MAC & LAN IPv4/broadcast metadata for
/// controlled-host Wake-on-LAN configuration.
pub fn collect_physical_nic_wol_candidates() -> Vec<PhysicalNicWolCandidate> {
    #[cfg(target_os = "windows")]
    {
        collect_windows_physical_wol_candidates()
    }
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CStr;
        let hw_ports = std::process::Command::new("networksetup")
            .arg("-listallhardwareports")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| parse_macos_hardware_ports_map(&String::from_utf8_lossy(&o.stdout)))
            .unwrap_or_default();

        let (v4_entries, _) = collect_unix_ipv4_ifaces_and_tun_state();
        let mut v4_by_iface: std::collections::HashMap<String, (String, Option<String>)> =
            std::collections::HashMap::new();
        for e in v4_entries {
            if !e.is_p2p
                && !is_virtual_unix_iface_name(&e.name)
                && !is_tun_proxy_unix_iface_name(&e.name)
                && !is_mobile_cellular_unix_iface_name(&e.name)
                && is_usable_lan_ipv4(e.ip)
                && !is_cgnat_or_sdwan_ipv4(e.ip)
            {
                let mask = if u32::from(e.mask) == 0 {
                    std::net::Ipv4Addr::new(255, 255, 255, 0)
                } else {
                    e.mask
                };
                let bcast = if u32::from(mask) != 0xFFFF_FFFF {
                    let b = std::net::Ipv4Addr::from(u32::from(e.ip) | !u32::from(mask));
                    (!b.is_unspecified() && b != e.ip).then(|| b.to_string())
                } else {
                    None
                };
                v4_by_iface.entry(e.name).or_insert((e.ip.to_string(), bcast));
            }
        }

        let mut out = Vec::new();
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        unsafe {
            if libc::getifaddrs(&mut ifap) == 0 && !ifap.is_null() {
                let mut cur = ifap;
                while !cur.is_null() {
                    let ifa = &*cur;
                    let flags = ifa.ifa_flags as i32;
                    let is_up = (flags & libc::IFF_UP) != 0;
                    let is_loopback = (flags & libc::IFF_LOOPBACK) != 0;
                    let is_p2p = (flags & libc::IFF_POINTOPOINT) != 0;
                    if !is_loopback && !is_p2p && !ifa.ifa_addr.is_null() {
                        let name = if ifa.ifa_name.is_null() {
                            String::new()
                        } else {
                            CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned()
                        };
                        let lower = name.to_ascii_lowercase();
                        let skip_name = name.is_empty()
                            || is_tun_proxy_unix_iface_name(&name)
                            || is_virtual_unix_iface_name(&name)
                            || is_mobile_cellular_unix_iface_name(&name)
                            || lower.starts_with("bridge")
                            || lower.starts_with("awdl")
                            || lower.starts_with("llw")
                            || lower.starts_with("utun")
                            || lower.starts_with("ap");
                        if !skip_name && (*ifa.ifa_addr).sa_family as i32 == libc::AF_LINK {
                            let sa_u8 = ifa.ifa_addr.cast::<u8>();
                            let sdl_len = *sa_u8 as usize;
                            if sdl_len >= 8 {
                                let hdr = std::slice::from_raw_parts(sa_u8, 8);
                                let sdl_nlen = hdr[5] as usize;
                                let sdl_alen = hdr[6] as usize;
                                let mac_start = 8usize.saturating_add(sdl_nlen);
                                let mac_end = mac_start.saturating_add(sdl_alen);
                                if sdl_alen == 6 && sdl_len >= mac_end {
                                    let sa_bytes = std::slice::from_raw_parts(sa_u8, sdl_len);
                                    let mut mac = [0u8; 6];
                                    mac.copy_from_slice(&sa_bytes[mac_start..mac_end]);
                                    let formatted = kuku_proto::cloud::format_wol_mac(mac);
                                    if kuku_proto::cloud::parse_unicast_wol_mac(&formatted).is_some()
                                        && !out
                                            .iter()
                                            .any(|c: &PhysicalNicWolCandidate| c.mac == formatted)
                                    {
                                        let (port_label, is_wireless) = hw_ports
                                            .get(&name)
                                            .cloned()
                                            .unwrap_or_else(|| (name.clone(), false));
                                        let (ipv4, broadcast_addr) = v4_by_iface
                                            .get(&name)
                                            .cloned()
                                            .map(|(ip, b)| (Some(ip), b))
                                            .unwrap_or((None, None));
                                        let display_name = if port_label == name {
                                            name.clone()
                                        } else {
                                            format!("{port_label} ({name})")
                                        };
                                        out.push(PhysicalNicWolCandidate {
                                            id: name,
                                            display_name,
                                            mac: formatted,
                                            ipv4,
                                            broadcast_addr,
                                            is_wireless,
                                            is_up,
                                        });
                                    }
                                }
                            }
                        }
                    }
                    cur = ifa.ifa_next;
                }
                libc::freeifaddrs(ifap);
            }
        }
        out.sort_by(|a, b| {
            b.is_up
                .cmp(&a.is_up)
                .then_with(|| a.is_wireless.cmp(&b.is_wireless))
                .then_with(|| b.ipv4.is_some().cmp(&a.ipv4.is_some()))
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }
    #[cfg(target_os = "linux")]
    {
        let (v4_entries, _) = collect_unix_ipv4_ifaces_and_tun_state();
        let mut v4_by_iface: std::collections::HashMap<String, (String, Option<String>)> =
            std::collections::HashMap::new();
        for e in v4_entries {
            if !e.is_p2p
                && !is_virtual_unix_iface_name(&e.name)
                && !is_tun_proxy_unix_iface_name(&e.name)
                && !is_mobile_cellular_unix_iface_name(&e.name)
                && is_usable_lan_ipv4(e.ip)
                && !is_cgnat_or_sdwan_ipv4(e.ip)
            {
                let mask = if u32::from(e.mask) == 0 {
                    std::net::Ipv4Addr::new(255, 255, 255, 0)
                } else {
                    e.mask
                };
                let bcast = if u32::from(mask) != 0xFFFF_FFFF {
                    let b = std::net::Ipv4Addr::from(u32::from(e.ip) | !u32::from(mask));
                    (!b.is_unspecified() && b != e.ip).then(|| b.to_string())
                } else {
                    None
                };
                v4_by_iface.entry(e.name).or_insert((e.ip.to_string(), bcast));
            }
        }
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir("/sys/class/net") {
            for ent in rd.flatten() {
                let name = ent.file_name().to_string_lossy().into_owned();
                if name.is_empty()
                    || name == "lo"
                    || is_virtual_unix_iface_name(&name)
                    || is_tun_proxy_unix_iface_name(&name)
                    || is_mobile_cellular_unix_iface_name(&name)
                {
                    continue;
                }
                let base = ent.path();
                let is_ether_type = std::fs::read_to_string(base.join("type"))
                    .map(|s| s.trim() == "1")
                    .unwrap_or(false);
                if !is_ether_type || !base.join("device").exists() {
                    continue;
                }
                let Ok(addr_txt) = std::fs::read_to_string(base.join("address")) else {
                    continue;
                };
                let Some(parsed) = kuku_proto::cloud::parse_unicast_wol_mac(addr_txt.trim()) else {
                    continue;
                };
                let formatted = kuku_proto::cloud::format_wol_mac(parsed);
                if out
                    .iter()
                    .any(|c: &PhysicalNicWolCandidate| c.mac == formatted)
                {
                    continue;
                }
                let is_up = std::fs::read_to_string(base.join("operstate"))
                    .map(|s| s.trim().eq_ignore_ascii_case("up"))
                    .unwrap_or(false);
                let is_wireless =
                    base.join("wireless").exists() || base.join("phy80211").exists();
                let (ipv4, broadcast_addr) = v4_by_iface
                    .get(&name)
                    .cloned()
                    .map(|(ip, b)| (Some(ip), b))
                    .unwrap_or((None, None));
                out.push(PhysicalNicWolCandidate {
                    id: name.clone(),
                    display_name: name,
                    mac: formatted,
                    ipv4,
                    broadcast_addr,
                    is_wireless,
                    is_up,
                });
            }
        }
        out.sort_by(|a, b| {
            b.is_up
                .cmp(&a.is_up)
                .then_with(|| a.is_wireless.cmp(&b.is_wireless))
                .then_with(|| b.ipv4.is_some().cmp(&a.ipv4.is_some()))
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        Vec::new()
    }
}

/// Collects physical (non-virtual, non-TUN) hardware unicast MAC addresses and directed IPv4
/// subnet broadcast addresses for Wake-on-LAN registration & peer forwarding.
pub fn collect_physical_wol_macs_and_broadcasts() -> (Vec<String>, Vec<String>) {
    #[cfg(target_os = "windows")]
    {
        let (v4_entries, _, _, raw_macs) = collect_windows_adapters_full();
        let mut raw_bcasts = Vec::new();
        for a in v4_entries {
            if !a.is_virtual && !a.is_tun_proxy && is_usable_lan_ipv4(a.ip) {
                let mask = if u32::from(a.mask) == 0 {
                    std::net::Ipv4Addr::new(255, 255, 255, 0)
                } else {
                    a.mask
                };
                if u32::from(mask) != 0xFFFF_FFFF {
                    let bcast = std::net::Ipv4Addr::from(u32::from(a.ip) | !u32::from(mask));
                    if !bcast.is_unspecified() && bcast != a.ip {
                        raw_bcasts.push(bcast.to_string());
                    }
                }
            }
        }
        (
            kuku_proto::cloud::normalize_wol_mac_list(&raw_macs),
            kuku_proto::cloud::normalize_wol_broadcast_addrs(&raw_bcasts),
        )
    }
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CStr;
        let mut raw_macs = Vec::new();
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        unsafe {
            if libc::getifaddrs(&mut ifap) == 0 && !ifap.is_null() {
                let mut cur = ifap;
                while !cur.is_null() {
                    let ifa = &*cur;
                    let flags = ifa.ifa_flags as i32;
                    let is_up = (flags & libc::IFF_UP) != 0;
                    let is_loopback = (flags & libc::IFF_LOOPBACK) != 0;
                    let is_p2p = (flags & libc::IFF_POINTOPOINT) != 0;
                    if is_up && !is_loopback && !is_p2p && !ifa.ifa_addr.is_null() {
                        let name = if ifa.ifa_name.is_null() {
                            String::new()
                        } else {
                            CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned()
                        };
                        let lower = name.to_ascii_lowercase();
                        let skip_name = name.is_empty()
                            || is_tun_proxy_unix_iface_name(&name)
                            || is_virtual_unix_iface_name(&name)
                            || is_mobile_cellular_unix_iface_name(&name)
                            || lower.starts_with("bridge")
                            || lower.starts_with("awdl")
                            || lower.starts_with("llw")
                            || lower.starts_with("utun")
                            || lower.starts_with("ap");
                        if !skip_name && (*ifa.ifa_addr).sa_family as i32 == libc::AF_LINK {
                            // Read `sockaddr_dl` bytes unaligned-safe:
                            // byte 0 = sdl_len, byte 5 = sdl_nlen, byte 6 = sdl_alen,
                            // bytes 8 + sdl_nlen .. 8 + sdl_nlen + sdl_alen = link address.
                            let sa_u8 = ifa.ifa_addr.cast::<u8>();
                            let sdl_len = *sa_u8 as usize;
                            if sdl_len >= 8 {
                                let hdr = std::slice::from_raw_parts(sa_u8, 8);
                                let sdl_nlen = hdr[5] as usize;
                                let sdl_alen = hdr[6] as usize;
                                let mac_start = 8usize.saturating_add(sdl_nlen);
                                let mac_end = mac_start.saturating_add(sdl_alen);
                                if sdl_alen == 6 && sdl_len >= mac_end {
                                    let sa_bytes = std::slice::from_raw_parts(sa_u8, sdl_len);
                                    let mut mac = [0u8; 6];
                                    mac.copy_from_slice(&sa_bytes[mac_start..mac_end]);
                                    let formatted = kuku_proto::cloud::format_wol_mac(mac);
                                    if kuku_proto::cloud::parse_unicast_wol_mac(&formatted).is_some() {
                                        raw_macs.push(formatted);
                                    }
                                }
                            }
                        }
                    }
                    cur = ifa.ifa_next;
                }
                libc::freeifaddrs(ifap);
            }
        }

        let mut raw_bcasts = Vec::new();
        let (entries, _) = collect_unix_ipv4_ifaces_and_tun_state();
        for e in entries {
            if !e.is_p2p
                && !is_virtual_unix_iface_name(&e.name)
                && !is_tun_proxy_unix_iface_name(&e.name)
                && !is_mobile_cellular_unix_iface_name(&e.name)
                && is_usable_lan_ipv4(e.ip)
                && !is_cgnat_or_sdwan_ipv4(e.ip)
            {
                let mask = if u32::from(e.mask) == 0 {
                    std::net::Ipv4Addr::new(255, 255, 255, 0)
                } else {
                    e.mask
                };
                if u32::from(mask) != 0xFFFF_FFFF {
                    let bcast = std::net::Ipv4Addr::from(u32::from(e.ip) | !u32::from(mask));
                    if !bcast.is_unspecified() && bcast != e.ip {
                        raw_bcasts.push(bcast.to_string());
                    }
                }
            }
        }
        (
            kuku_proto::cloud::normalize_wol_mac_list(&raw_macs),
            kuku_proto::cloud::normalize_wol_broadcast_addrs(&raw_bcasts),
        )
    }
    #[cfg(target_os = "linux")]
    {
        let mut raw_macs = Vec::new();
        let mut raw_bcasts = Vec::new();
        let (entries, _) = collect_unix_ipv4_ifaces_and_tun_state();
        for e in entries {
            if !e.is_p2p
                && !is_virtual_unix_iface_name(&e.name)
                && !is_tun_proxy_unix_iface_name(&e.name)
                && !is_mobile_cellular_unix_iface_name(&e.name)
                && is_usable_lan_ipv4(e.ip)
                && !is_cgnat_or_sdwan_ipv4(e.ip)
            {
                let mask = if u32::from(e.mask) == 0 {
                    std::net::Ipv4Addr::new(255, 255, 255, 0)
                } else {
                    e.mask
                };
                if u32::from(mask) != 0xFFFF_FFFF {
                    let bcast = std::net::Ipv4Addr::from(u32::from(e.ip) | !u32::from(mask));
                    if !bcast.is_unspecified() && bcast != e.ip {
                        raw_bcasts.push(bcast.to_string());
                    }
                }
                if let Ok(addr_txt) =
                    std::fs::read_to_string(format!("/sys/class/net/{}/address", e.name))
                {
                    let trimmed = addr_txt.trim();
                    if !trimmed.is_empty() {
                        raw_macs.push(trimmed.to_owned());
                    }
                }
            }
        }
        if let Ok(rd) = std::fs::read_dir("/sys/class/net") {
            for ent in rd.flatten() {
                let name = ent.file_name().to_string_lossy().into_owned();
                if name.is_empty()
                    || name == "lo"
                    || is_virtual_unix_iface_name(&name)
                    || is_tun_proxy_unix_iface_name(&name)
                    || is_mobile_cellular_unix_iface_name(&name)
                {
                    continue;
                }
                let base = ent.path();
                let oper_up = std::fs::read_to_string(base.join("operstate"))
                    .map(|s| s.trim().eq_ignore_ascii_case("up"))
                    .unwrap_or(false);
                let is_ether_type = std::fs::read_to_string(base.join("type"))
                    .map(|s| s.trim() == "1")
                    .unwrap_or(false);
                if (oper_up || (is_ether_type && base.join("device").exists()))
                    && let Ok(addr_txt) = std::fs::read_to_string(base.join("address"))
                {
                    let trimmed = addr_txt.trim();
                    if !trimmed.is_empty() {
                        raw_macs.push(trimmed.to_owned());
                    }
                }
            }
        }
        (
            kuku_proto::cloud::normalize_wol_mac_list(&raw_macs),
            kuku_proto::cloud::normalize_wol_broadcast_addrs(&raw_bcasts),
        )
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let ifaces = collect_all_physical_lan_ifaces_v4();
        let local_bcasts = collect_wol_broadcast_addrs_from_ifaces(&ifaces);
        (Vec::new(), local_bcasts)
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "linux",
        target_os = "android",
        target_os = "ios"
    )))]
    {
        (Vec::new(), Vec::new())
    }
}

#[cfg(any(target_os = "android", target_os = "ios", test))]
fn collect_wol_broadcast_addrs_from_ifaces(ifaces: &[PhysicalLanIfaceV4]) -> Vec<String> {
    let mut raw_bcasts = Vec::new();
    for iface in ifaces {
        if !is_usable_lan_ipv4(iface.ip) || is_cgnat_or_sdwan_ipv4(iface.ip) {
            continue;
        }
        for bcast in subnet_broadcasts_v4(iface.ip, iface.mask) {
            if !bcast.is_unspecified()
                && !bcast.is_loopback()
                && !bcast.is_multicast()
                && bcast != iface.ip
            {
                raw_bcasts.push(bcast.to_string());
            }
        }
    }
    kuku_proto::cloud::normalize_wol_broadcast_addrs(&raw_bcasts)
}

fn derive_wol_broadcast_targets_with_local(
    explicit_broadcasts: &[String],
    local_nic_broadcasts: &[String],
    hint_lan_addrs: &[String],
) -> Vec<SocketAddr> {
    let mut ipv4_targets: Vec<std::net::Ipv4Addr> = Vec::new();
    let mut push_ip = |ip: std::net::Ipv4Addr| {
        if !ip.is_unspecified()
            && !ip.is_loopback()
            && !ip.is_multicast()
            && !ipv4_targets.contains(&ip)
        {
            ipv4_targets.push(ip);
        }
    };

    for s in kuku_proto::cloud::normalize_wol_broadcast_addrs(explicit_broadcasts) {
        if let Ok(ip) = s.parse::<std::net::Ipv4Addr>() {
            push_ip(ip);
        }
    }
    for s in kuku_proto::cloud::normalize_wol_broadcast_addrs(local_nic_broadcasts) {
        if let Ok(ip) = s.parse::<std::net::Ipv4Addr>() {
            push_ip(ip);
        }
    }
    for raw in hint_lan_addrs {
        let trimmed = raw.trim();
        let ip_opt = trimmed.parse::<std::net::Ipv4Addr>().ok().or_else(|| {
            trimmed
                .parse::<std::net::SocketAddrV4>()
                .ok()
                .map(|sa| *sa.ip())
        });
        if let Some(ip) = ip_opt
            && is_usable_lan_ipv4(ip)
            && (ip.is_private() || is_cgnat_or_sdwan_ipv4(ip))
        {
            let o = ip.octets();
            push_ip(std::net::Ipv4Addr::new(o[0], o[1], o[2], 255));
        }
    }
    push_ip(std::net::Ipv4Addr::BROADCAST);

    let mut out = Vec::with_capacity(ipv4_targets.len() * 2);
    for ip in ipv4_targets {
        out.push(SocketAddr::from((ip, 9)));
        out.push(SocketAddr::from((ip, 7)));
    }
    out
}

/// Derives deduplicated Wake-on-LAN UDP destination socket addresses (ports `9` and `7`) from
/// explicit broadcast addresses, local physical NIC directed broadcasts, private/CGNAT LAN hints,
/// and the limited broadcast `255.255.255.255`.
pub fn derive_wol_broadcast_targets(
    explicit_broadcasts: &[String],
    hint_lan_addrs: &[String],
) -> Vec<SocketAddr> {
    let (_, local_bcasts) = collect_physical_wol_macs_and_broadcasts();
    derive_wol_broadcast_targets_with_local(explicit_broadcasts, &local_bcasts, hint_lan_addrs)
}

fn collect_wol_bind_ifaces() -> Vec<(std::net::Ipv4Addr, Option<u32>)> {
    let mut out: Vec<(std::net::Ipv4Addr, Option<u32>)> = Vec::new();
    for iface in collect_all_physical_lan_ifaces_v4() {
        if is_usable_lan_ipv4(iface.ip)
            && !is_cgnat_or_sdwan_ipv4(iface.ip)
            && !out.iter().any(|(ip, _)| *ip == iface.ip)
        {
            out.push((iface.ip, iface.if_idx));
        }
    }
    out
}

fn send_wol_packets_on_bound_socket(
    bind_ip: std::net::Ipv4Addr,
    if_idx: Option<u32>,
    packets: &[[u8; 102]],
    targets: &[SocketAddr],
) -> Option<usize> {
    let sock = socket2::Socket::new(
        socket2::Domain::IPV4,
        socket2::Type::DGRAM,
        Some(socket2::Protocol::UDP),
    )
    .ok()?;
    let _ = sock.set_broadcast(true);
    let sock_ref = socket2::SockRef::from(&sock);
    disable_windows_udp_connreset_raw(&sock_ref);
    let allow_if_pin = !cfg!(target_os = "android") || !is_any_tun_adapter_active();
    if allow_if_pin && if_idx.is_some() {
        bind_ipv4_socket_to_interface(&sock_ref, if_idx);
    }
    sock.bind(&SocketAddr::from((bind_ip, 0)).into()).ok()?;
    let std_sock: std::net::UdpSocket = sock.into();
    let mut sent = 0usize;
    for pkt in packets {
        for &dst in targets {
            if std_sock.send_to(pkt, dst).is_ok() {
                sent += 1;
            }
        }
    }
    Some(sent)
}

fn send_wol_magic_packets_with_targets(
    macs: &[String],
    targets: &[SocketAddr],
    bind_ifaces: &[(std::net::Ipv4Addr, Option<u32>)],
) -> WolSendReport {
    let normalized_macs = kuku_proto::cloud::normalize_wol_mac_list(macs);
    if normalized_macs.is_empty() || targets.is_empty() {
        return WolSendReport {
            normalized_macs,
            packets_sent: 0,
            destinations: Vec::new(),
        };
    }
    let packets: Vec<[u8; 102]> = normalized_macs
        .iter()
        .filter_map(|m| kuku_proto::cloud::parse_unicast_wol_mac(m))
        .map(kuku_proto::cloud::build_wol_magic_packet)
        .collect();
    if packets.is_empty() {
        return WolSendReport::default();
    }

    let mut packets_sent = 0usize;
    let mut bound_count = 0usize;
    for &(bind_ip, if_idx) in bind_ifaces {
        if bind_ip.is_unspecified() {
            continue;
        }
        if let Some(sent) =
            send_wol_packets_on_bound_socket(bind_ip, if_idx, &packets, targets)
        {
            bound_count += 1;
            packets_sent += sent;
        }
    }
    if bound_count == 0
        && let Some(sent) = send_wol_packets_on_bound_socket(
            std::net::Ipv4Addr::UNSPECIFIED,
            None,
            &packets,
            targets,
        )
    {
        packets_sent += sent;
    }

    let mut destinations = Vec::with_capacity(targets.len());
    for dst in targets {
        let s = dst.to_string();
        if !destinations.contains(&s) {
            destinations.push(s);
        }
    }

    WolSendReport {
        normalized_macs,
        packets_sent,
        destinations,
    }
}

/// Sends 102-byte IEEE 802.3 Wake-on-LAN magic packets across all local physical non-TUN IPv4
/// interfaces (pinned via `IP_BOUND_IF` / `IP_UNICAST_IF`), falling back to `0.0.0.0:0` only
/// when zero physical interfaces can be bound, to derived UDP broadcast destinations (ports `9` & `7`).
pub fn send_wol_magic_packets(
    macs: &[String],
    broadcast_addrs: &[String],
    hint_lan_addrs: &[String],
) -> WolSendReport {
    let normalized_macs = kuku_proto::cloud::normalize_wol_mac_list(macs);
    if normalized_macs.is_empty() {
        return WolSendReport::default();
    }
    let targets = derive_wol_broadcast_targets(broadcast_addrs, hint_lan_addrs);
    let bind_ifaces = collect_wol_bind_ifaces();
    send_wol_magic_packets_with_targets(&normalized_macs, &targets, &bind_ifaces)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn filters_fake_ip_and_link_local_addresses() {
        assert!(!is_usable_lan_ipv4(Ipv4Addr::new(198, 18, 0, 1)));
        assert!(!is_usable_lan_ipv4(Ipv4Addr::new(198, 19, 12, 34)));
        assert!(!is_usable_lan_ipv4(Ipv4Addr::new(169, 254, 10, 5)));
        assert!(!is_usable_lan_ipv4(Ipv4Addr::new(127, 0, 0, 1)));
        assert!(is_usable_lan_ipv4(Ipv4Addr::new(192, 168, 1, 7)));
        assert!(is_usable_lan_ipv4(Ipv4Addr::new(10, 0, 0, 12)));
    }

    #[test]
    fn validates_direct_global_and_overlay_ipv6_while_rejecting_link_local_and_fakeip() {
        assert!(is_usable_direct_ipv6("240e:390:1234:5678::10".parse::<Ipv6Addr>().unwrap()));
        assert!(is_usable_direct_ipv6("2606:4700:4700::1111".parse::<Ipv6Addr>().unwrap()));
        assert!(is_usable_direct_ipv6("fd7a:115c:a1e0::1234".parse::<Ipv6Addr>().unwrap()));
        assert!(is_global_unicast_ipv6("2408:8220:4a11:2233::99".parse::<Ipv6Addr>().unwrap()));
        assert!(!is_global_unicast_ipv6("fd7a:115c:a1e0::1234".parse::<Ipv6Addr>().unwrap()));
        assert!(!is_global_unicast_ipv6("2001:db8::1".parse::<Ipv6Addr>().unwrap()));
        assert!(!is_global_unicast_ipv6("fe80::1".parse::<Ipv6Addr>().unwrap()));
        assert!(!is_usable_direct_ipv6("::1".parse::<Ipv6Addr>().unwrap()));
        assert!(!is_usable_direct_ipv6("fe80::1".parse::<Ipv6Addr>().unwrap()));
        assert!(!is_usable_direct_ipv6("2001:db8::1".parse::<Ipv6Addr>().unwrap()));
        assert!(!is_usable_direct_ipv6("fc00::1".parse::<Ipv6Addr>().unwrap()));
        assert!(!is_usable_direct_ipv6("fdfe:dcba:9876::1".parse::<Ipv6Addr>().unwrap()));
        if let Ok(s6) = socket2::Socket::new(
            socket2::Domain::IPV6,
            socket2::Type::DGRAM,
            Some(socket2::Protocol::UDP),
        ) {
            let sref = socket2::SockRef::from(&s6);
            bind_ipv6_socket_to_interface(&sref, None);
        }
    }

    #[test]
    fn windows_prefix_mask_and_adapter_classifier_handle_tuns_and_boosters() {
        assert_eq!(prefix_len_to_ipv4_mask(24), Ipv4Addr::new(255, 255, 255, 0));
        assert_eq!(prefix_len_to_ipv4_mask(16), Ipv4Addr::new(255, 255, 0, 0));
        assert_eq!(prefix_len_to_ipv4_mask(32), Ipv4Addr::new(255, 255, 255, 255));
        assert_eq!(prefix_len_to_ipv4_mask(0), Ipv4Addr::new(0, 0, 0, 0));

        assert_eq!(
            classify_windows_adapter_names(true, "intel(r) wi-fi 6e ax211", "wi-fi"),
            (false, false)
        );
        assert_eq!(
            classify_windows_adapter_names(false, "wintun userspace tunnel", "clash"),
            (true, true)
        );
        assert_eq!(
            classify_windows_adapter_names(true, "netease uubooster virtual adapter", "uu"),
            (true, true)
        );
        assert_eq!(
            classify_windows_adapter_names(true, "hyper-v virtual ethernet adapter", "vethernet (wsl)"),
            (true, false)
        );
        assert_eq!(
            classify_windows_adapter_names(false, "sangfor trusttun virtual adapter", "trusttun"),
            (true, false)
        );
        assert_eq!(
            classify_windows_adapter_names(false, "sangfor ssl vpn cs support system vnic", "sangfor"),
            (true, false)
        );
    }

    #[test]
    fn windows_wintun_and_unix_sdwan_virtual_lan_adapters_are_not_misclassified_as_proxy_tuns() {
        // EasyTier, Tailscale, WireGuard, ZeroTier, Radmin on Windows (Wintun / virtual NIC)
        // must classify as (is_virtual = true, is_tun_proxy = false).
        for (is_hw, desc, friendly) in [
            (false, "wintun userspace tunnel", "et_office"),
            (false, "wintun userspace tunnel", "easytier"),
            (true, "wintun userspace tunnel", "et-gaming"),
            (false, "wintun userspace tunnel", "tailscale"),
            (false, "wireguard tunnel", "wg0"),
            (true, "zerotier one virtual port", "zerotier one [abcdef0123456789]"),
            (true, "famatech radmin vpn ethernet adapter", "radmin vpn"),
        ] {
            assert_eq!(
                classify_windows_adapter_names(is_hw, desc, friendly),
                (true, false),
                "SD-WAN adapter ({desc}, {friendly}) must be virtual and NOT tun_proxy"
            );
            assert!(
                is_explicit_sdwan_adapter_name(desc, friendly),
                "({desc}, {friendly}) must match explicit SD-WAN adapter helper"
            );
        }

        // Forward proxy TUNs using Wintun (Clash / Mihomo / Sing-box / Nekobox / FlClash / Verge)
        // must still classify as (is_virtual = true, is_tun_proxy = true).
        for (desc, friendly) in [
            ("wintun userspace tunnel", "clash"),
            ("wintun userspace tunnel", "mihomo"),
            ("sing-tun tunnel adapter", "sing-box"),
            ("wintun userspace tunnel", "singtun"),
            ("wintun userspace tunnel", "nekobox-tun"),
            ("wintun userspace tunnel", "nekoray"),
            ("wintun userspace tunnel", "hiddify"),
            ("wintun userspace tunnel", "karing"),
            ("wintun userspace tunnel", "tun2socks"),
            ("wintun userspace tunnel", "flclash"),
            ("meta tunnel", "clash verge"),
        ] {
            assert_eq!(
                classify_windows_adapter_names(false, desc, friendly),
                (true, true),
                "Proxy TUN ({desc}, {friendly}) must be marked is_tun_proxy = true"
            );
            assert!(!is_explicit_sdwan_adapter_name(desc, friendly));
        }

        // Unix SD-WAN overlay interface recognition vs proxy/corporate-VPN exclusion
        for sdwan_iface in [
            "easytier0",
            "et_work",
            "et-home",
            "tailscale0",
            "wg0",
            "zt2lru3",
            "radmin0",
            "utun4",
            "tun0",
            "tap0",
        ] {
            assert!(
                is_sdwan_overlay_unix_iface_name(sdwan_iface),
                "{sdwan_iface} must be recognized as Unix SD-WAN/virtual LAN overlay"
            );
        }
        for excluded_iface in [
            "clash0",
            "tun-clash",
            "mihomo",
            "utun-mihomo",
            "singtun0",
            "nekobox0",
            "meta0",
            "ipsec0",
            "cscotun0",
            "gpd0",
            "svpn0",
            "ppp0",
            "en0",
            "eth0",
            "wlan0",
            "docker0",
            "gif0",
            "stf0",
        ] {
            assert!(
                !is_sdwan_overlay_unix_iface_name(excluded_iface),
                "{excluded_iface} must NOT be classified as Unix SD-WAN overlay"
            );
        }
    }

    #[test]
    fn subnet_broadcasts_and_ipv6_prefix_cap_prevent_temporary_v6_floods() {
        let bcasts_22 = subnet_broadcasts_v4(
            Ipv4Addr::new(192, 168, 1, 6),
            Ipv4Addr::new(255, 255, 252, 0),
        );
        assert_eq!(
            bcasts_22,
            vec![
                Ipv4Addr::new(192, 168, 3, 255),
                Ipv4Addr::new(192, 168, 1, 255),
            ]
        );

        let iface = PhysicalLanIfaceV4 {
            ip: Ipv4Addr::new(192, 168, 1, 2),
            mask: Ipv4Addr::new(255, 255, 255, 0),
            if_idx: Some(4),
        };
        assert!(is_valid_arp_neighbor_for_ifaces(
            Ipv4Addr::new(192, 168, 1, 6),
            &[iface]
        ));
        assert!(!is_valid_arp_neighbor_for_ifaces(
            Ipv4Addr::new(192, 168, 1, 2),
            &[iface]
        ));
        assert!(!is_valid_arp_neighbor_for_ifaces(
            Ipv4Addr::new(192, 168, 1, 255),
            &[iface]
        ));
        assert!(!is_valid_arp_neighbor_for_ifaces(
            Ipv4Addr::new(192, 168, 2, 6),
            &[iface]
        ));

        let raw = vec![
            "192.168.1.2:17582".to_owned(),
            "[2409:8a34:1f93:b90::1]:17582".to_owned(),
            "[2409:8a34:1f93:b90::2]:17582".to_owned(),
            "[2409:8a34:1f93:b90::3]:17582".to_owned(),
            "[2409:8a34:1f93:b90::4]:17582".to_owned(),
            "[fd7a:115c:a1e0::99]:17582".to_owned(),
        ];
        let capped = cap_ipv6_addrs_per_64_prefix(raw, 2);
        assert_eq!(
            capped,
            vec![
                "192.168.1.2:17582",
                "[2409:8a34:1f93:b90::1]:17582",
                "[2409:8a34:1f93:b90::2]:17582",
                "[fd7a:115c:a1e0::99]:17582",
            ]
        );

        assert!(is_endpoint_on_local_lan("127.0.0.1:17582", false));
        assert!(is_endpoint_on_local_lan("udp://127.0.0.1:17582", false));
        assert!(is_endpoint_on_local_lan("tcp://127.0.0.1:17582", false));
        assert!(is_endpoint_on_local_lan("ws://[::1]:17582", false));
        assert!(is_endpoint_on_local_lan("[fe80::1%en0]:17582", false));
        assert!(is_endpoint_on_local_lan("[::ffff:127.0.0.1]:17582", false));
        assert!(is_endpoint_on_local_lan("mac-mini.local:17582", false));
        assert!(!is_endpoint_on_local_lan("127.0.0.1:17582", true));
        assert!(!is_endpoint_on_local_lan(
            "ws://192.168.1.50:17690/v1/self-relay?room=abc",
            false
        ));
        assert!(!is_endpoint_on_local_lan("198.18.0.1:17582", false));
        assert!(!is_endpoint_on_local_lan("100.81.12.3:17582", false));
        assert!(!is_endpoint_on_local_lan("[::ffff:100.81.12.3]:17582", false));
        assert!(!is_endpoint_on_local_lan("[fd7a:115c:a1e0::99]:17582", false));
        assert!(!is_endpoint_on_local_lan("udp://112.48.75.107:46204", false));

        for iface in collect_all_physical_lan_ifaces_v4() {
            let mask_u32 = u32::from_be_bytes(iface.mask.octets());
            if mask_u32 != 0xFFFF_FFFF {
                let same_sub_peer = Ipv4Addr::from(u32::from_be_bytes(iface.ip.octets()) ^ 1);
                if same_sub_peer != iface.ip {
                    assert!(is_endpoint_on_local_lan(
                        &format!("{same_sub_peer}:17582"),
                        false
                    ));
                    assert!(is_endpoint_on_local_lan(
                        &format!("udp://{same_sub_peer}:17582"),
                        false
                    ));
                    assert!(is_endpoint_on_local_lan(
                        &format!("[::ffff:{same_sub_peer}]:17582"),
                        false
                    ));
                    assert!(!is_endpoint_on_local_lan(
                        &format!("{same_sub_peer}:17582"),
                        true
                    ));
                    break;
                }
            }
        }
    }

    #[test]
    fn rejects_clash_tun_cellular_cgnat_and_unmatched_ula_from_local_lan() {
        for cell in [
            "rmnet_data0",
            "rmnet0",
            "v4-rmnet_data0",
            "ccmni0",
            "v4-ccmni1",
            "pdp_ip0",
            "clat4",
            "wwan0",
        ] {
            assert!(
                is_mobile_cellular_unix_iface_name(cell),
                "{cell} must be recognized as mobile cellular WWAN"
            );
        }
        for non_cell in ["wlan0", "en0", "eth0", "tun0", "utun0", "tailscale0", "bridge0"] {
            assert!(
                !is_mobile_cellular_unix_iface_name(non_cell),
                "{non_cell} must NOT be classified as mobile cellular WWAN"
            );
        }
        #[cfg(unix)]
        {
            for vpn_iface in ["ipsec0", "cscotun0", "gpd0", "svpn0"] {
                assert!(is_tun_proxy_unix_iface_name(vpn_iface), "{vpn_iface} must be tun_proxy");
                assert!(is_virtual_unix_iface_name(vpn_iface), "{vpn_iface} must be virtual");
            }
            for tunnel_iface in ["gif0", "stf0"] {
                assert!(
                    is_virtual_unix_iface_name(tunnel_iface),
                    "{tunnel_iface} must be virtual"
                );
            }
        }
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            let _ = has_apple_cfnetwork_system_proxy();
        }

        if find_local_physical_lan_bind_v4(Ipv4Addr::new(172, 19, 0, 1)).is_none()
            || is_local_tun_owned_172_19_ipv4(Ipv4Addr::new(172, 19, 0, 1))
        {
            assert!(!is_endpoint_on_local_lan("172.19.0.1:17582", false));
            assert!(!is_endpoint_on_local_lan("udp://172.19.0.1:17582", false));
            assert!(!is_endpoint_on_local_lan("[::ffff:172.19.0.1]:17582", false));
        }
        if find_local_physical_lan_bind_v4(Ipv4Addr::new(10, 120, 45, 67)).is_none()
            && !collect_all_physical_lan_ifaces_v4()
                .iter()
                .any(|iface| rfc1918_campus_class_id(iface.ip) == Some(10))
        {
            assert!(!is_endpoint_on_local_lan("10.120.45.67:17582", false));
            assert!(!is_endpoint_on_local_lan("udp://10.120.45.67:17582", false));
        }
        if !cached_local_global_ipv6_prefixes_64().contains(&[0xfd12, 0x3456, 0x789a, 0xbcde]) {
            assert!(!is_endpoint_on_local_lan(
                "[fd12:3456:789a:bcde::1]:17582",
                false
            ));
            assert!(!is_endpoint_on_local_lan(
                "udp://[fd12:3456:789a:bcde::1]:17582",
                false
            ));
        }
    }

    #[test]
    fn is_local_tun_interface_ip_with_detects_active_tun_and_protects_physical_lan() {
        let phys = [Ipv4Addr::new(192, 168, 1, 50), Ipv4Addr::new(172, 19, 10, 5)];
        let tun_ips = [std::net::IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2))];

        // Explicit local TUN adapter IP (e.g. Android `tun0` 10.0.0.2) matches even outside 172.19/198.18.
        assert!(is_local_tun_interface_ip_with(
            std::net::IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)),
            true,
            &tun_ips,
            &phys,
        ));
        // Active TUN recognizes Clash/Sing-box (`172.19.x.x`) and Fake-IP (`198.18/19.x.x`) ranges.
        assert!(is_local_tun_interface_ip_with(
            std::net::IpAddr::V4(Ipv4Addr::new(172, 19, 0, 1)),
            true,
            &[],
            &phys,
        ));
        assert!(is_local_tun_interface_ip_with(
            std::net::IpAddr::V4(Ipv4Addr::new(198, 18, 0, 1)),
            true,
            &[],
            &phys,
        ));
        // Inactive TUN does NOT flag 172.19 or 198.18 unless explicitly on a TUN adapter.
        assert!(!is_local_tun_interface_ip_with(
            std::net::IpAddr::V4(Ipv4Addr::new(172, 19, 0, 1)),
            false,
            &[],
            &phys,
        ));
        // Physical LAN IP is never misclassified as TUN even if it sits in 172.19.0.0/16.
        assert!(!is_local_tun_interface_ip_with(
            std::net::IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)),
            true,
            &tun_ips,
            &phys,
        ));
        assert!(!is_local_tun_interface_ip_with(
            std::net::IpAddr::V4(Ipv4Addr::new(172, 19, 10, 5)),
            true,
            &tun_ips,
            &phys,
        ));
        assert!(!is_local_tun_interface_ip_with(
            std::net::IpAddr::V4(Ipv4Addr::LOCALHOST),
            true,
            &tun_ips,
            &phys,
        ));
    }

    #[test]
    fn local_lan_ip_cache_remaps_ports_and_supports_invalidation() {
        invalidate_local_lan_ip_cache();
        let lock = LOCAL_LAN_RAW_IPS_CACHE.get_or_init(|| std::sync::Mutex::new(None));
        *lock.lock().unwrap() = Some((
            Instant::now(),
            vec![
                std::net::IpAddr::V4(Ipv4Addr::new(192, 168, 31, 88)),
                std::net::IpAddr::V6("2409:8a34:1f93:b90::7".parse::<Ipv6Addr>().unwrap()),
            ],
        ));
        assert_eq!(
            detect_local_lan_ips(0),
            vec!["192.168.31.88:0", "[2409:8a34:1f93:b90::7]:0"]
        );
        assert_eq!(
            detect_local_lan_ips(17582),
            vec!["192.168.31.88:17582", "[2409:8a34:1f93:b90::7]:17582"]
        );
        invalidate_local_lan_ip_cache();
        assert!(lock.lock().unwrap().is_none());
    }

    #[test]
    fn campus_l3_routed_rfc1918_is_classified_as_local_lan_only_for_matching_physical_class() {
        let campus_10 = [PhysicalLanIfaceV4 {
            ip: Ipv4Addr::new(10, 129, 45, 67),
            mask: Ipv4Addr::new(255, 255, 255, 0),
            if_idx: Some(4),
        }];
        let campus_172 = [PhysicalLanIfaceV4 {
            ip: Ipv4Addr::new(172, 20, 14, 5),
            mask: Ipv4Addr::new(255, 255, 255, 0),
            if_idx: Some(4),
        }];
        let home_192 = [PhysicalLanIfaceV4 {
            ip: Ipv4Addr::new(192, 168, 1, 10),
            mask: Ipv4Addr::new(255, 255, 255, 0),
            if_idx: Some(4),
        }];

        // Campus 10.x <-> 10.y and 172.20.x <-> 172.28.y across distinct /24s classify as LAN.
        assert!(is_ipv4_on_local_lan_with_context(
            Ipv4Addr::new(10, 200, 8, 12),
            false,
            false,
            &campus_10,
            &[],
            true,
        ));
        assert!(is_ipv4_on_local_lan_with_context(
            Ipv4Addr::new(172, 28, 99, 10),
            false,
            false,
            &campus_172,
            &[],
            true,
        ));

        // Explicit virtual/VPN adapter subnet, Clash TUN 172.19/198.18, CGNAT, and mismatched classes stay false.
        assert!(!is_ipv4_on_local_lan_with_context(
            Ipv4Addr::new(10, 8, 0, 2),
            false,
            true,
            &campus_10,
            &[],
            true,
        ));
        assert!(!is_ipv4_on_local_lan_with_context(
            Ipv4Addr::new(172, 19, 0, 1),
            false,
            false,
            &campus_172,
            &[],
            true,
        ));
        assert!(!is_ipv4_on_local_lan_with_context(
            Ipv4Addr::new(198, 18, 0, 55),
            false,
            false,
            &campus_10,
            &[],
            true,
        ));
        assert!(!is_ipv4_on_local_lan_with_context(
            Ipv4Addr::new(100, 64, 1, 5),
            false,
            false,
            &campus_10,
            &[],
            true,
        ));
        assert!(!is_ipv4_on_local_lan_with_context(
            Ipv4Addr::new(10, 200, 8, 12),
            false,
            false,
            &home_192,
            &[],
            true,
        ));
        assert!(!is_ipv4_on_local_lan_with_context(
            Ipv4Addr::new(192, 168, 2, 10),
            false,
            false,
            &home_192,
            &[],
            true,
        ));
    }

    #[test]
    fn wol_target_derivation_filters_tun_and_expands_ports_9_and_7() {
        let targets = derive_wol_broadcast_targets_with_local(
            &["10.20.255.255".into(), "127.0.0.1".into()],
            &["192.168.50.255".into()],
            &[
                "192.168.1.42:17582".into(),
                "100.64.5.9:17582".into(),
                "198.18.0.2:17582".into(),
                "127.0.0.1:17582".into(),
                "169.254.10.20:17582".into(),
                "203.0.113.5:17582".into(),
                "[2409:8a34:1f93::1]:17582".into(),
            ],
        );

        let expected = [
            SocketAddr::from((Ipv4Addr::new(10, 20, 255, 255), 9)),
            SocketAddr::from((Ipv4Addr::new(10, 20, 255, 255), 7)),
            SocketAddr::from((Ipv4Addr::new(192, 168, 50, 255), 9)),
            SocketAddr::from((Ipv4Addr::new(192, 168, 50, 255), 7)),
            SocketAddr::from((Ipv4Addr::new(192, 168, 1, 255), 9)),
            SocketAddr::from((Ipv4Addr::new(192, 168, 1, 255), 7)),
            SocketAddr::from((Ipv4Addr::new(100, 64, 5, 255), 9)),
            SocketAddr::from((Ipv4Addr::new(100, 64, 5, 255), 7)),
            SocketAddr::from((Ipv4Addr::BROADCAST, 9)),
            SocketAddr::from((Ipv4Addr::BROADCAST, 7)),
        ];
        assert_eq!(targets, expected);

        let full_targets = derive_wol_broadcast_targets(&[], &["192.168.88.12:17582".into()]);
        assert!(full_targets.contains(&SocketAddr::from((Ipv4Addr::new(192, 168, 88, 255), 9))));
        assert!(full_targets.contains(&SocketAddr::from((Ipv4Addr::new(192, 168, 88, 255), 7))));
        assert!(full_targets.contains(&SocketAddr::from((Ipv4Addr::BROADCAST, 9))));
        assert!(full_targets.contains(&SocketAddr::from((Ipv4Addr::BROADCAST, 7))));
    }

    #[test]
    fn wol_send_early_returns_on_invalid_macs_and_delivers_magic_packet_to_loopback() {
        let empty = send_wol_magic_packets(
            &[
                "00:00:00:00:00:00".into(),
                "ff:ff:ff:ff:ff:ff".into(),
                "01:00:5e:00:00:01".into(),
                "bad-mac".into(),
            ],
            &[],
            &[],
        );
        assert!(empty.normalized_macs.is_empty());
        assert_eq!(empty.packets_sent, 0);
        assert!(empty.destinations.is_empty());

        let listener = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let listen_addr = listener.local_addr().unwrap();

        let report = send_wol_magic_packets_with_targets(
            &["a4-bb-6d-12-34-56".into(), "A4:BB:6D:12:34:56".into()],
            &[listen_addr],
            &[(Ipv4Addr::LOCALHOST, None)],
        );
        assert_eq!(report.normalized_macs, vec!["A4:BB:6D:12:34:56"]);
        assert_eq!(report.packets_sent, 1);
        assert_eq!(report.destinations, vec![listen_addr.to_string()]);

        let mut buf = [0u8; 128];
        let (n, _) = listener.recv_from(&mut buf).unwrap();
        assert_eq!(n, 102);
        assert_eq!(
            &buf[..n],
            &kuku_proto::cloud::build_wol_magic_packet([0xA4, 0xBB, 0x6D, 0x12, 0x34, 0x56])
        );

        let fallback_report = send_wol_magic_packets_with_targets(
            &["A4:BB:6D:12:34:56".into()],
            &[listen_addr, listen_addr],
            &[],
        );
        assert_eq!(fallback_report.packets_sent, 2);
        assert_eq!(fallback_report.destinations, vec![listen_addr.to_string()]);
        let (n2, _) = listener.recv_from(&mut buf).unwrap();
        assert_eq!(n2, 102);
    }

    #[test]
    fn wol_directed_subnet_broadcasts_cover_cidr_slash24_fallback_and_dedup() {
        let ifaces = vec![
            PhysicalLanIfaceV4 {
                ip: Ipv4Addr::new(192, 168, 1, 42),
                mask: Ipv4Addr::new(255, 255, 255, 0),
                if_idx: Some(3),
            },
            PhysicalLanIfaceV4 {
                ip: Ipv4Addr::new(10, 20, 4, 15),
                mask: Ipv4Addr::new(255, 255, 252, 0),
                if_idx: Some(4),
            },
            PhysicalLanIfaceV4 {
                ip: Ipv4Addr::new(172, 16, 8, 9),
                mask: Ipv4Addr::UNSPECIFIED,
                if_idx: Some(5),
            },
            PhysicalLanIfaceV4 {
                ip: Ipv4Addr::new(100, 64, 1, 2),
                mask: Ipv4Addr::new(255, 255, 255, 0),
                if_idx: Some(6),
            },
            PhysicalLanIfaceV4 {
                ip: Ipv4Addr::new(198, 18, 0, 1),
                mask: Ipv4Addr::new(255, 255, 255, 0),
                if_idx: Some(7),
            },
        ];
        let bcasts = collect_wol_broadcast_addrs_from_ifaces(&ifaces);
        assert_eq!(
            bcasts,
            vec![
                "192.168.1.255".to_owned(),
                "10.20.7.255".to_owned(),
                "10.20.4.255".to_owned(),
                "172.16.8.255".to_owned(),
            ]
        );

        let targets = derive_wol_broadcast_targets_with_local(
            &["192.168.1.255".into(), "255.255.255.255".into()],
            &bcasts,
            &["192.168.1.99:17582".into(), "172.16.8.55:17582".into()],
        );
        assert_eq!(
            targets,
            vec![
                SocketAddr::from((Ipv4Addr::new(192, 168, 1, 255), 9)),
                SocketAddr::from((Ipv4Addr::new(192, 168, 1, 255), 7)),
                SocketAddr::from((Ipv4Addr::BROADCAST, 9)),
                SocketAddr::from((Ipv4Addr::BROADCAST, 7)),
                SocketAddr::from((Ipv4Addr::new(10, 20, 7, 255), 9)),
                SocketAddr::from((Ipv4Addr::new(10, 20, 7, 255), 7)),
                SocketAddr::from((Ipv4Addr::new(10, 20, 4, 255), 9)),
                SocketAddr::from((Ipv4Addr::new(10, 20, 4, 255), 7)),
                SocketAddr::from((Ipv4Addr::new(172, 16, 8, 255), 9)),
                SocketAddr::from((Ipv4Addr::new(172, 16, 8, 255), 7)),
            ]
        );
    }

    #[test]
    fn extract_lan_unicast_hint_v4s_keeps_private_and_cgnat_and_filters_tun_wan() {
        let hints = vec![
            "10.0.12.34:17580".to_owned(),
            "udp://10.1.8.9:17582".to_owned(),
            "100.64.5.6:17580".to_owned(),
            "192.168.10.22".to_owned(),
            "10.0.12.34:17582".to_owned(), // duplicate IP
            "127.0.0.1:17580".to_owned(),
            "198.18.0.5:17580".to_owned(),
            "172.19.0.1:17580".to_owned(),
            "1.1.1.1:17580".to_owned(),
            "peer:123456789".to_owned(),
        ];
        let extracted = extract_lan_unicast_hint_v4s(&hints, true);
        assert_eq!(
            extracted,
            vec![
                Ipv4Addr::new(10, 0, 12, 34),
                Ipv4Addr::new(10, 1, 8, 9),
                Ipv4Addr::new(100, 64, 5, 6),
                Ipv4Addr::new(192, 168, 10, 22),
            ]
        );
    }

    #[tokio::test]
    async fn scan_lan_peers_excluding_self_ignores_self_beacon_and_avoids_early_truncation() {
        let responder = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port = responder.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let mut buf = [0u8; 256];
            if let Ok((len, peer)) =
                tokio::time::timeout(Duration::from_millis(500), responder.recv_from(&mut buf))
                    .await
                    .unwrap()
            {
                assert!(buf[..len].starts_with(DISCOVERY_PROBE_MAGIC));
                let self_beacon = LanDiscoveryBeacon {
                    protocol_version: 1,
                    host_id: "self-host-id".into(),
                    host_name: "Self Host".into(),
                    platform: "macos".into(),
                    krp_port: 17582,
                    requires_pin: false,
                    target_count: 1,
                    running_count: 1,
                    account_id_hint: None,
                    candidate_addrs: vec!["127.0.0.1:17582".into()],
                };
                let _ = responder
                    .send_to(&serde_json::to_vec(&self_beacon).unwrap(), peer)
                    .await;
                // Wait past the old 120ms truncation threshold before replying for the remote peer.
                tokio::time::sleep(Duration::from_millis(160)).await;
                let remote_beacon = LanDiscoveryBeacon {
                    protocol_version: 1,
                    host_id: "remote-peer-id".into(),
                    host_name: "Remote Peer".into(),
                    platform: "windows".into(),
                    krp_port: 17582,
                    requires_pin: false,
                    target_count: 1,
                    running_count: 1,
                    account_id_hint: None,
                    candidate_addrs: vec!["100.64.9.9:17582".into()],
                };
                let _ = responder
                    .send_to(&serde_json::to_vec(&remote_beacon).unwrap(), peer)
                    .await;
            }
        });

        let peers = scan_lan_peers_with_hints_excluding_self(
            port,
            400,
            &[],
            Some("self-host-id"),
        )
        .await;
        let _ = task.await;
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].beacon.host_id, "remote-peer-id");
        assert_eq!(
            peers[0].beacon.candidate_addrs,
            vec!["100.64.9.9:17582".to_owned()]
        );
    }

    #[test]
    fn physical_172_19_lan_preserved_and_tun_only_or_fake_ip_filtered_when_tun_active() {
        let phys_172_19 = [PhysicalLanIfaceV4 {
            ip: Ipv4Addr::new(172, 19, 5, 10),
            mask: Ipv4Addr::new(255, 255, 255, 0),
            if_idx: Some(3),
        }];
        let tun_172_19 = [Ipv4Addr::new(172, 19, 0, 1)];

        // Physical NIC 172.19.x.x alongside active TUN (e.g. Tailscale/Clash) is preserved,
        // while TUN-owned 172.19.0.1 and unowned 172.19.*.* (when no physical 172.19 NIC) stay rejected.
        assert!(!is_clash_tun_ipv4_rejected_with_context(
            Ipv4Addr::new(172, 19, 5, 20),
            true,
            &phys_172_19,
            &tun_172_19,
            &[],
        ));
        assert!(!is_clash_tun_ipv4_rejected_with_context(
            Ipv4Addr::new(172, 19, 6, 20),
            true,
            &phys_172_19,
            &tun_172_19,
            &[],
        ));
        assert!(is_clash_tun_ipv4_rejected_with_context(
            Ipv4Addr::new(172, 19, 0, 1),
            true,
            &phys_172_19,
            &tun_172_19,
            &[],
        ));
        assert!(is_clash_tun_ipv4_rejected_with_context(
            Ipv4Addr::new(172, 19, 0, 1),
            true,
            &[],
            &tun_172_19,
            &[],
        ));
        assert!(is_clash_tun_ipv4_rejected_with_context(
            Ipv4Addr::new(172, 19, 5, 20),
            true,
            &[],
            &[],
            &[],
        ));

        // Unicast discovery hints keep physical 172.19.5.20 when physical NIC owns 172.19,
        // while still stripping TUN-owned 172.19.0.1 and Clash Fake-IP 198.18.0.5.
        let hints = vec![
            "172.19.5.20:17582".to_owned(),
            "172.19.0.1:17582".to_owned(),
            "198.18.0.5:17580".to_owned(),
        ];
        assert_eq!(
            extract_lan_unicast_hint_v4s_with_context(
                &hints,
                true,
                true,
                &phys_172_19,
                &tun_172_19,
            ),
            vec![Ipv4Addr::new(172, 19, 5, 20)]
        );
        assert!(
            extract_lan_unicast_hint_v4s_with_context(&hints, true, true, &[], &tun_172_19)
                .is_empty()
        );

        // TUN-bypass physical egress check allows 172.19.5.20 when physical NIC owns 172.19,
        // but rejects TUN-owned 172.19.0.1, Fake-IP 198.18.0.5, and unowned 172.19.5.20.
        assert!(should_bypass_tun_for_v4_with_context(
            Ipv4Addr::new(172, 19, 5, 20),
            true,
            &phys_172_19,
            &tun_172_19,
            false,
        ));
        assert!(!should_bypass_tun_for_v4_with_context(
            Ipv4Addr::new(172, 19, 0, 1),
            true,
            &phys_172_19,
            &tun_172_19,
            false,
        ));
        assert!(!should_bypass_tun_for_v4_with_context(
            Ipv4Addr::new(198, 18, 0, 5),
            true,
            &phys_172_19,
            &tun_172_19,
            false,
        ));
        assert!(!should_bypass_tun_for_v4_with_context(
            Ipv4Addr::new(172, 19, 5, 20),
            true,
            &[],
            &[],
            false,
        ));

        // Local-LAN classification accepts same-subnet physical 172.19.5.20 even with tun_active = true,
        // while rejecting TUN-owned 172.19.0.1 and Fake-IP 198.18.0.1.
        assert!(is_ipv4_on_local_lan_with_tun_context(
            Ipv4Addr::new(172, 19, 5, 20),
            true,
            false,
            &phys_172_19,
            &[],
            true,
            &tun_172_19,
        ));
        assert!(!is_ipv4_on_local_lan_with_tun_context(
            Ipv4Addr::new(172, 19, 0, 1),
            true,
            false,
            &phys_172_19,
            &[],
            true,
            &tun_172_19,
        ));
        assert!(!is_ipv4_on_local_lan_with_tun_context(
            Ipv4Addr::new(198, 18, 0, 1),
            true,
            false,
            &phys_172_19,
            &[],
            true,
            &tun_172_19,
        ));
        assert!(is_ipv4_on_local_lan_with_tun_context(
            Ipv4Addr::new(172, 19, 5, 20),
            false,
            false,
            &[],
            &[std::net::IpAddr::V4(Ipv4Addr::new(172, 19, 5, 10))],
            true,
            &tun_172_19,
        ));
    }

    #[test]
    fn discovered_peer_prefers_physical_lan_over_overlay_and_loopback() {
        let lan_ip = std::net::IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20));
        let tailscale_v4 = std::net::IpAddr::V4(Ipv4Addr::new(100, 78, 1, 2));
        let tailscale_v6 = std::net::IpAddr::V6("fd7a:115c:a1e0::2".parse().unwrap());

        assert!(should_replace_discovered_peer_addr("127.0.0.1:17582", lan_ip));
        assert!(should_replace_discovered_peer_addr("100.78.1.2:17582", lan_ip));
        assert!(should_replace_discovered_peer_addr(
            "[fd7a:115c:a1e0::2]:17582",
            lan_ip
        ));
        // Overlay must NOT overwrite physical LAN or another overlay
        assert!(!should_replace_discovered_peer_addr(
            "192.168.1.20:17582",
            tailscale_v4
        ));
        assert!(!should_replace_discovered_peer_addr(
            "192.168.1.20:17582",
            tailscale_v6
        ));
        assert!(!should_replace_discovered_peer_addr(
            "100.78.1.2:17582",
            tailscale_v6
        ));
    }

    #[test]
    fn cellular_egress_never_binds_private_rfc1918_lan_targets() {
        let cell = Some((Ipv4Addr::new(10, 120, 30, 40), Some(15), true));
        let wifi = Some((Ipv4Addr::new(192, 168, 1, 50), Some(23), false));
        assert_eq!(
            select_physical_egress_v4_for_target(cell, Ipv4Addr::new(192, 168, 1, 10)),
            None
        );
        assert_eq!(
            select_physical_egress_v4_for_target(cell, Ipv4Addr::new(10, 0, 0, 2)),
            None
        );
        assert_eq!(
            select_physical_egress_v4_for_target(cell, Ipv4Addr::new(172, 16, 1, 3)),
            None
        );
        assert_eq!(
            select_physical_egress_v4_for_target(cell, Ipv4Addr::new(1, 2, 3, 4)),
            Some((Ipv4Addr::new(10, 120, 30, 40), Some(15)))
        );
        assert_eq!(
            select_physical_egress_v4_for_target(wifi, Ipv4Addr::new(192, 168, 1, 10)),
            Some((Ipv4Addr::new(192, 168, 1, 50), Some(23)))
        );
        assert_eq!(
            select_physical_egress_v4_for_target(None, Ipv4Addr::new(1, 2, 3, 4)),
            None
        );
    }

    #[test]
    fn local_lan_raw_ips_cache_ttl_shortens_for_ipv6_only_slaac_window() {
        let v6_only = [std::net::IpAddr::V6("2409:8a34::1".parse().unwrap())];
        let with_v4 = [
            std::net::IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)),
            std::net::IpAddr::V6("2409:8a34::1".parse().unwrap()),
        ];
        assert_eq!(
            local_lan_raw_ips_cache_ttl(&v6_only),
            Duration::from_millis(1_500)
        );
        assert_eq!(
            local_lan_raw_ips_cache_ttl(&with_v4),
            Duration::from_millis(10_000)
        );
    }

    #[test]
    fn parse_proc_net_if_inet6_global_direct_filters_flags_ifaces_and_prefers_permanent() {
        let sample = "\
24098a340001000200000000000000aa 05 40 00 00 wlan0\n\
24098a340001000200000000000000bb 05 40 00 80 wlan0\n\
24098a340001000200000000000000cc 05 40 00 00 wlan0\n\
24098a340001000200000000000000dd 05 40 00 20 wlan0\n\
24098a340001000200000000000000ee 05 40 00 40 wlan0\n\
24098a340001000200000000000000ff 05 40 00 08 wlan0\n\
240e03b2000100010000000000000010 06 40 00 80 rmnet_data0\n\
24088207000100010000000000000020 07 40 00 80 pdp_ip0\n\
24098a00000100010000000000000030 08 40 00 80 ppp0\n\
24098a34009900010000000000000040 09 40 00 80 tun0\n\
24098a34009900020000000000000050 10 40 00 80 utun0\n\
24098a34009900030000000000000060 11 40 00 80 wg0\n\
fc000000000000000000000000000001 12 40 00 80 wlan0\n\
fdfedcba987600000000000000000001 13 40 00 80 wlan0\n\
fe800000000000000000000000000001 05 40 20 80 wlan0\n\
fd000000000000000000000000000001 05 40 00 80 wlan0\n\
24098a34000100030000000000000099 05 40 20 80 wlan0\n";

        let parsed = parse_proc_net_if_inet6_global_direct(sample);
        let perm_wlan: std::net::Ipv6Addr = "2409:8a34:1:2::bb".parse().unwrap();
        let temp_wlan_1: std::net::Ipv6Addr = "2409:8a34:1:2::aa".parse().unwrap();
        let temp_wlan_2: std::net::Ipv6Addr = "2409:8a34:1:2::cc".parse().unwrap();
        let dep_wlan: std::net::Ipv6Addr = "2409:8a34:1:2::dd".parse().unwrap();
        let tent_wlan: std::net::Ipv6Addr = "2409:8a34:1:2::ee".parse().unwrap();
        let dad_wlan: std::net::Ipv6Addr = "2409:8a34:1:2::ff".parse().unwrap();
        let rmnet: std::net::Ipv6Addr = "240e:3b2:1:1::10".parse().unwrap();
        let pdp: std::net::Ipv6Addr = "2408:8207:1:1::20".parse().unwrap();
        let ppp: std::net::Ipv6Addr = "2409:8a00:1:1::30".parse().unwrap();
        let tun_v6: std::net::Ipv6Addr = "2409:8a34:99:1::40".parse().unwrap();
        let utun_v6: std::net::Ipv6Addr = "2409:8a34:99:2::50".parse().unwrap();
        let wg_v6: std::net::Ipv6Addr = "2409:8a34:99:3::60".parse().unwrap();
        let fake_fc00: std::net::Ipv6Addr = "fc00::1".parse().unwrap();
        let fake_fdfe: std::net::Ipv6Addr = "fdfe:dcba:9876::1".parse().unwrap();
        let ll: std::net::Ipv6Addr = "fe80::1".parse().unwrap();
        let ula: std::net::Ipv6Addr = "fd00::1".parse().unwrap();
        let non_global_scope: std::net::Ipv6Addr = "2409:8a34:1:3::99".parse().unwrap();

        // Permanent preferred over temporary on same /64, capped at 2 per /64.
        assert_eq!(parsed[0], perm_wlan);
        assert!(parsed.contains(&temp_wlan_1));
        assert!(!parsed.contains(&temp_wlan_2));
        // Cellular and PPPoE global unicast IPv6 allowed.
        assert!(parsed.contains(&rmnet));
        assert!(parsed.contains(&pdp));
        assert!(parsed.contains(&ppp));
        // Deprecated, tentative, DAD-failed rejected.
        assert!(!parsed.contains(&dep_wlan));
        assert!(!parsed.contains(&tent_wlan));
        assert!(!parsed.contains(&dad_wlan));
        // VPN/proxy TUN interfaces rejected.
        assert!(!parsed.contains(&tun_v6));
        assert!(!parsed.contains(&utun_v6));
        assert!(!parsed.contains(&wg_v6));
        // Fake-IPv6, link-local, ULA, and non-global scope rejected.
        assert!(!parsed.contains(&fake_fc00));
        assert!(!parsed.contains(&fake_fdfe));
        assert!(!parsed.contains(&ll));
        assert!(!parsed.contains(&ula));
        assert!(!parsed.contains(&non_global_scope));
    }

    #[test]
    fn peer_lan_locality_dual_nic_default_gateway_ranks_ahead_of_secondary_nic() {
        let en0 = UnixIpv4IfaceEntry {
            name: "en0".to_owned(),
            ip: Ipv4Addr::new(192, 168, 1, 10),
            mask: Ipv4Addr::new(255, 255, 255, 0),
            if_idx: Some(4),
            is_p2p: false,
        };
        let en1 = UnixIpv4IfaceEntry {
            name: "en1".to_owned(),
            ip: Ipv4Addr::new(192, 168, 1, 20),
            mask: Ipv4Addr::new(255, 255, 255, 0),
            if_idx: Some(15),
            is_p2p: false,
        };
        let gw_en1 = DefaultIpv4GatewayHint {
            if_idx: Some(15),
            if_name: Some("en1".to_owned()),
            gateway_ip: Some(Ipv4Addr::new(192, 168, 1, 1)),
        };
        assert!(!unix_iface_matches_default_gateway(&en0, Some(&gw_en1)));
        assert!(unix_iface_matches_default_gateway(&en1, Some(&gw_en1)));
        assert!(
            unix_physical_lan_iface_rank(&en1, Some(&gw_en1))
                < unix_physical_lan_iface_rank(&en0, Some(&gw_en1))
        );

        // Linux /proc/net/route parser skips tun0 & /1 split routes and picks lowest-metric default NIC.
        let proc_route = "\
Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n\
tun0\t00000000\t010012C6\t0003\t0\t0\t10\t00000000\t0\t0\t0\n\
tun0\t00000000\t010012C6\t0003\t0\t0\t5\t00000080\t0\t0\t0\n\
eth0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n\
wlan0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n";
        let linux_hint = parse_linux_proc_net_route_default_v4(proc_route, |name| match name {
            "eth0" => Some(2),
            "wlan0" => Some(3),
            _ => None,
        })
        .expect("expected wlan0 default gateway");
        assert_eq!(linux_hint.if_name.as_deref(), Some("wlan0"));
        assert_eq!(linux_hint.if_idx, Some(3));

        // macOS PF_ROUTE parser rejects /1 split routes & utun, prefers unscoped physical over RTF_IFSCOPE.
        let build_rt_msg = |rtm_index: u16, rtm_flags: i32, gw: [u8; 4], mask: &[u8]| -> Vec<u8> {
            let dst_sa = [16u8, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            let gw_sa = [16u8, 2, 0, 0, gw[0], gw[1], gw[2], gw[3], 0, 0, 0, 0, 0, 0, 0, 0];
            let mask_step = if mask.is_empty() {
                4
            } else {
                (mask.len() + 3) & !3
            };
            let msglen = 92 + dst_sa.len() + gw_sa.len() + mask_step;
            let mut m = vec![0u8; msglen];
            m[0..2].copy_from_slice(&(msglen as u16).to_ne_bytes());
            m[2] = 5;
            m[4..6].copy_from_slice(&rtm_index.to_ne_bytes());
            m[8..12].copy_from_slice(&rtm_flags.to_ne_bytes());
            m[12..16].copy_from_slice(&(0x1i32 | 0x2 | 0x4).to_ne_bytes());
            m[92..108].copy_from_slice(&dst_sa);
            m[108..124].copy_from_slice(&gw_sa);
            m[124..124 + mask.len()].copy_from_slice(mask);
            m
        };
        let mut pf_buf = Vec::new();
        // 1) utun4 unscoped 0.0.0.0/0 (ignored because utun4 is TUN)
        pf_buf.extend_from_slice(&build_rt_msg(21, 0x3, [198, 18, 0, 1], &[0u8, 0, 0, 0]));
        // 2) en0 0.0.0.0/1 split route (`sa_len = 5`, `[4] = 0x80` -> rejected!)
        pf_buf.extend_from_slice(&build_rt_msg(4, 0x3, [192, 168, 1, 1], &[5u8, 2, 0, 0, 0x80]));
        // 3) en0 RTF_IFSCOPE (`0x1000003`) 0.0.0.0/0
        pf_buf.extend_from_slice(&build_rt_msg(4, 0x0100_0003, [192, 168, 1, 1], &[0u8, 0, 0, 0]));
        // 4) en1 unscoped (`0x3`) 0.0.0.0/0 -> MUST win over RTF_IFSCOPE en0!
        pf_buf.extend_from_slice(&build_rt_msg(15, 0x3, [192, 168, 1, 1], &[0u8, 0, 0, 0]));

        let mac_hint = parse_macos_pf_route_default_v4_buf(&pf_buf, |idx| match idx {
            4 => Some("en0".to_owned()),
            15 => Some("en1".to_owned()),
            21 => Some("utun4".to_owned()),
            _ => None,
        })
        .expect("expected en1 primary default route");
        assert_eq!(mac_hint.if_idx, Some(15));
        assert_eq!(mac_hint.if_name.as_deref(), Some("en1"));
        assert_eq!(mac_hint.gateway_ip, Some(Ipv4Addr::new(192, 168, 1, 1)));

        // Fast physical local-IPv4 -> ifindex lookup rejects loopback, Fake-IP, and CGNAT.
        assert_eq!(
            find_local_physical_iface_index_for_local_v4(Ipv4Addr::LOCALHOST),
            None
        );
        assert_eq!(
            find_local_physical_iface_index_for_local_v4(Ipv4Addr::new(198, 18, 0, 1)),
            None
        );
        assert_eq!(
            find_local_physical_iface_index_for_local_v4(Ipv4Addr::new(100, 64, 0, 5)),
            None
        );
    }
}
