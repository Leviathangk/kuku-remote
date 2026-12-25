//! Process-wide runtime configuration for custom bidirectional P2P ports, external WAN
//! host/port advertisement, local UPnP opt-in, Force Relay routing, and anti-QoS TCP/WSS
//! transport preferences.
//!
//! Zero-Tauri-dependency store readable in `0ms` from `cloud.rs`, `portmap.rs`, `udp_fast.rs`,
//! `udp_stream.rs`, `ws.rs`, `client.rs`, and `server.rs`.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{OnceLock, RwLock};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConnectionRouteMode {
    #[default]
    P2pFirst,
    ForceRelay,
}

impl ConnectionRouteMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "force_relay" | "relay_only" | "relay" => Self::ForceRelay,
            _ => Self::P2pFirst,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::P2pFirst => "p2p_first",
            Self::ForceRelay => "force_relay",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RelayTransportMode {
    #[default]
    Auto,
    TcpWsOnly,
}

impl RelayTransportMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "tcp_ws_only" | "tcp_only" | "wss_only" | "tcp_wss" => Self::TcpWsOnly,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::TcpWsOnly => "tcp_ws_only",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalNetworkTransportConfig {
    /// Custom local TCP + UDP KRP listen port (`0` = default `17582`).
    pub custom_p2p_port: u16,
    /// Optional manually forwarded external WAN IP or DDNS hostname.
    pub external_wan_host: Option<String>,
    /// Optional external forwarded port (`0` = same as bound `krp_port`).
    pub external_wan_port: u16,
    /// User-controlled opt-in for UPnP-IGD / NAT-PMP / PCP router port mapping.
    pub enable_local_upnp: bool,
    /// Global connection route preference (`p2p_first` default vs `force_relay`).
    pub connection_route_mode: ConnectionRouteMode,
    /// Relay transport preference (`auto` vs `tcp_ws_only` anti-QoS).
    pub relay_transport_mode: RelayTransportMode,
    /// Skip `IP_TOS = 0x88` (DSCP AF41) marking when ISPs throttle non-default TOS traffic.
    pub relay_disable_dscp: bool,
    /// Controller's preferred bulk-media cipher tier on physical LAN & Direct P2P links
    /// (`Weak` default; relays always enforce `Full`).
    pub direct_encryption_mode: kuku_proto::DirectCipherMode,
    /// Scheme B safeguard: when `false` (default), `DirectCipherMode::None` only applies on LAN
    /// (`Lan`/`RoutedLan`), while public WAN P2P automatically floors at `DirectCipherMode::Weak`.
    pub allow_wan_p2p_unencrypted: bool,
    /// Controlled host's minimum direct encryption floor (`None` default; `Weak` forbids unencrypted
    /// direct sessions; `Full` requires full AEAD even on LAN/P2P).
    pub host_min_direct_encryption_mode: kuku_proto::DirectCipherMode,
}

impl Default for LocalNetworkTransportConfig {
    fn default() -> Self {
        Self {
            custom_p2p_port: 0,
            external_wan_host: None,
            external_wan_port: 0,
            enable_local_upnp: true,
            connection_route_mode: ConnectionRouteMode::default(),
            relay_transport_mode: RelayTransportMode::default(),
            relay_disable_dscp: false,
            direct_encryption_mode: kuku_proto::DirectCipherMode::Weak,
            allow_wan_p2p_unencrypted: false,
            host_min_direct_encryption_mode: kuku_proto::DirectCipherMode::None,
        }
    }
}

static CONFIG_SLOT: OnceLock<RwLock<LocalNetworkTransportConfig>> = OnceLock::new();

fn slot() -> &'static RwLock<LocalNetworkTransportConfig> {
    CONFIG_SLOT.get_or_init(|| RwLock::new(LocalNetworkTransportConfig::default()))
}

pub fn snapshot() -> LocalNetworkTransportConfig {
    slot().read().map(|g| g.clone()).unwrap_or_default()
}

pub fn sanitize_custom_p2p_port(port: u16) -> u16 {
    if port == 0 {
        0
    } else if port >= 1024 {
        port
    } else {
        0
    }
}

pub fn sanitize_external_wan_host(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() || trimmed.len() > 253 {
        return None;
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '/' || c == '\\' || c == '@' || c == '?')
    {
        return None;
    }
    Some(trimmed.to_owned())
}

pub fn apply_p2p_port_config(
    custom_p2p_port: u16,
    external_wan_host: Option<&str>,
    external_wan_port: u16,
    enable_local_upnp: bool,
) -> LocalNetworkTransportConfig {
    if let Ok(mut g) = slot().write() {
        g.custom_p2p_port = sanitize_custom_p2p_port(custom_p2p_port);
        g.external_wan_host = sanitize_external_wan_host(external_wan_host);
        g.external_wan_port = external_wan_port;
        g.enable_local_upnp = enable_local_upnp;
        return g.clone();
    }
    LocalNetworkTransportConfig::default()
}

pub fn apply_transport_prefs(
    connection_route_mode: Option<&str>,
    relay_transport_mode: Option<&str>,
    relay_disable_dscp: Option<bool>,
) -> LocalNetworkTransportConfig {
    if let Ok(mut g) = slot().write() {
        if let Some(m) = connection_route_mode {
            g.connection_route_mode = ConnectionRouteMode::parse(m);
        }
        if let Some(t) = relay_transport_mode {
            g.relay_transport_mode = RelayTransportMode::parse(t);
        }
        if let Some(d) = relay_disable_dscp {
            g.relay_disable_dscp = d;
        }
        return g.clone();
    }
    LocalNetworkTransportConfig::default()
}

pub fn effective_krp_port() -> u16 {
    let p = snapshot().custom_p2p_port;
    if p >= 1024 {
        p
    } else {
        kuku_proto::DEFAULT_KRP_PORT
    }
}

pub fn is_local_upnp_enabled() -> bool {
    snapshot().enable_local_upnp
}

pub fn has_manual_or_upnp_mapping() -> bool {
    let cfg = snapshot();
    cfg.custom_p2p_port >= 1024
        || cfg.external_wan_host.is_some()
        || cfg.external_wan_port > 0
        || cfg.enable_local_upnp
}

pub fn active_connection_route_mode() -> ConnectionRouteMode {
    snapshot().connection_route_mode
}

pub fn active_relay_transport_mode() -> RelayTransportMode {
    snapshot().relay_transport_mode
}

pub fn is_relay_dscp_disabled() -> bool {
    snapshot().relay_disable_dscp
}

pub fn apply_direct_encryption_prefs(
    direct_encryption_mode: Option<&str>,
    allow_wan_p2p_unencrypted: Option<bool>,
    host_min_direct_encryption_mode: Option<&str>,
) -> LocalNetworkTransportConfig {
    if let Ok(mut g) = slot().write() {
        if let Some(m) = direct_encryption_mode {
            g.direct_encryption_mode = kuku_proto::DirectCipherMode::parse_pref(m);
        }
        if let Some(allow_wan) = allow_wan_p2p_unencrypted {
            g.allow_wan_p2p_unencrypted = allow_wan;
        }
        if let Some(floor) = host_min_direct_encryption_mode {
            g.host_min_direct_encryption_mode =
                kuku_proto::DirectCipherMode::parse_min_floor(floor);
        }
        return g.clone();
    }
    LocalNetworkTransportConfig::default()
}

pub fn active_direct_encryption_mode() -> kuku_proto::DirectCipherMode {
    snapshot().direct_encryption_mode
}

pub fn is_wan_p2p_unencrypted_allowed() -> bool {
    snapshot().allow_wan_p2p_unencrypted
}

pub fn active_host_min_direct_encryption_mode() -> kuku_proto::DirectCipherMode {
    snapshot().host_min_direct_encryption_mode
}

/// Formats both TCP (`ip:port`) and UDP (`udp://ip:port`) candidates for a manually forwarded
/// external host/IP and port.
pub fn format_manual_wan_addrs(host: IpAddr, port: u16) -> Vec<String> {
    if port == 0 {
        return Vec::new();
    }
    if let IpAddr::V4(v4) = host
        && !crate::portmap::is_routable_wan_ipv4(v4)
    {
        return Vec::new();
    }
    if let IpAddr::V6(v6) = host
        && !crate::discovery::is_global_unicast_ipv6(v6)
    {
        return Vec::new();
    }
    let tcp = SocketAddr::new(host, port).to_string();
    let udp = format!("udp://{tcp}");
    vec![tcp, udp]
}

/// Resolves any configured manual WAN host (or falls back to `discovered_pub_v4` when only
/// `external_wan_port` or `custom_p2p_port` is configured) into routable TCP + UDP P2P endpoints.
pub async fn resolve_manual_wan_advertised_addrs(
    bound_port: u16,
    discovered_pub_v4: Option<Ipv4Addr>,
) -> Vec<String> {
    let cfg = snapshot();
    let effective_ext_port = if cfg.external_wan_port > 0 {
        cfg.external_wan_port
    } else if cfg.custom_p2p_port >= 1024 {
        if bound_port > 0 {
            bound_port
        } else {
            cfg.custom_p2p_port
        }
    } else {
        0
    };
    let Some(host_str) = cfg.external_wan_host.as_deref() else {
        if effective_ext_port == 0 {
            return Vec::new();
        }
        return discovered_pub_v4
            .map(|ip| format_manual_wan_addrs(IpAddr::V4(ip), effective_ext_port))
            .unwrap_or_default();
    };

    let target_port = if effective_ext_port > 0 {
        effective_ext_port
    } else if bound_port > 0 {
        bound_port
    } else {
        kuku_proto::DEFAULT_KRP_PORT
    };

    if let Ok(ip) = host_str.parse::<IpAddr>() {
        return format_manual_wan_addrs(ip, target_port);
    }

    // DDNS hostname: resolve with a short bounded timeout so signaling never stalls.
    let lookup_target = format!("{host_str}:{target_port}");
    let mut out = Vec::new();
    if let Ok(Ok(addrs)) =
        tokio::time::timeout(Duration::from_millis(350), tokio::net::lookup_host(lookup_target))
            .await
    {
        for sa in addrs {
            for cand in format_manual_wan_addrs(sa.ip(), target_port) {
                if !out.contains(&cand) {
                    out.push(cand);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_and_relay_transport_parsers_are_safe() {
        assert_eq!(ConnectionRouteMode::parse("force_relay"), ConnectionRouteMode::ForceRelay);
        assert_eq!(ConnectionRouteMode::parse("p2p_first"), ConnectionRouteMode::P2pFirst);
        assert_eq!(ConnectionRouteMode::parse("anything"), ConnectionRouteMode::P2pFirst);

        assert_eq!(RelayTransportMode::parse("tcp_ws_only"), RelayTransportMode::TcpWsOnly);
        assert_eq!(RelayTransportMode::parse("auto"), RelayTransportMode::Auto);
        assert_eq!(RelayTransportMode::parse("weird"), RelayTransportMode::Auto);

        let def = LocalNetworkTransportConfig::default();
        assert!(def.enable_local_upnp);
        assert_eq!(def.direct_encryption_mode, kuku_proto::DirectCipherMode::Weak);
        assert!(!def.allow_wan_p2p_unencrypted);
        assert_eq!(
            def.host_min_direct_encryption_mode,
            kuku_proto::DirectCipherMode::None
        );
    }

    #[test]
    fn sanitize_rejects_privileged_ports_and_formats_wan_candidates() {
        assert_eq!(sanitize_custom_p2p_port(80), 0);
        assert_eq!(sanitize_custom_p2p_port(0), 0);
        assert_eq!(sanitize_custom_p2p_port(27582), 27582);

        assert_eq!(sanitize_external_wan_host(Some("  ddns.example.com  ")).as_deref(), Some("ddns.example.com"));
        assert_eq!(sanitize_external_wan_host(Some("bad host/path")), None);

        // Private RFC1918 must not be advertised as WAN
        assert!(format_manual_wan_addrs(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 2)), 27582).is_empty());
        assert_eq!(
            format_manual_wan_addrs(IpAddr::V4(Ipv4Addr::new(1, 2, 3, 4)), 27582),
            vec!["1.2.3.4:27582".to_owned(), "udp://1.2.3.4:27582".to_owned()]
        );
    }
}
