//! Self-contained async RFC 6455 WebSocket framing & pure-Rust TLS (`wss://`) transport for `kuku-remote`.

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf};
use tokio::net::TcpStream;

const WS_MAGIC_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_WS_FRAME_BYTES: usize = 32 * 1024 * 1024;
const MAX_HTTP_HEADER_LINES: usize = 64;
const MAX_HTTP_HEADER_LINE_BYTES: usize = 8192;

static RUSTLS_CLIENT_CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();

pub(crate) fn rustls_client_config() -> io::Result<Arc<rustls::ClientConfig>> {
    if let Some(cfg) = RUSTLS_CLIENT_CONFIG.get() {
        return Ok(cfg.clone());
    }
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| io::Error::other(format!("TLS protocol config error: {e}")))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let arc = Arc::new(config);
    let _ = RUSTLS_CLIENT_CONFIG.set(arc.clone());
    Ok(arc)
}

/// Pure-Rust `rustls::ClientConfig` (bundled `webpki-roots` + `ring`, HTTP/1.1 ALPN) for `reqwest`
/// on Android where `rustls-platform-verifier-android` is not JVM-initialized by Tauri, and for
/// pooled multi-connection OTA range downloads (clones the shared `ClientConfig` so TLS 1.3 session
/// tickets resume in 0-RTT across parallel range workers while matching `reqwest`'s HTTP/1.1 codec).
pub fn rustls_http_client_config() -> io::Result<rustls::ClientConfig> {
    let mut cfg = (*rustls_client_config()?).clone();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(cfg)
}

/// Lock-free transport byte counter shared across a relay session's main WebSocket, all striped
/// `__media_*` / `__raw_*` substreams, and `KRP-UDP` datagrams so clients attest real bytes to
/// `KuKu Cloud` without adding a single mutex on the 144Hz media path.
pub struct RelayByteMeter {
    pub rx_bytes: AtomicU64,
    pub tx_bytes: AtomicU64,
    pub active_conns: AtomicU32,
    pub created_at: Instant,
}

impl RelayByteMeter {
    pub fn new() -> Self {
        Self {
            rx_bytes: AtomicU64::new(0),
            tx_bytes: AtomicU64::new(0),
            active_conns: AtomicU32::new(0),
            created_at: Instant::now(),
        }
    }
}

impl Default for RelayByteMeter {
    fn default() -> Self {
        Self::new()
    }
}

pub struct RelayByteMeterGuard {
    pub meter: Arc<RelayByteMeter>,
}

impl RelayByteMeterGuard {
    pub fn new(meter: Arc<RelayByteMeter>) -> Self {
        meter.active_conns.fetch_add(1, Ordering::Relaxed);
        Self { meter }
    }
}

impl Drop for RelayByteMeterGuard {
    fn drop(&mut self) {
        self.meter.active_conns.fetch_sub(1, Ordering::Relaxed);
    }
}

static RELAY_SESSION_METERS: OnceLock<RwLock<HashMap<String, Arc<RelayByteMeter>>>> =
    OnceLock::new();

fn relay_meter_map() -> &'static RwLock<HashMap<String, Arc<RelayByteMeter>>> {
    RELAY_SESSION_METERS.get_or_init(|| RwLock::new(HashMap::new()))
}

pub fn get_or_create_relay_byte_meter(session_id: &str, role: &'static str) -> Arc<RelayByteMeter> {
    let key = format!("{}:{role}", session_id.trim());
    if let Ok(g) = relay_meter_map().read()
        && let Some(m) = g.get(&key)
    {
        return Arc::clone(m);
    }
    let m = Arc::new(RelayByteMeter::new());
    if let Ok(mut g) = relay_meter_map().write() {
        if g.len() >= 512 {
            g.retain(|_, v| {
                v.active_conns.load(Ordering::Relaxed) > 0
                    || v.created_at.elapsed() < Duration::from_secs(30)
            });
        }
        return Arc::clone(g.entry(key).or_insert_with(|| Arc::clone(&m)));
    }
    m
}

pub fn lookup_relay_byte_meter(session_id: &str, role: &'static str) -> Option<Arc<RelayByteMeter>> {
    let key = format!("{}:{role}", session_id.trim());
    relay_meter_map()
        .read()
        .ok()
        .and_then(|g| g.get(&key).cloned())
}

pub fn remove_relay_byte_meter(session_id: &str, role: &'static str) {
    let key = format!("{}:{role}", session_id.trim());
    if let Ok(mut g) = relay_meter_map().write() {
        g.remove(&key);
    }
}

/// Extracts `(base_session_id, role)` from `/v1/relay/{sid}[__media_*]?role=controller|host&...`.
pub fn extract_relay_base_session_and_role(url: &str) -> Option<(String, &'static str)> {
    let (_, after_prefix) = url.split_once("/v1/relay/")?;
    let (raw_sid, query) = match after_prefix.split_once('?') {
        Some((s, q)) => (s, q),
        None => (after_prefix, ""),
    };
    let clean_raw = raw_sid.trim_end_matches('/');
    if clean_raw.is_empty() {
        return None;
    }
    let (base_sid, _) = kuku_proto::split_relay_substream_sid(clean_raw);
    let mut role: Option<&'static str> = None;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k.eq_ignore_ascii_case("role")
        {
            if v.eq_ignore_ascii_case("host") {
                role = Some("host");
            } else if v.eq_ignore_ascii_case("controller") {
                role = Some("controller");
            }
        }
    }
    Some((base_sid.to_owned(), role?))
}

/// Unified WebSocket byte stream supporting plain `ws://` TCP, `wss://` TLS, and NAT-punched `udp://` connections.
pub enum WsStream {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
    Udp(crate::udp_stream::UdpReliableStream),
    Metered {
        inner: Box<WsStream>,
        guard: RelayByteMeterGuard,
    },
}

impl WsStream {
    pub fn shared_client_udp(&self) -> Option<Arc<crate::udp_stream::SharedClientUdpTransport>> {
        match self {
            WsStream::Udp(u) => u.shared_client_udp(),
            WsStream::Metered { inner, .. } => inner.shared_client_udp(),
            _ => None,
        }
    }

    pub fn peer_addr(&self) -> Option<SocketAddr> {
        match self {
            WsStream::Plain(tcp) => tcp.peer_addr().ok(),
            WsStream::Tls(tls) => tls.get_ref().0.peer_addr().ok(),
            WsStream::Udp(udp) => Some(udp.peer_addr),
            WsStream::Metered { inner, .. } => inner.peer_addr(),
        }
    }

    pub(crate) fn local_addr(&self) -> Option<SocketAddr> {
        match self {
            WsStream::Plain(tcp) => tcp.local_addr().ok(),
            WsStream::Tls(tls) => tls.get_ref().0.local_addr().ok(),
            WsStream::Udp(udp) => udp.shared_client_udp()?.socket.local_addr().ok(),
            WsStream::Metered { inner, .. } => inner.local_addr(),
        }
    }
}

impl AsyncRead for WsStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            WsStream::Plain(s) => Pin::new(s).poll_read(cx, buf),
            WsStream::Tls(s) => Pin::new(&mut **s).poll_read(cx, buf),
            WsStream::Udp(s) => Pin::new(s).poll_read(cx, buf),
            WsStream::Metered { inner, guard } => {
                let before = buf.filled().len();
                let poll = Pin::new(&mut **inner).poll_read(cx, buf);
                if matches!(poll, Poll::Ready(Ok(()))) {
                    let delta = buf.filled().len().saturating_sub(before);
                    if delta > 0 {
                        guard.meter.rx_bytes.fetch_add(delta as u64, Ordering::Relaxed);
                    }
                }
                poll
            }
        }
    }
}

impl AsyncWrite for WsStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            WsStream::Plain(s) => Pin::new(s).poll_write(cx, buf),
            WsStream::Tls(s) => Pin::new(&mut **s).poll_write(cx, buf),
            WsStream::Udp(s) => Pin::new(s).poll_write(cx, buf),
            WsStream::Metered { inner, guard } => {
                let poll = Pin::new(&mut **inner).poll_write(cx, buf);
                if let Poll::Ready(Ok(n)) = poll
                    && n > 0
                {
                    guard.meter.tx_bytes.fetch_add(n as u64, Ordering::Relaxed);
                }
                poll
            }
        }
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            WsStream::Plain(s) => Pin::new(s).poll_write_vectored(cx, bufs),
            WsStream::Tls(s) => Pin::new(&mut **s).poll_write_vectored(cx, bufs),
            WsStream::Udp(s) => Pin::new(s).poll_write_vectored(cx, bufs),
            WsStream::Metered { inner, guard } => {
                let poll = Pin::new(&mut **inner).poll_write_vectored(cx, bufs);
                if let Poll::Ready(Ok(n)) = poll
                    && n > 0
                {
                    guard.meter.tx_bytes.fetch_add(n as u64, Ordering::Relaxed);
                }
                poll
            }
        }
    }

    fn is_write_vectored(&self) -> bool {
        match self {
            WsStream::Plain(s) => s.is_write_vectored(),
            WsStream::Tls(s) => s.is_write_vectored(),
            WsStream::Udp(s) => s.is_write_vectored(),
            WsStream::Metered { inner, .. } => inner.is_write_vectored(),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            WsStream::Plain(s) => Pin::new(s).poll_flush(cx),
            WsStream::Tls(s) => Pin::new(&mut **s).poll_flush(cx),
            WsStream::Udp(s) => Pin::new(s).poll_flush(cx),
            WsStream::Metered { inner, .. } => Pin::new(&mut **inner).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            WsStream::Plain(s) => Pin::new(s).poll_shutdown(cx),
            WsStream::Tls(s) => Pin::new(&mut **s).poll_shutdown(cx),
            WsStream::Udp(s) => Pin::new(s).poll_shutdown(cx),
            WsStream::Metered { inner, .. } => Pin::new(&mut **inner).poll_shutdown(cx),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsFrame {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close(Vec<u8>),
}

/// Parses an RFC 6455 Close frame payload (`2-byte big-endian code` + optional UTF-8 reason).
pub fn parse_ws_close_payload(payload: &[u8]) -> Option<(u16, String)> {
    if payload.len() < 2 {
        return None;
    }
    let code = u16::from_be_bytes([payload[0], payload[1]]);
    let reason = String::from_utf8_lossy(&payload[2..]).trim().to_owned();
    Some((code, reason))
}

async fn read_bounded_line<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    out: &mut String,
) -> io::Result<usize> {
    out.clear();
    let mut total = 0usize;
    loop {
        let buf = reader.fill_buf().await?;
        if buf.is_empty() {
            return Ok(total);
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let slice = &buf[..=pos];
            if total + slice.len() > MAX_HTTP_HEADER_LINE_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "HTTP upgrade header line exceeds limit",
                ));
            }
            let chunk = std::str::from_utf8(slice).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid UTF-8 in HTTP header")
            })?;
            out.push_str(chunk);
            total += slice.len();
            reader.consume(pos + 1);
            return Ok(total);
        }
        let len = buf.len();
        if total + len > MAX_HTTP_HEADER_LINE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "HTTP upgrade header line exceeds limit",
            ));
        }
        let chunk = std::str::from_utf8(buf).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "invalid UTF-8 in HTTP header")
        })?;
        out.push_str(chunk);
        total += len;
        reader.consume(len);
    }
}

/// Performs an HTTP/1.1 WebSocket server upgrade handshake and returns `(request_path, raw_stream)`.
pub async fn accept_ws_upgrade(stream: TcpStream) -> io::Result<(String, TcpStream)> {
    let (path, raw, _leftover) = accept_ws_upgrade_with_leftover(stream).await?;
    Ok((path, raw))
}

/// Performs an HTTP/1.1 WebSocket server upgrade handshake and returns
/// `(request_path, raw_stream, pipelined_leftover_bytes)`.
pub async fn accept_ws_upgrade_with_leftover(
    stream: TcpStream,
) -> io::Result<(String, TcpStream, Vec<u8>)> {
    let (path, raw, leftover, _proxied) =
        accept_ws_upgrade_with_leftover_and_proxy_check(stream).await?;
    Ok((path, raw, leftover))
}

/// Same as [`accept_ws_upgrade_with_leftover`], additionally reporting `has_proxy_headers == true`
/// when the HTTP Upgrade request carried reverse-proxy forwarding headers (`X-Forwarded-For`,
/// `X-Real-IP`, `Forwarded`, `Via`, `CF-Connecting-IP`) so `serve_krp_ws_stream` clamps reverse-proxied
/// sessions to mandatory `DirectCipherMode::Full`.
pub async fn accept_ws_upgrade_with_leftover_and_proxy_check(
    stream: TcpStream,
) -> io::Result<(String, TcpStream, Vec<u8>, bool)> {
    configure_low_latency_tcp(&stream);
    accept_ws_upgrade_stream_with_leftover_and_proxy_check(stream).await
}

/// Same as [`accept_ws_upgrade_with_leftover_and_proxy_check`], additionally replying with a
/// keyed `X-KuKu-Host-Proof` SHA-256 digest when the client sends `X-KuKu-Probe: 1` so LAN/mesh
/// liveness probes can confirm both protocol liveness and host identity without leaking plaintext
/// `host_id` to unauthenticated scanners.
pub async fn accept_ws_upgrade_with_leftover_proxy_and_host_proof(
    stream: TcpStream,
    host_id: &str,
) -> io::Result<(String, TcpStream, Vec<u8>, bool)> {
    configure_low_latency_tcp(&stream);
    accept_ws_upgrade_stream_with_leftover_proxy_and_host_proof(stream, Some(host_id)).await
}

/// Computes the deterministic lowercase-hex SHA-256 proof binding `host_id` to the WebSocket
/// upgrade challenge `ws_key` for `X-KuKu-Probe: 1` liveness checks (`#97`).
pub fn compute_krp_probe_host_proof(host_id: &str, ws_key: &str) -> String {
    use ring::digest::{SHA256, digest};
    let payload = format!("kuku-probe-v1:{}:{}", host_id.trim(), ws_key.trim());
    kuku_proto::hex_encode(digest(&SHA256, payload.as_bytes()).as_ref())
}

/// Generic HTTP/1.1 WebSocket server upgrade over any async byte stream (`TcpStream` or `UdpReliableStream`).
pub async fn accept_ws_upgrade_stream<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
) -> io::Result<(String, S)> {
    let (path, raw, _leftover) = accept_ws_upgrade_stream_with_leftover(stream).await?;
    Ok((path, raw))
}

/// Generic HTTP/1.1 WebSocket server upgrade returning any pipelined post-header WebSocket frame bytes
/// buffered inside `BufReader` after `\r\n\r\n` so pre-auth `ClientE2eeInit` frames are never lost.
pub async fn accept_ws_upgrade_stream_with_leftover<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
) -> io::Result<(String, S, Vec<u8>)> {
    let (path, raw, leftover, _proxied) =
        accept_ws_upgrade_stream_with_leftover_and_proxy_check(stream).await?;
    Ok((path, raw, leftover))
}

pub async fn accept_ws_upgrade_stream_with_leftover_and_proxy_check<
    S: AsyncRead + AsyncWrite + Unpin,
>(
    stream: S,
) -> io::Result<(String, S, Vec<u8>, bool)> {
    accept_ws_upgrade_stream_with_leftover_proxy_and_host_proof(stream, None).await
}

pub async fn accept_ws_upgrade_stream_with_leftover_proxy_and_host_proof<
    S: AsyncRead + AsyncWrite + Unpin,
>(
    stream: S,
    host_id_for_probe: Option<&str>,
) -> io::Result<(String, S, Vec<u8>, bool)> {
    let mut reader = BufReader::new(stream);
    let mut req_line = String::new();
    let first_n = tokio::time::timeout(
        Duration::from_secs(10),
        read_bounded_line(&mut reader, &mut req_line),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "WebSocket handshake timed out"))??;
    if first_n == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "empty HTTP request"));
    }
    let path = req_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .to_owned();

    let mut ws_key: Option<String> = None;
    let mut has_proxy_headers = false;
    let mut is_krp_probe = false;
    let mut saw_header_end = false;
    for _ in 0..MAX_HTTP_HEADER_LINES {
        let mut line = String::new();
        let n = tokio::time::timeout(
            Duration::from_secs(10),
            read_bounded_line(&mut reader, &mut line),
        )
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "WebSocket handshake timed out"))??;
        if n == 0 || line == "\r\n" || line == "\n" {
            saw_header_end = true;
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key_trimmed = k.trim();
            if key_trimmed.eq_ignore_ascii_case("sec-websocket-key") {
                ws_key = Some(v.trim().to_owned());
            } else if key_trimmed.eq_ignore_ascii_case("x-kuku-probe") && v.trim() == "1" {
                is_krp_probe = true;
            } else if key_trimmed.eq_ignore_ascii_case("x-forwarded-for")
                || key_trimmed.eq_ignore_ascii_case("x-real-ip")
                || key_trimmed.eq_ignore_ascii_case("forwarded")
                || key_trimmed.eq_ignore_ascii_case("via")
                || key_trimmed.eq_ignore_ascii_case("cf-connecting-ip")
            {
                has_proxy_headers = true;
            }
        }
    }
    if !saw_header_end {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "HTTP upgrade header count exceeds limit",
        ));
    }

    let leftover = reader.buffer().to_vec();
    let mut raw = reader.into_inner();
    let Some(key) = ws_key else {
        let _ = raw
            .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
            .await;
        return Err(io::Error::new(io::ErrorKind::InvalidData, "missing Sec-WebSocket-Key"));
    };

    let accept = compute_ws_accept_key(&key);
    let proof_hdr = if is_krp_probe
        && let Some(hid) = host_id_for_probe.map(str::trim).filter(|s| !s.is_empty())
    {
        format!(
            "X-KuKu-Host-Proof: {}\r\n",
            compute_krp_probe_host_proof(hid, &key)
        )
    } else {
        String::new()
    };
    let resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\
         {proof_hdr}\r\n"
    );
    raw.write_all(resp.as_bytes()).await?;
    raw.flush().await?;
    Ok((path, raw, leftover, has_proxy_headers))
}

fn constant_time_eq_ascii(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Probes whether `addr` hosts a live KuKu KRP server rather than a transparent TCP proxy / TUN
/// fake-accept listener (`#97`).
///
/// Performs:
/// 1. HTTP/1.1 WebSocket Upgrade (`101 Switching Protocols` + valid `Sec-WebSocket-Accept`),
///    sending `X-KuKu-Probe: 1`.
/// 2. When `expected_host_id` is `Some` and the peer returns `X-KuKu-Host-Proof`, strictly verifies
///    the keyed SHA-256 digest (rejecting wrong/reassigned hosts without leaking plaintext IDs).
///    If the header is absent (older `<= v0.1.9.038` KRP hosts), continues to step 3 for full
///    backward compatibility.
/// 3. A 1-RTT KRP X25519 E2EE handshake (`[0x7E, 0x01, client_pub]` -> `[0x7E, 0x02, host_pub]`)
///    without ever sending `Hello` (zero brute-force strikes, zero approval popups).
pub async fn probe_krp_endpoint_alive(
    addr: &str,
    expected_host_id: Option<&str>,
    timeout: Duration,
) -> bool {
    let addr = addr.trim().to_owned();
    let expected_host_id = expected_host_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    tokio::time::timeout(timeout, async move {
        use tokio::io::AsyncReadExt;
        let Some((host, port)) = split_host_and_port(&addr) else {
            return false;
        };
        let connect_addr = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        let Ok(stream) = TcpStream::connect(&connect_addr).await else {
            return false;
        };
        configure_low_latency_tcp(&stream);

        let key_bytes: [u8; 16] = rand::random();
        let ws_key = base64_encode(&key_bytes);
        let expected_accept = compute_ws_accept_key(&ws_key);
        let host_hdr = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        let req = format!(
            "GET / HTTP/1.1\r\n\
             Host: {host_hdr}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: {ws_key}\r\n\
             X-KuKu-Probe: 1\r\n\r\n"
        );
        let mut reader = BufReader::new(stream);
        if reader.get_mut().write_all(req.as_bytes()).await.is_err() {
            return false;
        }
        if reader.get_mut().flush().await.is_err() {
            return false;
        }

        let mut status_line = String::new();
        let Ok(n0) = read_bounded_line(&mut reader, &mut status_line).await else {
            return false;
        };
        if n0 == 0 {
            return false;
        }
        let status_code = status_line.split_whitespace().nth(1).unwrap_or("");
        if status_code != "101" {
            return false;
        }

        let mut ws_accept: Option<String> = None;
        let mut host_proof: Option<String> = None;
        let mut saw_end = false;
        for _ in 0..MAX_HTTP_HEADER_LINES {
            let mut line = String::new();
            let Ok(n) = read_bounded_line(&mut reader, &mut line).await else {
                return false;
            };
            if n == 0 || line == "\r\n" || line == "\n" {
                saw_end = true;
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                let kt = k.trim();
                if kt.eq_ignore_ascii_case("sec-websocket-accept") {
                    ws_accept = Some(v.trim().to_owned());
                } else if kt.eq_ignore_ascii_case("x-kuku-host-proof") {
                    host_proof = Some(v.trim().to_ascii_lowercase());
                }
            }
        }
        if !saw_end {
            return false;
        }
        if ws_accept.as_deref() != Some(expected_accept.as_str()) {
            return false;
        }
        if let (Some(proof), Some(exp_id)) = (host_proof.as_deref(), expected_host_id.as_deref()) {
            let expected_proof = compute_krp_probe_host_proof(exp_id, &ws_key);
            if !constant_time_eq_ascii(proof, &expected_proof) {
                return false;
            }
        }

        let mut rx_buf = reader.buffer().to_vec();
        let mut raw = reader.into_inner();
        let Ok((hs, init_frame)) = crate::e2ee::E2eeClientHandshake::start() else {
            return false;
        };
        if write_ws_frame(&mut raw, 0x2, &init_frame, true)
            .await
            .is_err()
        {
            return false;
        }

        let mut chunk = [0u8; 1024];
        loop {
            match try_pop_ws_frame(&mut rx_buf) {
                Ok(Some(WsFrame::Binary(bin))) => {
                    let ok = hs.finish(&bin).is_ok();
                    if ok {
                        let _ = write_ws_frame(&mut raw, 0x8, &[0x03, 0xE8], true).await;
                    }
                    return ok;
                }
                Ok(Some(WsFrame::Ping(_) | WsFrame::Pong(_))) => continue,
                Ok(Some(WsFrame::Close(_) | WsFrame::Text(_))) => return false,
                Ok(None) => {
                    if rx_buf.len() > 4096 {
                        return false;
                    }
                    let Ok(n) = raw.read(&mut chunk).await else {
                        return false;
                    };
                    if n == 0 {
                        return false;
                    }
                    rx_buf.extend_from_slice(&chunk[..n]);
                }
                Err(_) => return false,
            }
        }
    })
    .await
    .unwrap_or(false)
}

fn strip_port_for_sni(authority: &str) -> &str {
    if let Some(bracketed) = authority.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or(authority)
    } else if authority.matches(':').count() == 1 {
        authority.split(':').next().unwrap_or(authority)
    } else {
        authority
    }
}

/// Parses either `host:port`, `ws://host[:port]/path?query`, `wss://host[:port]/path?query`, or `udp://host:port`.
pub fn parse_ws_endpoint(target: &str, default_path: &str) -> io::Result<(String, String, String)> {
    let trimmed = target.trim();
    if let Some(rest) = trimmed.strip_prefix("udp://") {
        let (authority, path_and_query) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, default_path),
        };
        return Ok((authority.to_owned(), authority.to_owned(), path_and_query.to_owned()));
    }
    if let Some(rest) = trimmed.strip_prefix("wss://") {
        let (authority, path_and_query) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, default_path),
        };
        let has_port = if authority.starts_with('[') {
            authority.contains("]:")
        } else {
            authority.contains(':')
        };
        let tcp_addr = if has_port {
            authority.to_owned()
        } else {
            format!("{authority}:443")
        };
        return Ok((tcp_addr, authority.to_owned(), path_and_query.to_owned()));
    }
    if let Some(rest) = trimmed.strip_prefix("ws://") {
        let (authority, path_and_query) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, default_path),
        };
        let has_port = if authority.starts_with('[') {
            authority.contains("]:")
        } else {
            authority.contains(':')
        };
        let tcp_addr = if has_port {
            authority.to_owned()
        } else {
            format!("{authority}:80")
        };
        return Ok((tcp_addr, authority.to_owned(), path_and_query.to_owned()));
    }
    Ok((trimmed.to_owned(), trimmed.to_owned(), default_path.to_owned()))
}

type LocalIpv6LanPrefixesCacheEntry = Option<(Instant, Vec<u64>)>;

static LOCAL_IPV6_LAN_PREFIXES_CACHE: OnceLock<std::sync::Mutex<LocalIpv6LanPrefixesCacheEntry>> =
    OnceLock::new();
static LOCAL_IPV6_LAN_PREFIXES_GEN: AtomicU64 = AtomicU64::new(0);

fn local_ipv6_lan_prefixes() -> Vec<u64> {
    let lock = LOCAL_IPV6_LAN_PREFIXES_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    let cache_gen = {
        if let Ok(guard) = lock.lock()
            && let Some((at, ref cached)) = *guard
            && at.elapsed() < std::time::Duration::from_secs(20)
        {
            return cached.clone();
        }
        LOCAL_IPV6_LAN_PREFIXES_GEN.load(Ordering::Acquire)
    };
    let mut prefixes = Vec::new();
    for raw in crate::discovery::detect_local_lan_ips(0) {
        if let Ok(sa) = raw.parse::<std::net::SocketAddr>()
            && let std::net::IpAddr::V6(v6) = sa.ip()
            && crate::discovery::is_usable_direct_ipv6(v6)
        {
            let o = v6.octets();
            let pfx = u64::from_be_bytes([o[0], o[1], o[2], o[3], o[4], o[5], o[6], o[7]]);
            if !prefixes.contains(&pfx) {
                prefixes.push(pfx);
            }
        }
    }
    if let Ok(mut guard) = lock.lock()
        && LOCAL_IPV6_LAN_PREFIXES_GEN.load(Ordering::Acquire) == cache_gen
    {
        *guard = Some((std::time::Instant::now(), prefixes.clone()));
    }
    prefixes
}

/// Returns true when the IP belongs to a private/loopback LAN network or shares a local `/64`
/// IPv6 subnet with this host (eligible for LAN FPS tiers without WAN micro-pacing).
pub fn is_private_lan_ip(ip: &std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        std::net::IpAddr::V6(v6) => {
            if v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local() {
                return true;
            }
            if crate::discovery::is_usable_direct_ipv6(*v6) {
                let o = v6.octets();
                let pfx = u64::from_be_bytes([o[0], o[1], o[2], o[3], o[4], o[5], o[6], o[7]]);
                return local_ipv6_lan_prefixes().contains(&pfx);
            }
            false
        }
    }
}

/// Returns true when `ip` is a non-global IPv4/IPv6 address (loopback, RFC1918 private, link-local
/// `169.254.0.0/16` / `fe80::/10`, CGNAT `100.64.0.0/10`, `0.0.0.0/8`, multicast/broadcast, IPv6 ULA
/// `fc00::/7`, unspecified `::`, or IPv4-mapped/compatible IPv6 such as `::ffff:127.0.0.1`) that
/// MUST NEVER be reached via DNS resolution of a public Official / Community WAN relay domain.
pub fn is_non_global_relay_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let oct = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || oct[0] == 0
                || (oct[0] == 100 && (oct[1] & 0xc0) == 64)
                || v4.is_multicast()
                || v4.is_broadcast()
        }
        std::net::IpAddr::V6(v6) => {
            if v6.is_loopback() || v6.is_unspecified() {
                return true;
            }
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_non_global_relay_ip(std::net::IpAddr::V4(v4));
            }
            let segs = v6.segments();
            if segs[..6] == [0, 0, 0, 0, 0, 0] {
                return true;
            }
            let seg0 = segs[0];
            (seg0 & 0xfe00) == 0xfc00 || (seg0 & 0xffc0) == 0xfe80 || v6.is_multicast()
        }
    }
}

/// Returns true when `host` is a DNS domain name (not empty, not `localhost` / `*.localhost`, and
/// not an IPv4/IPv6 literal).
pub fn is_domain_hostname(host: &str) -> bool {
    let clean = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.');
    !clean.is_empty()
        && !clean.eq_ignore_ascii_case("localhost")
        && !clean.to_ascii_lowercase().ends_with(".localhost")
        && clean.parse::<std::net::IpAddr>().is_err()
}

static PUBLIC_WAN_RELAY_GUARDS: OnceLock<RwLock<HashMap<String, Instant>>> = OnceLock::new();

fn public_wan_relay_guard_map() -> &'static RwLock<HashMap<String, Instant>> {
    PUBLIC_WAN_RELAY_GUARDS.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Marks an Official / Community WAN relay WebSocket URL (`!is_self_hosted && !cloud_is_local`) so
/// both the primary `/v1/relay/{sid}` handshake and any spawned `__media_*` lane connections reject
/// DNS-rebinding resolutions to loopback / RFC1918 / link-local / CGNAT / ULA addresses.
pub fn mark_public_wan_relay_target(ws_url: &str) {
    let Ok((tcp_addr, host_hdr, path)) = parse_ws_endpoint(ws_url, "/") else {
        return;
    };
    if !path.starts_with("/v1/relay/") || !is_domain_hostname(strip_port_for_sni(&host_hdr)) {
        return;
    }
    let now = Instant::now();
    if let Ok(mut g) = public_wan_relay_guard_map().write() {
        if g.len() >= 512 {
            g.retain(|_, ts| ts.elapsed() < Duration::from_secs(600));
        }
        if let Some((base_sid, role)) = extract_relay_base_session_and_role(ws_url) {
            g.insert(format!("sid:{base_sid}:{role}"), now);
        }
        g.insert(format!("auth:{}", tcp_addr.to_ascii_lowercase()), now);
    }
}

/// Returns true if `ws_url` was marked as an Official / Community public WAN relay target whose
/// DNS resolution must strictly yield global unicast IPs.
pub fn is_marked_public_wan_relay_target(ws_url: &str) -> bool {
    let Ok((tcp_addr, host_hdr, path)) = parse_ws_endpoint(ws_url, "/") else {
        return false;
    };
    if !path.starts_with("/v1/relay/") || !is_domain_hostname(strip_port_for_sni(&host_hdr)) {
        return false;
    }
    let Ok(g) = public_wan_relay_guard_map().read() else {
        return false;
    };
    let ttl = Duration::from_secs(600);
    if let Some((base_sid, role)) = extract_relay_base_session_and_role(ws_url)
        && let Some(ts) = g.get(&format!("sid:{base_sid}:{role}"))
        && ts.elapsed() < ttl
    {
        return true;
    }
    g.get(&format!("auth:{}", tcp_addr.to_ascii_lowercase()))
        .is_some_and(|ts| ts.elapsed() < ttl)
}

/// Returns true when `v4` is a real public unicast IPv4 (excluding RFC1918 private LAN, loopback,
/// link-local, CGNAT/overlay `100.64.0.0/10`, and `198.18.0.0/15` Fake-IP TUN ranges).
pub fn is_public_unicast_ipv4(v4: std::net::Ipv4Addr) -> bool {
    let o = v4.octets();
    !v4.is_private()
        && !v4.is_loopback()
        && !v4.is_link_local()
        && !v4.is_broadcast()
        && !v4.is_multicast()
        && !v4.is_unspecified()
        && o[0] != 0
        && !(o[0] == 198 && (o[1] == 18 || o[1] == 19))
        && !crate::discovery::is_cgnat_or_sdwan_ipv4(v4)
}

pub fn is_fake_tun_ipv4(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 198 && (o[1] == 18 || o[1] == 19)
        }
        std::net::IpAddr::V6(_) => false,
    }
}

/// Resolves real public `A` records directly over the physical hardware NIC (`223.5.5.5:53` &
/// `119.29.29.29:53`) when OS DNS is intercepted by a `198.18.0.0/15` Fake-IP TUN interface,
/// allowing domestic Cloud/Relay/STUN domains to bypass overseas VPN tunnels while keeping the Fake-IP
/// fallback intact for genuinely proxy-only destinations.
pub(crate) async fn resolve_real_ipv4_via_physical_dns(
    host: &str,
    port: u16,
    phys_bind: (std::net::Ipv4Addr, Option<u32>),
    timeout: Duration,
) -> Vec<SocketAddr> {
    let clean = host.trim().trim_end_matches('.');
    if clean.is_empty() || clean.contains(':') || clean.parse::<std::net::Ipv4Addr>().is_ok() {
        return Vec::new();
    }
    let mut q = Vec::with_capacity(64);
    let txid: u16 = rand::random();
    q.extend_from_slice(&txid.to_be_bytes());
    q.extend_from_slice(&[0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    for label in clean.split('.') {
        let b = label.as_bytes();
        if b.is_empty() || b.len() > 63 {
            return Vec::new();
        }
        q.push(b.len() as u8);
        q.extend_from_slice(b);
    }
    q.push(0);
    q.extend_from_slice(&[0x00, 0x01, 0x00, 0x01]); // QTYPE = A, QCLASS = IN

    let Ok(s2) = socket2::Socket::new(
        socket2::Domain::IPV4,
        socket2::Type::DGRAM,
        Some(socket2::Protocol::UDP),
    ) else {
        return Vec::new();
    };
    let sref = socket2::SockRef::from(&s2);
    crate::discovery::disable_windows_udp_connreset_raw(&sref);
    let allow_if_pin =
        !cfg!(target_os = "android") || !crate::discovery::is_any_tun_adapter_active();
    if allow_if_pin {
        crate::discovery::bind_ipv4_socket_to_interface(&sref, phys_bind.1);
    }
    let bind_sa = SocketAddr::from((phys_bind.0, 0));
    if s2.bind(&bind_sa.into()).is_err() {
        return Vec::new();
    }
    let _ = s2.set_nonblocking(true);
    let std_u: std::net::UdpSocket = s2.into();
    let Ok(sock) = tokio::net::UdpSocket::from_std(std_u) else {
        return Vec::new();
    };
    for ns in [
        SocketAddr::from(([223, 5, 5, 5], 53)),
        SocketAddr::from(([119, 29, 29, 29], 53)),
        SocketAddr::from(([114, 114, 114, 114], 53)),
        SocketAddr::from(([1, 1, 1, 1], 53)),
    ] {
        let _ = sock.send_to(&q, ns).await;
    }

    let mut buf = [0u8; 512];
    let Ok(Ok((n, _))) = tokio::time::timeout(timeout, sock.recv_from(&mut buf)).await else {
        return Vec::new();
    };
    if n < 12 || u16::from_be_bytes([buf[0], buf[1]]) != txid {
        return Vec::new();
    }
    let qdcount = u16::from_be_bytes([buf[4], buf[5]]) as usize;
    let ancount = u16::from_be_bytes([buf[6], buf[7]]) as usize;
    let mut pos = 12usize;
    let skip_name = |b: &[u8], mut p: usize| -> Option<usize> {
        let mut jumps = 0usize;
        loop {
            if p >= b.len() || jumps > 16 {
                return None;
            }
            let len = b[p];
            if len == 0 {
                return Some(p + 1);
            }
            if (len & 0xC0) == 0xC0 {
                return (p + 2 <= b.len()).then_some(p + 2);
            }
            p = p.checked_add(1 + (len as usize))?;
            jumps += 1;
        }
    };
    for _ in 0..qdcount {
        let Some(next) = skip_name(&buf[..n], pos) else {
            return Vec::new();
        };
        if next + 4 > n {
            return Vec::new();
        }
        pos = next + 4;
    }
    let mut out = Vec::new();
    for _ in 0..ancount.min(8) {
        let Some(next) = skip_name(&buf[..n], pos) else {
            break;
        };
        if next + 10 > n {
            break;
        }
        let rtype = u16::from_be_bytes([buf[next], buf[next + 1]]);
        let rclass = u16::from_be_bytes([buf[next + 2], buf[next + 3]]);
        let rdlen = u16::from_be_bytes([buf[next + 8], buf[next + 9]]) as usize;
        let rdata = next + 10;
        if rdata + rdlen > n {
            break;
        }
        if rtype == 1 && rclass == 1 && rdlen == 4 {
            let v4 = std::net::Ipv4Addr::new(
                buf[rdata],
                buf[rdata + 1],
                buf[rdata + 2],
                buf[rdata + 3],
            );
            if is_public_unicast_ipv4(v4) {
                let sa = SocketAddr::new(std::net::IpAddr::V4(v4), port);
                if !out.contains(&sa) {
                    out.push(sa);
                }
            }
        }
        pos = rdata + rdlen;
    }
    out
}

#[allow(clippy::type_complexity)]
static DNS_CACHE: OnceLock<RwLock<HashMap<String, (Vec<SocketAddr>, Instant)>>> = OnceLock::new();

const TUN_WS_PREFER_OS_ROUTE_TTL: Duration = Duration::from_secs(600);
#[allow(clippy::type_complexity)]
static TUN_WS_PREFER_OS_ROUTE: OnceLock<
    RwLock<HashMap<String, (bool, Instant, Option<std::net::Ipv4Addr>)>>,
> = OnceLock::new();

fn current_tun_ws_egress_v4() -> Option<std::net::Ipv4Addr> {
    crate::discovery::find_primary_physical_egress_v4_if_tun_active()
        .map(|(ip, _)| ip)
        .or_else(|| {
            crate::discovery::collect_all_physical_lan_ifaces_v4()
                .first()
                .map(|iface| iface.ip)
        })
}

fn prefers_os_tun_ws_route_for_egress(
    host_only: &str,
    current_egress: Option<std::net::Ipv4Addr>,
) -> bool {
    let key = host_only.trim().to_ascii_lowercase();
    if key.is_empty() {
        return false;
    }
    TUN_WS_PREFER_OS_ROUTE
        .get_or_init(|| RwLock::new(HashMap::new()))
        .read()
        .ok()
        .and_then(|g| g.get(&key).copied())
        .is_some_and(|(prefer, ts, recorded_egress)| {
            prefer
                && ts.elapsed() < TUN_WS_PREFER_OS_ROUTE_TTL
                && recorded_egress == current_egress
        })
}

fn prefers_os_tun_ws_route(host_only: &str) -> bool {
    prefers_os_tun_ws_route_for_egress(host_only, current_tun_ws_egress_v4())
}

fn mark_prefer_os_tun_ws_route_for_egress(
    host_only: &str,
    prefer: bool,
    current_egress: Option<std::net::Ipv4Addr>,
) {
    let key = host_only.trim().to_ascii_lowercase();
    if key.is_empty() {
        return;
    }
    if let Ok(mut g) = TUN_WS_PREFER_OS_ROUTE
        .get_or_init(|| RwLock::new(HashMap::new()))
        .write()
    {
        if prefer {
            if g.len() > 128 {
                g.retain(|_, (pref, ts, eg)| {
                    *pref && ts.elapsed() < TUN_WS_PREFER_OS_ROUTE_TTL && *eg == current_egress
                });
            }
            g.insert(key, (true, Instant::now(), current_egress));
        } else {
            g.remove(&key);
        }
    }
}

fn mark_prefer_os_tun_ws_route(host_only: &str, prefer: bool) {
    mark_prefer_os_tun_ws_route_for_egress(host_only, prefer, current_tun_ws_egress_v4());
}

/// Explicitly clears cached OS/TUN WebSocket route preferences when user proxy settings change.
pub fn clear_tun_ws_route_preferences() {
    if let Some(pref) = TUN_WS_PREFER_OS_ROUTE.get()
        && let Ok(mut g) = pref.write()
    {
        g.clear();
    }
}

/// Clears cached DNS resolutions so reconnects after Windows sleep/wake or NIC switches resolve fresh routes,
/// while preserving same-NIC `TUN_WS_PREFER_OS_ROUTE` entries (keyed by physical egress IPv4).
pub fn flush_dns_cache() {
    if let Some(cache) = DNS_CACHE.get()
        && let Ok(mut g) = cache.write()
    {
        g.clear();
    }
    if let Some(v6_pref) = LOCAL_IPV6_LAN_PREFIXES_CACHE.get()
        && let Ok(mut g) = v6_pref.lock()
    {
        LOCAL_IPV6_LAN_PREFIXES_GEN.fetch_add(1, Ordering::Release);
        *g = None;
    }
}

/// Lightweight TCP reachability probe that honors physical-NIC TUN bypass when `addr` is a
/// numeric `SocketAddr`, falling back to OS resolution for hostnames.
pub async fn probe_tcp_addr_with_tun_bypass(addr: &str) -> std::io::Result<()> {
    if let Ok(sa) = addr.parse::<SocketAddr>() {
        connect_single_tuned_tcp_addr_with_mode(sa, WsDialRouteMode::Auto)
            .await
            .map(|_| ())
    } else {
        tokio::net::TcpStream::connect(addr).await.map(|_| ())
    }
}

pub(crate) fn invalidate_dns_cache_host(tcp_addr: &str) {
    if let Some(cache) = DNS_CACHE.get()
        && let Ok(mut g) = cache.write()
    {
        g.remove(tcp_addr);
    }
}

fn sanitize_cached_dns_addrs(
    addrs: Vec<SocketAddr>,
    tun_active: bool,
    is_explicit_direct: bool,
) -> Option<Vec<SocketAddr>> {
    if !tun_active {
        let filtered: Vec<SocketAddr> = addrs
            .into_iter()
            .filter(|a| !is_fake_tun_ipv4(a.ip()))
            .collect();
        return (!filtered.is_empty()).then_some(filtered);
    }
    if is_explicit_direct {
        if addrs.iter().all(|a| is_fake_tun_ipv4(a.ip())) {
            return None;
        }
        let filtered: Vec<SocketAddr> = addrs
            .into_iter()
            .filter(|a| !is_fake_tun_ipv4(a.ip()))
            .collect();
        return (!filtered.is_empty()).then_some(filtered);
    }
    Some(addrs)
}

fn partition_primary_and_fake_tun_addrs(
    addrs: Vec<SocketAddr>,
) -> (Vec<SocketAddr>, Vec<SocketAddr>) {
    let mut real_addrs = Vec::new();
    let mut fake_addrs = Vec::new();
    for sa in addrs {
        if is_fake_tun_ipv4(sa.ip()) {
            fake_addrs.push(sa);
        } else {
            real_addrs.push(sa);
        }
    }
    (real_addrs, fake_addrs)
}

fn promote_winning_addr(tcp_addr: &str, winner: SocketAddr) {
    // Never promote a local userspace Fake-IP TUN SYN-ACK (`198.18.0.0/15`) ahead of real public IPs.
    if is_fake_tun_ipv4(winner.ip()) {
        return;
    }
    let cache = DNS_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Ok(mut g) = cache.write()
        && let Some((addrs, _)) = g.get_mut(tcp_addr) {
            if let Some(pos) = addrs.iter().position(|&a| a == winner) {
                if pos > 0 {
                    addrs.remove(pos);
                    addrs.insert(0, winner);
                }
            } else {
                addrs.insert(0, winner);
            }
        }
}

/// Tunes a localhost `127.0.0.1` `frame_ws` socket with `TCP_NODELAY` and `4 MiB` kernel buffers so
/// Win32 modal window drag/resize loops (`WM_ENTERSIZEMOVE`) never stall or drop the WebView stream.
pub fn tune_loopback_frame_socket(stream: &TcpStream) {
    let _ = stream.set_nodelay(true);
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let sock_ref = socket2::SockRef::from(stream);
        let _ = sock_ref.set_send_buffer_size(4 * 1024 * 1024);
        let _ = sock_ref.set_recv_buffer_size(4 * 1024 * 1024);
    }
}

/// Sets `TCP_NOTSENT_LOWAT` on supported Unix/Apple/Linux/Android targets to cap queued
/// unsent kernel bytes and eliminate relay bufferbloat.
pub fn apply_tcp_notsent_lowat(stream: &TcpStream, lowat_bytes: usize) {
    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios"
    ))]
    {
        use std::os::fd::AsRawFd;
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        const KUKU_TCP_NOTSENT_LOWAT: libc::c_int = 0x201;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        const KUKU_TCP_NOTSENT_LOWAT: libc::c_int = 25;
        let lowat = lowat_bytes.clamp(4096, i32::MAX as usize) as libc::c_int;
        unsafe {
            let _ = libc::setsockopt(
                stream.as_raw_fd(),
                libc::IPPROTO_TCP,
                KUKU_TCP_NOTSENT_LOWAT,
                (&raw const lowat).cast::<libc::c_void>(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios"
    )))]
    let _ = (stream, lowat_bytes);
}

/// Best-effort `TCP_MAXSEG = 1350` clamp on Unix for non-LAN Direct WAN IPv6 or SD-WAN overlay
/// IPv4 TCP streams so PPPoE (1492/1452), IPv6 tunnels, and EasyTier/WireGuard (1380/1420) links
/// with blackholed ICMP `Packet Too Big` never stall on Frame-0 IDR bursts.
pub fn apply_wan_tcp_mss_clamp(stream: &TcpStream, peer: SocketAddr) {
    #[cfg(unix)]
    {
        let should_clamp = match peer.ip().to_canonical() {
            std::net::IpAddr::V6(v6) => {
                !v6.is_loopback()
                    && !is_private_lan_ip(&std::net::IpAddr::V6(v6))
                    && crate::discovery::is_global_unicast_ipv6(v6)
            }
            std::net::IpAddr::V4(v4) => {
                !v4.is_loopback()
                    && (crate::discovery::is_cgnat_or_sdwan_ipv4(v4)
                        || crate::discovery::find_local_virtual_nic_bind_v4(v4).is_some())
            }
        };
        if should_clamp {
            use std::os::fd::AsRawFd;
            let mss: libc::c_int = 1350;
            unsafe {
                let _ = libc::setsockopt(
                    stream.as_raw_fd(),
                    libc::IPPROTO_TCP,
                    libc::TCP_MAXSEG,
                    (&raw const mss).cast::<libc::c_void>(),
                    std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                );
            }
        }
    }
    #[cfg(not(unix))]
    let _ = (stream, peer);
}

pub(crate) fn configure_low_latency_tcp(stream: &TcpStream) {
    configure_low_latency_tcp_for_mode(stream, false);
}

pub(crate) fn configure_low_latency_tcp_for_mode(stream: &TcpStream, via_relay: bool) {
    let _ = stream.set_nodelay(true);
    let sock_ref = socket2::SockRef::from(stream);
    let peer_addr = stream.peer_addr().ok();
    let is_loopback = peer_addr.is_some_and(|addr| addr.ip().to_canonical().is_loopback());
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let (snd_bytes, rcv_bytes) = if via_relay {
            (512 * 1024, 512 * 1024)
        } else if cfg!(target_os = "windows") && !is_loopback {
            // Windows lacks TCP_NOTSENT_LOWAT; tighten non-loopback Direct TCP SO_SNDBUF
            // to 256 KiB so video cannot queue hundreds of milliseconds ahead of control frames.
            (256 * 1024, 2 * 1024 * 1024)
        } else {
            // Keep Direct TCP send buffer bounded so Wi-Fi/Windows (where TCP_NOTSENT_LOWAT
            // is unsupported) cannot queue 1s+ of video ahead of control/cursor/ping frames.
            (512 * 1024, 2 * 1024 * 1024)
        };
        let _ = sock_ref.set_send_buffer_size(snd_bytes);
        let _ = sock_ref.set_recv_buffer_size(rcv_bytes);
    }
    if !is_loopback || cfg!(any(target_os = "macos", target_os = "ios")) {
        // Best-effort `TCP_NOTSENT_LOWAT = 128 KiB` (64 KiB on relay) on supported targets.
        apply_tcp_notsent_lowat(stream, if via_relay { 64 * 1024 } else { 131_072 });
    }
    // Fast dead-peer detection (10s) for half-open Wi-Fi / cellular / NAT drops.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::fd::AsRawFd;
        let user_timeout_ms: u32 = 10_000;
        unsafe {
            let _ = libc::setsockopt(
                stream.as_raw_fd(),
                libc::IPPROTO_TCP,
                libc::TCP_USER_TIMEOUT,
                (&raw const user_timeout_ms).cast::<libc::c_void>(),
                std::mem::size_of::<u32>() as libc::socklen_t,
            );
        }
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        use std::os::fd::AsRawFd;
        const TCP_RXT_CONNDROPTIME: libc::c_int = 0x80;
        let drop_secs: libc::c_int = 10;
        unsafe {
            let _ = libc::setsockopt(
                stream.as_raw_fd(),
                libc::IPPROTO_TCP,
                TCP_RXT_CONNDROPTIME,
                (&raw const drop_secs).cast::<libc::c_void>(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
    }
    if !via_relay
        && let Some(peer) = peer_addr
    {
        apply_wan_tcp_mss_clamp(stream, peer);
    }
    if !crate::p2p_config::is_relay_dscp_disabled() {
        let _ = sock_ref.set_tos_v4(0x88); // DSCP AF41 low-latency WMM AC_VI queue
    }
    let ka = socket2::TcpKeepalive::new()
        .with_time(Duration::from_secs(15))
        .with_interval(Duration::from_secs(5));
    let _ = sock_ref.set_tcp_keepalive(&ka);
}

fn build_tuned_v4_socket(
    bind_if: Option<(std::net::Ipv4Addr, Option<u32>)>,
) -> Option<tokio::net::TcpSocket> {
    let s = tokio::net::TcpSocket::new_v4().ok()?;
    let sref = socket2::SockRef::from(&s);
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let _ = sref.set_send_buffer_size(4 * 1024 * 1024);
        let _ = sref.set_recv_buffer_size(4 * 1024 * 1024);
    }
    if let Some((local_v4, if_idx)) = bind_if {
        let allow_if_pin =
            !cfg!(target_os = "android") || !crate::discovery::is_any_tun_adapter_active();
        if allow_if_pin {
            crate::discovery::bind_ipv4_socket_to_interface(&sref, if_idx);
        }
        if s.bind(SocketAddr::new(std::net::IpAddr::V4(local_v4), 0)).is_err() {
            return None;
        }
    }
    Some(s)
}

async fn connect_v4_fallback_virtual_or_os(
    sock_addr: SocketAddr,
    v4: std::net::Ipv4Addr,
) -> io::Result<TcpStream> {
    let allow_if_pin =
        !cfg!(target_os = "android") || !crate::discovery::is_any_tun_adapter_active();
    let virt_bind = if allow_if_pin {
        crate::discovery::find_local_virtual_nic_bind_v4(v4)
    } else {
        None
    };
    if let Some(virt_bind) = virt_bind
        && let Some(vs) = build_tuned_v4_socket(Some(virt_bind))
            && let Ok(stream) = vs.connect(sock_addr).await {
                return Ok(stream);
            }
    match build_tuned_v4_socket(None) {
        Some(os_sock) => match os_sock.connect(sock_addr).await {
            Ok(stream) => Ok(stream),
            Err(_) => TcpStream::connect(sock_addr).await,
        },
        None => TcpStream::connect(sock_addr).await,
    }
}

fn build_tuned_v6_socket(
    bind_if: Option<(std::net::Ipv6Addr, Option<u32>)>,
) -> Option<tokio::net::TcpSocket> {
    let s = tokio::net::TcpSocket::new_v6().ok()?;
    let sref = socket2::SockRef::from(&s);
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let _ = sref.set_send_buffer_size(4 * 1024 * 1024);
        let _ = sref.set_recv_buffer_size(4 * 1024 * 1024);
    }
    if let Some((local_v6, if_idx)) = bind_if {
        let allow_if_pin =
            !cfg!(target_os = "android") || !crate::discovery::is_any_tun_adapter_active();
        if allow_if_pin {
            crate::discovery::bind_ipv6_socket_to_interface(&sref, if_idx);
        }
        if s.bind(SocketAddr::new(std::net::IpAddr::V6(local_v6), 0)).is_err() {
            if allow_if_pin {
                crate::discovery::bind_ipv6_socket_to_interface(&sref, None);
            }
            return None;
        }
    }
    Some(s)
}

async fn connect_v6_fallback_os(sock_addr: SocketAddr) -> io::Result<TcpStream> {
    match build_tuned_v6_socket(None) {
        Some(os_sock) => match os_sock.connect(sock_addr).await {
            Ok(stream) => Ok(stream),
            Err(_) => TcpStream::connect(sock_addr).await,
        },
        None => TcpStream::connect(sock_addr).await,
    }
}

const ECMP_RACE_WIDTH_WAN: usize = 2;
const ECMP_RACE_WIDTH_LAN: usize = 1;
const ECMP_RERACE_FLOOR: Duration = Duration::from_millis(95);
const ECMP_RERACE_CEILING: Duration = Duration::from_millis(180);

struct RacedSocketGuard<T, F: FnOnce(T)> {
    inner: Option<T>,
    on_discard: Option<F>,
}

impl<T, F: FnOnce(T)> RacedSocketGuard<T, F> {
    fn new(val: T, on_discard: F) -> Self {
        Self {
            inner: Some(val),
            on_discard: Some(on_discard),
        }
    }

    fn take(mut self) -> T {
        self.on_discard = None;
        self.inner.take().expect("raced socket guard already taken")
    }
}

impl<T, F: FnOnce(T)> Drop for RacedSocketGuard<T, F> {
    fn drop(&mut self) {
        if let (Some(val), Some(discard)) = (self.inner.take(), self.on_discard.take()) {
            discard(val);
        }
    }
}

fn abort_losing_tcp_stream(stream: TcpStream) {
    let sock_ref = socket2::SockRef::from(&stream);
    let _ = sock_ref.set_linger(Some(Duration::ZERO));
    drop(stream);
}

fn abort_losing_ws_reader(reader: BufReader<WsStream>) {
    match reader.into_inner() {
        WsStream::Plain(tcp) => abort_losing_tcp_stream(tcp),
        WsStream::Tls(tls) => {
            let (tcp, _) = tls.into_inner();
            abort_losing_tcp_stream(tcp);
        }
        WsStream::Udp(udp) => drop(udp),
        WsStream::Metered { inner, .. } => abort_losing_ws_reader(BufReader::new(*inner)),
    }
}

fn ecmp_race_width_for_ip(ip: &std::net::IpAddr) -> usize {
    if ip.is_loopback() {
        1
    } else if is_private_lan_ip(ip)
        || matches!(
            ip.to_canonical(),
            std::net::IpAddr::V6(v6) if crate::discovery::is_ipv6_on_local_lan(v6)
        )
    {
        ECMP_RACE_WIDTH_LAN
    } else {
        // Public WAN IPv4/IPv6, Carrier CGNAT / `100.64.0.0/10` SD-WAN overlays
        ECMP_RACE_WIDTH_WAN
    }
}

#[cfg(test)]
fn ecmp_race_width_for_ip_with_prefixes(
    ip: &std::net::IpAddr,
    local_v6_prefixes: &[[u16; 4]],
) -> usize {
    if ip.is_loopback() {
        1
    } else if is_private_lan_ip(ip)
        || matches!(
            ip.to_canonical(),
            std::net::IpAddr::V6(v6)
                if crate::discovery::is_ipv6_on_local_lan_with_prefixes(v6, local_v6_prefixes)
        )
    {
        ECMP_RACE_WIDTH_LAN
    } else {
        ECMP_RACE_WIDTH_WAN
    }
}

/// Native ECMP 5-Tuple Happy Eyeballs Racer (`docs/11` §4.3):
/// 1. Concurrently launches `width` (`8` on WAN/Overlay, `4` on LAN) independent TCP handshakes so
///    each socket receives a distinct OS ephemeral source port (`src_port`), hashing across ECMP
///    backbone/SD-WAN paths simultaneously (`(1 - p_fast)^8` miss rate).
/// 2. Immediately selects the first socket completing `SYN -> SYN-ACK` and aborts all losing sockets
///    via `SO_LINGER(0)` (`RST`, zero `TIME_WAIT` accumulation, zero application bytes sent).
/// 3. If Round-1's winning `SYN-ACK` RTT exceeds `fast_target` (`15ms`) while `< 180ms` (indicating
///    JIT jitter or unlucky 8/8 slow-path collision), holds `winner_1` as a zero-risk fallback and
///    runs one bounded Round-2 race (`<= min(rtt_1 - 3ms, 75ms)`) to lock onto a `< 15ms` fast path.
async fn ecmp_race_with_dialer<T, D, Fut, F>(
    width: usize,
    fast_target: Duration,
    dial: D,
    discard_loser: F,
) -> io::Result<(T, Duration)>
where
    T: Send + 'static,
    D: Fn(usize) -> Fut + Clone + Send + Sync + 'static,
    Fut: std::future::Future<Output = io::Result<T>> + Send + 'static,
    F: Fn(T) + Clone + Send + Sync + 'static,
{
    if width <= 1 {
        let t0 = Instant::now();
        let s = dial(0).await?;
        return Ok((s, t0.elapsed()));
    }

    let run_round = |round_offset: usize| {
        let dial_fn = dial.clone();
        let discard_fn = discard_loser.clone();
        async move {
            let mut set: tokio::task::JoinSet<io::Result<(RacedSocketGuard<T, F>, Duration)>> =
                tokio::task::JoinSet::new();
            for i in 0..width {
                let d = dial_fn.clone();
                let disc = discard_fn.clone();
                let slot = round_offset + i;
                set.spawn(async move {
                    let t0 = Instant::now();
                    let s = d(slot).await?;
                    let rtt = t0.elapsed();
                    Ok((RacedSocketGuard::new(s, disc), rtt))
                });
            }
            let mut last_err: Option<io::Error> = None;
            while let Some(joined) = set.join_next().await {
                match joined {
                    Ok(Ok((winner_guard, rtt))) => {
                        set.abort_all();
                        return Ok((winner_guard, rtt));
                    }
                    Ok(Err(e)) => last_err = Some(e),
                    Err(_) => {}
                }
            }
            Err(last_err.unwrap_or_else(|| {
                io::Error::new(io::ErrorKind::ConnectionRefused, "ECMP TCP race failed")
            }))
        }
    };

    let (winner1_guard, rtt1) = run_round(0).await?;
    // Only run Round-2 ECMP re-race when Round-1 RTT looks abnormally slow (`> fast_target` .. `180ms`)
    // instead of wasting +15..75ms & extra SYNs on every normal fast link.
    if rtt1 <= fast_target || rtt1 >= ECMP_RERACE_CEILING {
        return Ok((winner1_guard.take(), rtt1));
    }

    let rerace_budget = rtt1
        .saturating_sub(Duration::from_millis(3))
        .clamp(Duration::from_millis(15), Duration::from_millis(35));
    match tokio::time::timeout(rerace_budget, run_round(width)).await {
        Ok(Ok((winner2_guard, rtt2))) if rtt2 < rtt1 => {
            drop(winner1_guard);
            Ok((winner2_guard.take(), rtt2))
        }
        _ => Ok((winner1_guard.take(), rtt1)),
    }
}

/// Connects a single candidate `TcpStream` with pre-SYN `4 MiB` window scaling across macOS, Windows, and Linux:
/// 1. When `sock_addr` matches a local **physical** NIC (`IP_BOUND_IF` / `IP_UNICAST_IF`), dials the
///    hardware wire immediately at `t = 0ms` (`<1.5ms` LAN bypass past userspace TUN proxy interfaces);
/// 2. **Automatic Virtual-NIC Fallback**: if the physical NIC fails or does not complete within
///    `120ms` (e.g. VLAN isolation or peer reachable only over a virtual overlay / VPN adapter),
///    concurrently races the virtual NIC / OS routing table so whichever NIC achieves P2P wins!
static LAST_TUN_BYPASS_V4_LOG_MS: AtomicU64 = AtomicU64::new(0);
static LAST_TUN_BYPASS_V6_LOG_MS: AtomicU64 = AtomicU64::new(0);

fn should_log_tun_bypass_warn_slot(slot: &AtomicU64) -> bool {
    static START: OnceLock<Instant> = OnceLock::new();
    let now_ms = START.get_or_init(Instant::now).elapsed().as_millis() as u64;
    let prev = slot.load(Ordering::Relaxed);
    if prev != 0 && now_ms.saturating_sub(prev.saturating_sub(1)) < 3_000 {
        return false;
    }
    slot.compare_exchange(
        prev,
        now_ms.saturating_add(1),
        Ordering::Relaxed,
        Ordering::Relaxed,
    )
    .is_ok()
}

fn should_log_tun_bypass_warn() -> bool {
    should_log_tun_bypass_warn_slot(&LAST_TUN_BYPASS_V4_LOG_MS)
}

fn should_log_tun_bypass_warn_v6() -> bool {
    should_log_tun_bypass_warn_slot(&LAST_TUN_BYPASS_V6_LOG_MS)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WsDialRouteMode {
    Auto,
    PhysicalBypassOnly,
    OsTunOnly,
}

async fn connect_single_tuned_tcp_addr_with_mode(
    sock_addr: SocketAddr,
    route_mode: WsDialRouteMode,
) -> io::Result<TcpStream> {
    if route_mode == WsDialRouteMode::OsTunOnly {
        let tcp = match sock_addr.ip() {
            std::net::IpAddr::V4(v4) => connect_v4_fallback_virtual_or_os(sock_addr, v4).await?,
            std::net::IpAddr::V6(_) => connect_v6_fallback_os(sock_addr).await?,
        };
        configure_low_latency_tcp(&tcp);
        return Ok(tcp);
    }

    if route_mode == WsDialRouteMode::PhysicalBypassOnly {
        let allow_if_pin =
            !cfg!(target_os = "android") || !crate::discovery::is_any_tun_adapter_active();
        if !allow_if_pin {
            return Err(io::Error::new(
                io::ErrorKind::AddrNotAvailable,
                "physical bypass disabled while Android TUN is active",
            ));
        }
        let tcp = match sock_addr.ip() {
            std::net::IpAddr::V4(v4) => {
                let phys_bind = crate::discovery::find_local_physical_lan_bind_v4(v4)
                    .or_else(|| {
                        crate::discovery::should_bypass_tun_for_v4(v4)
                            .then(|| {
                                crate::discovery::find_primary_physical_egress_v4_for_target_if_tun_active(v4)
                            })
                            .flatten()
                    })
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::AddrNotAvailable,
                            "no physical IPv4 egress for TUN bypass",
                        )
                    })?;
                let phys_sock = build_tuned_v4_socket(Some(phys_bind)).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::AddrNotAvailable,
                        "failed to bind physical IPv4 socket for TUN bypass",
                    )
                })?;
                phys_sock.connect(sock_addr).await?
            }
            std::net::IpAddr::V6(v6) => {
                let phys_v6 = if crate::discovery::is_global_unicast_ipv6(v6) {
                    crate::discovery::find_primary_physical_egress_v6_if_tun_active()
                } else {
                    None
                }
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::AddrNotAvailable,
                        "no physical IPv6 egress for TUN bypass",
                    )
                })?;
                let phys_sock = build_tuned_v6_socket(Some(phys_v6)).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::AddrNotAvailable,
                        "failed to bind physical IPv6 socket for TUN bypass",
                    )
                })?;
                phys_sock.connect(sock_addr).await?
            }
        };
        configure_low_latency_tcp(&tcp);
        return Ok(tcp);
    }

    let is_explicit_direct = crate::system_proxy::current_user_proxy_settings().mode
        == crate::system_proxy::NetworkProxyMode::Direct;
    let allow_if_pin =
        !cfg!(target_os = "android") || !crate::discovery::is_any_tun_adapter_active();
    let tcp = match sock_addr.ip() {
        std::net::IpAddr::V4(v4) => {
            let (phys_cand, headstart_ms) = if !allow_if_pin {
                (None, 120u64)
            } else if let Some(lan_phys) = crate::discovery::find_local_physical_lan_bind_v4(v4) {
                (Some(lan_phys), if is_explicit_direct { 400u64 } else { 120u64 })
            } else if crate::discovery::should_bypass_tun_for_v4(v4) {
                (
                    crate::discovery::find_primary_physical_egress_v4_for_target_if_tun_active(v4),
                    if is_explicit_direct { 400u64 } else { 250u64 },
                )
            } else {
                (None, 120u64)
            };
            if let Some(phys_bind) = phys_cand {
                if let Some(phys_sock) = build_tuned_v4_socket(Some(phys_bind)) {
                    let phys_fut = phys_sock.connect(sock_addr);
                    tokio::pin!(phys_fut);
                    let headstart = tokio::time::sleep(Duration::from_millis(headstart_ms));
                    tokio::pin!(headstart);
                    tokio::select! {
                        biased;
                        res = &mut phys_fut => match res {
                            Ok(stream) => stream,
                            Err(phys_err) => {
                                if should_log_tun_bypass_warn() {
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Warn,
                                        "net.tun_bypass",
                                        &format!("phys_sock connect to {sock_addr} via {:?} failed ({phys_err}); falling back to OS/VPN", phys_bind),
                                    );
                                }
                                connect_v4_fallback_virtual_or_os(sock_addr, v4).await?
                            }
                        },
                        _ = &mut headstart => {
                            let fb_fut = connect_v4_fallback_virtual_or_os(sock_addr, v4);
                            tokio::pin!(fb_fut);
                            tokio::select! {
                                r1 = &mut phys_fut => match r1 {
                                    Ok(stream) => stream,
                                    Err(_) => fb_fut.await?,
                                },
                                r2 = &mut fb_fut => match r2 {
                                    Ok(stream) => {
                                        if should_log_tun_bypass_warn() {
                                            kuku_proto::record_diag(
                                                kuku_proto::DiagLevel::Warn,
                                                "net.tun_bypass",
                                                &format!("phys_sock to {sock_addr} exceeded {headstart_ms}ms headstart; OS/VPN fallback won"),
                                            );
                                        }
                                        stream
                                    }
                                    Err(_) => phys_fut.await?,
                                },
                            }
                        }
                    }
                } else {
                    connect_v4_fallback_virtual_or_os(sock_addr, v4).await?
                }
            } else {
                connect_v4_fallback_virtual_or_os(sock_addr, v4).await?
            }
        }
        std::net::IpAddr::V6(v6) => {
            let phys_v6_cand = if allow_if_pin && crate::discovery::is_global_unicast_ipv6(v6) {
                crate::discovery::find_primary_physical_egress_v6_if_tun_active()
            } else {
                None
            };
            if let Some(phys_bind) = phys_v6_cand
                && let Some(phys_sock) = build_tuned_v6_socket(Some(phys_bind))
            {
                let phys_fut = phys_sock.connect(sock_addr);
                tokio::pin!(phys_fut);
                let headstart_ms = if is_explicit_direct { 400u64 } else { 250u64 };
                let headstart = tokio::time::sleep(Duration::from_millis(headstart_ms));
                tokio::pin!(headstart);
                tokio::select! {
                    biased;
                    res = &mut phys_fut => match res {
                        Ok(stream) => stream,
                        Err(phys_err) => {
                            if should_log_tun_bypass_warn_v6() {
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "net.tun_bypass",
                                    &format!("phys_sock(v6) connect to {sock_addr} via {:?} failed ({phys_err}); falling back to OS/VPN", phys_bind),
                                );
                            }
                            connect_v6_fallback_os(sock_addr).await?
                        }
                    },
                    _ = &mut headstart => {
                        let fb_fut = connect_v6_fallback_os(sock_addr);
                        tokio::pin!(fb_fut);
                        tokio::select! {
                            r1 = &mut phys_fut => match r1 {
                                Ok(stream) => stream,
                                Err(_) => fb_fut.await?,
                            },
                            r2 = &mut fb_fut => match r2 {
                                Ok(stream) => {
                                    if should_log_tun_bypass_warn_v6() {
                                        kuku_proto::record_diag(
                                            kuku_proto::DiagLevel::Warn,
                                            "net.tun_bypass",
                                            &format!("phys_sock(v6) to {sock_addr} exceeded {headstart_ms}ms headstart; OS/VPN fallback won"),
                                        );
                                    }
                                    stream
                                }
                                Err(_) => phys_fut.await?,
                            },
                        }
                    }
                }
            } else {
                connect_v6_fallback_os(sock_addr).await?
            }
        }
    };
    configure_low_latency_tcp(&tcp);
    Ok(tcp)
}

async fn connect_tuned_tcp_addr_with_mode(
    sock_addr: SocketAddr,
    route_mode: WsDialRouteMode,
) -> io::Result<TcpStream> {
    let width = ecmp_race_width_for_ip(&sock_addr.ip());
    let (stream, _) = ecmp_race_with_dialer(
        width,
        ECMP_RERACE_FLOOR,
        move |_| connect_single_tuned_tcp_addr_with_mode(sock_addr, route_mode),
        abort_losing_tcp_stream,
    )
    .await?;
    Ok(stream)
}

/// Fast 8-byte word XOR for RFC 6455 WebSocket payload masking/unmasking (~8x faster on video frames).
#[inline]
pub(crate) fn xor_mask_in_place(data: &mut [u8], mask: [u8; 4]) {
    let mask64 = u64::from_ne_bytes([
        mask[0], mask[1], mask[2], mask[3], mask[0], mask[1], mask[2], mask[3],
    ]);
    let (chunks, rem) = data.as_chunks_mut::<8>();
    for chunk in chunks {
        let w = u64::from_ne_bytes(*chunk);
        *chunk = (w ^ mask64).to_ne_bytes();
    }
    for (i, b) in rem.iter_mut().enumerate() {
        *b ^= mask[i & 3];
    }
}

async fn race_tcp_addrs_with_mode(
    addr_key: &str,
    addrs: Vec<SocketAddr>,
    timeout: Duration,
    route_mode: WsDialRouteMode,
) -> io::Result<TcpStream> {
    let addr_key = addr_key.to_owned();
    tokio::time::timeout(timeout, async move {
        #[allow(clippy::type_complexity)]
        let mut set: tokio::task::JoinSet<(
            SocketAddr,
            io::Result<RacedSocketGuard<TcpStream, fn(TcpStream)>>,
        )> = tokio::task::JoinSet::new();
        let spawn_guarded = |set: &mut tokio::task::JoinSet<_>, target: SocketAddr| {
            set.spawn(async move {
                let res = connect_tuned_tcp_addr_with_mode(target, route_mode)
                    .await
                    .map(|s| RacedSocketGuard::new(s, abort_losing_tcp_stream as fn(TcpStream)));
                (target, res)
            });
        };
        let mut iter = addrs.into_iter().take(6);
        if let Some(first) = iter.next() {
            spawn_guarded(&mut set, first);
        }
        let rest: Vec<SocketAddr> = iter.collect();
        if !rest.is_empty() {
            // Brief 25ms head-start for primary/winning address, then race all remaining candidates concurrently.
            let stagger = tokio::time::sleep(Duration::from_millis(25));
            tokio::pin!(stagger);
            let mut rest_launched = false;
            loop {
                tokio::select! {
                    biased;
                    joined = set.join_next(), if !set.is_empty() => {
                        if let Some(Ok((winner, Ok(stream_guard)))) = joined {
                            set.abort_all();
                            promote_winning_addr(&addr_key, winner);
                            return Ok(stream_guard.take());
                        }
                        if !rest_launched {
                            rest_launched = true;
                            for addr in &rest {
                                spawn_guarded(&mut set, *addr);
                            }
                        } else if set.is_empty() {
                            return Err(io::Error::new(io::ErrorKind::ConnectionRefused, "all resolved endpoints unreachable"));
                        }
                    }
                    _ = &mut stagger, if !rest_launched => {
                        rest_launched = true;
                        for addr in &rest {
                            spawn_guarded(&mut set, *addr);
                        }
                    }
                }
            }
        }
        while let Some(res) = set.join_next().await {
            if let Ok((winner, Ok(stream_guard))) = res {
                set.abort_all();
                promote_winning_addr(&addr_key, winner);
                return Ok(stream_guard.take());
            }
        }
        Err(io::Error::new(io::ErrorKind::ConnectionRefused, "TCP connect failed"))
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "WebSocket TCP connect timed out"))?
}

/// Resolves `tcp_addr` (120s cached with winning-IP promotion) and races IPv4/IPv6 candidates
/// concurrently (Happy Eyeballs) so dead addresses never stall connection setup sequentially.
/// When `reject_non_global_dns` is `true` and `tcp_addr` is a domain name, filters out all
/// non-global resolved IPs to defeat DNS-rebinding SSRF from untrusted community relay domains.
async fn fast_tcp_connect_opts_with_mode(
    tcp_addr: &str,
    timeout: Duration,
    reject_non_global_dns: bool,
    route_mode: WsDialRouteMode,
) -> io::Result<TcpStream> {
    if let Ok(sock_addr) = tcp_addr.parse::<SocketAddr>() {
        let tcp = tokio::time::timeout(
            timeout,
            connect_tuned_tcp_addr_with_mode(sock_addr, route_mode),
        )
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "WebSocket TCP connect timed out"))??;
        return Ok(tcp);
    }

    let host_only = tcp_addr
        .rsplit_once(':')
        .map(|(h, _)| h)
        .unwrap_or(tcp_addr);
    let enforce_global_dns = reject_non_global_dns && is_domain_hostname(host_only);

    let is_explicit_direct = crate::system_proxy::current_user_proxy_settings().mode
        == crate::system_proxy::NetworkProxyMode::Direct;
    let tun_active = crate::discovery::find_primary_physical_egress_v4_if_tun_active().is_some()
        || crate::discovery::is_any_tun_adapter_active();
    let cached_addrs = if route_mode == WsDialRouteMode::OsTunOnly {
        None
    } else {
        DNS_CACHE
            .get_or_init(|| RwLock::new(HashMap::new()))
            .read()
            .ok()
            .and_then(|g| {
                g.get(tcp_addr)
                    .filter(|(_, ts)| ts.elapsed() < Duration::from_secs(120))
                    .map(|(addrs, _)| addrs.clone())
            })
            .and_then(|addrs| sanitize_cached_dns_addrs(addrs, tun_active, is_explicit_direct))
            .filter(|addrs| {
                route_mode != WsDialRouteMode::PhysicalBypassOnly
                    || addrs.iter().any(|a| !is_fake_tun_ipv4(a.ip()))
            })
    };

    let mut tried_physical_dns = false;
    let addrs = if let Some(list) = cached_addrs {
        list
    } else {
        let lookup_res = tokio::time::timeout(timeout, tokio::net::lookup_host(tcp_addr))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "DNS lookup timed out"))
            .and_then(|res| res);
        let mut resolved: Vec<SocketAddr> = match lookup_res {
            Ok(iter) => iter.collect(),
            Err(dns_err) => {
                if !cfg!(target_os = "android")
                    && route_mode != WsDialRouteMode::OsTunOnly
                    && let Some(phys_bind) =
                        crate::discovery::find_primary_physical_egress_v4_if_tun_active()
                    && let Some((host_part, port_part)) = tcp_addr.rsplit_once(':')
                    && let Ok(port_num) = port_part.parse::<u16>()
                {
                    tried_physical_dns = true;
                    let real_v4s = resolve_real_ipv4_via_physical_dns(
                        host_part,
                        port_num,
                        phys_bind,
                        Duration::from_millis(600),
                    )
                    .await;
                    if !real_v4s.is_empty() {
                        real_v4s
                    } else {
                        return Err(dns_err);
                    }
                } else {
                    return Err(dns_err);
                }
            }
        };
        if resolved.is_empty() {
            if !tried_physical_dns
                && !cfg!(target_os = "android")
                && route_mode != WsDialRouteMode::OsTunOnly
                && let Some(phys_bind) =
                    crate::discovery::find_primary_physical_egress_v4_if_tun_active()
                && let Some((host_part, port_part)) = tcp_addr.rsplit_once(':')
                && let Ok(port_num) = port_part.parse::<u16>()
            {
                tried_physical_dns = true;
                resolved = resolve_real_ipv4_via_physical_dns(
                    host_part,
                    port_num,
                    phys_bind,
                    Duration::from_millis(600),
                )
                .await;
            }
            if resolved.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrNotAvailable,
                    format!("no resolved addresses for {tcp_addr}"),
                ));
            }
        }
        // Interleave IPv4 & IPv6 candidates per RFC 8305 Happy Eyeballs v2 (`[v4_0, v6_0, v4_1, v6_1, ...]`,
        // starting with IPv4 first to avoid broken IPv6 blackholes while ensuring `take(6)` never
        // starves IPv6 behind 6+ CDN IPv4 `A` records!).
        let mut v4_list = Vec::new();
        let mut v6_list = Vec::new();
        for sa in resolved {
            if sa.is_ipv4() {
                v4_list.push(sa);
            } else {
                v6_list.push(sa);
            }
        }
        let mut interleaved = Vec::with_capacity(v4_list.len() + v6_list.len());
        let mut i4 = v4_list.into_iter();
        let mut i6 = v6_list.into_iter();
        loop {
            let a4 = i4.next();
            let a6 = i6.next();
            if a4.is_none() && a6.is_none() {
                break;
            }
            if let Some(v4) = a4 {
                interleaved.push(v4);
            }
            if let Some(v6) = a6 {
                interleaved.push(v6);
            }
        }
        let mut resolved = interleaved;
        // If OS DNS returned a `198.18.0.0/15` Fake-IP TUN address and we are not explicitly in
        // `OsTunOnly` mode, query real public `A` records over the physical NIC and try real direct
        // IPs first while keeping the Fake-IP fallback for genuinely proxy-only domains.
        if !cfg!(target_os = "android")
            && route_mode != WsDialRouteMode::OsTunOnly
            && resolved.iter().any(|a| is_fake_tun_ipv4(a.ip()))
            && let Some(phys_bind) = crate::discovery::find_primary_physical_egress_v4_if_tun_active()
            && let Some((host_part, port_part)) = tcp_addr.rsplit_once(':')
            && let Ok(port_num) = port_part.parse::<u16>()
        {
            tried_physical_dns = true;
            let real_v4s = resolve_real_ipv4_via_physical_dns(
                host_part,
                port_num,
                phys_bind,
                Duration::from_millis(if is_explicit_direct { 400 } else { 350 }),
            )
            .await;
            if !real_v4s.is_empty() {
                let mut merged = real_v4s;
                for orig in resolved {
                    if is_explicit_direct && is_fake_tun_ipv4(orig.ip()) {
                        continue;
                    }
                    if !merged.contains(&orig) {
                        merged.push(orig);
                    }
                }
                resolved = merged;
            }
        }
        if is_explicit_direct
            && resolved
                .iter()
                .any(|a| a.is_ipv4() && !is_fake_tun_ipv4(a.ip()))
        {
            resolved.retain(|a| !is_fake_tun_ipv4(a.ip()));
        }
        if route_mode != WsDialRouteMode::OsTunOnly {
            let cache = DNS_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
            if let Ok(mut g) = cache.write() {
                if g.len() > 256 {
                    g.retain(|_, (_, ts)| ts.elapsed() < Duration::from_secs(120));
                }
                g.insert(tcp_addr.to_owned(), (resolved.clone(), Instant::now()));
            }
        }
        resolved
    };

    let mut addrs = if enforce_global_dns {
        let filtered: Vec<SocketAddr> = addrs
            .into_iter()
            .filter(|sa| !is_non_global_relay_ip(sa.ip()))
            .collect();
        if filtered.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("blocked non-global DNS resolution for public relay {tcp_addr}"),
            ));
        }
        filtered
    } else {
        addrs
    };

    if route_mode == WsDialRouteMode::PhysicalBypassOnly {
        addrs.retain(|sa| !is_fake_tun_ipv4(sa.ip()));
        if addrs.is_empty()
            && !tried_physical_dns
            && !cfg!(target_os = "android")
            && let Some(phys_bind) = crate::discovery::find_primary_physical_egress_v4_if_tun_active()
            && let Some((host_part, port_part)) = tcp_addr.rsplit_once(':')
            && let Ok(port_num) = port_part.parse::<u16>()
        {
            let real_v4s = resolve_real_ipv4_via_physical_dns(
                host_part,
                port_num,
                phys_bind,
                Duration::from_millis(350),
            )
            .await;
            addrs = if enforce_global_dns {
                real_v4s
                    .into_iter()
                    .filter(|sa| !is_non_global_relay_ip(sa.ip()))
                    .collect()
            } else {
                real_v4s
            };
        }
        if addrs.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::AddrNotAvailable,
                format!("no non-Fake-IP addresses available for physical TUN bypass to {tcp_addr}"),
            ));
        }
        return race_tcp_addrs_with_mode(tcp_addr, addrs, timeout, route_mode).await;
    }

    if route_mode == WsDialRouteMode::Auto {
        let (real_addrs, fake_addrs) = partition_primary_and_fake_tun_addrs(addrs);
        if !real_addrs.is_empty() && !fake_addrs.is_empty() {
            let real_budget = timeout.min(Duration::from_millis(1_800));
            match race_tcp_addrs_with_mode(tcp_addr, real_addrs, real_budget, route_mode).await {
                Ok(s) => return Ok(s),
                Err(_) => {
                    return race_tcp_addrs_with_mode(tcp_addr, fake_addrs, timeout, route_mode)
                        .await;
                }
            }
        }
        let combined = if !real_addrs.is_empty() {
            real_addrs
        } else {
            fake_addrs
        };
        return race_tcp_addrs_with_mode(tcp_addr, combined, timeout, route_mode).await;
    }

    race_tcp_addrs_with_mode(tcp_addr, addrs, timeout, route_mode).await
}

/// Performs an HTTP/1.1 WebSocket client upgrade handshake (with native TLS for `wss://`).
pub async fn client_ws_connect(addr_or_ws_url: &str, default_path: &str) -> io::Result<(WsStream, Vec<u8>)> {
    let (stream, leftover, _caps) =
        client_ws_connect_with_caps(addr_or_ws_url, default_path).await?;
    Ok((stream, leftover))
}

pub type WsUpgrade = (WsStream, Vec<u8>, Option<kuku_proto::RelayTransportCapabilities>);

/// Upgrades an already-connected `TcpStream` (e.g. from TCP Simultaneous Open) using the standard
/// KuKu HTTP/1.1 WebSocket client handshake and low-latency Direct TCP tuning.
pub async fn client_upgrade_existing_tcp_stream(
    stream: TcpStream,
    host_header: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
) -> io::Result<WsUpgrade> {
    if host_header.bytes().any(|b| b == b'\r' || b == b'\n')
        || path.bytes().any(|b| b == b'\r' || b == b'\n')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid CRLF in WebSocket upgrade header or path",
        ));
    }
    configure_low_latency_tcp_for_mode(&stream, false);
    if path.is_empty() {
        return Box::pin(client_ws_handshake_on_stream(
            WsStream::Plain(stream),
            None,
            host_header,
            "/",
            extra_headers,
            None,
        ))
        .await;
    }
    if path.starts_with('/') {
        return Box::pin(client_ws_handshake_on_stream(
            WsStream::Plain(stream),
            None,
            host_header,
            path,
            extra_headers,
            None,
        ))
        .await;
    }
    let owned_path = format!("/{path}");
    Box::pin(client_ws_handshake_on_stream(
        WsStream::Plain(stream),
        None,
        host_header,
        &owned_path,
        extra_headers,
        None,
    ))
    .await
}

async fn client_ws_handshake_on_stream(
    stream: WsStream,
    tcp_addr_for_cache: Option<&str>,
    host_hdr: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
    meter_target_url: Option<&str>,
) -> io::Result<WsUpgrade> {
    let invalidate_cache = || {
        if let Some(tcp_addr) = tcp_addr_for_cache {
            invalidate_dns_cache_host(tcp_addr);
        }
    };
    let nonce_bytes = uuid::Uuid::new_v4().into_bytes();
    let key = base64_encode(&nonce_bytes);
    let expected_accept = compute_ws_accept_key(&key);

    let ua_ver = kuku_proto::app_display_version();
    let session_hdrs = crate::session_pop::ws_upgrade_session_headers(path);
    let mut req = format!(
        "GET {path} HTTP/1.1\r\n\
         Host: {host_hdr}\r\n\
         User-Agent: KuKuRemote/{ua_ver}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: {key}\r\n"
    );
    for (hk, hv) in session_hdrs {
        if !hv.bytes().any(|b| b == b'\r' || b == b'\n') {
            req.push_str(hk);
            req.push_str(": ");
            req.push_str(&hv);
            req.push_str("\r\n");
        }
    }
    for &(hk, hv) in extra_headers {
        if !hk.is_empty()
            && !hk.bytes().any(|b| b == b'\r' || b == b'\n' || b == b':')
            && !hv.bytes().any(|b| b == b'\r' || b == b'\n')
        {
            req.push_str(hk);
            req.push_str(": ");
            req.push_str(hv);
            req.push_str("\r\n");
        }
    }
    req.push_str("\r\n");

    let mut reader_guard = RacedSocketGuard::new(
        BufReader::new(stream),
        abort_losing_ws_reader as fn(BufReader<WsStream>),
    );
    let reader = reader_guard.inner.as_mut().expect("ws reader guard active");
    if let Err(e) = reader.get_mut().write_all(req.as_bytes()).await {
        invalidate_cache();
        return Err(e);
    }
    if let Err(e) = reader.get_mut().flush().await {
        invalidate_cache();
        return Err(e);
    }

    let mut status_line = String::new();
    let status_n = match tokio::time::timeout(
        Duration::from_secs(10),
        read_bounded_line(reader, &mut status_line),
    )
    .await
    {
        Ok(Ok(n)) => n,
        Ok(Err(e)) => {
            invalidate_cache();
            return Err(e);
        }
        Err(_) => {
            invalidate_cache();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "WebSocket upgrade response timeout",
            ));
        }
    };
    if status_n == 0 || !status_line.contains("101") {
        invalidate_cache();
        let trimmed_status = status_line.trim();
        let err_msg = if status_n == 0 || trimmed_status.is_empty() {
            "WebSocket upgrade rejected (connection closed by host before HTTP response)".to_owned()
        } else {
            format!("WebSocket upgrade rejected: {trimmed_status}")
        };
        return Err(io::Error::new(io::ErrorKind::ConnectionRefused, err_msg));
    }

    let mut got_accept = None;
    let mut relay_caps: Option<kuku_proto::RelayTransportCapabilities> = None;
    let mut saw_header_end = false;
    for _ in 0..MAX_HTTP_HEADER_LINES {
        let mut line = String::new();
        let n = match tokio::time::timeout(
            Duration::from_secs(10),
            read_bounded_line(reader, &mut line),
        )
        .await
        {
            Ok(Ok(n)) => n,
            Ok(Err(e)) => {
                invalidate_cache();
                return Err(e);
            }
            Err(_) => {
                invalidate_cache();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "WebSocket header timeout",
                ));
            }
        };
        if n == 0 || line == "\r\n" || line == "\n" {
            saw_header_end = true;
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let k_trim = k.trim();
            if k_trim.eq_ignore_ascii_case("sec-websocket-accept") {
                got_accept = Some(v.trim().to_owned());
            } else if k_trim.eq_ignore_ascii_case("x-kuku-relay-caps") {
                relay_caps =
                    serde_json::from_str::<kuku_proto::RelayTransportCapabilities>(v.trim()).ok();
            } else if k_trim.eq_ignore_ascii_case("date") {
                let _ = kuku_proto::calibrate_server_clock_from_http_date(v.trim());
            }
        }
    }
    if !saw_header_end {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "WebSocket response header count exceeds limit",
        ));
    }

    if got_accept.as_deref() != Some(expected_accept.as_str()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Sec-WebSocket-Accept mismatch",
        ));
    }

    let finished_reader = reader_guard.take();
    let leftover = finished_reader.buffer().to_vec();
    let raw = finished_reader.into_inner();
    let stream = if let Some(trimmed_target) = meter_target_url
        && let Some((base_sid, role)) = extract_relay_base_session_and_role(trimmed_target)
        && let Some(meter) = lookup_relay_byte_meter(&base_sid, role)
    {
        if !leftover.is_empty() {
            meter
                .rx_bytes
                .fetch_add(leftover.len() as u64, Ordering::Relaxed);
        }
        WsStream::Metered {
            inner: Box::new(raw),
            guard: RelayByteMeterGuard::new(meter),
        }
    } else {
        raw
    };
    Ok((stream, leftover, relay_caps))
}

/// Performs a WebSocket client upgrade and returns optional `X-KuKu-Relay-Caps` capabilities
/// advertised by v0.1.9+ Official & Self-Hosted relays in 0 extra RTT!
pub async fn client_ws_connect_with_caps(
    addr_or_ws_url: &str,
    default_path: &str,
) -> io::Result<WsUpgrade> {
    client_ws_connect_with_route(addr_or_ws_url, default_path, false)
        .await
        .map(|(upgrade, _)| upgrade)
}

/// Connects to an Official / Community public WAN relay WebSocket endpoint while strictly blocking
/// DNS-rebinding resolutions of domain names to private/loopback/link-local/CGNAT/ULA addresses.
pub async fn client_ws_connect_public_wan_relay(
    addr_or_ws_url: &str,
    default_path: &str,
) -> io::Result<WsUpgrade> {
    client_ws_connect_with_route(addr_or_ws_url, default_path, true)
        .await
        .map(|(upgrade, _)| upgrade)
}

fn split_host_and_port(tcp_addr: &str) -> Option<(String, u16)> {
    let trimmed = tcp_addr.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (host, after) = rest.split_once("]:")?;
        let port = after.parse::<u16>().ok()?;
        return Some((host.to_owned(), port));
    }
    let (host, port_str) = trimmed.rsplit_once(':')?;
    let port = port_str.parse::<u16>().ok()?;
    Some((host.to_owned(), port))
}

fn is_lan_host(host: &str) -> bool {
    let clean = host
        .trim()
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if clean.is_empty()
        || clean == "localhost"
        || clean.ends_with(".localhost")
        || clean.ends_with(".local")
    {
        return true;
    }
    if let Ok(ip) = clean.parse::<std::net::IpAddr>() {
        return is_private_lan_ip(&ip);
    }
    // Single-label hostnames (no dot and not an IPv6 literal) belong to local LAN/intranet.
    !clean.contains('.') && !clean.contains(':')
}

async fn handshake_tls_ws_stream(tcp: TcpStream, host_hdr: &str) -> io::Result<WsStream> {
    handshake_tls_ws_stream_with_timeout(tcp, host_hdr, Duration::from_secs(6)).await
}

async fn handshake_tls_ws_stream_with_timeout(
    tcp: TcpStream,
    host_hdr: &str,
    tls_timeout: Duration,
) -> io::Result<WsStream> {
    let tls_cfg = rustls_client_config()?;
    let connector = tokio_rustls::TlsConnector::from(tls_cfg);
    let sni_host = strip_port_for_sni(host_hdr).to_owned();
    let server_name = ServerName::try_from(sni_host).map_err(|e| {
        io::Error::new(io::ErrorKind::InvalidInput, format!("invalid TLS host: {e}"))
    })?;
    let tls_stream = tokio::time::timeout(
        tls_timeout,
        Box::pin(connector.connect(server_name, tcp)),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "WSS TLS handshake timed out"))?
    .map_err(|e| {
        io::Error::new(
            io::ErrorKind::ConnectionAborted,
            format!("TLS handshake failed: {e}"),
        )
    })?;
    Ok(WsStream::Tls(Box::new(tls_stream)))
}

/// Opens a raw TCP tunnel to `target_host:target_port` through an HTTP/1.1 `CONNECT` proxy.
/// Reads response headers byte-by-byte up to `\r\n\r\n` (max 8 KiB) so zero post-header bytes
/// (such as TLS ServerHello or WebSocket frames) are ever consumed or lost.
pub async fn connect_via_http_proxy(
    proxy_host: &str,
    proxy_port: u16,
    proxy_auth: Option<&str>,
    target_host: &str,
    target_port: u16,
    timeout: Duration,
) -> io::Result<TcpStream> {
    use tokio::io::AsyncReadExt as _;

    const MAX_CONNECT_HEADER_BYTES: usize = 8192;

    let clean_proxy_host = proxy_host.trim().trim_matches(['[', ']']);
    if clean_proxy_host.is_empty() || proxy_port == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid HTTP proxy endpoint",
        ));
    }
    let proxy_addr = if clean_proxy_host.contains(':') {
        format!("[{clean_proxy_host}]:{proxy_port}")
    } else {
        format!("{clean_proxy_host}:{proxy_port}")
    };

    let clean_target_host = target_host.trim().trim_matches(['[', ']']);
    if clean_target_host.is_empty()
        || target_port == 0
        || clean_target_host
            .bytes()
            .any(|b| b == b'\r' || b == b'\n' || b.is_ascii_whitespace())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid target host for HTTP CONNECT",
        ));
    }
    let target_authority = if clean_target_host.contains(':') {
        format!("[{clean_target_host}]:{target_port}")
    } else {
        format!("{clean_target_host}:{target_port}")
    };

    let mut stream = tokio::time::timeout(timeout, TcpStream::connect(&proxy_addr))
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("HTTP proxy TCP connect timed out ({proxy_addr})"),
            )
        })?
        .map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("HTTP proxy TCP connect failed ({proxy_addr}): {e}"),
            )
        })?;
    let _ = stream.set_nodelay(true);

    let mut req = format!(
        "CONNECT {target_authority} HTTP/1.1\r\n\
         Host: {target_authority}\r\n"
    );
    if let Some(auth) = proxy_auth {
        let clean_auth = auth.trim();
        if !clean_auth.is_empty() && !clean_auth.bytes().any(|b| b == b'\r' || b == b'\n') {
            req.push_str("Proxy-Authorization: ");
            req.push_str(clean_auth);
            req.push_str("\r\n");
        }
    }
    req.push_str("Proxy-Connection: Keep-Alive\r\n\r\n");

    tokio::time::timeout(timeout, async {
        stream.write_all(req.as_bytes()).await?;
        stream.flush().await
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "HTTP proxy CONNECT write timed out"))??;

    let mut header_buf = Vec::with_capacity(256);
    tokio::time::timeout(timeout, async {
        let mut b = [0u8; 1];
        while header_buf.len() < MAX_CONNECT_HEADER_BYTES {
            let n = stream.read(&mut b).await?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "HTTP proxy closed connection before CONNECT response completed",
                ));
            }
            header_buf.push(b[0]);
            if header_buf.ends_with(b"\r\n\r\n") {
                return Ok(());
            }
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "HTTP proxy CONNECT response headers exceed 8 KiB",
        ))
    })
    .await
    .map_err(|_| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            "HTTP proxy CONNECT response timed out",
        )
    })??;

    let header_str = String::from_utf8_lossy(&header_buf);
    let status_line = header_str.lines().next().unwrap_or("").trim();
    let mut parts = status_line.split_whitespace();
    let http_ver = parts.next().unwrap_or("");
    let status_code = parts.next().unwrap_or("");
    if !http_ver.starts_with("HTTP/1.") || status_code != "200" {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            format!("HTTP proxy CONNECT rejected for {target_authority}: {status_line}"),
        ));
    }

    Ok(stream)
}

/// Returns the upgrade and whether the winning connection used HTTP CONNECT.
pub(crate) async fn client_ws_connect_with_route(
    addr_or_ws_url: &str,
    default_path: &str,
    force_public_wan_relay: bool,
) -> io::Result<(WsUpgrade, bool)> {
    // Heap-box WebSocket + rustls handshake state machine so callers (including Android's 1 MiB
    // JVM WebView IPC thread) hold a tiny pointer rather than an unboxed TLS state machine.
    Box::pin(async move {
        let trimmed_target = addr_or_ws_url.trim();
        let use_udp = trimmed_target.starts_with("udp://");
        let use_tls = trimmed_target.starts_with("wss://");
        let (tcp_addr, host_hdr, path) = parse_ws_endpoint(addr_or_ws_url, default_path)?;
        let reject_non_global_dns =
            force_public_wan_relay || is_marked_public_wan_relay_target(trimmed_target);

        let (stream, via_proxy) = if use_udp {
            let peer_sock = tcp_addr.parse::<SocketAddr>().map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("invalid UDP endpoint {tcp_addr}: {e}"),
                )
            })?;
            let host_nat_stride = crate::udp_stream::lookup_peer_nat_stride(peer_sock.ip());
            let udp_s = crate::udp_stream::connect_udp_reliable_stream_with_nat_stride(
                peer_sock,
                Duration::from_millis(2200),
                host_nat_stride,
            )
            .await?;
            (WsStream::Udp(udp_s), false)
        } else {
            let is_control_plane =
                !force_public_wan_relay && crate::system_proxy::is_control_plane_ws_path(&path);
            let user_proxy_mode = crate::system_proxy::current_user_proxy_settings().mode;
            let custom_proxy_first =
                if user_proxy_mode == crate::system_proxy::NetworkProxyMode::Custom
                    && let Some((target_host, target_port)) = split_host_and_port(&tcp_addr)
                    && !is_lan_host(&target_host)
                {
                    crate::system_proxy::resolve_connect_proxy_for_ws(
                        &target_host,
                        target_port,
                        use_tls,
                        is_control_plane,
                    )
                    .map(|(ph, pp, pa)| (target_host, target_port, ph, pp, pa))
                } else {
                    None
                };

            if let Some((target_host, target_port, proxy_host, proxy_port, proxy_auth)) =
                custom_proxy_first
            {
                let tunneled_tcp = connect_via_http_proxy(
                    &proxy_host,
                    proxy_port,
                    proxy_auth.as_deref(),
                    &target_host,
                    target_port,
                    Duration::from_secs(6),
                )
                .await?;
                let proxied = if use_tls {
                    handshake_tls_ws_stream(tunneled_tcp, &host_hdr).await?
                } else {
                    WsStream::Plain(tunneled_tcp)
                };
                tracing::info!(
                    target_host = %target_host,
                    target_port,
                    proxy_host = %proxy_host,
                    proxy_port,
                    use_tls,
                    is_control_plane,
                    "WAN WebSocket connected via custom HTTP proxy CONNECT"
                );
                (proxied, true)
            } else {
                let dial_and_tls = |mode: WsDialRouteMode, tcp_budget: Duration, tls_budget: Duration| {
                    let tcp_addr_ref = &tcp_addr;
                    let host_hdr_ref = &host_hdr;
                    let is_relay_ws = force_public_wan_relay || path.starts_with("/v1/relay/");
                    async move {
                        let tcp = fast_tcp_connect_opts_with_mode(
                            tcp_addr_ref,
                            tcp_budget,
                            reject_non_global_dns,
                            mode,
                        )
                        .await?;
                        if is_relay_ws {
                            configure_low_latency_tcp_for_mode(&tcp, true);
                        }
                        if use_tls {
                            handshake_tls_ws_stream_with_timeout(tcp, host_hdr_ref, tls_budget)
                                .await
                        } else {
                            Ok(WsStream::Plain(tcp))
                        }
                    }
                };
                let parsed_host = split_host_and_port(&tcp_addr).map(|(h, _)| h);
                let target_is_wan = parsed_host.as_deref().is_some_and(|h| !is_lan_host(h));
                // On Android, `VpnService` routes app traffic by UID/fwmark policy rules, so
                // unprotected `IP_UNICAST_IF` cannot bypass the TUN and only burns ~1.6s timing
                // out on WAN dials before falling back to `OsTunOnly`.
                let phys_tun_bypass_avail = !cfg!(target_os = "android")
                    && target_is_wan
                    && crate::discovery::find_primary_physical_egress_v4_if_tun_active().is_some();

                let direct_result: io::Result<WsStream> = if phys_tun_bypass_avail
                    && user_proxy_mode == crate::system_proxy::NetworkProxyMode::Direct
                {
                    dial_and_tls(
                        WsDialRouteMode::PhysicalBypassOnly,
                        Duration::from_secs(5),
                        Duration::from_secs(5),
                    )
                    .await
                } else if phys_tun_bypass_avail {
                    let host_key = parsed_host
                        .as_deref()
                        .map(|h| h.to_ascii_lowercase())
                        .unwrap_or_default();
                    if prefers_os_tun_ws_route(&host_key) {
                        match dial_and_tls(
                            WsDialRouteMode::OsTunOnly,
                            Duration::from_secs(4),
                            Duration::from_millis(4500),
                        )
                        .await
                        {
                            Ok(s) => Ok(s),
                            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Err(e),
                            Err(_) => {
                                mark_prefer_os_tun_ws_route(&host_key, false);
                                invalidate_dns_cache_host(&tcp_addr);
                                dial_and_tls(
                                    WsDialRouteMode::PhysicalBypassOnly,
                                    Duration::from_millis(2500),
                                    Duration::from_millis(3500),
                                )
                                .await
                            }
                        }
                    } else {
                        match dial_and_tls(
                            WsDialRouteMode::PhysicalBypassOnly,
                            Duration::from_millis(1600),
                            Duration::from_millis(2800),
                        )
                        .await
                        {
                            Ok(s) => Ok(s),
                            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Err(e),
                            Err(phys_err) => {
                                invalidate_dns_cache_host(&tcp_addr);
                                if should_log_tun_bypass_warn() {
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Warn,
                                        "net.tun_bypass",
                                        &format!(
                                            "physical bypass TCP+TLS to {tcp_addr} failed ({phys_err}); trying OS/TUN route"
                                        ),
                                    );
                                }
                                match dial_and_tls(
                                    WsDialRouteMode::OsTunOnly,
                                    Duration::from_secs(4),
                                    Duration::from_millis(4500),
                                )
                                .await
                                {
                                    Ok(s) => {
                                        mark_prefer_os_tun_ws_route(&host_key, true);
                                        Ok(s)
                                    }
                                    Err(tun_err) => Err(tun_err),
                                }
                            }
                        }
                    }
                } else {
                    dial_and_tls(
                        WsDialRouteMode::Auto,
                        Duration::from_secs(6),
                        Duration::from_secs(6),
                    )
                    .await
                };

                match direct_result {
                    Ok(s) => (s, false),
                    Err(direct_err) => {
                        // Never bypass DNS-rebinding security rejections via HTTP proxy fallback.
                        if direct_err.kind() == io::ErrorKind::PermissionDenied {
                            return Err(direct_err);
                        }
                        invalidate_dns_cache_host(&tcp_addr);
                        if let Some((target_host, target_port)) = split_host_and_port(&tcp_addr)
                            && !is_lan_host(&target_host)
                        {
                            crate::system_proxy::invalidate_cache();
                            if let Some((proxy_host, proxy_port, proxy_auth)) =
                                crate::system_proxy::resolve_connect_proxy_for_ws(
                                    &target_host,
                                    target_port,
                                    use_tls,
                                    is_control_plane,
                                )
                            {
                                match connect_via_http_proxy(
                                    &proxy_host,
                                    proxy_port,
                                    proxy_auth.as_deref(),
                                    &target_host,
                                    target_port,
                                    Duration::from_secs(6),
                                )
                                .await
                                {
                                    Ok(tunneled_tcp) => {
                                        let proxied = if use_tls {
                                            handshake_tls_ws_stream(tunneled_tcp, &host_hdr).await?
                                        } else {
                                            WsStream::Plain(tunneled_tcp)
                                        };
                                        tracing::info!(
                                            target_host = %target_host,
                                            target_port,
                                            proxy_host = %proxy_host,
                                            proxy_port,
                                            use_tls,
                                            is_control_plane,
                                            "WAN WebSocket connected via system HTTP proxy CONNECT fallback"
                                        );
                                        (proxied, true)
                                    }
                                    Err(proxy_err) => {
                                        tracing::warn!(
                                            target_host = %target_host,
                                            target_port,
                                            proxy_host = %proxy_host,
                                            proxy_port,
                                            direct_error = %direct_err,
                                            proxy_error = %proxy_err,
                                            "WAN WebSocket direct and system HTTP proxy CONNECT fallback both failed"
                                        );
                                        return Err(direct_err);
                                    }
                                }
                            } else {
                                return Err(direct_err);
                            }
                        } else {
                            return Err(direct_err);
                        }
                    }
                }
            }
        };

        let upgrade = client_ws_handshake_on_stream(
            stream,
            Some(&tcp_addr),
            &host_hdr,
            &path,
            &[],
            Some(trimmed_target),
        )
        .await?;
        Ok((upgrade, via_proxy))
    })
    .await
}

/// Writes an unmasked server-to-client WebSocket frame or CSPRNG-masked client-to-server frame.
pub async fn write_ws_frame<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    opcode: u8,
    payload: &[u8],
    mask_client: bool,
) -> io::Result<()> {
    let mut header = [0u8; 14];
    header[0] = 0x80 | (opcode & 0x0f);
    let mask_bit = if mask_client { 0x80u8 } else { 0x00u8 };
    let mut hdr_len = if payload.len() < 126 {
        header[1] = mask_bit | (payload.len() as u8);
        2
    } else if payload.len() <= u16::MAX as usize {
        header[1] = mask_bit | 126;
        header[2..4].copy_from_slice(&(payload.len() as u16).to_be_bytes());
        4
    } else {
        header[1] = mask_bit | 127;
        header[2..10].copy_from_slice(&(payload.len() as u64).to_be_bytes());
        10
    };

    if mask_client {
        let mask: [u8; 4] = rand::random();
        header[hdr_len..hdr_len + 4].copy_from_slice(&mask);
        hdr_len += 4;
        let mut frame = Vec::with_capacity(hdr_len + payload.len());
        frame.extend_from_slice(&header[..hdr_len]);
        let payload_start = frame.len();
        frame.extend_from_slice(payload);
        xor_mask_in_place(&mut frame[payload_start..], mask);
        writer.write_all(&frame).await?;
    } else if payload.len() <= 256 * 1024 {
        let mut frame = Vec::with_capacity(hdr_len + payload.len());
        frame.extend_from_slice(&header[..hdr_len]);
        frame.extend_from_slice(payload);
        writer.write_all(&frame).await?;
    } else {
        writer.write_all(&header[..hdr_len]).await?;
        writer.write_all(payload).await?;
    }
    writer.flush().await
}

/// Writes a WebSocket frame while masking `payload` **in place** when `mask_client` is true,
/// avoiding a per-frame heap allocation and payload copy on masked relay client/host lanes.
pub async fn write_ws_frame_in_place<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    opcode: u8,
    payload: &mut [u8],
    mask_client: bool,
) -> io::Result<()> {
    let mut header = [0u8; 14];
    header[0] = 0x80 | (opcode & 0x0f);
    let mask_bit = if mask_client { 0x80u8 } else { 0x00u8 };
    let mut hdr_len = if payload.len() < 126 {
        header[1] = mask_bit | (payload.len() as u8);
        2
    } else if payload.len() <= u16::MAX as usize {
        header[1] = mask_bit | 126;
        header[2..4].copy_from_slice(&(payload.len() as u16).to_be_bytes());
        4
    } else {
        header[1] = mask_bit | 127;
        header[2..10].copy_from_slice(&(payload.len() as u64).to_be_bytes());
        10
    };
    if mask_client {
        let mask: [u8; 4] = rand::random();
        header[hdr_len..hdr_len + 4].copy_from_slice(&mask);
        hdr_len += 4;
        xor_mask_in_place(payload, mask);
    }
    let mut s0 = &header[..hdr_len];
    let mut s1 = &*payload;
    while !s0.is_empty() || !s1.is_empty() {
        let mut slices = [io::IoSlice::new(&[]), io::IoSlice::new(&[])];
        let mut count = 0usize;
        if !s0.is_empty() {
            slices[count] = io::IoSlice::new(s0);
            count += 1;
        }
        if !s1.is_empty() {
            slices[count] = io::IoSlice::new(s1);
            count += 1;
        }
        let written = writer.write_vectored(&slices[..count]).await?;
        if written == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "failed to write in-place WebSocket frame",
            ));
        }
        let mut rem = written;
        if rem > 0 && !s0.is_empty() {
            let take = rem.min(s0.len());
            s0 = &s0[take..];
            rem -= take;
        }
        if rem > 0 && !s1.is_empty() {
            let take = rem.min(s1.len());
            s1 = &s1[take..];
        }
    }
    writer.flush().await
}

/// Writes a split `[head, tail]` WebSocket frame using zero-copy vectored `IoSlice` I/O on unmasked
/// Direct server->client streams (`mask_client == false`) and a single combined allocation on
/// client-masked streams (`mask_client == true`).
pub async fn write_ws_frame_split<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    opcode: u8,
    head: &[u8],
    tail: &[u8],
    mask_client: bool,
) -> io::Result<()> {
    let total_len = head.len() + tail.len();
    if mask_client {
        let mut ws_hdr = [0u8; 14];
        ws_hdr[0] = 0x80 | (opcode & 0x0f);
        let base_len = if total_len < 126 {
            ws_hdr[1] = 0x80 | (total_len as u8);
            2
        } else if total_len <= u16::MAX as usize {
            ws_hdr[1] = 0x80 | 126;
            ws_hdr[2..4].copy_from_slice(&(total_len as u16).to_be_bytes());
            4
        } else {
            ws_hdr[1] = 0x80 | 127;
            ws_hdr[2..10].copy_from_slice(&(total_len as u64).to_be_bytes());
            10
        };
        let mask: [u8; 4] = rand::random();
        ws_hdr[base_len..base_len + 4].copy_from_slice(&mask);
        let hdr_len = base_len + 4;
        let mut frame = Vec::with_capacity(hdr_len + total_len);
        frame.extend_from_slice(&ws_hdr[..hdr_len]);
        let payload_start = frame.len();
        frame.extend_from_slice(head);
        frame.extend_from_slice(tail);
        xor_mask_in_place(&mut frame[payload_start..], mask);
        writer.write_all(&frame).await?;
        return writer.flush().await;
    }

    let mut ws_hdr = [0u8; 10];
    ws_hdr[0] = 0x80 | (opcode & 0x0f);
    let ws_hdr_len = if total_len < 126 {
        ws_hdr[1] = total_len as u8;
        2
    } else if total_len <= u16::MAX as usize {
        ws_hdr[1] = 126;
        ws_hdr[2..4].copy_from_slice(&(total_len as u16).to_be_bytes());
        4
    } else {
        ws_hdr[1] = 127;
        ws_hdr[2..10].copy_from_slice(&(total_len as u64).to_be_bytes());
        10
    };

    let mut s0 = &ws_hdr[..ws_hdr_len];
    let mut s1 = head;
    let mut s2 = tail;
    while !s0.is_empty() || !s1.is_empty() || !s2.is_empty() {
        let mut slices = [
            io::IoSlice::new(&[]),
            io::IoSlice::new(&[]),
            io::IoSlice::new(&[]),
        ];
        let mut count = 0usize;
        if !s0.is_empty() {
            slices[count] = io::IoSlice::new(s0);
            count += 1;
        }
        if !s1.is_empty() {
            slices[count] = io::IoSlice::new(s1);
            count += 1;
        }
        if !s2.is_empty() {
            slices[count] = io::IoSlice::new(s2);
            count += 1;
        }
        let written = writer.write_vectored(&slices[..count]).await?;
        if written == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "failed to write vectored WebSocket frame",
            ));
        }
        let mut rem = written;
        if rem > 0 && !s0.is_empty() {
            let take = rem.min(s0.len());
            s0 = &s0[take..];
            rem -= take;
        }
        if rem > 0 && !s1.is_empty() {
            let take = rem.min(s1.len());
            s1 = &s1[take..];
            rem -= take;
        }
        if rem > 0 && !s2.is_empty() {
            let take = rem.min(s2.len());
            s2 = &s2[take..];
        }
    }
    writer.flush().await
}

/// Attempts to decode one complete WebSocket frame from `buf`, draining consumed bytes.
/// Supports fragmented continuation frames (`!fin` + `opcode == 0x0`) when all fragments are in `buf`.
pub fn try_pop_ws_frame(buf: &mut Vec<u8>) -> io::Result<Option<WsFrame>> {
    let mut frag = None;
    try_pop_ws_frame_stateful(buf, &mut frag)
}

/// Stateful RFC 6455 frame decoder that accumulates fragmented continuation frames across multiple reads.
pub fn try_pop_ws_frame_stateful(
    buf: &mut Vec<u8>,
    frag: &mut Option<(u8, Vec<u8>)>,
) -> io::Result<Option<WsFrame>> {
    loop {
        if buf.len() < 2 {
            return Ok(None);
        }
        let fin = (buf[0] & 0x80) != 0;
        let rsv = buf[0] & 0x70;
        let opcode = buf[0] & 0x0f;
        if rsv != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "WebSocket non-zero RSV bits without negotiated extension",
            ));
        }
        let masked = (buf[1] & 0x80) != 0;
        let mut payload_len = (buf[1] & 0x7f) as usize;
        // RFC 6455 §5.5: Control frames (0x8..=0xF) MUST NOT be fragmented and MUST have payload <= 125 bytes.
        if (opcode & 0x08) != 0 && (!fin || payload_len > 125) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid fragmented or oversized WebSocket control frame",
            ));
        }
        let mut offset = 2usize;

        if payload_len == 126 {
            if buf.len() < 4 {
                return Ok(None);
            }
            payload_len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
            offset = 4;
        } else if payload_len == 127 {
            if buf.len() < 10 {
                return Ok(None);
            }
            let len64 = u64::from_be_bytes([
                buf[2], buf[3], buf[4], buf[5], buf[6], buf[7], buf[8], buf[9],
            ]);
            if len64 > MAX_WS_FRAME_BYTES as u64 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "WebSocket frame too large"));
            }
            payload_len = len64 as usize;
            offset = 10;
        }

        if payload_len > MAX_WS_FRAME_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "WebSocket frame too large"));
        }

        let mask_len = if masked { 4 } else { 0 };
        let Some(total) = offset.checked_add(mask_len).and_then(|v| v.checked_add(payload_len)) else {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "WebSocket frame length overflow"));
        };
        if buf.len() < total {
            return Ok(None);
        }

        let mut payload = Vec::with_capacity(payload_len);
        if masked {
            let mask = [buf[offset], buf[offset + 1], buf[offset + 2], buf[offset + 3]];
            let start = offset + 4;
            payload.extend_from_slice(&buf[start..start + payload_len]);
            xor_mask_in_place(&mut payload, mask);
        } else {
            payload.extend_from_slice(&buf[offset..offset + payload_len]);
        }
        buf.drain(..total);
        if buf.is_empty() && buf.capacity() > 256 * 1024 {
            buf.shrink_to(64 * 1024);
        }

        // Control frames (0x8..=0xA) can arrive interleaved between fragments per RFC 6455.
        match opcode {
            0x8 => return Ok(Some(WsFrame::Close(payload))),
            0x9 => return Ok(Some(WsFrame::Ping(payload))),
            0xA => return Ok(Some(WsFrame::Pong(payload))),
            0x0 => {
                let Some((orig_op, mut acc)) = frag.take() else {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unexpected continuation frame without initial fragment",
                    ));
                };
                if acc.len().saturating_add(payload.len()) > MAX_WS_FRAME_BYTES {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "fragmented WebSocket frame too large"));
                }
                acc.extend_from_slice(&payload);
                if fin {
                    return decode_completed_data_frame(orig_op, acc).map(Some);
                }
                *frag = Some((orig_op, acc));
            }
            0x1 | 0x2 => {
                if !fin {
                    if frag.is_some() {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "interleaved non-control fragmented frame",
                        ));
                    }
                    *frag = Some((opcode, payload));
                    continue;
                }
                return decode_completed_data_frame(opcode, payload).map(Some);
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unsupported WebSocket opcode 0x{opcode:x}"),
                ));
            }
        }
    }
}

fn decode_completed_data_frame(opcode: u8, payload: Vec<u8>) -> io::Result<WsFrame> {
    match opcode {
        0x1 => {
            let txt = String::from_utf8(payload).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid UTF-8 in WebSocket text frame")
            })?;
            Ok(WsFrame::Text(txt))
        }
        0x2 => Ok(WsFrame::Binary(payload)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported WebSocket opcode 0x{opcode:x}"),
        )),
    }
}

pub fn compute_ws_accept_key(client_key: &str) -> String {
    let mut input = Vec::with_capacity(client_key.len() + WS_MAGIC_GUID.len());
    input.extend_from_slice(client_key.trim().as_bytes());
    input.extend_from_slice(WS_MAGIC_GUID.as_bytes());
    base64_encode(&sha1_digest(&input))
}

pub fn compute_ws_accept_key_compat(client_key: &str) -> String {
    compute_ws_accept_key(client_key)
}

pub fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b2 & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in input.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let val: u32 = match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a' + 26) as u32,
            b'0'..=b'9' => (b - b'0' + 52) as u32,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xefcd_ab89;
    let mut h2: u32 = 0x98ba_dcfe;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xc3d2_e1f0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, slot) in w[..16].iter_mut().enumerate() {
            let j = i * 4;
            *slot = u32::from_be_bytes([chunk[j], chunk[j + 1], chunk[j + 2], chunk[j + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5a82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdcu32),
                _ => (b ^ c ^ d, 0xca62_c1d6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_word_xor_mask_matches_rfc6455_across_lengths() {
        let mask = [0x37, 0xfa, 0x21, 0x3d];
        for len in [0usize, 1, 3, 4, 7, 8, 15, 16, 33, 1027] {
            let orig: Vec<u8> = (0..len).map(|i| ((i * 73 + 19) & 0xff) as u8).collect();
            let expected: Vec<u8> = orig
                .iter()
                .enumerate()
                .map(|(i, &b)| b ^ mask[i & 3])
                .collect();
            let mut got = orig.clone();
            xor_mask_in_place(&mut got, mask);
            assert_eq!(got, expected, "mismatch at len {len}");
            // Self-inverse check
            xor_mask_in_place(&mut got, mask);
            assert_eq!(got, orig, "inverse mismatch at len {len}");
        }
    }

    #[tokio::test]
    async fn ecmp_five_tuple_happy_eyeballs_selects_fast_path_reraces_slow_round_and_discards_losers() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        // 1. Round 1 mixed ECMP buckets (5 slow 55ms buckets + 3 fast 4ms buckets):
        //    Must pick a 4ms fast-path bucket immediately on Round 1 without needing Round 2!
        let discarded = Arc::new(AtomicUsize::new(0));
        let dialed = Arc::new(AtomicUsize::new(0));
        let d_cnt = Arc::clone(&dialed);
        let disc_cnt = Arc::clone(&discarded);
        let (winner_slot, rtt) = ecmp_race_with_dialer(
            8,
            Duration::from_millis(15),
            move |slot| {
                d_cnt.fetch_add(1, Ordering::SeqCst);
                async move {
                    let delay_ms = if slot == 5 || slot == 2 || slot == 7 {
                        4
                    } else {
                        55
                    };
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    Ok(slot)
                }
            },
            move |_loser| {
                disc_cnt.fetch_add(1, Ordering::SeqCst);
            },
        )
        .await
        .unwrap();
        assert!(matches!(winner_slot, 2 | 5 | 7), "must pick fast 4ms ECMP path, got {winner_slot}");
        assert!(rtt < Duration::from_millis(25));
        assert_eq!(dialed.load(Ordering::SeqCst), 8, "Round 1 alone should suffice when <= 15ms");

        // 2. Unlucky Round 1 (all 8 sockets hit 45ms > 15ms) while Round 2 slot 11 hits 4ms:
        //    Must automatically trigger Round 2, promote slot 11, AND discard Round 1's winner!
        let discarded2 = Arc::new(AtomicUsize::new(0));
        let dialed2 = Arc::new(AtomicUsize::new(0));
        let d2 = Arc::clone(&dialed2);
        let disc2 = Arc::clone(&discarded2);
        let (winner2, rtt2) = ecmp_race_with_dialer(
            8,
            Duration::from_millis(15),
            move |slot| {
                d2.fetch_add(1, Ordering::SeqCst);
                async move {
                    let delay_ms = if slot == 11 { 4 } else { 45 };
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    Ok(slot)
                }
            },
            move |_loser| {
                disc2.fetch_add(1, Ordering::SeqCst);
            },
        )
        .await
        .unwrap();
        assert_eq!(winner2, 11, "Round 2 re-race must lock onto 4ms fast path!");
        assert!(rtt2 < Duration::from_millis(20));
        assert_eq!(dialed2.load(Ordering::SeqCst), 16, "must run Round 1 (8) + Round 2 (8)");
        assert!(
            discarded2.load(Ordering::SeqCst) >= 1,
            "Round 1 slow winner must be cleanly discarded via abort callback"
        );

        // 3. True 55ms physical link (no <15ms path exists in Round 2 either):
        //    Must safely retain and return Round 1's already-connected winner without failing!
        let (winner3, _rtt3) = ecmp_race_with_dialer(
            8,
            Duration::from_millis(15),
            move |slot| async move {
                let delay_ms = if slot < 8 { 55 } else { 85 };
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                Ok(slot)
            },
            |_| {},
        )
        .await
        .unwrap();
        assert!(winner3 < 8, "must fall back to Round 1 winner when Round 2 is not faster");
    }

    #[test]
    fn rfc6455_decoder_rejects_oversized_or_fragmented_control_frames_and_nonzero_rsv() {
        // 1. Non-zero RSV1 bit (`0xC2`) without negotiated extension must be rejected
        let mut bad_rsv = vec![0xC2, 0x02, 0xAA, 0xBB];
        assert!(try_pop_ws_frame(&mut bad_rsv).is_err());

        // 2. Fragmented Ping (`FIN=0, opcode=0x9`) must be rejected immediately
        let mut frag_ping = vec![0x09, 0x02, 0x01, 0x02];
        assert!(try_pop_ws_frame(&mut frag_ping).is_err());

        // 3. Oversized Ping (`payload_len = 126` > 125-byte RFC 6455 control limit) must be rejected
        //    at the 2-byte header without waiting for or allocating payload!
        let mut huge_ping = vec![0x89, 126, 0x10, 0x00];
        assert!(try_pop_ws_frame(&mut huge_ping).is_err());
    }

    #[test]
    fn non_global_relay_ip_blocks_mapped_private_loopback_cgnat_and_allows_public_wan() {
        for blocked in [
            "127.0.0.1",
            "127.255.255.254",
            "0.0.0.0",
            "0.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.100.100.200",
            "100.127.255.254",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "::ffff:127.0.0.1",
            "::ffff:192.168.1.1",
            "::ffff:10.0.0.1",
            "::ffff:100.64.0.1",
            "::ffff:169.254.169.254",
            "fe80::1",
            "febf::abcd",
            "fc00::1",
            "fd7a:115c::1",
            "ff02::1",
        ] {
            let ip: std::net::IpAddr = blocked.parse().expect(blocked);
            assert!(
                is_non_global_relay_ip(ip),
                "expected {blocked} ({ip}) to be blocked as non-global relay IP"
            );
        }

        for allowed in [
            "8.8.8.8",
            "1.1.1.1",
            "203.0.113.10",
            "100.63.255.255",
            "100.128.0.1",
            "::ffff:8.8.8.8",
            "2606:4700:4700::1111",
            "240e:390:1234::5",
        ] {
            let ip: std::net::IpAddr = allowed.parse().expect(allowed);
            assert!(
                !is_non_global_relay_ip(ip),
                "expected {allowed} ({ip}) to be allowed as public WAN relay IP"
            );
        }
    }

    #[tokio::test]
    async fn public_wan_relay_dns_rebinding_guard_blocks_rebound_loopback_without_syn() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepted = Arc::new(AtomicUsize::new(0));
        let acc_ref = Arc::clone(&accepted);
        let srv = tokio::spawn(async move {
            while let Ok((_s, _)) = listener.accept().await {
                acc_ref.fetch_add(1, Ordering::SeqCst);
            }
        });

        let fake_domain_tcp = format!("rebind-audit.kukuvm.example:{port}");
        {
            let cache = DNS_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
            let mut g = cache.write().unwrap();
            g.insert(
                fake_domain_tcp.clone(),
                (
                    vec![
                        SocketAddr::new("127.0.0.1".parse().unwrap(), port),
                        SocketAddr::new("::ffff:192.168.1.1".parse().unwrap(), port),
                    ],
                    Instant::now(),
                ),
            );
        }

        let main_url =
            format!("ws://rebind-audit.kukuvm.example:{port}/v1/relay/rebind-s1?role=host&token=t1");
        mark_public_wan_relay_target(&main_url);

        let err_main = client_ws_connect(&main_url, "/").await.err().unwrap();
        assert_eq!(err_main.kind(), io::ErrorKind::PermissionDenied);

        let media_url = format!(
            "ws://rebind-audit.kukuvm.example:{port}/v1/relay/rebind-s1__media?role=host&token=t1"
        );
        let err_media = client_ws_connect(&media_url, "/").await.err().unwrap();
        assert_eq!(err_media.kind(), io::ErrorKind::PermissionDenied);

        let err_direct = client_ws_connect_public_wan_relay(
            &format!("ws://rebind-audit.kukuvm.example:{port}/v1/relay/other?role=controller&token=t1"),
            "/krp",
        )
        .await
        .err()
        .unwrap();
        assert_eq!(err_direct.kind(), io::ErrorKind::PermissionDenied);

        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            accepted.load(Ordering::SeqCst),
            0,
            "DNS-rebound public relay domain must be rejected before opening any TCP socket"
        );

        if let Some(cache) = DNS_CACHE.get()
            && let Ok(mut g) = cache.write()
        {
            g.remove(&fake_domain_tcp);
        }
        srv.abort();
    }

    #[test]
    fn relay_byte_meter_retains_inflight_handshakes_under_512_eviction_pressure() {
        let stale_ts = Instant::now()
            .checked_sub(Duration::from_secs(45))
            .unwrap_or_else(Instant::now);
        {
            let mut g = relay_meter_map().write().unwrap();
            for i in 0..520 {
                g.insert(
                    format!("stale-evict-test-{i}:controller"),
                    Arc::new(RelayByteMeter {
                        rx_bytes: AtomicU64::new(0),
                        tx_bytes: AtomicU64::new(0),
                        active_conns: AtomicU32::new(0),
                        created_at: stale_ts,
                    }),
                );
            }
            g.insert(
                "inflight-fresh-handshake:controller".to_owned(),
                Arc::new(RelayByteMeter {
                    rx_bytes: AtomicU64::new(0),
                    tx_bytes: AtomicU64::new(0),
                    active_conns: AtomicU32::new(0),
                    created_at: Instant::now(),
                }),
            );
            let active_meter = RelayByteMeter {
                rx_bytes: AtomicU64::new(0),
                tx_bytes: AtomicU64::new(0),
                active_conns: AtomicU32::new(1),
                created_at: stale_ts,
            };
            g.insert(
                "long-lived-active-conn:host".to_owned(),
                Arc::new(active_meter),
            );
        }

        let _ = get_or_create_relay_byte_meter("trigger-pressure-sweep", "controller");

        assert!(
            lookup_relay_byte_meter("stale-evict-test-0", "controller").is_none(),
            "stale (>30s, active_conns==0) meter must be evicted under >=512 pressure"
        );
        assert!(
            lookup_relay_byte_meter("inflight-fresh-handshake", "controller").is_some(),
            "fresh (<30s, active_conns==0) in-flight handshake meter must NEVER be prematurely evicted"
        );
        assert!(
            lookup_relay_byte_meter("long-lived-active-conn", "host").is_some(),
            "active connection (active_conns > 0) meter must be retained beyond 30s"
        );

        remove_relay_byte_meter("inflight-fresh-handshake", "controller");
        remove_relay_byte_meter("long-lived-active-conn", "host");
        remove_relay_byte_meter("trigger-pressure-sweep", "controller");
    }

    #[tokio::test]
    async fn accept_ws_upgrade_with_leftover_preserves_pipelined_post_header_frames_and_decodes_close_code() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let client_fut = tokio::spawn(async move {
            let mut cli = TcpStream::connect(addr).await.unwrap();
            let mut req = b"GET /krp HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n".to_vec();
            // Coalesce a pipelined binary E2EE init frame in the exact same TCP segment!
            req.extend_from_slice(&[0x82, 0x04, 0xDE, 0xAD, 0xBE, 0xEF]);
            cli.write_all(&req).await.unwrap();
            cli.flush().await.unwrap();
            cli
        });

        let (srv_sock, _) = listener.accept().await.unwrap();
        let (path, _raw, mut leftover) = accept_ws_upgrade_with_leftover(srv_sock).await.unwrap();
        let _cli_keep = client_fut.await.unwrap();
        assert_eq!(path, "/krp");
        let popped = try_pop_ws_frame(&mut leftover).unwrap();
        assert_eq!(popped, Some(WsFrame::Binary(vec![0xDE, 0xAD, 0xBE, 0xEF])));

        let mut close_raw = Vec::new();
        close_raw.push(0x88);
        let mut close_body = Vec::new();
        close_body.extend_from_slice(&4408u16.to_be_bytes());
        close_body.extend_from_slice(b"relay_host_join_timeout");
        close_raw.push(close_body.len() as u8);
        close_raw.extend_from_slice(&close_body);
        let close_frame = try_pop_ws_frame(&mut close_raw).unwrap();
        let Some(WsFrame::Close(payload)) = close_frame else {
            panic!("expected WsFrame::Close(payload)");
        };
        assert_eq!(
            parse_ws_close_payload(&payload),
            Some((4408, "relay_host_join_timeout".to_owned()))
        );
    }

    #[tokio::test]
    async fn http_proxy_connect_tunnel_succeeds_and_rejects_non_200() {
        use tokio::io::AsyncReadExt as _;

        // 1. Mock HTTP CONNECT proxy returning 200 Connection Established and echoing tunneled payload.
        let ok_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ok_port = ok_listener.local_addr().unwrap().port();
        let ok_srv = tokio::spawn(async move {
            let (mut sock, _) = ok_listener.accept().await.unwrap();
            let mut req_buf = Vec::new();
            let mut b = [0u8; 1];
            while !req_buf.ends_with(b"\r\n\r\n") {
                let n = sock.read(&mut b).await.unwrap();
                assert!(n > 0);
                req_buf.push(b[0]);
            }
            let req_str = String::from_utf8_lossy(&req_buf);
            assert!(
                req_str.starts_with("CONNECT 103.118.198.210:17690 HTTP/1.1\r\n"),
                "unexpected CONNECT line: {req_str}"
            );
            assert!(req_str.contains("Host: 103.118.198.210:17690\r\n"));
            assert!(req_str.contains("Proxy-Authorization: Basic dXNlcjpwYXNz\r\n"));
            assert!(req_str.contains("Proxy-Connection: Keep-Alive\r\n"));

            sock.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\nKUKU_TUNNEL_OK")
                .await
                .unwrap();
            sock.flush().await.unwrap();

            let mut reply = [0u8; 4];
            sock.read_exact(&mut reply).await.unwrap();
            assert_eq!(&reply, b"PING");
        });

        let mut tunneled = connect_via_http_proxy(
            "127.0.0.1",
            ok_port,
            Some("Basic dXNlcjpwYXNz"),
            "103.118.198.210",
            17690,
            Duration::from_secs(3),
        )
        .await
        .expect("HTTP CONNECT 200 tunnel must succeed");

        // Verify zero over-read: pipelined post-header bytes arrive intact.
        let mut greeting = [0u8; 14];
        tunneled.read_exact(&mut greeting).await.unwrap();
        assert_eq!(&greeting, b"KUKU_TUNNEL_OK");
        tunneled.write_all(b"PING").await.unwrap();
        tunneled.flush().await.unwrap();
        ok_srv.await.unwrap();

        // 2. Mock HTTP CONNECT proxy rejecting with 407 Proxy Authentication Required.
        let err_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let err_port = err_listener.local_addr().unwrap().port();
        let err_srv = tokio::spawn(async move {
            let (mut sock, _) = err_listener.accept().await.unwrap();
            let mut req_buf = Vec::new();
            let mut b = [0u8; 1];
            while !req_buf.ends_with(b"\r\n\r\n") {
                let n = sock.read(&mut b).await.unwrap();
                if n == 0 {
                    break;
                }
                req_buf.push(b[0]);
            }
            let _ = sock
                .write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n")
                .await;
            let _ = sock.flush().await;
        });

        let err = connect_via_http_proxy(
            "127.0.0.1",
            err_port,
            None,
            "control-remote.kukuvm.com",
            443,
            Duration::from_secs(3),
        )
        .await
        .expect_err("non-200 HTTP CONNECT response must fail");
        assert_eq!(err.kind(), io::ErrorKind::ConnectionRefused);
        assert!(
            err.to_string().contains("407"),
            "error must include proxy status line: {err}"
        );
        err_srv.await.unwrap();
    }

    #[tokio::test]
    async fn fake_ip_dns_cache_sanitization_and_no_promotion_prevent_stale_blackholes() {
        let fake_sa: SocketAddr = "198.18.0.42:443".parse().unwrap();
        let real_sa: SocketAddr = "104.22.72.67:443".parse().unwrap();

        // 1. When TUN is inactive, cached Fake-IPs are stripped completely (forcing fresh DNS lookup).
        assert_eq!(sanitize_cached_dns_addrs(vec![fake_sa], false, false), None);
        assert_eq!(
            sanitize_cached_dns_addrs(vec![fake_sa, real_sa], false, false),
            Some(vec![real_sa])
        );
        // When explicit Direct mode is active with TUN on, Fake-IP-only cache returns None and mixed strips Fake-IP.
        assert_eq!(sanitize_cached_dns_addrs(vec![fake_sa], true, true), None);
        assert_eq!(
            sanitize_cached_dns_addrs(vec![fake_sa, real_sa], true, true),
            Some(vec![real_sa])
        );
        // When TUN is active and mode is System/Auto, both are kept so partition handles priority.
        assert_eq!(
            sanitize_cached_dns_addrs(vec![fake_sa, real_sa], true, false),
            Some(vec![fake_sa, real_sa])
        );
        assert_eq!(
            partition_primary_and_fake_tun_addrs(vec![fake_sa, real_sa]),
            (vec![real_sa], vec![fake_sa])
        );

        // 2. promote_winning_addr refuses to promote Fake-IP ahead of real public IPs.
        let key = "fakeip-promote-guard.kukuvm.example:443".to_owned();
        {
            let cache = DNS_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
            let mut g = cache.write().unwrap();
            g.insert(key.clone(), (vec![real_sa, fake_sa], Instant::now()));
        }
        promote_winning_addr(&key, fake_sa);
        {
            let cache = DNS_CACHE.get().unwrap();
            let g = cache.read().unwrap();
            assert_eq!(g.get(&key).unwrap().0, vec![real_sa, fake_sa]);
        }
        invalidate_dns_cache_host(&key);
        {
            let cache = DNS_CACHE.get().unwrap();
            let g = cache.read().unwrap();
            assert!(g.get(&key).is_none());
        }

        // 3. Route preference memory survives routine `flush_dns_cache()`, auto-misses on
        // physical egress IPv4 switch, and clears explicitly via `clear_tun_ws_route_preferences()`.
        {
            let _guard = TUN_ROUTE_PREF_TEST_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            mark_prefer_os_tun_ws_route("Api.KuKuVM.com", true);
            assert!(prefers_os_tun_ws_route("api.kukuvm.com"));
            mark_prefer_os_tun_ws_route("api.kukuvm.com", false);
            assert!(!prefers_os_tun_ws_route("api.kukuvm.com"));
            mark_prefer_os_tun_ws_route("api.kukuvm.com", true);
            flush_dns_cache();
            assert!(prefers_os_tun_ws_route("api.kukuvm.com"));

            let nic_a = Some(std::net::Ipv4Addr::new(192, 168, 1, 20));
            let nic_b = Some(std::net::Ipv4Addr::new(10, 0, 0, 35));
            mark_prefer_os_tun_ws_route_for_egress("egress-switch.kukuvm.example", true, nic_a);
            assert!(prefers_os_tun_ws_route_for_egress(
                "egress-switch.kukuvm.example",
                nic_a
            ));
            assert!(!prefers_os_tun_ws_route_for_egress(
                "egress-switch.kukuvm.example",
                nic_b
            ));

            clear_tun_ws_route_preferences();
            assert!(!prefers_os_tun_ws_route("api.kukuvm.com"));
            assert!(!prefers_os_tun_ws_route_for_egress(
                "egress-switch.kukuvm.example",
                nic_a
            ));
        }

        // 4. End-to-end: when TUN is inactive, a poisoned Fake-IP entry for `localhost:<port>`
        // is purged and `client_ws_connect` connects to the real local listener.
        if !crate::discovery::is_any_tun_adapter_active() {
            use tokio::io::AsyncReadExt as _;
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let srv = tokio::spawn(async move {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut req_buf = Vec::new();
                let mut b = [0u8; 1];
                let mut ws_key = String::new();
                while !req_buf.ends_with(b"\r\n\r\n") && req_buf.len() < 4096 {
                    if sock.read(&mut b).await.unwrap_or(0) == 0 {
                        return;
                    }
                    req_buf.push(b[0]);
                }
                let req_str = String::from_utf8_lossy(&req_buf);
                for line in req_str.lines() {
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("sec-websocket-key")
                    {
                        ws_key = v.trim().to_owned();
                    }
                }
                let accept = compute_ws_accept_key(&ws_key);
                let resp = format!(
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.flush().await;
            });
            let host_key = format!("localhost:{port}");
            {
                let cache = DNS_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
                let mut g = cache.write().unwrap();
                g.insert(
                    host_key.clone(),
                    (
                        vec![SocketAddr::new("198.18.0.254".parse().unwrap(), port)],
                        Instant::now(),
                    ),
                );
            }
            let res = client_ws_connect(&format!("ws://localhost:{port}/v1/signal"), "/v1/signal").await;
            if let Err(e) = res {
                panic!("stale Fake-IP DNS cache must not block localhost reconnect: {e}");
            }
            let _ = srv.await;
            invalidate_dns_cache_host(&host_key);
        }
    }

    #[test]
    fn ecmp_race_width_treats_same_64_ipv6_as_lan() {
        let local_prefixes = [[0x2409, 0x8a34, 0x1122, 0x3344]];
        let same_64_v6: std::net::IpAddr = "2409:8a34:1122:3344::42".parse().unwrap();
        let diff_64_v6: std::net::IpAddr = "2409:8a34:1122:3345::42".parse().unwrap();
        let lan_v4: std::net::IpAddr = "192.168.1.5".parse().unwrap();
        let wan_v4: std::net::IpAddr = "114.240.10.20".parse().unwrap();
        assert_eq!(
            ecmp_race_width_for_ip_with_prefixes(&same_64_v6, &local_prefixes),
            ECMP_RACE_WIDTH_LAN
        );
        assert_eq!(
            ecmp_race_width_for_ip_with_prefixes(&diff_64_v6, &local_prefixes),
            ECMP_RACE_WIDTH_WAN
        );
        assert_eq!(
            ecmp_race_width_for_ip_with_prefixes(&lan_v4, &local_prefixes),
            ECMP_RACE_WIDTH_LAN
        );
        assert_eq!(
            ecmp_race_width_for_ip_with_prefixes(&wan_v4, &local_prefixes),
            ECMP_RACE_WIDTH_WAN
        );
    }

    static TUN_ROUTE_PREF_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn flush_dns_cache_clears_local_ipv6_lan_prefixes_cache() {
        let _guard = TUN_ROUTE_PREF_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let lock = LOCAL_IPV6_LAN_PREFIXES_CACHE.get_or_init(|| std::sync::Mutex::new(None));
        if let Ok(mut g) = lock.lock() {
            *g = Some((Instant::now(), vec![0x2409_8a34_1122_3344]));
        }
        mark_prefer_os_tun_ws_route("persist-across-flush.kukuvm.example", true);
        flush_dns_cache();
        let g = lock.lock().unwrap();
        assert!(g.is_none());
        drop(g);
        assert!(prefers_os_tun_ws_route(
            "persist-across-flush.kukuvm.example"
        ));
        clear_tun_ws_route_preferences();
        assert!(!prefers_os_tun_ws_route(
            "persist-across-flush.kukuvm.example"
        ));
    }

    #[tokio::test]
    async fn probe_krp_endpoint_rejects_transparent_proxy_and_wrong_host() {
        use tokio::io::AsyncReadExt;
        // 1. Transparent TCP proxy listener (accepts TCP, never responds).
        let proxy_ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = proxy_ln.local_addr().unwrap().to_string();
        let proxy_task = tokio::spawn(async move {
            if let Ok((sock, _)) = proxy_ln.accept().await {
                tokio::time::sleep(Duration::from_millis(600)).await;
                drop(sock);
            }
        });
        assert!(!probe_krp_endpoint_alive(&proxy_addr, Some("host_a"), Duration::from_millis(250)).await);
        let _ = proxy_task.await;

        // 2a. Non-KRP HTTP 200 server.
        let http_ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_addr = http_ln.local_addr().unwrap().to_string();
        let http_task = tokio::spawn(async move {
            if let Ok((mut sock, _)) = http_ln.accept().await {
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await;
            }
        });
        assert!(!probe_krp_endpoint_alive(&http_addr, Some("host_a"), Duration::from_millis(400)).await);
        let _ = http_task.await;

        // 2b. Generic WS 101 server replying with non-KRP binary payload.
        let ws_ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws_addr = ws_ln.local_addr().unwrap().to_string();
        let ws_task = tokio::spawn(async move {
            if let Ok((sock, _)) = ws_ln.accept().await
                && let Ok((_, mut raw, mut buf, _)) =
                    accept_ws_upgrade_with_leftover_and_proxy_check(sock).await
            {
                let mut tmp = [0u8; 256];
                let _ = raw.read(&mut tmp).await;
                buf.clear();
                let _ = write_ws_frame(&mut raw, 0x2, b"not-krp", false).await;
            }
        });
        assert!(!probe_krp_endpoint_alive(&ws_addr, Some("host_a"), Duration::from_millis(400)).await);
        let _ = ws_task.await;

        // 3 & 4. Real KRP WS server with X-KuKu-Host-Proof: wrong host_id rejected, matching accepted.
        let run_krp_server = |host_id: Option<&'static str>| async move {
            let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = ln.local_addr().unwrap().to_string();
            let task = tokio::spawn(async move {
                if let Ok((sock, _)) = ln.accept().await
                    && let Ok((_, mut raw, mut buf, _)) = match host_id {
                        Some(hid) => accept_ws_upgrade_with_leftover_proxy_and_host_proof(sock, hid).await,
                        None => accept_ws_upgrade_with_leftover_and_proxy_check(sock).await,
                    }
                {
                    let mut tmp = [0u8; 512];
                    loop {
                        if let Ok(Some(WsFrame::Binary(bin))) = try_pop_ws_frame(&mut buf) {
                            let (reply, _, _, _) =
                                crate::e2ee::accept_client_e2ee_init(&bin).unwrap();
                            let _ = write_ws_frame(&mut raw, 0x2, &reply, false).await;
                            break;
                        }
                        let Ok(n) = raw.read(&mut tmp).await else { break };
                        if n == 0 { break; }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                }
            });
            (addr, task)
        };

        let (wrong_addr, wrong_task) = run_krp_server(Some("host_other")).await;
        assert!(!probe_krp_endpoint_alive(&wrong_addr, Some("host_a"), Duration::from_millis(500)).await);
        let _ = wrong_task.await;

        let (ok_addr, ok_task) = run_krp_server(Some("host_a")).await;
        assert!(probe_krp_endpoint_alive(&ok_addr, Some("host_a"), Duration::from_millis(500)).await);
        let _ = ok_task.await;

        // 5. Legacy KRP WS server (no X-KuKu-Host-Proof header) stays backward-compatible.
        let (legacy_addr, legacy_task) = run_krp_server(None).await;
        assert!(probe_krp_endpoint_alive(&legacy_addr, Some("host_a"), Duration::from_millis(500)).await);
        let _ = legacy_task.await;
    }
}
