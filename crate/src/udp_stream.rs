//! NAT-Traversed Reliable Ordered UDP Stream (`udp://host:port`, `WsStream::Udp`) + Shared-Socket
//! Demultiplexer (`ClientUdpSocketMux` & `HostUdpStreamAcceptor`).
//!
//! Enables 100% Direct P2P `KuKu Remote` sessions (KRP handshake, mandatory X25519 + ChaCha20-Poly1305
//! E2EE, RPCs, Terminal, MCP, AND zero-HOL `KRP-UDP` 144Hz H.264/HEVC video) across consumer/mobile
//! NAT routers that drop inbound TCP `SYN` while permitting UDP Cone / Port-Stride hole-punching!

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use rand::RngCore;
use ring::digest::{SHA256, digest};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::UdpSocket;
use tokio::sync::{Notify, mpsc};

use crate::udp_fast::{KRP_UDP_CLEAR_MAGIC, KRP_UDP_MAGIC, KRP_UDP_WEAK_MAGIC};

pub const UDP_PKT_STREAM_SYN: u8 = 0x10;
pub const UDP_PKT_STREAM_SYN_ACK: u8 = 0x11;
pub const UDP_PKT_STREAM_DATA: u8 = 0x12;
pub const UDP_PKT_STREAM_ACK: u8 = 0x13;
pub const UDP_PKT_STREAM_FIN: u8 = 0x14;
pub const UDP_PKT_HOLE_PUNCH: u8 = 0x15;

const DIR_C2H: u8 = 0;
const DIR_H2C: u8 = 1;

const SYN_WIRE_LEN: usize = 28;
const DATA_HDR_LEN: usize = 24;
const FIN_WIRE_LEN: usize = 16;
const MAX_SEG_PAYLOAD: usize = 960;
const MAX_INBOUND_SEG_PAYLOAD: usize = 1920; // >= 1080B legacy v0.1.8.0081 segments
const MAX_IN_FLIGHT_SEGS: usize = 256;
const MAX_BURST_SEGS_PER_STEP: usize = 16;
const BURST_PACE_INTERVAL: Duration = Duration::from_millis(1);
const MAX_TX_BUF_BYTES: usize = 1024 * 1024;
const MAX_RX_BUF_BYTES: usize = 4 * 1024 * 1024;
const MAX_OOO_SEGS: usize = 256;
const MAX_HOST_UDP_STREAMS: usize = 64;
pub const HOLE_PUNCH_WIRE_LEN: usize = 20;
const IDLE_DEAD_TIMEOUT: Duration = Duration::from_secs(35);
const UNACKED_ABORT_TIMEOUT: Duration = Duration::from_secs(10);

/// RFC 6298-style RTT / RTO estimator for [`UdpReliableStream`] so 38ms+ multi-NIC LANs or
/// WAN/cellular links never collapse into premature `32ms` retransmission storms.
#[derive(Debug, Clone, Copy, Default)]
struct UdpStreamRttEstimator {
    srtt_ms: Option<f64>,
    rttvar_ms: f64,
}

impl UdpStreamRttEstimator {
    fn observe_sample_ms(&mut self, rtt_ms: f64) {
        if !rtt_ms.is_finite() || rtt_ms <= 0.0 {
            return;
        }
        let sample = rtt_ms.clamp(1.0, 2_000.0);
        match self.srtt_ms {
            None => {
                self.srtt_ms = Some(sample);
                self.rttvar_ms = sample * 0.5;
            }
            Some(prev_srtt) => {
                let err = (prev_srtt - sample).abs();
                self.rttvar_ms = 0.75 * self.rttvar_ms + 0.25 * err;
                self.srtt_ms = Some(0.875 * prev_srtt + 0.125 * sample);
            }
        }
    }

    fn base_rto_ms(&self) -> u64 {
        match self.srtt_ms {
            None => 64,
            Some(srtt) => {
                let rto_f = (srtt + 4.0 * self.rttvar_ms).max(srtt * 2.0);
                (rto_f.round() as u64).clamp(50, 500)
            }
        }
    }

    fn rto_ms(&self, retries: u8) -> u64 {
        let shift = u32::from(retries.min(3));
        (self.base_rto_ms() << shift).min(1_000)
    }
}

#[inline]
fn seq_lt(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) < 0
}

#[inline]
fn seq_le(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) <= 0
}

#[inline]
pub fn is_udp_stream_packet_kind(kind: u8) -> bool {
    matches!(
        kind,
        UDP_PKT_STREAM_SYN
            | UDP_PKT_STREAM_SYN_ACK
            | UDP_PKT_STREAM_DATA
            | UDP_PKT_STREAM_ACK
            | UDP_PKT_STREAM_FIN
            | UDP_PKT_HOLE_PUNCH
    )
}

/// Returns `true` when `src` belongs to the same peer identity as `current` for mid-session UDP
/// roaming: exact canonical IP match, OR same global unicast IPv6 `/64` prefix (RFC 4941 privacy
/// address rotation without permitting cross-network hijacking).
pub fn is_roaming_peer_ip_allowed(current: std::net::IpAddr, src: std::net::IpAddr) -> bool {
    if src.is_unspecified() || src.is_multicast() {
        return false;
    }
    let cur = current.to_canonical();
    let cand = src.to_canonical();
    if cur == cand {
        return true;
    }
    if let (std::net::IpAddr::V6(cur_v6), std::net::IpAddr::V6(cand_v6)) = (cur, cand)
        && crate::discovery::is_global_unicast_ipv6(cur_v6)
        && crate::discovery::is_global_unicast_ipv6(cand_v6)
        && cur_v6.octets()[..8] == cand_v6.octets()[..8]
    {
        return true;
    }
    false
}

/// Security gate for mid-session UDP port/address roaming on an unconnected `UdpReliableStream`.
/// Only allows roaming to `src` when the inbound datagram passed session framing/direction/`conn_id`
/// and in-window authentication, targets an unprivileged port (`>= 1024`), and matches the peer's
/// canonical IP (or same global unicast IPv6 `/64` prefix).
pub fn should_update_stream_peer_addr(
    current: SocketAddr,
    src: SocketAddr,
    authed: bool,
) -> bool {
    authed && src.port() >= 1024 && is_roaming_peer_ip_allowed(current.ip(), src.ip())
}

/// Builds a 20-byte `UDP_PKT_HOLE_PUNCH` datagram (`[b'K', b'U', 0x15, 0, nonce(8B), token(8B)]`)
/// sent from `HostUdpMux` or controller punch sockets to open stateful NAT firewall pinholes.
pub fn build_hole_punch_probe(nonce: u64) -> [u8; 20] {
    build_hole_punch_probe_with_token(nonce, 0)
}

/// Builds a 20-byte session-authenticated `UDP_PKT_HOLE_PUNCH` datagram with an 8-byte
/// `punch_token` in bytes `[12..20]` (`0` for legacy unauthenticated probes).
pub fn build_hole_punch_probe_with_token(nonce: u64, punch_token: u64) -> [u8; 20] {
    let mut pkt = [0u8; 20];
    pkt[0..2].copy_from_slice(&KRP_UDP_MAGIC);
    pkt[2] = UDP_PKT_HOLE_PUNCH;
    pkt[3] = 0;
    pkt[4..12].copy_from_slice(&nonce.to_le_bytes());
    pkt[12..20].copy_from_slice(&punch_token.to_le_bytes());
    pkt
}

/// Extracts the 8-byte `punch_token` (`[12..20]`) from a `UDP_PKT_HOLE_PUNCH` (`0x15`) datagram.
#[inline]
pub fn parse_hole_punch_probe_token(pkt: &[u8]) -> Option<u64> {
    if pkt.len() >= HOLE_PUNCH_WIRE_LEN
        && pkt.get(0..2) == Some(&KRP_UDP_MAGIC)
        && pkt.get(2).copied() == Some(UDP_PKT_HOLE_PUNCH)
    {
        let raw: [u8; 8] = pkt.get(12..20)?.try_into().ok()?;
        Some(u64::from_le_bytes(raw))
    } else {
        None
    }
}

/// Ephemeral pool of pre-punched controller UDP sockets keyed by peer `SocketAddr` (`TTL = 12s`).
/// When `cloud.rs` punches a NAT pinhole from `ctrl_punch_sock` towards `host_pub_ip:host_pub_port`
/// and then `KrpRemoteClient::connect("udp://host_pub_ip:host_pub_port")` dials, it claims that
/// exact `ctrl_punch_sock` so Port-Restricted / Symmetric NAT pinholes match 100% of the 4-tuple!
#[allow(clippy::type_complexity)]
static PUNCHED_CLIENT_SOCKETS: OnceLock<
    Mutex<Vec<(SocketAddr, Arc<UdpSocket>, Option<u64>, Instant)>>,
> = OnceLock::new();

pub fn stash_punched_client_socket(peer: SocketAddr, sock: Arc<UdpSocket>) {
    stash_punched_client_socket_with_token(peer, sock, None);
}

pub fn stash_punched_client_socket_with_token(
    peer: SocketAddr,
    sock: Arc<UdpSocket>,
    punch_token: Option<u64>,
) {
    let pool = PUNCHED_CLIENT_SOCKETS.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut g) = pool.lock() {
        g.retain(|(p, _, _, ts)| *p != peer && ts.elapsed() < Duration::from_secs(12));
        if g.len() >= 64 {
            g.remove(0);
        }
        g.push((peer, sock, punch_token, Instant::now()));
    }
}

/// Ephemeral host NAT port-stride cache keyed by peer IP (`TTL = 12s`), so `ws.rs`
/// can invoke `connect_udp_reliable_stream_with_nat_stride` with the exact stride
/// announced in `PunchHoleReady` without altering `client_ws_connect` signatures.
static PENDING_PEER_NAT_STRIDES: OnceLock<Mutex<Vec<(std::net::IpAddr, i16, Instant)>>> =
    OnceLock::new();

pub(crate) fn record_peer_nat_stride(ip: std::net::IpAddr, stride: i16) {
    if stride == 0 || stride.unsigned_abs() > 64 {
        return;
    }
    if !matches!(ip, std::net::IpAddr::V4(v4) if crate::ws::is_public_unicast_ipv4(v4)) {
        return;
    }
    let pool = PENDING_PEER_NAT_STRIDES.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut g) = pool.lock() {
        g.retain(|(p, _, ts)| *p != ip && ts.elapsed() < Duration::from_secs(12));
        if g.len() >= 64 {
            g.remove(0);
        }
        g.push((ip, stride, Instant::now()));
    }
}

pub(crate) fn lookup_peer_nat_stride(ip: std::net::IpAddr) -> Option<i16> {
    if !matches!(ip, std::net::IpAddr::V4(v4) if crate::ws::is_public_unicast_ipv4(v4)) {
        return None;
    }
    let pool = PENDING_PEER_NAT_STRIDES.get()?;
    let mut g = pool.lock().ok()?;
    g.retain(|(_, _, ts)| ts.elapsed() < Duration::from_secs(12));
    g.iter().rev().find(|(p, _, _)| *p == ip).map(|(_, s, _)| *s)
}

pub fn take_punched_client_socket(peer: SocketAddr) -> Option<Arc<UdpSocket>> {
    take_punched_client_socket_with_token(peer).map(|(sock, _)| sock)
}

pub fn take_punched_client_socket_with_token(
    peer: SocketAddr,
) -> Option<(Arc<UdpSocket>, Option<u64>)> {
    let (sock, tok, _) = take_punched_client_socket_with_siblings(peer)?;
    Some((sock, tok))
}

/// Takes the pre-punched socket for `peer` along with any distinct simultaneous `punch_ready`
/// sibling targets sharing the exact same `Arc<UdpSocket>` so the caller probes all sibling
/// targets over the punched 4-tuple without letting a secondary dialer lose the NAT pinhole.
pub(crate) fn take_punched_client_socket_with_siblings(
    peer: SocketAddr,
) -> Option<(Arc<UdpSocket>, Option<u64>, Vec<SocketAddr>)> {
    let pool = PUNCHED_CLIENT_SOCKETS.get()?;
    let mut g = pool.lock().ok()?;
    g.retain(|(_, _, _, ts)| ts.elapsed() < Duration::from_secs(12));
    let pos = g
        .iter()
        .position(|(p, _, _, _)| *p == peer)
        .or_else(|| g.iter().position(|(p, _, _, _)| p.ip() == peer.ip()))?;
    let (_, taken, tok, _) = g.remove(pos);
    let mut siblings: Vec<SocketAddr> = Vec::new();
    // Collect distinct sibling endpoints that share `taken` (prioritizing non-neighbor targets
    // outside `peer.port() ± 2`) before clearing `taken` entries from the pool so two tasks
    // never race on `recv_from`/`connect` of the same underlying kernel UDP socket.
    for (p, s, _, _) in g.iter() {
        if Arc::ptr_eq(s, &taken)
            && *p != peer
            && !(p.ip() == peer.ip() && (i32::from(p.port()) - i32::from(peer.port())).abs() <= 2)
            && !siblings.contains(p)
        {
            siblings.push(*p);
            if siblings.len() >= 32 {
                break;
            }
        }
    }
    g.retain(|(_, s, _, _)| !Arc::ptr_eq(s, &taken));
    Some((taken, tok, siblings))
}

#[allow(clippy::type_complexity)]
static PUNCHED_MUX_CLIENTS: OnceLock<
    Mutex<Vec<(SocketAddr, Arc<crate::udp_fast::HostUdpMux>, Option<u64>, Instant)>>,
> = OnceLock::new();

pub fn stash_punched_mux_client(
    peer: SocketAddr,
    mux: Arc<crate::udp_fast::HostUdpMux>,
    punch_token: Option<u64>,
) {
    let pool = PUNCHED_MUX_CLIENTS.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut g) = pool.lock() {
        g.retain(|(p, _, _, ts)| *p != peer && ts.elapsed() < Duration::from_secs(12));
        if g.len() >= 32 {
            g.remove(0);
        }
        g.push((peer, mux, punch_token, Instant::now()));
    }
}

pub fn take_punched_mux_client(
    peer: SocketAddr,
) -> Option<(Arc<crate::udp_fast::HostUdpMux>, Option<u64>)> {
    let pool = PUNCHED_MUX_CLIENTS.get()?;
    let mut g = pool.lock().ok()?;
    g.retain(|(_, _, _, ts)| ts.elapsed() < Duration::from_secs(12));
    let pos = g
        .iter()
        .position(|(p, _, _, _)| *p == peer)
        .or_else(|| g.iter().position(|(p, _, _, _)| p.ip() == peer.ip()))?;
    let (_, taken, tok, _) = g.remove(pos);
    Some((taken, tok))
}

/// Shared UDP socket demultiplexer for a `udp://` client session: routes `0x10..=0x14` stream
/// packets to `UdpReliableStream` AND `0x01..=0x0B` `KRP-UDP` media/input/probe datagrams to
/// `KrpRemoteClient`'s zero-HOL fast-path over the **exact same NAT-punched UDP 4-tuple**!
pub struct SharedClientUdpTransport {
    pub socket: Arc<UdpSocket>,
    pub peer_addr: SocketAddr,
    peer_addr_state: Arc<RwLock<SocketAddr>>,
    pub is_shared_mux: bool,
    fast_rx: Mutex<Option<mpsc::UnboundedReceiver<Vec<u8>>>>,
}

impl SharedClientUdpTransport {
    pub fn take_fast_rx(&self) -> Option<mpsc::UnboundedReceiver<Vec<u8>>> {
        self.fast_rx.lock().ok()?.take()
    }

    pub fn current_peer_addr(&self) -> SocketAddr {
        self.peer_addr_state
            .read()
            .ok()
            .map(|g| *g)
            .unwrap_or(self.peer_addr)
    }
}

struct StreamIoShared {
    rx_buf: VecDeque<u8>,
    tx_buf: VecDeque<u8>,
    peer_eof: bool,
    local_fin: bool,
    closed: bool,
    error: Option<String>,
    read_waker: Option<Waker>,
    write_waker: Option<Waker>,
}

impl StreamIoShared {
    fn new() -> Self {
        Self {
            rx_buf: VecDeque::with_capacity(16 * 1024),
            tx_buf: VecDeque::with_capacity(16 * 1024),
            peer_eof: false,
            local_fin: false,
            closed: false,
            error: None,
            read_waker: None,
            write_waker: None,
        }
    }

    fn wake_all(&mut self) {
        if let Some(w) = self.read_waker.take() {
            w.wake();
        }
        if let Some(w) = self.write_waker.take() {
            w.wake();
        }
    }
}

/// In-order reliable byte stream multiplexed over a single UDP port (`AsyncRead + AsyncWrite`).
pub struct UdpReliableStream {
    io: Arc<Mutex<StreamIoShared>>,
    driver_wake: Arc<Notify>,
    pub peer_addr: SocketAddr,
    peer_addr_state: Arc<RwLock<SocketAddr>>,
    shared_client_udp: Option<Arc<SharedClientUdpTransport>>,
}

impl UdpReliableStream {
    pub fn shared_client_udp(&self) -> Option<Arc<SharedClientUdpTransport>> {
        self.shared_client_udp.as_ref().map(Arc::clone)
    }

    pub fn current_peer_addr(&self) -> SocketAddr {
        self.peer_addr_state
            .read()
            .ok()
            .map(|g| *g)
            .unwrap_or(self.peer_addr)
    }
}

impl Drop for UdpReliableStream {
    fn drop(&mut self) {
        if let Ok(mut g) = self.io.lock() {
            g.local_fin = true;
            g.closed = true;
        }
        self.driver_wake.notify_waiters();
    }
}

impl AsyncRead for UdpReliableStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let Ok(mut g) = self.io.lock() else {
            return Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, "UDP stream lock poisoned")));
        };
        if !g.rx_buf.is_empty() {
            let n = buf.remaining().min(g.rx_buf.len());
            let (s1, s2) = g.rx_buf.as_slices();
            if n <= s1.len() {
                buf.put_slice(&s1[..n]);
            } else {
                buf.put_slice(s1);
                buf.put_slice(&s2[..n - s1.len()]);
            }
            g.rx_buf.drain(..n);
            return Poll::Ready(Ok(()));
        }
        if let Some(ref msg) = g.error {
            return Poll::Ready(Err(io::Error::new(io::ErrorKind::ConnectionReset, msg.clone())));
        }
        if g.peer_eof || g.closed {
            return Poll::Ready(Ok(()));
        }
        g.read_waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

impl AsyncWrite for UdpReliableStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        if data.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let Ok(mut g) = self.io.lock() else {
            return Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, "UDP stream lock poisoned")));
        };
        if let Some(ref msg) = g.error {
            return Poll::Ready(Err(io::Error::new(io::ErrorKind::ConnectionReset, msg.clone())));
        }
        if g.closed || g.local_fin {
            return Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, "UDP stream closed")));
        }
        if g.tx_buf.len() >= MAX_TX_BUF_BYTES {
            g.write_waker = Some(cx.waker().clone());
            return Poll::Pending;
        }
        let room = (MAX_TX_BUF_BYTES - g.tx_buf.len()).min(data.len());
        g.tx_buf.extend(&data[..room]);
        drop(g);
        self.driver_wake.notify_one();
        Poll::Ready(Ok(room))
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let total_input: usize = bufs.iter().map(|b| b.len()).sum();
        if total_input == 0 {
            return Poll::Ready(Ok(0));
        }
        let Ok(mut g) = self.io.lock() else {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "UDP stream lock poisoned",
            )));
        };
        if let Some(ref msg) = g.error {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                msg.clone(),
            )));
        }
        if g.closed || g.local_fin {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "UDP stream closed",
            )));
        }
        if g.tx_buf.len() >= MAX_TX_BUF_BYTES {
            g.write_waker = Some(cx.waker().clone());
            return Poll::Pending;
        }
        let mut remaining_room = MAX_TX_BUF_BYTES - g.tx_buf.len();
        let mut written = 0usize;
        for slice in bufs {
            if remaining_room == 0 {
                break;
            }
            if slice.is_empty() {
                continue;
            }
            let take = remaining_room.min(slice.len());
            g.tx_buf.extend(&slice[..take]);
            written += take;
            remaining_room -= take;
        }
        drop(g);
        if written > 0 {
            self.driver_wake.notify_one();
        }
        Poll::Ready(Ok(written))
    }

    fn is_write_vectored(&self) -> bool {
        true
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.driver_wake.notify_one();
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Ok(mut g) = self.io.lock() {
            g.local_fin = true;
        }
        self.driver_wake.notify_one();
        Poll::Ready(Ok(()))
    }
}

struct SentSeg {
    seq: u32,
    payload: Vec<u8>,
    first_sent_at: Instant,
    last_sent_at: Instant,
    retries: u8,
    sacked: bool,
    sacked_after_count: u8,
}

#[derive(Debug)]
enum InboundSegEvent {
    Data {
        seq: u32,
        ack: u32,
        sack_bits: u32,
        payload: Vec<u8>,
    },
    Ack {
        ack: u32,
        sack_bits: u32,
    },
    Fin {
        fin_seq: u32,
    },
}

fn encode_syn_packet(conn_id: u64, cookie: Option<&[u8; 12]>) -> [u8; SYN_WIRE_LEN] {
    let mut out = [0u8; SYN_WIRE_LEN];
    out[0..2].copy_from_slice(&KRP_UDP_MAGIC);
    out[2] = UDP_PKT_STREAM_SYN;
    out[3] = DIR_C2H;
    out[4..12].copy_from_slice(&conn_id.to_le_bytes());
    if let Some(c) = cookie {
        out[12] = 12;
        out[16..28].copy_from_slice(c);
    }
    out
}

fn encode_syn_ack_packet(conn_id: u64, established: bool, cookie: &[u8; 12]) -> [u8; SYN_WIRE_LEN] {
    let mut out = [0u8; SYN_WIRE_LEN];
    out[0..2].copy_from_slice(&KRP_UDP_MAGIC);
    out[2] = UDP_PKT_STREAM_SYN_ACK;
    out[3] = DIR_H2C;
    out[4..12].copy_from_slice(&conn_id.to_le_bytes());
    out[12] = if established { 2 } else { 1 };
    out[16..28].copy_from_slice(cookie);
    out
}

fn encode_data_packet(
    dir: u8,
    conn_id: u64,
    seq: u32,
    ack: u32,
    sack_bits: u32,
    payload: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(DATA_HDR_LEN + payload.len());
    out.extend_from_slice(&KRP_UDP_MAGIC);
    out.push(UDP_PKT_STREAM_DATA);
    out.push(dir);
    out.extend_from_slice(&conn_id.to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&ack.to_le_bytes());
    out.extend_from_slice(&sack_bits.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn encode_ack_packet(dir: u8, conn_id: u64, seq: u32, ack: u32, sack_bits: u32) -> [u8; DATA_HDR_LEN] {
    let mut out = [0u8; DATA_HDR_LEN];
    out[0..2].copy_from_slice(&KRP_UDP_MAGIC);
    out[2] = UDP_PKT_STREAM_ACK;
    out[3] = dir;
    out[4..12].copy_from_slice(&conn_id.to_le_bytes());
    out[12..16].copy_from_slice(&seq.to_le_bytes());
    out[16..20].copy_from_slice(&ack.to_le_bytes());
    out[20..24].copy_from_slice(&sack_bits.to_le_bytes());
    out
}

fn encode_fin_packet(dir: u8, conn_id: u64, fin_seq: u32) -> [u8; FIN_WIRE_LEN] {
    let mut out = [0u8; FIN_WIRE_LEN];
    out[0..2].copy_from_slice(&KRP_UDP_MAGIC);
    out[2] = UDP_PKT_STREAM_FIN;
    out[3] = dir;
    out[4..12].copy_from_slice(&conn_id.to_le_bytes());
    out[12..16].copy_from_slice(&fin_seq.to_le_bytes());
    out
}

fn parse_inbound_seg_event(pkt: &[u8], expected_dir: u8, expected_conn_id: u64) -> Option<InboundSegEvent> {
    if pkt.len() < FIN_WIRE_LEN || pkt[0..2] != KRP_UDP_MAGIC || pkt[3] != expected_dir {
        return None;
    }
    let cid = u64::from_le_bytes(pkt[4..12].try_into().ok()?);
    if cid != expected_conn_id {
        return None;
    }
    match pkt[2] {
        UDP_PKT_STREAM_DATA
            if pkt.len() > DATA_HDR_LEN
                && pkt.len() - DATA_HDR_LEN <= MAX_INBOUND_SEG_PAYLOAD =>
        {
            let seq = u32::from_le_bytes(pkt[12..16].try_into().ok()?);
            let ack = u32::from_le_bytes(pkt[16..20].try_into().ok()?);
            let sack_bits = u32::from_le_bytes(pkt[20..24].try_into().ok()?);
            Some(InboundSegEvent::Data {
                seq,
                ack,
                sack_bits,
                payload: pkt[DATA_HDR_LEN..].to_vec(),
            })
        }
        UDP_PKT_STREAM_ACK if pkt.len() >= DATA_HDR_LEN => {
            let ack = u32::from_le_bytes(pkt[16..20].try_into().ok()?);
            let sack_bits = u32::from_le_bytes(pkt[20..24].try_into().ok()?);
            Some(InboundSegEvent::Ack { ack, sack_bits })
        }
        UDP_PKT_STREAM_FIN => {
            let fin_seq = u32::from_le_bytes(pkt[12..16].try_into().ok()?);
            Some(InboundSegEvent::Fin { fin_seq })
        }
        _ => None,
    }
}

fn compute_sack_bits(rcv_nxt: u32, ooo: &BTreeMap<u32, Vec<u8>>) -> u32 {
    let mut bits = 0u32;
    for b in 0..32u32 {
        let target = rcv_nxt.wrapping_add(1 + b);
        if ooo.contains_key(&target) {
            bits |= 1u32 << b;
        }
    }
    bits
}

#[allow(clippy::too_many_arguments)]
fn spawn_stream_driver(
    conn_id: u64,
    outbound_dir: u8,
    sock: Arc<UdpSocket>,
    peer_state: Arc<RwLock<SocketAddr>>,
    route_hook: Option<Arc<dyn Fn(SocketAddr) + Send + Sync>>,
    io: Arc<Mutex<StreamIoShared>>,
    driver_wake: Arc<Notify>,
    mut pkt_rx: mpsc::UnboundedReceiver<(SocketAddr, InboundSegEvent)>,
    on_done: Option<Box<dyn FnOnce() + Send + 'static>>,
) {
    tokio::spawn(async move {
        let mut snd_nxt: u32 = 0;
        let mut rcv_nxt: u32 = 0;
        let mut peer_fin_seq: Option<u32> = None;
        let mut fin_sent = false;
        let mut unacked: VecDeque<SentSeg> = VecDeque::with_capacity(MAX_IN_FLIGHT_SEGS);
        let mut rtt_est = UdpStreamRttEstimator::default();
        let mut ooo: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
        const FAST_RTO_TICK: Duration = Duration::from_millis(20);
        const IDLE_KEEPALIVE_TICK: Duration = Duration::from_millis(5_000);

        let mut last_rx_at = Instant::now();
        let mut last_tx_at = Instant::now();
        let mut dirty_ack = false;
        let mut was_fast_tick = false;
        let mut timer_fired = false;
        let mut next_timer_at = tokio::time::Instant::now() + IDLE_KEEPALIVE_TICK;
        let timer = tokio::time::sleep_until(next_timer_at);
        tokio::pin!(timer);

        let maybe_roam_peer = |peer_st: &RwLock<SocketAddr>, src: SocketAddr, authed: bool| {
            if !authed {
                return;
            }
            let cur = match peer_st.read() {
                Ok(g) => *g,
                Err(_) => return,
            };
            if cur != src
                && should_update_stream_peer_addr(cur, src, true)
                && let Ok(mut g) = peer_st.write()
                && should_update_stream_peer_addr(*g, src, true)
            {
                *g = src;
            }
        };

        let send_raw_async = |bytes: &[u8], peer_st: &RwLock<SocketAddr>| {
            let sock_c = Arc::clone(&sock);
            let dst_opt = peer_st.read().ok().map(|g| *g);
            if let (Some(dst), Some(hook)) = (dst_opt, &route_hook) {
                hook(dst);
            }
            let owned_for_retry = if let Some(dst) = dst_opt {
                match sock_c.try_send_to(bytes, dst) {
                    Ok(_) => None,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => Some(bytes.to_vec()),
                    Err(_) => None,
                }
            } else {
                None
            };
            async move {
                if let (Some(pkt), Some(dst)) = (owned_for_retry, dst_opt) {
                    let _ = sock_c.send_to(&pkt, dst).await;
                }
            }
        };

        let apply_ack = |ack: u32,
                         sack_bits: u32,
                         snd_nxt_cur: u32,
                         unacked: &mut VecDeque<SentSeg>,
                         rtt_est: &mut UdpStreamRttEstimator,
                         rcv_nxt: u32,
                         ooo: &BTreeMap<u32, Vec<u8>>|
         -> Vec<Vec<u8>> {
            let mut fast_rtx = Vec::new();
            // Reject bogus future ACKs beyond `snd_nxt_cur` in RFC 1982 serial space.
            if !seq_le(ack, snd_nxt_cur) {
                return fast_rtx;
            }
            let now_ack = Instant::now();
            while let Some(front) = unacked.front() {
                if seq_lt(front.seq, ack) {
                    if let Some(popped) = unacked.pop_front()
                        && popped.retries == 0
                        && !popped.sacked
                    {
                        let sample_ms =
                            now_ack.saturating_duration_since(popped.first_sent_at).as_secs_f64()
                                * 1000.0;
                        rtt_est.observe_sample_ms(sample_ms);
                    }
                } else {
                    break;
                }
            }
            let mut highest_sacked: Option<u32> = None;
            for seg in unacked.iter_mut() {
                let delta = seg.seq.wrapping_sub(ack);
                if (1..=32).contains(&delta) && (sack_bits & (1u32 << (delta - 1))) != 0 {
                    if !seg.sacked && seg.retries == 0 {
                        let sample_ms =
                            now_ack.saturating_duration_since(seg.first_sent_at).as_secs_f64()
                                * 1000.0;
                        rtt_est.observe_sample_ms(sample_ms);
                    }
                    seg.sacked = true;
                    highest_sacked = Some(match highest_sacked {
                        Some(h) if seq_lt(seg.seq, h) => h,
                        _ => seg.seq,
                    });
                }
            }
            if let Some(hi) = highest_sacked {
                let now = Instant::now();
                for seg in unacked.iter_mut() {
                    if !seg.sacked && seq_lt(seg.seq, hi) {
                        seg.sacked_after_count = seg.sacked_after_count.saturating_add(1);
                        if seg.sacked_after_count >= 2
                            && now.saturating_duration_since(seg.last_sent_at)
                                >= Duration::from_millis(12)
                        {
                            let dgram = encode_data_packet(
                                outbound_dir,
                                conn_id,
                                seg.seq,
                                rcv_nxt,
                                compute_sack_bits(rcv_nxt, ooo),
                                &seg.payload,
                            );
                            fast_rtx.push(dgram);
                            seg.last_sent_at = now;
                            seg.retries = seg.retries.saturating_add(1);
                            seg.sacked_after_count = 0;
                        }
                    }
                }
            }
            fast_rtx
        };

        let mut fail_reason: Option<String> = None;
        let mut next_burst_allowed_at: Option<Instant> = None;
        loop {
            // 1. Drain outbound write buffer into 1280-PMTU-safe 960B segments within window,
            //    pacing every 16 segments by 1ms when more segments remain queued so a 256-segment
            //    window never blasts out back-to-back in a single tight syscall burst.
            let can_send_burst_now =
                next_burst_allowed_at.is_none_or(|deadline| Instant::now() >= deadline);
            let mut batch_dgrams: Vec<Vec<u8>> = Vec::new();
            let mut fin_dgram: Option<[u8; FIN_WIRE_LEN]> = None;
            let mut should_break_closed = false;
            let mut more_tx_window_queued = false;
            {
                let mut woke_writer = false;
                let mut sent_in_step = 0usize;
                if let Ok(mut g) = io.lock() {
                    if can_send_burst_now {
                        while sent_in_step < MAX_BURST_SEGS_PER_STEP
                            && unacked.len() < MAX_IN_FLIGHT_SEGS
                            && !g.tx_buf.is_empty()
                        {
                            let take_n = g.tx_buf.len().min(MAX_SEG_PAYLOAD);
                            let payload: Vec<u8> = g.tx_buf.drain(..take_n).collect();
                            woke_writer = true;
                            sent_in_step += 1;
                            let seq = snd_nxt;
                            snd_nxt = snd_nxt.wrapping_add(1);
                            let now = Instant::now();
                            let sack = compute_sack_bits(rcv_nxt, &ooo);
                            let dgram = encode_data_packet(
                                outbound_dir,
                                conn_id,
                                seq,
                                rcv_nxt,
                                sack,
                                &payload,
                            );
                            batch_dgrams.push(dgram);
                            last_tx_at = now;
                            dirty_ack = false;
                            unacked.push_back(SentSeg {
                                seq,
                                payload,
                                first_sent_at: now,
                                last_sent_at: now,
                                retries: 0,
                                sacked: false,
                                sacked_after_count: 0,
                            });
                        }
                        more_tx_window_queued =
                            unacked.len() < MAX_IN_FLIGHT_SEGS && !g.tx_buf.is_empty();
                    }
                    if woke_writer
                        && let Some(w) = g.write_waker.take()
                    {
                        w.wake();
                    }
                    if g.local_fin && g.tx_buf.is_empty() && unacked.is_empty() && !fin_sent {
                        fin_sent = true;
                        fin_dgram = Some(encode_fin_packet(outbound_dir, conn_id, snd_nxt));
                    }
                    if g.closed && g.tx_buf.is_empty() {
                        if !fin_sent {
                            fin_dgram = Some(encode_fin_packet(outbound_dir, conn_id, snd_nxt));
                        }
                        should_break_closed = true;
                    }
                }
            }
            for dgram in &batch_dgrams {
                send_raw_async(dgram, &peer_state).await;
            }
            if let Some(ref fin_pkt) = fin_dgram {
                send_raw_async(fin_pkt, &peer_state).await;
            }
            if should_break_closed {
                break;
            }
            if can_send_burst_now {
                if batch_dgrams.len() >= MAX_BURST_SEGS_PER_STEP && more_tx_window_queued {
                    next_burst_allowed_at = Some(Instant::now() + BURST_PACE_INTERVAL);
                } else {
                    next_burst_allowed_at = None;
                }
            }

            if dirty_ack {
                dirty_ack = false;
                let sack = compute_sack_bits(rcv_nxt, &ooo);
                let ack_pkt = encode_ack_packet(outbound_dir, conn_id, snd_nxt, rcv_nxt, sack);
                send_raw_async(&ack_pkt, &peer_state).await;
                last_tx_at = Instant::now();
            }

            if fin_sent && unacked.is_empty() && peer_fin_seq.is_some_and(|fs| seq_le(fs, rcv_nxt)) {
                break;
            }

            let now_tok = tokio::time::Instant::now();
            let needs_fast_tick = !unacked.is_empty() || dirty_ack;
            if timer_fired || now_tok >= next_timer_at {
                timer_fired = false;
                let now = Instant::now();
                if now.saturating_duration_since(last_rx_at) >= IDLE_DEAD_TIMEOUT {
                    fail_reason = Some("UDP reliable stream timed out".into());
                    break;
                }
                // Retransmit un-SACKed segments past RTT-adaptive RTO (`(base_rto << retries.min(3)).min(1000)`)
                let mut aborted = false;
                let sack = compute_sack_bits(rcv_nxt, &ooo);
                let mut rto_dgrams: Vec<Vec<u8>> = Vec::new();
                for seg in &mut unacked {
                    if seg.sacked {
                        continue;
                    }
                    if now.saturating_duration_since(seg.first_sent_at) >= UNACKED_ABORT_TIMEOUT {
                        aborted = true;
                        break;
                    }
                    let rto_ms = rtt_est.rto_ms(seg.retries);
                    if now.saturating_duration_since(seg.last_sent_at)
                        >= Duration::from_millis(rto_ms)
                    {
                        let dgram = encode_data_packet(
                            outbound_dir,
                            conn_id,
                            seg.seq,
                            rcv_nxt,
                            sack,
                            &seg.payload,
                        );
                        rto_dgrams.push(dgram);
                        seg.last_sent_at = now;
                        seg.retries = seg.retries.saturating_add(1);
                        last_tx_at = now;
                        if rto_dgrams.len() >= MAX_BURST_SEGS_PER_STEP {
                            break;
                        }
                    }
                }
                for dgram in &rto_dgrams {
                    send_raw_async(dgram, &peer_state).await;
                }
                if aborted {
                    fail_reason = Some("UDP reliable stream retransmit limit exceeded".into());
                    break;
                }
                // Keep NAT pinhole warm every 8s when idle
                if now.saturating_duration_since(last_tx_at) >= Duration::from_secs(8) {
                    let ka = encode_ack_packet(outbound_dir, conn_id, snd_nxt, rcv_nxt, sack);
                    send_raw_async(&ka, &peer_state).await;
                    last_tx_at = now;
                }
                let period = if needs_fast_tick {
                    FAST_RTO_TICK
                } else {
                    IDLE_KEEPALIVE_TICK
                };
                next_timer_at = now_tok + period;
                was_fast_tick = needs_fast_tick;
                timer.as_mut().reset(next_timer_at);
            } else if needs_fast_tick
                && (!was_fast_tick || next_timer_at > now_tok + FAST_RTO_TICK)
            {
                next_timer_at = now_tok + FAST_RTO_TICK;
                was_fast_tick = true;
                timer.as_mut().reset(next_timer_at);
            } else if !needs_fast_tick && was_fast_tick {
                next_timer_at = now_tok + IDLE_KEEPALIVE_TICK;
                was_fast_tick = false;
                timer.as_mut().reset(next_timer_at);
            }

            let burst_pace_rem = next_burst_allowed_at.and_then(|deadline| {
                let now = Instant::now();
                (deadline > now).then(|| deadline.saturating_duration_since(now))
            });
            if burst_pace_rem.is_none() && next_burst_allowed_at.is_some() {
                next_burst_allowed_at = None;
                continue;
            }

            tokio::select! {
                biased;
                ev_opt = pkt_rx.recv() => {
                    let Some((src_peer, ev)) = ev_opt else {
                        break;
                    };
                    last_rx_at = Instant::now();
                    match ev {
                        InboundSegEvent::Ack { ack, sack_bits } => {
                            let ack_ok = seq_le(ack, snd_nxt);
                            maybe_roam_peer(&peer_state, src_peer, ack_ok);
                            let rtx = apply_ack(
                                ack,
                                sack_bits,
                                snd_nxt,
                                &mut unacked,
                                &mut rtt_est,
                                rcv_nxt,
                                &ooo,
                            );
                            for dgram in &rtx {
                                send_raw_async(dgram, &peer_state).await;
                            }
                        }
                        InboundSegEvent::Data { seq, ack, sack_bits, payload } => {
                            let ack_ok = seq_le(ack, snd_nxt);
                            let rtx = apply_ack(
                                ack,
                                sack_bits,
                                snd_nxt,
                                &mut unacked,
                                &mut rtt_est,
                                rcv_nxt,
                                &ooo,
                            );
                            for dgram in &rtx {
                                send_raw_async(dgram, &peer_state).await;
                            }
                            dirty_ack = true;
                            if seq == rcv_nxt {
                                maybe_roam_peer(&peer_state, src_peer, ack_ok);
                                if let Ok(mut g) = io.lock()
                                    && g.rx_buf.len().saturating_add(payload.len()) <= MAX_RX_BUF_BYTES
                                {
                                    rcv_nxt = rcv_nxt.wrapping_add(1);
                                    g.rx_buf.extend(&payload);
                                    while let Some(peek_len) = ooo.get(&rcv_nxt).map(Vec::len) {
                                        if g.rx_buf.len().saturating_add(peek_len) > MAX_RX_BUF_BYTES {
                                            break;
                                        }
                                        if let Some(next_chunk) = ooo.remove(&rcv_nxt) {
                                            g.rx_buf.extend(&next_chunk);
                                            rcv_nxt = rcv_nxt.wrapping_add(1);
                                        }
                                    }
                                    if peer_fin_seq.is_some_and(|fs| seq_le(fs, rcv_nxt)) {
                                        g.peer_eof = true;
                                    }
                                    if let Some(w) = g.read_waker.take() {
                                        w.wake();
                                    }
                                }
                            } else {
                                let ahead = seq.wrapping_sub(rcv_nxt);
                                if (1..=(MAX_OOO_SEGS as u32)).contains(&ahead)
                                    && ooo.len() < MAX_OOO_SEGS
                                {
                                    maybe_roam_peer(&peer_state, src_peer, ack_ok);
                                    ooo.entry(seq).or_insert(payload);
                                }
                            }
                        }
                        InboundSegEvent::Fin { fin_seq } => {
                            peer_fin_seq = Some(fin_seq);
                            dirty_ack = true;
                            if seq_le(fin_seq, rcv_nxt)
                                && let Ok(mut g) = io.lock() {
                                    g.peer_eof = true;
                                    if let Some(w) = g.read_waker.take() {
                                        w.wake();
                                    }
                                }
                        }
                    }
                }
                _ = driver_wake.notified(), if burst_pace_rem.is_none() => {}
                _ = tokio::time::sleep(burst_pace_rem.unwrap_or(BURST_PACE_INTERVAL)), if burst_pace_rem.is_some() => {
                    next_burst_allowed_at = None;
                }
                _ = &mut timer => {
                    timer_fired = true;
                }
            }
        }

        if let Ok(mut g) = io.lock() {
            g.peer_eof = true;
            if let Some(err) = fail_reason {
                g.error = Some(err);
            }
            g.wake_all();
        }
        if let Some(done_cb) = on_done {
            done_cb();
        }
    });
}

struct HostActiveStreamSlot {
    tx: mpsc::UnboundedSender<(SocketAddr, InboundSegEvent)>,
}

/// Extracts the `conn_id` from an inbound `UDP_PKT_STREAM_SYN` segment if valid.
pub fn extract_stream_syn_conn_id(pkt: &[u8]) -> Option<u64> {
    if pkt.len() < SYN_WIRE_LEN
        || pkt[0..2] != KRP_UDP_MAGIC
        || pkt[2] != UDP_PKT_STREAM_SYN
        || pkt[3] != DIR_C2H
    {
        return None;
    }
    let cid_bytes = <[u8; 8]>::try_from(&pkt[4..12]).ok()?;
    let cid = u64::from_le_bytes(cid_bytes);
    if cid == 0 { None } else { Some(cid) }
}

/// Host-side stateless-cookie-guarded `UdpReliableStream` acceptor attached to `HostUdpMux`.
pub struct HostUdpStreamAcceptor {
    cookie_secret: [u8; 32],
    streams: Arc<Mutex<HashMap<u64, HostActiveStreamSlot>>>,
    accept_tx: mpsc::Sender<(UdpReliableStream, SocketAddr)>,
    route_hook: Option<Arc<dyn Fn(SocketAddr) + Send + Sync>>,
}

impl HostUdpStreamAcceptor {
    pub fn is_stream_active(&self, conn_id: u64) -> bool {
        self.streams
            .lock()
            .ok()
            .is_some_and(|m| m.contains_key(&conn_id))
    }

    pub fn new() -> (Arc<Self>, mpsc::Receiver<(UdpReliableStream, SocketAddr)>) {
        Self::new_with_route_hook(None)
    }

    pub fn new_with_route_hook(
        route_hook: Option<Arc<dyn Fn(SocketAddr) + Send + Sync>>,
    ) -> (Arc<Self>, mpsc::Receiver<(UdpReliableStream, SocketAddr)>) {
        let mut secret = [0u8; 32];
        rand::rng().fill_bytes(&mut secret);
        let (accept_tx, accept_rx) = mpsc::channel(64);
        (
            Arc::new(Self {
                cookie_secret: secret,
                streams: Arc::new(Mutex::new(HashMap::new())),
                accept_tx,
                route_hook,
            }),
            accept_rx,
        )
    }

    fn compute_syn_cookie(&self, peer: SocketAddr, conn_id: u64) -> [u8; 12] {
        let mut msg = Vec::with_capacity(64);
        msg.extend_from_slice(&self.cookie_secret);
        msg.extend_from_slice(&conn_id.to_le_bytes());
        msg.extend_from_slice(&peer.port().to_le_bytes());
        match peer.ip() {
            std::net::IpAddr::V4(v4) => msg.extend_from_slice(&v4.octets()),
            std::net::IpAddr::V6(v6) => msg.extend_from_slice(&v6.octets()),
        }
        let d = digest(&SHA256, &msg);
        d.as_ref()[0..12].try_into().unwrap()
    }

    pub fn handle_datagram(self: &Arc<Self>, pkt: &[u8], peer: SocketAddr, rx_sock: &Arc<UdpSocket>) {
        self.handle_datagram_with_options(pkt, peer, rx_sock, true);
    }

    pub fn handle_datagram_with_options(
        self: &Arc<Self>,
        pkt: &[u8],
        peer: SocketAddr,
        rx_sock: &Arc<UdpSocket>,
        run_route_hook: bool,
    ) {
        if pkt.len() < FIN_WIRE_LEN || pkt[0..2] != KRP_UDP_MAGIC {
            return;
        }
        let kind = pkt[2];
        if kind == UDP_PKT_HOLE_PUNCH {
            return;
        }
        if kind == UDP_PKT_STREAM_SYN {
            if pkt.len() < SYN_WIRE_LEN || pkt[3] != DIR_C2H {
                return;
            }
            let Ok(cid_bytes) = <[u8; 8]>::try_from(&pkt[4..12]) else {
                return;
            };
            let conn_id = u64::from_le_bytes(cid_bytes);
            if conn_id == 0 {
                return;
            }
            let expected_cookie = self.compute_syn_cookie(peer, conn_id);
            let cookie_len = pkt[12] as usize;
            if cookie_len != 12 || pkt[16..28] != expected_cookie {
                let challenge = encode_syn_ack_packet(conn_id, false, &expected_cookie);
                if run_route_hook
                    && let Some(ref hook) = self.route_hook
                {
                    hook(peer);
                }
                let _ = rx_sock.try_send_to(&challenge, peer);
                return;
            }
            // Verified stateless SYN cookie! Check if already established (retransmitted SYN-with-cookie)
            let already = self
                .streams
                .lock()
                .ok()
                .is_some_and(|m| m.contains_key(&conn_id));
            let ack = encode_syn_ack_packet(conn_id, true, &expected_cookie);
            if run_route_hook
                && let Some(ref hook) = self.route_hook
            {
                hook(peer);
            }
            let _ = rx_sock.try_send_to(&ack, peer);
            if already {
                return;
            }
            let can_insert = self
                .streams
                .lock()
                .ok()
                .is_some_and(|m| m.len() < MAX_HOST_UDP_STREAMS);
            if !can_insert {
                return;
            }

            let io = Arc::new(Mutex::new(StreamIoShared::new()));
            let wake = Arc::new(Notify::new());
            let peer_state = Arc::new(RwLock::new(peer));
            let (seg_tx, seg_rx) = mpsc::unbounded_channel();
            if let Ok(mut map) = self.streams.lock() {
                map.insert(conn_id, HostActiveStreamSlot { tx: seg_tx });
            }
            let streams_cleanup = Arc::clone(&self.streams);
            spawn_stream_driver(
                conn_id,
                DIR_H2C,
                Arc::clone(rx_sock),
                Arc::clone(&peer_state),
                if run_route_hook {
                    self.route_hook.clone()
                } else {
                    None
                },
                Arc::clone(&io),
                Arc::clone(&wake),
                seg_rx,
                Some(Box::new(move || {
                    if let Ok(mut m) = streams_cleanup.lock() {
                        m.remove(&conn_id);
                    }
                })),
            );
            let stream = UdpReliableStream {
                io,
                driver_wake: wake,
                peer_addr: peer,
                peer_addr_state: peer_state,
                shared_client_udp: None,
            };
            let _ = self.accept_tx.try_send((stream, peer));
            return;
        }

        let Ok(cid_bytes) = <[u8; 8]>::try_from(&pkt[4..12]) else {
            return;
        };
        let conn_id = u64::from_le_bytes(cid_bytes);
        let tx_opt = self
            .streams
            .lock()
            .ok()
            .and_then(|m| m.get(&conn_id).map(|s| s.tx.clone()));
        let Some(tx) = tx_opt else {
            return;
        };
        if let Some(ev) = parse_inbound_seg_event(pkt, DIR_C2H, conn_id) {
            let _ = tx.send((peer, ev));
        }
    }
}

/// Builds neighbor ports to probe alongside `base_port` during UDP reliable-stream handshake.
/// When the peer's NAT port-allocation stride satisfies `0 < |s| <= 64`, emits `[+1*s .. +6*s]`
/// restricted to unprivileged ports `1024..=65535`; otherwise falls back to `[+1, -1, +2, -2]`
/// (also within `1024..=65535`).
pub fn build_syn_neighbor_probe_ports(base_port: u16, host_nat_stride: Option<i16>) -> Vec<u16> {
    let mut out = Vec::with_capacity(6);
    match host_nat_stride.filter(|&s| s != 0 && s.unsigned_abs() <= 64) {
        Some(stride) => {
            let s = i32::from(stride);
            for k in 1i32..=6i32 {
                let cand = i32::from(base_port) + k * s;
                if (1024..=65535).contains(&cand) {
                    let p = cand as u16;
                    if !out.contains(&p) {
                        out.push(p);
                    }
                }
            }
        }
        None => {
            for delta in [1i32, -1i32, 2i32, -2i32] {
                let cand = i32::from(base_port) + delta;
                if (1024..=65535).contains(&cand) {
                    let p = cand as u16;
                    if !out.contains(&p) {
                        out.push(p);
                    }
                }
            }
        }
    }
    out
}

/// Dials a cookie-authenticated `UdpReliableStream` to `peer_addr` (automatically claiming any
/// pre-punched socket from [`PUNCHED_CLIENT_SOCKETS`] so Port-Restricted/Symmetric NAT pinholes match!)
/// and spawns the shared socket demultiplexer for both control frames and `KRP-UDP` media datagrams.
pub async fn connect_udp_reliable_stream(
    peer_addr: SocketAddr,
    timeout: Duration,
) -> io::Result<UdpReliableStream> {
    connect_udp_reliable_stream_with_nat_stride(peer_addr, timeout, None).await
}

/// Same as [`connect_udp_reliable_stream`], using an optional signed `host_nat_stride` from
/// signaling to guide neighbor SYN/hole-punch probing (`[+1*s .. +6*s]`).
pub async fn connect_udp_reliable_stream_with_nat_stride(
    peer_addr: SocketAddr,
    timeout: Duration,
    host_nat_stride: Option<i16>,
) -> io::Result<UdpReliableStream> {
    if let Some((mux, punch_tok)) = take_punched_mux_client(peer_addr) {
        return connect_udp_reliable_stream_over_mux_with_nat_stride(
            mux,
            peer_addr,
            punch_tok,
            timeout,
            host_nat_stride,
        )
        .await;
    }
    let (sock, used_punched_sock, expected_punch_token, sibling_peers) =
        if let Some((punched, punch_tok, siblings)) =
            take_punched_client_socket_with_siblings(peer_addr)
        {
            // Keep stashed punched sockets UNCONNECTED (`is_connected_sock = false`) so the OS kernel
            // never drops incoming `UDP_PKT_HOLE_PUNCH` / `SYN-ACK` packets from port-stride `prflx`
            // NAT ports and `send_to` can probe `+1/-1/+2` neighbor ports from the exact punched port!
            (punched, true, punch_tok, siblings)
        } else {
        let domain = if peer_addr.is_ipv6() {
            socket2::Domain::IPV6
        } else {
            socket2::Domain::IPV4
        };
        let s2 = socket2::Socket::new(domain, socket2::Type::DGRAM, Some(socket2::Protocol::UDP))?;
        let _ = s2.set_reuse_address(true);
        #[cfg(unix)]
        let _ = s2.set_reuse_port(true);
        if peer_addr.is_ipv4() && !crate::p2p_config::is_relay_dscp_disabled() {
            let _ = s2.set_tos_v4(0x88); // DSCP AF41 low-latency video/interactive WMM priority
        }
        let bind_any: SocketAddr = if peer_addr.is_ipv6() {
            ([0u16; 8], 0).into()
        } else {
            ([0, 0, 0, 0], 0).into()
        };
        let tun_active = crate::discovery::is_any_tun_adapter_active();
        let allow_if_pin = !cfg!(target_os = "android") || !tun_active;
        let mut bound_phys = false;
        if let std::net::IpAddr::V4(v4) = peer_addr.ip() {
            let phys_cand = if allow_if_pin {
                crate::discovery::find_local_physical_lan_bind_v4(v4).or_else(|| {
                    if crate::discovery::should_bypass_tun_for_v4(v4) {
                        crate::discovery::find_primary_physical_egress_v4_for_target_if_tun_active(
                            v4,
                        )
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            if let Some((local_v4, if_idx)) = phys_cand {
                let sref = socket2::SockRef::from(&s2);
                if allow_if_pin {
                    crate::discovery::bind_ipv4_socket_to_interface(&sref, if_idx);
                }
                let bind_sa = SocketAddr::from((local_v4, 0));
                if s2.bind(&bind_sa.into()).is_ok() {
                    bound_phys = true;
                } else if allow_if_pin {
                    crate::discovery::bind_ipv4_socket_to_interface(&sref, None);
                }
            }
        } else if allow_if_pin
            && let std::net::IpAddr::V6(v6) = peer_addr.ip()
            && crate::discovery::is_global_unicast_ipv6(v6)
            && let Some((local_v6, if_idx)) =
                crate::discovery::find_primary_physical_egress_v6_if_tun_active()
        {
            let sref = socket2::SockRef::from(&s2);
            crate::discovery::bind_ipv6_socket_to_interface(&sref, if_idx);
            let bind_sa = SocketAddr::from((local_v6, 0));
            if s2.bind(&bind_sa.into()).is_ok() {
                bound_phys = true;
            } else {
                crate::discovery::bind_ipv6_socket_to_interface(&sref, None);
            }
        }
        if !bound_phys {
            s2.bind(&bind_any.into())?;
        }
        let std_udp: std::net::UdpSocket = s2.into();
        crate::udp_fast::tune_udp_socket_buffers(&std_udp);
        std_udp.set_nonblocking(true)?;
        let tok_udp = UdpSocket::from_std(std_udp)?;
        (Arc::new(tok_udp), false, None, Vec::new())
    };

    let mut conn_id = rand::random::<u64>();
    if conn_id == 0 {
        conn_id = 1;
    }

    let deadline = tokio::time::Instant::now() + timeout;
    let mut cookie: Option<[u8; 12]> = None;
    let mut buf = [0u8; 2048];
    let mut pre_established_pkts: Vec<Vec<u8>> = Vec::new();
    let mut established = false;
    let mut latched_peer = peer_addr;
    let mut prflx_latched = false;
    let allow_stride_probes = match peer_addr.ip() {
        std::net::IpAddr::V4(v4) => used_punched_sock || crate::ws::is_public_unicast_ipv4(v4),
        std::net::IpAddr::V6(_) => false,
    };

    while tokio::time::Instant::now() < deadline && !established {
        let syn = encode_syn_packet(conn_id, cookie.as_ref());
        if sock.send_to(&syn, latched_peer).await.is_err() {
            let _ = sock.send(&syn).await;
        }
        // Probe immediate port-stride neighbors (`+1, -1, +2`) AND any simultaneous `punch_ready`
        // sibling candidates sharing the punched socket until a live responder latches!
        if (allow_stride_probes || !sibling_peers.is_empty()) && !prflx_latched && cookie.is_none()
        {
            let punch_probe = build_hole_punch_probe_with_token(
                conn_id,
                expected_punch_token.unwrap_or(0),
            );
            if allow_stride_probes {
                for cand_port in build_syn_neighbor_probe_ports(peer_addr.port(), host_nat_stride) {
                    let neighbor = SocketAddr::new(peer_addr.ip(), cand_port);
                    let _ = sock.send_to(&punch_probe, neighbor).await;
                    let _ = sock.send_to(&syn, neighbor).await;
                }
            }
            for &sib in &sibling_peers {
                let _ = sock.send_to(&punch_probe, sib).await;
                let _ = sock.send_to(&syn, sib).await;
            }
        }
        let step_wait = Duration::from_millis(if cookie.is_some() { 55 } else { 45 })
            .min(deadline.saturating_duration_since(tokio::time::Instant::now()));
        if step_wait.is_zero() {
            break;
        }
        let step_end = tokio::time::Instant::now() + step_wait;
        while tokio::time::Instant::now() < step_end {
            let rem = step_end.saturating_duration_since(tokio::time::Instant::now());
            let (n, src) = match tokio::time::timeout(rem, sock.recv_from(&mut buf)).await {
                Ok(Ok(pair)) => pair,
                Ok(Err(e))
                    if e.kind() == std::io::ErrorKind::ConnectionReset
                        || e.raw_os_error() == Some(10054) =>
                {
                    continue;
                }
                _ => break,
            };
            if src.port() == 0 || src.ip().is_unspecified() || src.ip().is_multicast() {
                continue;
            }
            if let Some(pkt_tok) = parse_hole_punch_probe_token(&buf[..n]) {
                let tok_ok = match (pkt_tok, expected_punch_token) {
                    (tok, Some(exp)) if tok != 0 => tok == exp,
                    (0, _) => src.ip() == peer_addr.ip(),
                    _ => false,
                };
                if tok_ok && (!prflx_latched || latched_peer != src) {
                    if latched_peer != src {
                        cookie = None;
                    }
                    latched_peer = src;
                    prflx_latched = true;
                    let syn_now = encode_syn_packet(conn_id, cookie.as_ref());
                    let _ = sock.send_to(&syn_now, latched_peer).await;
                }
                continue;
            }
            let ip_matches = src.ip() == peer_addr.ip()
                || (prflx_latched && src.ip() == latched_peer.ip())
                || sibling_peers.iter().any(|s| s.ip() == src.ip());
            if !ip_matches {
                continue;
            }
            let is_krp_magic = n >= FIN_WIRE_LEN && buf[0..2] == KRP_UDP_MAGIC;
            if !is_krp_magic {
                // Peer-reflexive (`prflx`) port discovery: incoming packet from expected peer IP
                // reveals the Host NAT's true external source port; latch and fire `SYN` directly to it!
                if !prflx_latched || latched_peer != src {
                    if latched_peer != src {
                        cookie = None;
                    }
                    latched_peer = src;
                    prflx_latched = true;
                    let syn_now = encode_syn_packet(conn_id, cookie.as_ref());
                    let _ = sock.send_to(&syn_now, latched_peer).await;
                }
                continue;
            }
            if buf[2] == UDP_PKT_STREAM_SYN_ACK && n >= SYN_WIRE_LEN && buf[3] == DIR_H2C {
                let got_cid = u64::from_le_bytes(buf[4..12].try_into().unwrap());
                if got_cid != conn_id {
                    continue;
                }
                latched_peer = src;
                prflx_latched = true;
                if buf[12] == 1 {
                    let mut c = [0u8; 12];
                    c.copy_from_slice(&buf[16..28]);
                    cookie = Some(c);
                    break; // Immediately send cookie-bearing SYN to `latched_peer` in 0ms!
                } else if buf[12] == 2 {
                    let ack0 = encode_ack_packet(DIR_C2H, conn_id, 0, 0, 0);
                    let _ = sock.send_to(&ack0, latched_peer).await;
                    established = true;
                    break;
                }
            } else if buf[2] == UDP_PKT_STREAM_DATA {
                latched_peer = src;
                prflx_latched = true;
                pre_established_pkts.push(buf[..n].to_vec());
                established = true;
                break;
            }
        }
    }

    if !established {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("UDP P2P stream handshake timed out ({peer_addr})"),
        ));
    }

    // Keep the client UDP socket UNCONNECTED (Tailscale `magicsock` style) so mid-session peer
    // NAT port rebinds or global IPv6 `/64` privacy rotations are never dropped by the kernel.
    // `SharedClientUdpTransport` sets `is_shared_mux = true` so callers use `send_to`/`try_send_to`
    // against the peer address instead of `send`/`try_send`.
    let io = Arc::new(Mutex::new(StreamIoShared::new()));
    let wake = Arc::new(Notify::new());
    let peer_state = Arc::new(RwLock::new(latched_peer));
    let (seg_tx, seg_rx) = mpsc::unbounded_channel();
    let (fast_tx, fast_rx) = mpsc::unbounded_channel();

    for early in pre_established_pkts {
        if let Some(ev) = parse_inbound_seg_event(&early, DIR_H2C, conn_id) {
            let _ = seg_tx.send((latched_peer, ev));
        }
    }

    let rx_sock = Arc::clone(&sock);
    let io_for_rx = Arc::clone(&io);
    let peer_state_rx = Arc::clone(&peer_state);
    let expected_peer_ip = latched_peer.ip();
    tokio::spawn(async move {
        let mut rbuf = vec![0u8; 2048];
        loop {
            if io_for_rx.lock().ok().is_some_and(|g| g.closed) {
                break;
            }
            let (mut n, mut src) = match tokio::time::timeout(
                Duration::from_millis(500),
                rx_sock.recv_from(&mut rbuf),
            )
            .await
            {
                Ok(Ok(pair)) => pair,
                _ => continue,
            };
            for batch_i in 0..32usize {
                if batch_i > 0 {
                    match rx_sock.try_recv_from(&mut rbuf) {
                        Ok((next_n, next_src)) => {
                            n = next_n;
                            src = next_src;
                        }
                        Err(_) => break,
                    }
                }
                let cur_peer_ip = peer_state_rx
                    .read()
                    .ok()
                    .map(|g| g.ip())
                    .unwrap_or(expected_peer_ip);
                if !is_roaming_peer_ip_allowed(cur_peer_ip, src.ip()) || n < 16 {
                    continue;
                }
                let magic = [rbuf[0], rbuf[1]];
                let kind = rbuf[2];
                if magic == KRP_UDP_MAGIC && is_udp_stream_packet_kind(kind) {
                    if let Some(ev) = parse_inbound_seg_event(&rbuf[..n], DIR_H2C, conn_id) {
                        let _ = seg_tx.send((src, ev));
                    }
                } else if magic == KRP_UDP_MAGIC
                    || magic == KRP_UDP_WEAK_MAGIC
                    || magic == KRP_UDP_CLEAR_MAGIC
                {
                    let _ = fast_tx.send(rbuf[..n].to_vec());
                }
            }
        }
    });

    spawn_stream_driver(
        conn_id,
        DIR_C2H,
        Arc::clone(&sock),
        Arc::clone(&peer_state),
        None,
        Arc::clone(&io),
        Arc::clone(&wake),
        seg_rx,
        None,
    );

    let shared_udp = Arc::new(SharedClientUdpTransport {
        socket: sock,
        peer_addr: latched_peer,
        peer_addr_state: Arc::clone(&peer_state),
        is_shared_mux: true,
        fast_rx: Mutex::new(Some(fast_rx)),
    });

    Ok(UdpReliableStream {
        io,
        driver_wake: wake,
        peer_addr: latched_peer,
        peer_addr_state: peer_state,
        shared_client_udp: Some(shared_udp),
    })
}

/// Dials an outbound `UdpReliableStream` over the local `HostUdpMux` socket (reusing the host's
/// manually forwarded / UPnP-mapped UDP port for bidirectional P2P across Symmetric NAT / CGNAT).
pub async fn connect_udp_reliable_stream_over_mux(
    mux: Arc<crate::udp_fast::HostUdpMux>,
    peer_addr: SocketAddr,
    expected_punch_token: Option<u64>,
    timeout: Duration,
) -> io::Result<UdpReliableStream> {
    connect_udp_reliable_stream_over_mux_with_nat_stride(
        mux,
        peer_addr,
        expected_punch_token,
        timeout,
        None,
    )
    .await
}

pub async fn connect_udp_reliable_stream_over_mux_with_nat_stride(
    mux: Arc<crate::udp_fast::HostUdpMux>,
    peer_addr: SocketAddr,
    expected_punch_token: Option<u64>,
    timeout: Duration,
    host_nat_stride: Option<i16>,
) -> io::Result<UdpReliableStream> {
    struct HandshakeIpGuard {
        mux: Arc<crate::udp_fast::HostUdpMux>,
        ip: std::net::IpAddr,
        reg_id: u64,
    }
    impl Drop for HandshakeIpGuard {
        fn drop(&mut self) {
            self.mux
                .unregister_outbound_handshake_ip(self.ip, self.reg_id);
        }
    }

    let (reg_id, mut hs_rx) = mux.register_outbound_handshake_ip(peer_addr.ip());
    let _hs_guard = HandshakeIpGuard {
        mux: Arc::clone(&mux),
        ip: peer_addr.ip(),
        reg_id,
    };

    let mut conn_id = rand::random::<u64>();
    if conn_id == 0 {
        conn_id = 1;
    }

    let deadline = tokio::time::Instant::now() + timeout;
    let mut cookie: Option<[u8; 12]> = None;
    let mut pre_established_pkts: Vec<Vec<u8>> = Vec::new();
    let mut established = false;
    let mut latched_peer = peer_addr;
    let mut prflx_latched = false;
    let allow_stride_probes = match peer_addr.ip() {
        std::net::IpAddr::V4(v4) => crate::ws::is_public_unicast_ipv4(v4),
        std::net::IpAddr::V6(_) => false,
    };

    while tokio::time::Instant::now() < deadline && !established {
        let syn = encode_syn_packet(conn_id, cookie.as_ref());
        let _ = mux.send_raw_to(latched_peer, &syn).await;
        if allow_stride_probes && !prflx_latched && cookie.is_none() {
            let punch_probe =
                build_hole_punch_probe_with_token(conn_id, expected_punch_token.unwrap_or(0));
            for cand_port in build_syn_neighbor_probe_ports(peer_addr.port(), host_nat_stride) {
                let neighbor = SocketAddr::new(peer_addr.ip(), cand_port);
                let _ = mux.send_raw_to(neighbor, &punch_probe).await;
                let _ = mux.send_raw_to(neighbor, &syn).await;
            }
        }
        let step_wait = Duration::from_millis(if cookie.is_some() { 55 } else { 45 })
            .min(deadline.saturating_duration_since(tokio::time::Instant::now()));
        if step_wait.is_zero() {
            break;
        }
        let step_end = tokio::time::Instant::now() + step_wait;
        while tokio::time::Instant::now() < step_end {
            let rem = step_end.saturating_duration_since(tokio::time::Instant::now());
            let Ok(Some((src, pkt))) = tokio::time::timeout(rem, hs_rx.recv()).await else {
                break;
            };
            if let Some(pkt_tok) = parse_hole_punch_probe_token(&pkt) {
                let tok_ok = match (pkt_tok, expected_punch_token) {
                    (tok, Some(exp)) if tok != 0 => tok == exp,
                    (0, _) => src.ip() == peer_addr.ip(),
                    _ => false,
                };
                if tok_ok && (!prflx_latched || latched_peer != src) {
                    if latched_peer != src {
                        cookie = None;
                    }
                    latched_peer = src;
                    prflx_latched = true;
                    let syn_now = encode_syn_packet(conn_id, cookie.as_ref());
                    let _ = mux.send_raw_to(latched_peer, &syn_now).await;
                }
                continue;
            }
            if pkt.len() < FIN_WIRE_LEN || pkt[0..2] != KRP_UDP_MAGIC {
                continue;
            }
            if pkt[2] == UDP_PKT_STREAM_SYN_ACK && pkt.len() >= SYN_WIRE_LEN && pkt[3] == DIR_H2C {
                let got_cid = u64::from_le_bytes(pkt[4..12].try_into().unwrap());
                if got_cid != conn_id {
                    continue;
                }
                latched_peer = src;
                prflx_latched = true;
                if pkt[12] == 1 {
                    let mut c = [0u8; 12];
                    c.copy_from_slice(&pkt[16..28]);
                    cookie = Some(c);
                    break;
                } else if pkt[12] == 2 {
                    let ack0 = encode_ack_packet(DIR_C2H, conn_id, 0, 0, 0);
                    let _ = mux.send_raw_to(latched_peer, &ack0).await;
                    established = true;
                    break;
                }
            } else if pkt[2] == UDP_PKT_STREAM_DATA && pkt[3] == DIR_H2C {
                latched_peer = src;
                prflx_latched = true;
                pre_established_pkts.push(pkt);
                established = true;
                break;
            }
        }
    }

    if !established {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("UDP P2P mux stream handshake timed out ({peer_addr})"),
        ));
    }

    let (client_stream_reg_id, mut mux_rx) = mux.register_outbound_client_stream(latched_peer);
    let sock = mux.socket_for_peer(latched_peer);
    let io = Arc::new(Mutex::new(StreamIoShared::new()));
    let wake = Arc::new(Notify::new());
    let peer_state = Arc::new(RwLock::new(latched_peer));
    let (seg_tx, seg_rx) = mpsc::unbounded_channel();
    let (fast_tx, fast_rx) = mpsc::unbounded_channel();

    for early in pre_established_pkts {
        if let Some(ev) = parse_inbound_seg_event(&early, DIR_H2C, conn_id) {
            let _ = seg_tx.send((latched_peer, ev));
        }
    }

    let io_for_rx = Arc::clone(&io);
    let mux_for_rx = Arc::clone(&mux);
    tokio::spawn(async move {
        loop {
            if io_for_rx.lock().ok().is_some_and(|g| g.closed) {
                break;
            }
            let pkt = match tokio::time::timeout(Duration::from_millis(500), mux_rx.recv()).await {
                Ok(Some(p)) => p,
                Ok(None) => break,
                Err(_) => continue,
            };
            if pkt.len() >= 16 {
                let magic = [pkt[0], pkt[1]];
                if magic == KRP_UDP_MAGIC && is_udp_stream_packet_kind(pkt[2]) {
                    if let Some(ev) = parse_inbound_seg_event(&pkt, DIR_H2C, conn_id) {
                        let _ = seg_tx.send((latched_peer, ev));
                    }
                } else if magic == KRP_UDP_MAGIC
                    || magic == KRP_UDP_WEAK_MAGIC
                    || magic == KRP_UDP_CLEAR_MAGIC
                {
                    let _ = fast_tx.send(pkt);
                }
            }
        }
        mux_for_rx.unregister_outbound_client_stream(latched_peer, client_stream_reg_id);
    });

    let mux_for_cleanup = Arc::clone(&mux);
    spawn_stream_driver(
        conn_id,
        DIR_C2H,
        Arc::clone(&sock),
        Arc::clone(&peer_state),
        None,
        Arc::clone(&io),
        Arc::clone(&wake),
        seg_rx,
        Some(Box::new(move || {
            mux_for_cleanup.unregister_outbound_client_stream(latched_peer, client_stream_reg_id);
        })),
    );

    let shared_udp = Arc::new(SharedClientUdpTransport {
        socket: sock,
        peer_addr: latched_peer,
        peer_addr_state: Arc::clone(&peer_state),
        is_shared_mux: true,
        fast_rx: Mutex::new(Some(fast_rx)),
    });

    Ok(UdpReliableStream {
        io,
        driver_wake: wake,
        peer_addr: latched_peer,
        peer_addr_state: peer_state,
        shared_client_udp: Some(shared_udp),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn udp_reliable_stream_handshakes_with_cookie_and_transfers_large_bidirectional_payloads() {
        let host_std = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let host_addr = host_std.local_addr().unwrap();
        host_std.set_nonblocking(true).unwrap();
        let host_sock = Arc::new(UdpSocket::from_std(host_std).unwrap());

        let (acceptor, mut accept_rx) = HostUdpStreamAcceptor::new();
        let acc_clone = Arc::clone(&acceptor);
        let sock_clone = Arc::clone(&host_sock);
        let rx_task = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            while let Ok((n, peer)) = sock_clone.recv_from(&mut buf).await {
                acc_clone.handle_datagram(&buf[..n], peer, &sock_clone);
            }
        });

        let host_task = tokio::spawn(async move {
            let (mut h_stream, _) = accept_rx.recv().await.expect("accept UDP stream");
            let mut got = vec![0u8; 96 * 1024];
            h_stream.read_exact(&mut got).await.unwrap();
            // Echo reversed payload back across 90+ MTU segments
            got.reverse();
            h_stream.write_all(&got).await.unwrap();
            h_stream.shutdown().await.unwrap();
            got
        });

        let mut c_stream = connect_udp_reliable_stream(host_addr, Duration::from_secs(2))
            .await
            .expect("client UDP stream connected");
        let orig: Vec<u8> = (0..(96 * 1024)).map(|i| ((i * 19 + 7) & 0xff) as u8).collect();
        c_stream.write_all(&orig).await.unwrap();
        c_stream.shutdown().await.unwrap();

        let mut reply = Vec::new();
        c_stream.read_to_end(&mut reply).await.unwrap();
        let expected_reply = host_task.await.unwrap();
        assert_eq!(reply.len(), expected_reply.len());
        assert_eq!(reply, expected_reply);

        rx_task.abort();
    }

    #[tokio::test]
    async fn udp_reliable_stream_rearms_20ms_rto_from_5s_idle_sleep_on_dropped_packet() {
        let host_std = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let host_addr = host_std.local_addr().unwrap();
        host_std.set_nonblocking(true).unwrap();
        let host_sock = Arc::new(UdpSocket::from_std(host_std).unwrap());

        let drop_next_data = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (acceptor, mut accept_rx) = HostUdpStreamAcceptor::new();
        let acc_clone = Arc::clone(&acceptor);
        let sock_clone = Arc::clone(&host_sock);
        let drop_flag = Arc::clone(&drop_next_data);
        let rx_task = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            while let Ok((n, peer)) = sock_clone.recv_from(&mut buf).await {
                if n > DATA_HDR_LEN
                    && buf[2] == UDP_PKT_STREAM_DATA
                    && drop_flag.swap(false, std::sync::atomic::Ordering::SeqCst)
                {
                    continue;
                }
                acc_clone.handle_datagram(&buf[..n], peer, &sock_clone);
            }
        });

        let mut c_stream = connect_udp_reliable_stream(host_addr, Duration::from_secs(2))
            .await
            .expect("client UDP stream connected");
        let (mut h_stream, _) = accept_rx.recv().await.expect("accept UDP stream");

        // Let both drivers settle cleanly into their 5,000ms idle sleep (`unacked.is_empty() && !dirty_ack`).
        tokio::time::sleep(Duration::from_millis(35)).await;

        // Drop the first data datagram after idle; re-armed 20ms RTO must retransmit in << 300ms (never 5,000ms!).
        drop_next_data.store(true, std::sync::atomic::Ordering::SeqCst);
        let t0 = Instant::now();
        c_stream.write_all(b"wake-from-idle-rto").await.unwrap();
        let mut got = [0u8; 18];
        tokio::time::timeout(Duration::from_millis(400), h_stream.read_exact(&mut got))
            .await
            .expect("20ms RTO must recover dropped packet without waiting 5s idle sleep")
            .unwrap();
        assert_eq!(&got, b"wake-from-idle-rto");
        assert!(t0.elapsed() < Duration::from_millis(300));

        drop(c_stream);
        drop(h_stream);
        rx_task.abort();
    }

    #[tokio::test]
    async fn unconnected_punched_socket_latches_prflx_port_stride_and_hole_punch_probe() {
        // Part A: Neighbor `+1` port-stride discovery (`P_actual = P_expected + 1`, silent `P_expected`)
        let (_silent_expected_sock, expected_addr, host_sock, actual_addr) = loop {
            let s_exp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            let a_exp = s_exp.local_addr().unwrap();
            if a_exp.port() >= 65530 {
                continue;
            }
            let cand_actual = SocketAddr::new(a_exp.ip(), a_exp.port() + 1);
            if let Ok(s_act) = std::net::UdpSocket::bind(cand_actual) {
                s_act.set_nonblocking(true).unwrap();
                let tok_act = Arc::new(UdpSocket::from_std(s_act).unwrap());
                break (s_exp, a_exp, tok_act, cand_actual);
            }
        };

        let (acceptor, mut accept_rx) = HostUdpStreamAcceptor::new();
        let acc_c = Arc::clone(&acceptor);
        let h_sock_c = Arc::clone(&host_sock);
        let rx_task_a = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            while let Ok((n, peer)) = h_sock_c.recv_from(&mut buf).await {
                acc_c.handle_datagram(&buf[..n], peer, &h_sock_c);
            }
        });

        let client_punch_a = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let client_local_port_a = client_punch_a.local_addr().unwrap().port();
        stash_punched_client_socket(expected_addr, Arc::clone(&client_punch_a));

        let mut c_stream_a = connect_udp_reliable_stream(expected_addr, Duration::from_secs(2))
            .await
            .expect("unconnected punched socket must discover P_expected + 1 stride port");
        assert_eq!(c_stream_a.peer_addr, actual_addr);
        assert_eq!(
            c_stream_a.shared_client_udp().unwrap().peer_addr,
            actual_addr
        );
        let (mut h_stream_a, accepted_peer_a) = accept_rx.recv().await.expect("accept stride stream");
        assert_eq!(accepted_peer_a.port(), client_local_port_a);

        c_stream_a.write_all(b"stride-c2h-ok").await.unwrap();
        let mut got_a = [0u8; 13];
        h_stream_a.read_exact(&mut got_a).await.unwrap();
        assert_eq!(&got_a, b"stride-c2h-ok");
        h_stream_a.write_all(b"stride-h2c-ok").await.unwrap();
        h_stream_a.shutdown().await.unwrap();
        let mut reply_a = Vec::new();
        c_stream_a.read_to_end(&mut reply_a).await.unwrap();
        assert_eq!(reply_a, b"stride-h2c-ok");
        drop(c_stream_a);
        drop(h_stream_a);
        rx_task_a.abort();

        // Part B: Arbitrary port jump (`|P_actual - P_expected| > 10`) learned via incoming `0x15` `UDP_PKT_HOLE_PUNCH` `prflx`!
        let silent_b = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let expected_b = silent_b.local_addr().unwrap();
        let mut spacers = Vec::new();
        let host_sock_b = loop {
            let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            let p = s.local_addr().unwrap().port();
            if (i32::from(p) - i32::from(expected_b.port())).abs() > 10 {
                s.set_nonblocking(true).unwrap();
                break Arc::new(UdpSocket::from_std(s).unwrap());
            }
            spacers.push(s);
        };
        drop(spacers);
        let actual_b = host_sock_b.local_addr().unwrap();

        let (acceptor_b, mut accept_rx_b) = HostUdpStreamAcceptor::new();
        let acc_b = Arc::clone(&acceptor_b);
        let h_sock_b = Arc::clone(&host_sock_b);
        let rx_task_b = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            while let Ok((n, peer)) = h_sock_b.recv_from(&mut buf).await {
                acc_b.handle_datagram(&buf[..n], peer, &h_sock_b);
            }
        });

        let client_punch_b = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let client_addr_b = client_punch_b.local_addr().unwrap();
        stash_punched_client_socket(expected_b, Arc::clone(&client_punch_b));

        // Simulate Host sending `UDP_PKT_HOLE_PUNCH` (`0x15`) from `actual_b` to `client_addr_b`
        let h_punch_sender = Arc::clone(&host_sock_b);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let pkt = build_hole_punch_probe(0xCAFE_BABE_1234_5678);
            let _ = h_punch_sender.send_to(&pkt, client_addr_b).await;
        });

        let mut c_stream_b = connect_udp_reliable_stream(expected_b, Duration::from_secs(2))
            .await
            .expect("client must learn prflx port from incoming 0x15 hole-punch packet");
        assert_eq!(c_stream_b.peer_addr, actual_b);
        let (mut h_stream_b, accepted_peer_b) = accept_rx_b.recv().await.expect("accept prflx stream");
        assert_eq!(accepted_peer_b, client_addr_b);

        c_stream_b.write_all(b"prflx-ping").await.unwrap();
        let mut got_b = [0u8; 10];
        h_stream_b.read_exact(&mut got_b).await.unwrap();
        assert_eq!(&got_b, b"prflx-ping");
        h_stream_b.write_all(b"prflx-pong").await.unwrap();
        h_stream_b.shutdown().await.unwrap();
        let mut reply_b = Vec::new();
        c_stream_b.read_to_end(&mut reply_b).await.unwrap();
        assert_eq!(reply_b, b"prflx-pong");

        drop(silent_b);
        drop(c_stream_b);
        drop(h_stream_b);
        rx_task_b.abort();

        // Part C: Authenticated `punch_token` latches `prflx` across distinct IPs (CGNAT / multi-IP
        // Symmetric NAT) while rejecting mismatched tokens!
        let expected_c: SocketAddr = "198.51.100.77:41000".parse().unwrap();
        let host_sock_c = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let actual_c = host_sock_c.local_addr().unwrap();
        let (acceptor_c, mut accept_rx_c) = HostUdpStreamAcceptor::new();
        let acc_c = Arc::clone(&acceptor_c);
        let h_sock_c = Arc::clone(&host_sock_c);
        let rx_task_c = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            while let Ok((n, peer)) = h_sock_c.recv_from(&mut buf).await {
                acc_c.handle_datagram(&buf[..n], peer, &h_sock_c);
            }
        });

        let punch_tok_c = 0xDEAD_BEEF_9001_CAFEu64;
        let client_punch_c = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let client_addr_c = client_punch_c.local_addr().unwrap();
        stash_punched_client_socket_with_token(
            expected_c,
            Arc::clone(&client_punch_c),
            Some(punch_tok_c),
        );

        let wrong_sock_c = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let h_punch_c = Arc::clone(&host_sock_c);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            let bad_pkt = build_hole_punch_probe_with_token(1, 0x1111_2222_3333_4444);
            let _ = wrong_sock_c.send_to(&bad_pkt, client_addr_c).await;
            tokio::time::sleep(Duration::from_millis(15)).await;
            let good_pkt = build_hole_punch_probe_with_token(2, punch_tok_c);
            let _ = h_punch_c.send_to(&good_pkt, client_addr_c).await;
        });

        let c_stream_c = connect_udp_reliable_stream(expected_c, Duration::from_secs(2))
            .await
            .expect("authenticated punch_token must latch cross-IP prflx");
        assert_eq!(c_stream_c.peer_addr, actual_c);
        let (_h_stream_c, accepted_peer_c) = accept_rx_c.recv().await.expect("accept token stream");
        assert_eq!(accepted_peer_c, client_addr_c);
        rx_task_c.abort();
    }

    #[test]
    fn outbound_960_seg_is_1280_pmtu_safe_and_inbound_accepts_legacy_1080_segments() {
        assert_eq!(MAX_SEG_PAYLOAD, 960);
        assert_eq!(DATA_HDR_LEN + MAX_SEG_PAYLOAD, 984);
        const { assert!(MAX_INBOUND_SEG_PAYLOAD >= 1080) };

        let legacy_1080 = vec![0x5Au8; 1080];
        let pkt = encode_data_packet(DIR_H2C, 0x1122_3344_5566_7788, 7, 3, 0b101, &legacy_1080);
        match parse_inbound_seg_event(&pkt, DIR_H2C, 0x1122_3344_5566_7788) {
            Some(InboundSegEvent::Data {
                seq,
                ack,
                sack_bits,
                payload,
            }) => {
                assert_eq!(seq, 7);
                assert_eq!(ack, 3);
                assert_eq!(sack_bits, 0b101);
                assert_eq!(payload.len(), 1080);
            }
            other => panic!("expected legacy 1080B Data segment to parse, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn host_udp_mux_catches_outbound_hole_punch_and_completes_bidirectional_stream() {
        let (mux_a, mut _accept_a) = crate::udp_fast::HostUdpMux::bind_matching_with_streams(
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            0,
        )
        .expect("bind HostUdpMux A");
        let port_a = mux_a.local_port;

        let peer_b_std = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let peer_b_addr = peer_b_std.local_addr().unwrap();
        peer_b_std.set_nonblocking(true).unwrap();
        let peer_b_sock = Arc::new(UdpSocket::from_std(peer_b_std).unwrap());
        let (acc_b, mut accept_b_rx) = HostUdpStreamAcceptor::new();
        let acc_b_c = Arc::clone(&acc_b);
        let sock_b_c = Arc::clone(&peer_b_sock);
        let rx_b = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            while let Ok((n, peer)) = sock_b_c.recv_from(&mut buf).await {
                acc_b_c.handle_datagram(&buf[..n], peer, &sock_b_c);
            }
        });

        let token = 0xCAFE_BABE_1234_5678u64;
        let mut punch_waiter = mux_a.register_outbound_punch_waiter(token);

        let punch_pkt = build_hole_punch_probe_with_token(42, token);
        peer_b_sock
            .send_to(
                &punch_pkt,
                SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), port_a),
            )
            .await
            .expect("send hole punch to HostUdpMux");

        let latched = tokio::time::timeout(Duration::from_secs(1), punch_waiter.recv())
            .await
            .expect("waiter timeout")
            .expect("waiter closed");
        assert_eq!(latched, peer_b_addr);
        mux_a.unregister_outbound_punch_waiter(token);

        let host_task = tokio::spawn(async move {
            let (mut h_stream, peer) = accept_b_rx.recv().await.expect("accept from mux");
            assert_eq!(peer.port(), port_a);
            let mut buf = [0u8; 64];
            let n = h_stream.read(&mut buf).await.unwrap();
            h_stream.write_all(&buf[..n]).await.unwrap();
            h_stream.shutdown().await.unwrap();
        });

        let mut c_stream = connect_udp_reliable_stream_over_mux(
            Arc::clone(&mux_a),
            latched,
            Some(token),
            Duration::from_secs(2),
        )
        .await
        .expect("connect over shared HostUdpMux");
        assert!(c_stream.shared_client_udp().is_some_and(|s| s.is_shared_mux));
        c_stream.write_all(b"bidirectional-p2p-mux").await.unwrap();
        c_stream.shutdown().await.unwrap();
        let mut echoed = Vec::new();
        c_stream.read_to_end(&mut echoed).await.unwrap();
        assert_eq!(echoed, b"bidirectional-p2p-mux");

        host_task.await.unwrap();
        rx_b.abort();
    }

    #[tokio::test]
    async fn birthday_socket_accepts_stream_through_host_acceptor_and_tracks_active() {
        let host_sock = Arc::new(
            UdpSocket::bind("127.0.0.1:0")
                .await
                .expect("bind host acceptor udp socket"),
        );
        let host_addr = host_sock.local_addr().unwrap();
        let (acceptor, mut accept_rx) = HostUdpStreamAcceptor::new();
        let captured_cid = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let captured_cid_rx = Arc::clone(&captured_cid);
        let host_sock_rx = Arc::clone(&host_sock);
        let acceptor_rx = Arc::clone(&acceptor);
        let rx_task = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            loop {
                if let Ok((n, src)) = host_sock_rx.recv_from(&mut buf).await {
                    if let Some(cid) = extract_stream_syn_conn_id(&buf[..n]) {
                        captured_cid_rx.store(cid, std::sync::atomic::Ordering::Release);
                    }
                    acceptor_rx.handle_datagram(&buf[..n], src, &host_sock_rx);
                }
            }
        });

        let host_echo_task = tokio::spawn(async move {
            let (mut h_stream, _peer) = accept_rx.recv().await.expect("accept client stream");
            let mut buf = [0u8; 64];
            let n = h_stream.read(&mut buf).await.unwrap();
            h_stream.write_all(&buf[..n]).await.unwrap();
            h_stream.shutdown().await.unwrap();
        });

        let mut c_stream = connect_udp_reliable_stream(host_addr, Duration::from_secs(2))
            .await
            .expect("connect to host acceptor");
        let cid = captured_cid.load(std::sync::atomic::Ordering::Acquire);
        assert_ne!(cid, 0, "extract_stream_syn_conn_id should capture conn_id");
        assert!(acceptor.is_stream_active(cid));

        c_stream.write_all(b"birthday-syn-ok").await.unwrap();
        c_stream.shutdown().await.unwrap();
        let mut echoed = Vec::new();
        c_stream.read_to_end(&mut echoed).await.unwrap();
        assert_eq!(echoed, b"birthday-syn-ok");

        host_echo_task.await.unwrap();
        rx_task.abort();
    }

    #[test]
    fn parse_hole_punch_probe_token_rejects_truncated_16_to_19_byte_packets() {
        let valid = build_hole_punch_probe_with_token(0x1122_3344_5566_7788, 0x99aa_bbcc_ddee_ff01);
        assert_eq!(parse_hole_punch_probe_token(&valid), Some(0x99aa_bbcc_ddee_ff01));
        for len in 0..HOLE_PUNCH_WIRE_LEN {
            assert_eq!(
                parse_hole_punch_probe_token(&valid[..len]),
                None,
                "truncated {len}-byte hole punch probe must safely return None without panicking"
            );
        }
    }

    #[tokio::test]
    async fn punched_socket_probes_simultaneous_sibling_target_without_losing_pinhole() {
        let host_sock = Arc::new(
            UdpSocket::bind("127.0.0.1:0")
                .await
                .expect("bind host sibling socket"),
        );
        let real_host_addr = host_sock.local_addr().unwrap();
        let dead_port = if real_host_addr.port() > 20000 {
            real_host_addr.port() - 500
        } else {
            real_host_addr.port() + 500
        };
        let dead_cand = SocketAddr::new(real_host_addr.ip(), dead_port);

        let punch_sock = Arc::new(
            UdpSocket::bind("127.0.0.1:0")
                .await
                .expect("bind controller punched socket"),
        );
        let punch_local_port = punch_sock.local_addr().unwrap().port();
        let token = 0x55AA_66BB_77CC_88DDu64;
        stash_punched_client_socket_with_token(dead_cand, Arc::clone(&punch_sock), Some(token));
        stash_punched_client_socket_with_token(
            real_host_addr,
            Arc::clone(&punch_sock),
            Some(token),
        );

        let (acceptor, mut accept_rx) = HostUdpStreamAcceptor::new();
        let host_sock_rx = Arc::clone(&host_sock);
        let acceptor_rx = Arc::clone(&acceptor);
        let rx_task = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            loop {
                if let Ok((n, src)) = host_sock_rx.recv_from(&mut buf).await {
                    acceptor_rx.handle_datagram(&buf[..n], src, &host_sock_rx);
                }
            }
        });
        let echo_task = tokio::spawn(async move {
            let (mut h_stream, peer) = accept_rx.recv().await.expect("accept sibling stream");
            assert_eq!(
                peer.port(),
                punch_local_port,
                "host must observe connection from the exact punched local port"
            );
            let mut buf = [0u8; 64];
            let n = h_stream.read(&mut buf).await.unwrap();
            h_stream.write_all(&buf[..n]).await.unwrap();
            h_stream.shutdown().await.unwrap();
        });

        // Dial the unreachable candidate #1; punched socket must still probe sibling candidate #2!
        let mut c_stream = connect_udp_reliable_stream(dead_cand, Duration::from_secs(2))
            .await
            .expect("sibling target on shared punched socket must complete handshake");
        assert_eq!(c_stream.peer_addr, real_host_addr);
        c_stream.write_all(b"sibling-punch-ok").await.unwrap();
        c_stream.shutdown().await.unwrap();
        let mut echoed = Vec::new();
        c_stream.read_to_end(&mut echoed).await.unwrap();
        assert_eq!(echoed, b"sibling-punch-ok");

        echo_task.await.unwrap();
        rx_task.abort();
    }

    #[test]
    fn udp_stream_rtt_estimator_adapts_rto_to_38ms_lan_without_32ms_collapse() {
        let mut est = UdpStreamRttEstimator::default();
        assert_eq!(est.base_rto_ms(), 64);

        for _ in 0..8 {
            est.observe_sample_ms(38.0);
        }
        let base_rto = est.base_rto_ms();
        assert!(
            base_rto >= 76,
            "38ms steady RTT must yield base_rto_ms >= 76, got {base_rto}"
        );
        assert!(est.rto_ms(0) == base_rto);
        assert!(est.rto_ms(1) >= base_rto * 2 || est.rto_ms(1) == 1_000);
        assert!(est.rto_ms(3) <= 1_000);
    }

    #[tokio::test]
    async fn udp_reliable_stream_window_supports_256_inflight_segments_for_large_frames() {
        const { assert!(MAX_IN_FLIGHT_SEGS >= 256) };
        const { assert!(MAX_OOO_SEGS >= 256) };
        const { assert!(MAX_TX_BUF_BYTES >= MAX_IN_FLIGHT_SEGS * MAX_SEG_PAYLOAD) };

        let host_std = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let host_addr = host_std.local_addr().unwrap();
        host_std.set_nonblocking(true).unwrap();
        let host_sock = Arc::new(UdpSocket::from_std(host_std).unwrap());

        let (acceptor, mut accept_rx) = HostUdpStreamAcceptor::new();
        let acc_clone = Arc::clone(&acceptor);
        let sock_clone = Arc::clone(&host_sock);
        let rx_task = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            while let Ok((n, peer)) = sock_clone.recv_from(&mut buf).await {
                acc_clone.handle_datagram(&buf[..n], peer, &sock_clone);
            }
        });

        let payload_len = 220 * 1024;
        let host_task = tokio::spawn(async move {
            let (mut h_stream, _) = accept_rx.recv().await.expect("accept UDP stream");
            let mut got = vec![0u8; payload_len];
            h_stream.read_exact(&mut got).await.unwrap();
            got
        });

        let mut c_stream = connect_udp_reliable_stream(host_addr, Duration::from_secs(2))
            .await
            .expect("client UDP stream connected");
        let orig: Vec<u8> = (0..payload_len)
            .map(|i| ((i * 31 + 13) & 0xff) as u8)
            .collect();
        c_stream.write_all(&orig).await.unwrap();
        c_stream.shutdown().await.unwrap();

        let got = tokio::time::timeout(Duration::from_secs(4), host_task)
            .await
            .expect("220KB single-frame payload must complete rapidly with 256-seg window")
            .unwrap();
        assert_eq!(got, orig);
        rx_task.abort();
    }

    #[tokio::test]
    async fn punched_socket_siblings_cap_retains_up_to_32_candidates() {
        let std_sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        std_sock.set_nonblocking(true).unwrap();
        let sock = Arc::new(UdpSocket::from_std(std_sock).unwrap());
        let peer0: SocketAddr = "198.51.100.10:30000".parse().unwrap();
        stash_punched_client_socket_with_token(peer0, Arc::clone(&sock), Some(99));
        for i in 1..=20u16 {
            let sa = SocketAddr::new(peer0.ip(), 30000 + i * 10);
            stash_punched_client_socket_with_token(sa, Arc::clone(&sock), Some(99));
        }
        let (_, tok, siblings) =
            take_punched_client_socket_with_siblings(peer0).expect("punched socket available");
        assert_eq!(tok, Some(99));
        assert_eq!(
            siblings.len(),
            20,
            "all 20 distinct siblings must be retained under 32-sibling cap"
        );
    }

    #[test]
    fn build_syn_neighbor_probe_ports_handles_stride_clamping_and_fallback() {
        assert_eq!(
            build_syn_neighbor_probe_ports(40000, Some(2)),
            vec![40002, 40004, 40006, 40008, 40010, 40012]
        );
        assert_eq!(
            build_syn_neighbor_probe_ports(40000, Some(-3)),
            vec![39997, 39994, 39991, 39988, 39985, 39982]
        );
        assert_eq!(build_syn_neighbor_probe_ports(65530, Some(5)), vec![65535]);
        // Never emit privileged ports 1..=1023.
        assert_eq!(build_syn_neighbor_probe_ports(1025, Some(-3)), Vec::<u16>::new());
        assert_eq!(build_syn_neighbor_probe_ports(1028, Some(-3)), vec![1025]);
        // Out-of-range strides (|s| > 64) fall back to [+1, -1, +2, -2].
        assert_eq!(
            build_syn_neighbor_probe_ports(40000, Some(65)),
            vec![40001, 39999, 40002, 39998]
        );
        assert_eq!(
            build_syn_neighbor_probe_ports(40000, Some(-100)),
            vec![40001, 39999, 40002, 39998]
        );
        assert_eq!(
            build_syn_neighbor_probe_ports(40000, None),
            vec![40001, 39999, 40002, 39998]
        );
        assert_eq!(
            build_syn_neighbor_probe_ports(40000, Some(0)),
            vec![40001, 39999, 40002, 39998]
        );
        assert_eq!(
            build_syn_neighbor_probe_ports(1024, None),
            vec![1025, 1026]
        );
    }

    #[test]
    fn should_update_stream_peer_addr_enforces_auth_port_and_ip_gates() {
        let cur_v4: SocketAddr = "203.0.113.10:40000".parse().unwrap();
        let roamed_v4: SocketAddr = "203.0.113.10:45123".parse().unwrap();
        assert!(should_update_stream_peer_addr(cur_v4, roamed_v4, true));
        assert!(!should_update_stream_peer_addr(cur_v4, roamed_v4, false));

        for priv_port in [0u16, 53, 80, 1023] {
            let src = SocketAddr::new(cur_v4.ip(), priv_port);
            assert!(
                !should_update_stream_peer_addr(cur_v4, src, true),
                "port {priv_port} must be rejected"
            );
        }
        let min_ok = SocketAddr::new(cur_v4.ip(), 1024);
        assert!(should_update_stream_peer_addr(cur_v4, min_ok, true));

        let other_v4: SocketAddr = "198.51.100.99:45123".parse().unwrap();
        assert!(!should_update_stream_peer_addr(cur_v4, other_v4, true));

        let mapped_v6: SocketAddr = "[::ffff:203.0.113.10]:45123".parse().unwrap();
        assert!(should_update_stream_peer_addr(cur_v4, mapped_v6, true));

        let cur_v6: SocketAddr = "[240e:390:1122:3344::1]:40000".parse().unwrap();
        let same_64_v6: SocketAddr = "[240e:390:1122:3344::99]:45123".parse().unwrap();
        let diff_64_v6: SocketAddr = "[240e:390:1122:3345::1]:45123".parse().unwrap();
        assert!(should_update_stream_peer_addr(cur_v6, same_64_v6, true));
        assert!(!should_update_stream_peer_addr(cur_v6, same_64_v6, false));
        assert!(!should_update_stream_peer_addr(cur_v6, diff_64_v6, true));

        let ll_a: SocketAddr = "[fe80::1]:40000".parse().unwrap();
        let ll_b: SocketAddr = "[fe80::2]:45123".parse().unwrap();
        assert!(!should_update_stream_peer_addr(ll_a, ll_b, true));
        assert!(should_update_stream_peer_addr(
            ll_a,
            "[fe80::1]:45123".parse().unwrap(),
            true
        ));

        let unspec: SocketAddr = "0.0.0.0:45123".parse().unwrap();
        let mcast: SocketAddr = "224.0.0.1:45123".parse().unwrap();
        assert!(!should_update_stream_peer_addr(cur_v4, unspec, true));
        assert!(!should_update_stream_peer_addr(cur_v4, mcast, true));
    }
}
