//! Localhost full-duplex RFC 6455 binary WebSocket channel for `KuKu Remote`
//! (`docs/11` §8.6 & `docs/12` §2.2, shared across Tauri 5-OS and HarmonyOS `ArkWeb`).
//!
//! Security & Backpressure Guarantees:
//! - **Loopback DNS-Rebinding & CSWSH Defense**: Validates `Host: 127.0.0.1(:port)` and restricts
//!   `Origin` to trusted local Tauri / HarmonyOS `ArkWeb` / loopback origins (`403 Forbidden` on
//!   external web origins).
//! - **Zero-URL-Secret Single-Use Ticket**: WebView obtains a 24-byte (`32`-char `base64url`),
//!   15-second single-use ticket via host IPC (`issue_remote_frame_ws_ticket`) and sends it as
//!   the **first WebSocket text message** (`{"op":"auth","ticket":"..."}`) within 5 seconds.
//! - **Viewer Backpressure Cap**: Caps per-burst H.264 drain to `<= 8 frames / <= 1 MiB` and jumps
//!   to newest IDR (`encode_next_h264_packet`) when a slow viewer falls behind.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

static DOM_KEY_LIVENESS_HOOK: OnceLock<fn()> = OnceLock::new();

/// Registers an optional platform callback invoked when a WebView DOM `HidKey` press arrives
/// over the localhost `frame_ws` channel (used on Windows to verify low-level keyboard hook liveness).
pub fn register_dom_key_liveness_hook(hook: fn()) {
    let _ = DOM_KEY_LIVENESS_HOOK.set(hook);
}

use kuku_proto::{
    CursorShapeSync, KrpInputPacket, OP_AUDIO_UPLINK_FRAME, OP_VIDEO_ACK, VideoFrameAck,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use crate::KrpRemoteClient;

const WS_MAGIC_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_CLIENT_FRAME_BYTES: usize = 256 * 1024;
const TICKET_TTL: Duration = Duration::from_secs(15);
const MAX_ACTIVE_TICKETS: usize = 64;
const MAX_DOWNSTREAM_BURST_FRAMES: usize = 8;
const MAX_DOWNSTREAM_BURST_BYTES: usize = 1024 * 1024;
const MAX_DOWNSTREAM_BURST_TILES: usize = 4;
const MAX_DOWNSTREAM_BURST_TILE_BYTES: usize = 256 * 1024;

#[inline]
fn should_stop_tile_burst(sent_count: usize, sent_bytes: usize, next_batch_len: usize) -> bool {
    if sent_count == 0 {
        return false;
    }
    sent_count >= MAX_DOWNSTREAM_BURST_TILES
        || sent_bytes >= MAX_DOWNSTREAM_BURST_TILE_BYTES
        || sent_bytes.saturating_add(next_batch_len) > MAX_DOWNSTREAM_BURST_TILE_BYTES
}

pub type ClientsMap = Arc<Mutex<HashMap<String, Arc<KrpRemoteClient>>>>;
pub type BoundTargetSlot = Arc<Mutex<Option<String>>>;

#[derive(Clone)]
struct FrameWsTicketEntry {
    host_id: String,
    slot: u16,
    bound_target: BoundTargetSlot,
    expires_at: Instant,
}

#[derive(Clone, Default)]
pub struct FrameWsTicketStore {
    inner: Arc<Mutex<HashMap<String, FrameWsTicketEntry>>>,
}

impl FrameWsTicketStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Issues a 24-byte (`32`-char URL-safe `base64url`, no padding) single-use ticket valid for 15s
    /// bound to primary stream slot `0`.
    pub fn issue(&self, host_id: &str) -> String {
        self.issue_for_slot(host_id, 0, Arc::new(Mutex::new(None)))
    }

    /// Issues a 24-byte (`32`-char URL-safe `base64url`, no padding) single-use ticket valid for 15s
    /// bound to `(host_id, slot, bound_target)`.
    pub fn issue_for_slot(
        &self,
        host_id: &str,
        slot: u16,
        bound_target: BoundTargetSlot,
    ) -> String {
        let mut raw = [0u8; 24];
        rand::RngCore::fill_bytes(&mut rand::rng(), &mut raw);
        let ticket = base64url_encode_24(&raw);
        let now = Instant::now();
        if let Ok(mut map) = self.inner.lock() {
            map.retain(|_, entry| entry.expires_at > now);
            if map.len() >= MAX_ACTIVE_TICKETS
                && let Some(oldest_key) = map
                    .iter()
                    .min_by_key(|(_, entry)| entry.expires_at)
                    .map(|(k, _)| k.clone())
                {
                    map.remove(&oldest_key);
                }
            map.insert(
                ticket.clone(),
                FrameWsTicketEntry {
                    host_id: host_id.to_owned(),
                    slot,
                    bound_target,
                    expires_at: now + TICKET_TTL,
                },
            );
        }
        ticket
    }

    /// Atomically consumes a single-use ticket and returns its bound `host_id` if valid and unexpired.
    pub fn consume(&self, ticket: &str) -> Option<String> {
        self.consume_slot_ticket(ticket)
            .map(|(host_id, _, _)| host_id)
    }

    /// Atomically consumes a single-use ticket and returns `(host_id, slot, bound_target)` if valid and unexpired.
    pub fn consume_slot_ticket(&self, ticket: &str) -> Option<(String, u16, BoundTargetSlot)> {
        let trimmed = ticket.trim();
        if trimmed.len() != 32 {
            return None;
        }
        let mut map = self.inner.lock().ok()?;
        let now = Instant::now();
        map.retain(|_, entry| entry.expires_at > now);
        let entry = map.remove(trimmed)?;
        if entry.expires_at > now {
            Some((entry.host_id, entry.slot, entry.bound_target))
        } else {
            None
        }
    }
}

fn base64url_encode_24(bytes: &[u8; 24]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(32);
    for chunk in bytes.as_chunks::<3>().0 {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
    }
    out
}

fn has_valid_loopback_port_suffix(after_colon: &str, allow_trailing_slash: bool) -> bool {
    let port_str = if allow_trailing_slash {
        after_colon.strip_suffix('/').unwrap_or(after_colon)
    } else {
        after_colon
    };
    !port_str.is_empty()
        && port_str.bytes().all(|b| b.is_ascii_digit())
        && port_str.parse::<u16>().is_ok_and(|p| p > 0)
}

pub fn is_valid_loopback_host_header(host_hdr: Option<&str>, expected_port: u16) -> bool {
    let Some(raw) = host_hdr.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let lower = raw.to_ascii_lowercase();
    if lower == "127.0.0.1" || lower == "localhost" {
        return true;
    }
    if expected_port > 0 {
        return lower == format!("127.0.0.1:{expected_port}")
            || lower == format!("localhost:{expected_port}");
    }
    lower
        .strip_prefix("127.0.0.1:")
        .or_else(|| lower.strip_prefix("localhost:"))
        .is_some_and(|rest| has_valid_loopback_port_suffix(rest, false))
}

pub fn is_trusted_local_origin(origin_hdr: Option<&str>) -> bool {
    let Some(raw) = origin_hdr.map(str::trim).filter(|s| !s.is_empty()) else {
        // Non-browser native clients may omit Origin; external browser cross-site WebSockets
        // ALWAYS send an explicit Origin (or `Origin: null` from sandboxed iframes, rejected below).
        return true;
    };
    let lower = raw.to_ascii_lowercase();
    #[cfg(not(feature = "store-channel"))]
    let is_hot_ota_origin = lower == "kukuota://localhost"
        || lower == "http://kukuota.localhost"
        || lower == "https://kukuota.localhost";
    #[cfg(feature = "store-channel")]
    let is_hot_ota_origin = false;
    lower == "tauri://localhost"
        || lower == "http://tauri.localhost"
        || lower == "https://tauri.localhost"
        || is_hot_ota_origin
        || lower == "resource://rawfile"
        || lower.starts_with("resource://rawfile/")
        || lower == "app://kuku.localhost"
        || lower == "https://kuku.localhost"
        || lower == "arkweb://localhost"
        || lower == "http://127.0.0.1"
        || lower == "http://127.0.0.1/"
        || lower
            .strip_prefix("http://127.0.0.1:")
            .is_some_and(|rest| has_valid_loopback_port_suffix(rest, true))
        || lower == "http://localhost"
        || lower == "http://localhost/"
        || lower
            .strip_prefix("http://localhost:")
            .is_some_and(|rest| has_valid_loopback_port_suffix(rest, true))
}

/// Spawns the localhost binary WebSocket frame & input server on `127.0.0.1:0` using the supplied
/// Tokio runtime handle and returns the bound port (`0` on failure).
pub fn spawn_frame_ws_server_on_handle(
    rt_handle: &tokio::runtime::Handle,
    clients: ClientsMap,
    tickets: FrameWsTicketStore,
) -> u16 {
    let Ok(std_listener) = std::net::TcpListener::bind("127.0.0.1:0") else {
        return 0;
    };
    let port = std_listener.local_addr().map(|a| a.port()).unwrap_or(0);
    if port == 0 || std_listener.set_nonblocking(true).is_err() {
        return 0;
    }

    let inner_handle = rt_handle.clone();
    rt_handle.spawn(async move {
        let Ok(listener) = TcpListener::from_std(std_listener) else {
            return;
        };
        loop {
            match listener.accept().await {
                Ok((stream, peer_addr)) => {
                    if !peer_addr.ip().is_loopback() {
                        continue;
                    }
                    let map = Arc::clone(&clients);
                    let ticket_store = tickets.clone();
                    inner_handle.spawn(async move {
                        let _ = handle_ws_client(stream, port, map, ticket_store).await;
                    });
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    });

    port
}

async fn handle_ws_client(
    stream: TcpStream,
    bound_port: u16,
    clients: ClientsMap,
    tickets: FrameWsTicketStore,
) -> std::io::Result<()> {
    crate::ws::tune_loopback_frame_socket(&stream);
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    let mut request_line = String::new();
    if reader.read_line(&mut request_line).await? == 0 {
        return Ok(());
    }
    let target_path = request_line.split_whitespace().nth(1).unwrap_or("/");
    if target_path.contains("ticket=") || target_path.contains("token=") {
        write_half
            .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
            .await?;
        return Ok(());
    }

    let mut ws_key: Option<String> = None;
    let mut host_hdr: Option<String> = None;
    let mut origin_hdr: Option<String> = None;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).await?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let trimmed_name = name.trim();
            let trimmed_val = value.trim();
            if trimmed_name.eq_ignore_ascii_case("sec-websocket-key") {
                ws_key = Some(trimmed_val.to_owned());
            } else if trimmed_name.eq_ignore_ascii_case("host") {
                host_hdr = Some(trimmed_val.to_owned());
            } else if trimmed_name.eq_ignore_ascii_case("origin") {
                origin_hdr = Some(trimmed_val.to_owned());
            }
        }
    }

    if !is_valid_loopback_host_header(host_hdr.as_deref(), bound_port)
        || !is_trusted_local_origin(origin_hdr.as_deref())
    {
        write_half
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
            .await?;
        return Ok(());
    }

    let Some(key) = ws_key else {
        write_half
            .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
            .await?;
        return Ok(());
    };

    let accept = crate::ws::compute_ws_accept_key_compat(&key);
    let resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    write_half.write_all(resp.as_bytes()).await?;
    write_half.flush().await?;

    let mut raw_read = reader.into_inner();
    let mut rx_buf = Vec::with_capacity(4096);

    // First WebSocket message within 5s MUST be `{"op":"auth","ticket":"<32-char-base64url>"}`.
    let (host_id, slot, bound_target) =
        match authenticate_first_ws_message(&mut raw_read, &mut rx_buf, &tickets).await {
            Some(auth) => auth,
            None => {
                let _ = write_half.write_all(&[0x88, 0x00]).await;
                return Ok(());
            }
        };

    let client = {
        let Ok(guard) = clients.lock() else {
            return Ok(());
        };
        guard.get(&host_id).cloned()
    };
    let Some(mut client) = client else {
        let _ = write_half.write_all(&[0x88, 0x00]).await;
        return Ok(());
    };

    let (ctrl_frame_tx, mut ctrl_frame_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let (close_tx, mut close_rx) = tokio::sync::watch::channel(false);

    let reader_clients = Arc::clone(&clients);
    let reader_host_id = host_id.clone();
    let reader_bound_target = Arc::clone(&bound_target);
    let mut reader_client = Arc::clone(&client);
    let reader_task = tokio::spawn(async move {
        let mut chunk_buf = [0u8; 2048];
        let mut swap_counter = 0u8;
        if !rx_buf.is_empty()
            && !drain_decoded_client_frames(
                &mut rx_buf,
                &reader_client,
                slot,
                &reader_bound_target,
                &ctrl_frame_tx,
            )
        {
            let _ = close_tx.send(true);
            return;
        }
        loop {
            match raw_read.read(&mut chunk_buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    swap_counter = swap_counter.wrapping_add(1);
                    if (!reader_client.is_connected() || swap_counter.is_multiple_of(8))
                        && let Ok(guard) = reader_clients.lock()
                            && let Some(newer) = guard
                                .get(&reader_host_id)
                                .filter(|c| !Arc::ptr_eq(c, &reader_client) && c.is_connected())
                            {
                                reader_client = Arc::clone(newer);
                            }
                    rx_buf.extend_from_slice(&chunk_buf[..n]);
                    if !drain_decoded_client_frames(
                        &mut rx_buf,
                        &reader_client,
                        slot,
                        &reader_bound_target,
                        &ctrl_frame_tx,
                    ) || rx_buf.len() > MAX_CLIENT_FRAME_BYTES * 2
                    {
                        break;
                    }
                }
            }
        }
        let _ = close_tx.send(true);
    });

    let resolve_slot_frames = |c: &Arc<KrpRemoteClient>| -> Arc<crate::LatestRemoteFrameStore> {
        if slot == 0 {
            Arc::clone(&c.frames)
        } else {
            c.frames_for_slot(slot)
                .unwrap_or_else(|| Arc::clone(&c.frames))
        }
    };

    let mut active_frames = resolve_slot_frames(&client);
    let mut frame_rx = active_frames.subscribe_seq();
    let mut audio_rx = client.subscribe_audio();
    let mut audio_candidate = client.register_frame_ws_audio_candidate(slot);
    let mut client_disconnect_rx = client.subscribe_disconnect();
    let mut last_seq = 0u32;
    let mut last_tile_seq = 0u32;
    let mut pending_tile_epoch_reset = false;
    let mut observed_stream_epoch = active_frames.stream_epoch();
    let mut last_audio_seq = 0u32;
    let mut last_sent_cursor: Option<CursorShapeSync> = None;
    let mut last_kf_req = std::time::Instant::now() - Duration::from_secs(5);
    let mut last_ws_keepalive_at = std::time::Instant::now();
    let mut writer_swap_ticks = 0u8;

    // Immediately request a fresh IDR keyframe if a reused client does not currently hold a fresh,
    // contiguous decodable GOP starting at an IDR keyframe (`0ms` bootstrap instead of orphan P-frames).
    if client.is_slot_subscribed(slot) && active_frames.needs_bootstrap_keyframe() {
        let _ = client.request_keyframe();
        last_kf_req = std::time::Instant::now();
    }

    loop {
        if *close_rx.borrow() {
            break;
        }
        while let Ok(raw_ctrl) = ctrl_frame_rx.try_recv() {
            if write_half.write_all(&raw_ctrl).await.is_err() || raw_ctrl.first() == Some(&0x88) {
                reader_task.abort();
                return Ok(());
            }
        }
        writer_swap_ticks = writer_swap_ticks.wrapping_add(1);
        if (!client.is_connected() || writer_swap_ticks.is_multiple_of(8))
            && let Ok(guard) = clients.lock()
                && let Some(newer) = guard
                    .get(&host_id)
                    .filter(|c| !Arc::ptr_eq(c, &client) && c.is_connected())
                {
                    client = Arc::clone(newer);
                    active_frames = resolve_slot_frames(&client);
                    frame_rx = active_frames.subscribe_seq();
                    audio_rx = client.subscribe_audio();
                    audio_candidate = client.register_frame_ws_audio_candidate(slot);
                    client_disconnect_rx = client.subscribe_disconnect();
                    last_seq = 0;
                    last_tile_seq = 0;
                    pending_tile_epoch_reset = true;
                    observed_stream_epoch = active_frames.stream_epoch();
                    last_audio_seq = 0;
                    last_sent_cursor = None;
                    if client.is_slot_subscribed(slot) && active_frames.needs_bootstrap_keyframe() {
                        let _ = client.request_keyframe();
                        last_kf_req = std::time::Instant::now();
                    }
                }

        if slot >= 1 {
            let latest_store = resolve_slot_frames(&client);
            if !Arc::ptr_eq(&latest_store, &active_frames) {
                active_frames = latest_store;
                frame_rx = active_frames.subscribe_seq();
                last_seq = 0;
                last_tile_seq = 0;
                pending_tile_epoch_reset = true;
                observed_stream_epoch = active_frames.stream_epoch();
            }
        }

        let owns_audio_output =
            client.is_designated_audio_consumer(audio_candidate.consumer_id());
        if owns_audio_output {
            let (next_aseq, audio_pkts) = client.drain_audio_packets(last_audio_seq);
            last_audio_seq = next_aseq;
            let mut audio_write_err = false;
            for apkt in audio_pkts {
                if send_binary_ws_frame(&mut write_half, &apkt).await.is_err() {
                    audio_write_err = true;
                    break;
                }
                last_ws_keepalive_at = std::time::Instant::now();
            }
            if audio_write_err {
                break;
            }
        }

        let cur_shape = client.latest_cursor_shape();
        if last_sent_cursor != Some(cur_shape) {
            let cur_pkt = cur_shape.encode();
            if send_binary_ws_frame(&mut write_half, &cur_pkt).await.is_err() {
                break;
            }
            last_ws_keepalive_at = std::time::Instant::now();
            last_sent_cursor = Some(cur_shape);
        }

        let cur_stream_epoch = active_frames.stream_epoch();
        if cur_stream_epoch != observed_stream_epoch {
            observed_stream_epoch = cur_stream_epoch;
            last_seq = 0;
            last_tile_seq = 0;
            pending_tile_epoch_reset = true;
            last_kf_req = std::time::Instant::now();
        }

        if active_frames.has_h264_frames() {
            let mut write_failed = false;
            let mut burst_bytes = 0usize;
            for _ in 0..MAX_DOWNSTREAM_BURST_FRAMES {
                let (parts_opt, next_seq, needs_kf) =
                    active_frames.next_magic_h264_parts(last_seq);
                if needs_kf {
                    if last_kf_req.elapsed() >= Duration::from_millis(180) {
                        if last_seq == 0 {
                            let _ = client.request_keyframe();
                        } else {
                            let _ = client.request_keyframe_with_loss_hint();
                        }
                        last_kf_req = std::time::Instant::now();
                    }
                    break;
                }
                let Some((magic_hdr, annex_b)) = parts_opt else {
                    if last_seq == 0
                        && client.is_slot_subscribed(slot)
                        && last_kf_req.elapsed() >= Duration::from_millis(280)
                    {
                        let _ = client.request_keyframe();
                        last_kf_req = std::time::Instant::now();
                    }
                    break;
                };
                let pkt_len = magic_hdr.len().saturating_add(annex_b.len());
                burst_bytes = burst_bytes.saturating_add(pkt_len);
                if write_ws_binary_header_and_payload(&mut write_half, &magic_hdr, &annex_b)
                    .await
                    .is_err()
                {
                    write_failed = true;
                    break;
                }
                last_ws_keepalive_at = std::time::Instant::now();
                last_seq = next_seq;
                if burst_bytes >= MAX_DOWNSTREAM_BURST_BYTES {
                    break;
                }
            }
            if write_failed {
                break;
            }
        } else {
            let pkt = active_frames.encode_live_packet(last_seq);
            if pkt.len() >= 12 {
                let pkt_seq = u32::from_le_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
                if send_binary_ws_frame(&mut write_half, &pkt).await.is_err() {
                    break;
                }
                last_ws_keepalive_at = std::time::Instant::now();
                last_seq = pkt_seq;
            } else if last_seq == 0
                && client.is_slot_subscribed(slot)
                && last_kf_req.elapsed() >= Duration::from_millis(400)
            {
                let _ = client.request_keyframe();
                last_kf_req = std::time::Instant::now();
            }
        }

        let was_initial_tile_drain = last_tile_seq == 0;
        let (tile_pkts, gap_detected) = active_frames.drain_tile_packets_with_seq(last_tile_seq);
        let mut has_more_tiles = false;
        if !tile_pkts.is_empty() {
            let mut tile_write_err = false;
            let mut stamp_first = gap_detected || pending_tile_epoch_reset;
            let mut sent_tile_bytes = 0usize;
            for (sent_tile_count, (pseq, tpkt)) in tile_pkts.into_iter().enumerate() {
                if should_stop_tile_burst(sent_tile_count, sent_tile_bytes, tpkt.len()) {
                    has_more_tiles = true;
                    break;
                }
                let res = if stamp_first && tpkt.len() >= 8 {
                    let mut copy = (*tpkt).clone();
                    if gap_detected {
                        if was_initial_tile_drain {
                            // Starting from an already-evicted ring: emit EPOCH_RESET (0x02) so the
                            // viewer clears stale tile history instead of hard-breaking on mid-stream overflow.
                            copy[6] |= 0x02;
                        } else {
                            copy[6] |= 0x01;
                        }
                    }
                    if pending_tile_epoch_reset {
                        copy[6] |= 0x02;
                    }
                    stamp_first = false;
                    pending_tile_epoch_reset = false;
                    send_binary_ws_frame(&mut write_half, &copy).await
                } else {
                    send_binary_ws_frame(&mut write_half, &tpkt).await
                };
                if res.is_err() {
                    tile_write_err = true;
                    break;
                }
                last_tile_seq = pseq;
                sent_tile_bytes = sent_tile_bytes.saturating_add(tpkt.len());
                last_ws_keepalive_at = std::time::Instant::now();
            }
            if tile_write_err {
                break;
            }
        }

        if !client.is_connected()
            && clients.lock().ok().is_some_and(|guard| {
                guard
                    .get(&host_id)
                    .is_some_and(|c| !Arc::ptr_eq(c, &client) && c.is_connected())
            })
        {
            continue;
        }

        if active_frames.has_ready_h264_after(last_seq) || has_more_tiles {
            tokio::task::yield_now().await;
            continue;
        }
        // Keep localhost WS provably alive every ~500ms during idle/GOP-gap silences:
        // - RFC 6455 Ping (`0x89, 0x00`) exercises browser Pong roundtrip on the socket.
        // - 1-byte binary keepalive (`0x82, 0x01, 0x00`) refreshes `lastWsKeepaliveAtMs` in JS
        //   (`byteLength > 0`) while `enqueueBuffer` ignores `byteLength < 12`.
        let keepalive_interval = Duration::from_millis(500);
        if last_ws_keepalive_at.elapsed() >= keepalive_interval {
            if write_half.write_all(&[0x89, 0x00, 0x82, 0x01, 0x00]).await.is_err() {
                break;
            }
            last_ws_keepalive_at = std::time::Instant::now();
        }
        let base_sleep = if last_seq == 0 {
            Duration::from_millis(80)
        } else if active_frames.has_pending_h264_gap_after(last_seq) {
            Duration::from_millis(40)
        } else {
            Duration::from_millis(2_000)
        };
        let sleep_dur = base_sleep.min(
            keepalive_interval
                .saturating_sub(last_ws_keepalive_at.elapsed())
                .max(Duration::from_millis(1)),
        );
        tokio::select! {
            biased;
            _ = close_rx.changed() => {
                if *close_rx.borrow() {
                    break;
                }
            }
            Some(raw_ctrl) = ctrl_frame_rx.recv() => {
                if write_half.write_all(&raw_ctrl).await.is_err() || raw_ctrl.first() == Some(&0x88) {
                    break;
                }
            }
            Ok(()) = client_disconnect_rx.changed(), if !*client_disconnect_rx.borrow() => {}
            Ok(()) = audio_rx.changed() => {}
            Ok(()) = frame_rx.changed() => {}
            _ = tokio::time::sleep(sleep_dur) => {}
        }
    }
    reader_task.abort();
    let _ = WS_MAGIC_GUID;
    Ok(())
}

async fn authenticate_first_ws_message<R: AsyncReadExt + Unpin>(
    reader: &mut R,
    rx_buf: &mut Vec<u8>,
    tickets: &FrameWsTicketStore,
) -> Option<(String, u16, BoundTargetSlot)> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut chunk = [0u8; 1024];
    loop {
        if let Some((opcode, payload)) = try_decode_client_ws_frame(rx_buf) {
            if opcode != 0x1 || payload.len() > 512 {
                return None;
            }
            let parsed: serde_json::Value = serde_json::from_slice(&payload).ok()?;
            if parsed.get("op").and_then(|v| v.as_str()) != Some("auth") {
                return None;
            }
            let ticket = parsed.get("ticket").and_then(|v| v.as_str())?;
            return tickets.consume_slot_ticket(ticket);
        }
        if rx_buf.len() > 2048 || tokio::time::Instant::now() >= deadline {
            return None;
        }
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(rem, reader.read(&mut chunk)).await {
            Ok(Ok(n)) if n > 0 => rx_buf.extend_from_slice(&chunk[..n]),
            _ => return None,
        }
    }
}

fn drain_decoded_client_frames(
    rx_buf: &mut Vec<u8>,
    reader_client: &Arc<KrpRemoteClient>,
    slot: u16,
    bound_target: &Arc<Mutex<Option<String>>>,
    ctrl_frame_tx: &tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
) -> bool {
    while let Some((opcode, payload)) = try_decode_client_ws_frame(rx_buf) {
        match opcode {
            0x2 => {
                if payload.first() == Some(&OP_VIDEO_ACK) {
                    if let Ok(ack) = VideoFrameAck::decode(&payload)
                        && (slot == 0
                            || ack.requests_keyframe()
                            || !reader_client.is_stream_subscribed())
                    {
                        let _ = reader_client.send_video_ack(ack);
                    }
                } else if payload.first() == Some(&OP_AUDIO_UPLINK_FRAME) {
                    let _ = reader_client.send_mic_uplink_frame(&payload);
                } else if let Ok(input_pkt) = KrpInputPacket::decode(&payload) {
                    if matches!(input_pkt, KrpInputPacket::HidKey { pressed: true, .. })
                        && let Some(hook) = DOM_KEY_LIVENESS_HOOK.get()
                    {
                        hook();
                    }
                    let cur_tid = bound_target.lock().ok().and_then(|g| g.clone());
                    reader_client.ensure_input_target_bound(cur_tid.as_deref());
                    let _ = reader_client.send_input_now(&input_pkt);
                }
            }
            0x8 => {
                let _ = ctrl_frame_tx.send(vec![0x88, 0x00]);
                return false;
            }
            0x9 => {
                let pong_len = payload.len().min(125);
                let mut pong = Vec::with_capacity(2 + pong_len);
                pong.push(0x8A);
                pong.push(pong_len as u8);
                pong.extend_from_slice(&payload[..pong_len]);
                if ctrl_frame_tx.send(pong).is_err() {
                    return false;
                }
            }
            _ => {}
        }
    }
    true
}

pub fn try_decode_client_ws_frame(buf: &mut Vec<u8>) -> Option<(u8, Vec<u8>)> {
    if buf.len() < 2 {
        return None;
    }
    let opcode = buf[0] & 0x0f;
    let masked = (buf[1] & 0x80) != 0;
    let mut payload_len = (buf[1] & 0x7f) as usize;
    let mut offset = 2usize;

    if payload_len == 126 {
        if buf.len() < 4 {
            return None;
        }
        payload_len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
        offset = 4;
    } else if payload_len == 127 {
        if buf.len() < 10 {
            return None;
        }
        let len64 = u64::from_be_bytes([
            buf[2], buf[3], buf[4], buf[5], buf[6], buf[7], buf[8], buf[9],
        ]);
        if len64 > MAX_CLIENT_FRAME_BYTES as u64 {
            buf.clear();
            return Some((0x8, Vec::new()));
        }
        payload_len = len64 as usize;
        offset = 10;
    }

    if payload_len > MAX_CLIENT_FRAME_BYTES {
        buf.clear();
        return Some((0x8, Vec::new()));
    }

    let mask_len = if masked { 4 } else { 0 };
    let total = offset.checked_add(mask_len)?.checked_add(payload_len)?;
    if buf.len() < total {
        return None;
    }

    let mut payload = vec![0u8; payload_len];
    if masked {
        let mask = [buf[offset], buf[offset + 1], buf[offset + 2], buf[offset + 3]];
        let start = offset + 4;
        payload.copy_from_slice(&buf[start..start + payload_len]);
        let mask64 = u64::from_ne_bytes([
            mask[0], mask[1], mask[2], mask[3], mask[0], mask[1], mask[2], mask[3],
        ]);
        let (chunks, rem) = payload.as_chunks_mut::<8>();
        for c in chunks {
            let w = u64::from_ne_bytes(*c);
            *c = (w ^ mask64).to_ne_bytes();
        }
        for (i, b) in rem.iter_mut().enumerate() {
            *b ^= mask[i & 3];
        }
    } else {
        payload.copy_from_slice(&buf[offset..offset + payload_len]);
    }
    buf.drain(..total);
    Some((opcode, payload))
}

async fn send_binary_ws_frame<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    payload: &[u8],
) -> std::io::Result<()> {
    write_ws_binary_header_and_payload(writer, &[], payload).await
}

async fn write_ws_binary_header_and_payload<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    magic_hdr: &[u8],
    payload: &[u8],
) -> std::io::Result<()> {
    let total_payload_len = magic_hdr.len().saturating_add(payload.len());
    let mut ws_hdr = [0u8; 10];
    let hdr_len = if total_payload_len < 126 {
        ws_hdr[0] = 0x82;
        ws_hdr[1] = total_payload_len as u8;
        2
    } else if total_payload_len <= u16::MAX as usize {
        ws_hdr[0] = 0x82;
        ws_hdr[1] = 126;
        ws_hdr[2..4].copy_from_slice(&(total_payload_len as u16).to_be_bytes());
        4
    } else {
        ws_hdr[0] = 0x82;
        ws_hdr[1] = 127;
        ws_hdr[2..10].copy_from_slice(&(total_payload_len as u64).to_be_bytes());
        10
    };
    let b0_end = hdr_len;
    let b1_end = hdr_len + magic_hdr.len();
    let total_wire_len = b1_end + payload.len();
    let mut written = 0usize;

    while written < total_wire_len {
        let write_fut = async {
            if written < b0_end {
                if magic_hdr.is_empty() {
                    let slices = [
                        std::io::IoSlice::new(&ws_hdr[written..b0_end]),
                        std::io::IoSlice::new(payload),
                    ];
                    writer.write_vectored(&slices).await
                } else {
                    let slices = [
                        std::io::IoSlice::new(&ws_hdr[written..b0_end]),
                        std::io::IoSlice::new(magic_hdr),
                        std::io::IoSlice::new(payload),
                    ];
                    writer.write_vectored(&slices).await
                }
            } else if written < b1_end {
                let m_off = written - b0_end;
                let slices = [
                    std::io::IoSlice::new(&magic_hdr[m_off..]),
                    std::io::IoSlice::new(payload),
                ];
                writer.write_vectored(&slices).await
            } else {
                let p_off = written - b1_end;
                writer.write(&payload[p_off..]).await
            }
        };
        let n = tokio::time::timeout(Duration::from_secs(4), write_fut)
            .await
            .map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, "ws loopback write timeout")
            })??;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "ws write_vectored returned 0",
            ));
        }
        written += n;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_masked_binary_pointer_and_wheel_ws_frames() {
        let orig = KrpInputPacket::PointerMouse {
            relative: false,
            buttons: 0x01,
            x_or_dx: 32_768,
            y_or_dy: 16_384,
        }
        .encode();
        let mask = [0x9a, 0x42, 0xc7, 0x15];
        let mut ws = vec![0x82, 0x80 | (orig.len() as u8)];
        ws.extend_from_slice(&mask);
        for (i, b) in orig.iter().enumerate() {
            ws.push(b ^ mask[i & 3]);
        }

        let (op, decoded) = try_decode_client_ws_frame(&mut ws).expect("decode masked ws frame");
        assert_eq!(op, 0x2);
        assert!(ws.is_empty());
        assert_eq!(
            KrpInputPacket::decode(&decoded).unwrap(),
            KrpInputPacket::PointerMouse {
                relative: false,
                buttons: 0x01,
                x_or_dx: 32_768,
                y_or_dy: 16_384,
            }
        );
    }

    #[test]
    fn ticket_store_enforces_single_use_and_tauri_plus_arkweb_origin_validation() {
        let store = FrameWsTicketStore::new();
        let t1 = store.issue("host-alpha");
        assert_eq!(t1.len(), 32);
        assert!(!t1.contains('=') && !t1.contains('+') && !t1.contains('/'));
        assert_eq!(store.consume(&t1).as_deref(), Some("host-alpha"));
        assert!(
            store.consume(&t1).is_none(),
            "replayed ticket MUST be rejected"
        );

        assert!(is_valid_loopback_host_header(Some("127.0.0.1:51234"), 51234));
        assert!(is_valid_loopback_host_header(Some("localhost:51234"), 0));
        assert!(!is_valid_loopback_host_header(
            Some("evil-rebind.example:51234"),
            51234
        ));
        assert!(!is_valid_loopback_host_header(
            Some("localhost:80.evil.com"),
            0
        ));
        assert!(is_trusted_local_origin(None));
        assert!(is_trusted_local_origin(Some("tauri://localhost")));
        assert!(is_trusted_local_origin(Some("kukuota://localhost")));
        assert!(is_trusted_local_origin(Some("http://kukuota.localhost")));
        assert!(is_trusted_local_origin(Some("https://kukuota.localhost")));
        assert!(is_trusted_local_origin(Some("resource://rawfile")));
        assert!(is_trusted_local_origin(Some("app://kuku.localhost")));
        assert!(is_trusted_local_origin(Some("http://localhost:1420")));
        assert!(is_trusted_local_origin(Some("http://127.0.0.1:1420/")));
        assert!(!is_trusted_local_origin(Some("null")));
        assert!(!is_trusted_local_origin(Some("NULL")));
        assert!(!is_trusted_local_origin(Some("http://localhost:80.evil.com")));
        assert!(!is_trusted_local_origin(Some("http://127.0.0.1:80.evil.com")));
        assert!(!is_trusted_local_origin(Some("http://localhost:0")));
        assert!(!is_trusted_local_origin(Some("http://localhost:70000")));
        assert!(!is_trusted_local_origin(Some("http://localhost:1420/path")));
        assert!(!is_trusted_local_origin(Some("https://evil.example")));
    }

    fn encode_masked_client_text(txt: &str) -> Vec<u8> {
        let raw = txt.as_bytes();
        let mask = [0x31, 0x7a, 0x55, 0x9c];
        let mut out = Vec::with_capacity(6 + raw.len());
        out.push(0x81);
        assert!(raw.len() < 126);
        out.push(0x80 | (raw.len() as u8));
        out.extend_from_slice(&mask);
        for (i, b) in raw.iter().enumerate() {
            out.push(b ^ mask[i & 3]);
        }
        out
    }

    async fn read_server_ws_frame(stream: &mut TcpStream) -> std::io::Result<(u8, Vec<u8>)> {
        let mut hdr2 = [0u8; 2];
        stream.read_exact(&mut hdr2).await?;
        let opcode = hdr2[0] & 0x0f;
        let len_code = (hdr2[1] & 0x7f) as usize;
        let payload_len = if len_code < 126 {
            len_code
        } else if len_code == 126 {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext).await?;
            u16::from_be_bytes(ext) as usize
        } else {
            let mut ext = [0u8; 8];
            stream.read_exact(&mut ext).await?;
            u64::from_be_bytes(ext) as usize
        };
        let mut payload = vec![0u8; payload_len];
        stream.read_exact(&mut payload).await?;
        Ok((opcode, payload))
    }

    async fn open_authenticated_frame_ws(
        port: u16,
        ticket: &str,
    ) -> std::io::Result<TcpStream> {
        let mut s = TcpStream::connect(("127.0.0.1", port)).await?;
        let req = format!(
            "GET /stream HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\n\
             Origin: tauri://localhost\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        s.write_all(req.as_bytes()).await?;
        let mut resp = Vec::new();
        let mut b = [0u8; 1];
        while !resp.ends_with(b"\r\n\r\n") {
            s.read_exact(&mut b).await?;
            resp.push(b[0]);
        }
        let header_str = String::from_utf8_lossy(&resp);
        assert!(
            header_str.starts_with("HTTP/1.1 101"),
            "unexpected handshake reply: {header_str}"
        );
        let auth_json = format!(r#"{{"op":"auth","ticket":"{ticket}"}}"#);
        s.write_all(&encode_masked_client_text(&auth_json)).await?;
        s.flush().await?;
        Ok(s)
    }

    #[tokio::test]
    async fn close_frame_ws_and_reopen_with_resubscribe_on_same_client_delivers_sps_pps_idr_and_contiguous_p_frames()
    {
        use std::path::{Path, PathBuf};
        use kuku_proto::{RemoteAppEntry, RemoteTargetSummary, VideoFrameCodec};
        use crate::{LIVE_H264_PACKET_MAGIC, RemoteHostBackend, spawn_krp_host_server};

        type MockRingEntry = (u32, bool, Arc<Vec<u8>>);
        struct MockReconnectHost {
            ring: Mutex<std::collections::VecDeque<MockRingEntry>>,
            next_seq: std::sync::atomic::AtomicU32,
        }
        impl MockReconnectHost {
            fn new() -> Self {
                let host = Self {
                    ring: Mutex::new(std::collections::VecDeque::new()),
                    next_seq: std::sync::atomic::AtomicU32::new(0),
                };
                host.emit_idr();
                host
            }
            fn emit_idr(&self) -> u32 {
                let seq = self
                    .next_seq
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    + 1;
                let annex_b = Arc::new(vec![
                    0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x28, // SPS
                    0, 0, 0, 1, 0x68, 0xce, 0x38, 0x80, // PPS
                    0, 0, 0, 1, 0x65, 0x88, (seq & 0xff) as u8, // IDR
                ]);
                let mut q = self.ring.lock().unwrap();
                q.clear();
                q.push_back((seq, true, annex_b));
                seq
            }
            fn emit_p_frame(&self) -> u32 {
                let seq = self
                    .next_seq
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    + 1;
                let annex_b = Arc::new(vec![0, 0, 0, 1, 0x41, (seq & 0xff) as u8]);
                let mut q = self.ring.lock().unwrap();
                if q.len() >= 24 {
                    q.pop_front();
                }
                q.push_back((seq, false, annex_b));
                seq
            }
        }
        impl RemoteHostBackend for MockReconnectHost {
            fn host_identity(&self) -> (String, String, String) {
                ("host-reconn".into(), "WinHost".into(), "windows".into())
            }
            fn requires_pin(&self) -> bool {
                true
            }
            fn verify_pin(&self, pin: Option<&str>) -> bool {
                pin == Some("654321")
            }
            fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
                Some(crate::e2ee::verify_exact_pin_channel_binding(
                    tid, proof, "654321",
                ))
            }
            fn staging_dir(&self) -> PathBuf {
                std::env::temp_dir()
            }
            fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                vec![RemoteTargetSummary {
                    id: "display-0".into(),
                    name: "Display 1".into(),
                    status: "online".into(),
                    resolution: (1920, 1080),
                    refresh_rate: 60,
                    android_api: None,
                    capabilities: kuku_proto::TargetCapabilities::for_desktop_host(
                        kuku_proto::RemoteNodeKind::WindowsDesktop,
                        1,
                        60,
                    ),
                    battery_percent: None,
                }]
            }
            fn start_target(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn stop_target(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn clone_target(&self, _: &str, _: Option<&str>) -> Result<String, String> {
                Err("unsupported".into())
            }
            fn list_apps(&self, _: &str) -> Result<Vec<RemoteAppEntry>, String> {
                Ok(vec![])
            }
            fn launch_app(
                &self,
                _: &str,
                _: &str,
                _: bool,
                _: Option<&str>,
            ) -> Result<String, String> {
                Ok("ok".into())
            }
            fn install_staged_package(
                &self,
                _: &str,
                _: &Path,
                _: bool,
            ) -> Result<(Option<String>, String), String> {
                Ok((None, "ok".into()))
            }
            fn latest_frame_seq(&self, _: &str) -> Option<u32> {
                self.ring.lock().unwrap().back().map(|(s, _, _)| *s)
            }
            fn latest_rgba_frame(
                &self,
                _: &str,
            ) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                None
            }
            fn has_native_h264_ring(&self, _: &str) -> bool {
                true
            }
            fn latest_video_frame(
                &self,
                _: &str,
                after_seq: u32,
            ) -> Option<(VideoFrameCodec, u32, u32, u32, u16, bool, Arc<Vec<u8>>)> {
                let q = self.ring.lock().unwrap();
                let chosen = if after_seq == 0 {
                    q.iter().rev().find(|(_, k, _)| *k)
                } else {
                    q.iter()
                        .rev()
                        .find(|(s, k, _)| *s > after_seq && *k)
                        .or_else(|| q.iter().find(|(s, _, _)| *s > after_seq))
                }?;
                Some((
                    VideoFrameCodec::H264AnnexB,
                    1920,
                    1080,
                    chosen.0,
                    0,
                    chosen.1,
                    Arc::clone(&chosen.2),
                ))
            }
            fn request_h264_keyframe(&self, _: &str) {
                self.emit_idr();
            }
            fn dispatch_input(&self, _: &str, _: KrpInputPacket) -> Result<(), String> {
                Ok(())
            }
        }

        let host = Arc::new(MockReconnectHost::new());
        let (shut_tx, shut_rx) = tokio::sync::watch::channel(false);
        let krp_port =
            spawn_krp_host_server("127.0.0.1:0", host.clone(), shut_rx).expect("spawn KRP server");

        let client = KrpRemoteClient::connect(
            &format!("127.0.0.1:{krp_port}"),
            "DesktopCtrl",
            "macos",
            Some("654321".into()),
            None,
        )
        .await
        .expect("connect KRP client");

        let clients: ClientsMap = Arc::new(Mutex::new(HashMap::new()));
        clients
            .lock()
            .unwrap()
            .insert(client.host_id.clone(), Arc::clone(&client));
        let tickets = FrameWsTicketStore::new();
        let ws_port = spawn_frame_ws_server_on_handle(
            &tokio::runtime::Handle::current(),
            Arc::clone(&clients),
            tickets.clone(),
        );
        assert!(ws_port > 0);

        // Window 1: open frame_ws #1 + SubscribeStream + stream 40 P-frames
        let t1 = tickets.issue(&client.host_id);
        let mut ws1 = open_authenticated_frame_ws(ws_port, &t1)
            .await
            .expect("open frame_ws #1");
        client
            .subscribe_stream_with_codecs("display-0", 60, vec![VideoFrameCodec::H264AnnexB])
            .await
            .expect("subscribe #1");

        // Feed 40 P-frames paced slightly so KRP stream loop forwards them cleanly
        for i in 0..40 {
            host.emit_p_frame();
            if i % 4 == 3 {
                tokio::time::sleep(Duration::from_millis(6)).await;
            }
        }

        let mut ws1_video_frames = 0usize;
        let ws1_deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        while ws1_video_frames < 10 {
            let (op, payload) = tokio::time::timeout_at(
                ws1_deadline,
                read_server_ws_frame(&mut ws1),
            )
            .await
            .unwrap_or_else(|e| {
                let ring_seqs: Vec<(u32, bool)> = host
                    .ring
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|(s, k, _)| (*s, *k))
                    .collect();
                panic!(
                    "ws1 deadline exceeded: ws1_video_frames={ws1_video_frames} last_delivered={} latest_seq={:?} epoch={} ring={ring_seqs:?} err={e:?}",
                    client.frames.last_delivered_h264_seq(),
                    client.frames.latest_seq(),
                    client.frames.stream_epoch(),
                );
            })
            .expect("ws1 read frame");
            if op == 0x2
                && payload.len() > 20
                && u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]])
                    == LIVE_H264_PACKET_MAGIC
            {
                ws1_video_frames += 1;
            }
        }

        // Close Window 1's frame_ws (sending WebSocket Close frame) while keeping `client` alive
        ws1.write_all(&[0x88, 0x80, 0x11, 0x22, 0x33, 0x44])
            .await
            .unwrap();
        drop(ws1);
        tokio::time::sleep(Duration::from_millis(20)).await;

        // Window 2: open new frame_ws #2 + re-send SubscribeStream on the SAME KrpRemoteClient!
        let t2 = tickets.issue(&client.host_id);
        let mut ws2 = open_authenticated_frame_ws(ws_port, &t2)
            .await
            .expect("open frame_ws #2");
        client
            .subscribe_stream_with_codecs("display-0", 60, vec![VideoFrameCodec::H264AnnexB])
            .await
            .expect("re-subscribe on same client");

        // Emit 5 contiguous follow-up P-frames right after the re-subscription IDR
        tokio::spawn({
            let h = Arc::clone(&host);
            async move {
                for _ in 0..5 {
                    tokio::time::sleep(Duration::from_millis(12)).await;
                    h.emit_p_frame();
                }
            }
        });

        let mut ws2_seqs = Vec::new();
        let mut first_video_payload = Vec::new();
        let ws2_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while ws2_seqs.len() < 6 {
            let (op, payload) = tokio::time::timeout_at(
                ws2_deadline,
                read_server_ws_frame(&mut ws2),
            )
            .await
            .unwrap_or_else(|e| {
                let ring_seqs: Vec<(u32, bool)> = host
                    .ring
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|(s, k, _)| (*s, *k))
                    .collect();
                panic!(
                    "ws2 deadline exceeded: ws2_seqs={ws2_seqs:?} last_delivered={} latest_seq={:?} epoch={} ring={ring_seqs:?} err={e:?}",
                    client.frames.last_delivered_h264_seq(),
                    client.frames.latest_seq(),
                    client.frames.stream_epoch(),
                );
            })
            .expect("ws2 read frame");
            if op == 0x2
                && payload.len() > 20
                && u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]])
                    == LIVE_H264_PACKET_MAGIC
            {
                let seq =
                    u32::from_le_bytes([payload[12], payload[13], payload[14], payload[15]]);
                if ws2_seqs.is_empty() {
                    first_video_payload = payload;
                }
                ws2_seqs.push(seq);
            }
        }

        let first_flags = u32::from_le_bytes([
            first_video_payload[16],
            first_video_payload[17],
            first_video_payload[18],
            first_video_payload[19],
        ]);
        assert_eq!(
            first_flags & 1,
            1,
            "new frame_ws MUST immediately receive a keyframe (keyframe == true)"
        );
        let annex_b = &first_video_payload[20..];
        assert!(
            annex_b.windows(5).any(|w| w == [0, 0, 0, 1, 0x67]),
            "keyframe Annex-B payload must include SPS (0x67)"
        );
        assert!(
            annex_b.windows(5).any(|w| w == [0, 0, 0, 1, 0x68]),
            "keyframe Annex-B payload must include PPS (0x68)"
        );
        assert!(
            annex_b.windows(5).any(|w| w == [0, 0, 0, 1, 0x65]),
            "keyframe Annex-B payload must include IDR slice (0x65)"
        );
        for pair in ws2_seqs.windows(2) {
            assert_eq!(
                pair[1],
                pair[0] + 1,
                "new frame_ws must decode contiguous frames with 0 P-frame gaps, got {ws2_seqs:?}"
            );
        }

        drop(ws2);
        client.disconnect();
        let _ = shut_tx.send(true);
    }

    #[tokio::test]
    async fn silent_upgrade_swap_replays_all_stream_state_and_wakes_frame_ws_immediately() {
        use std::path::{Path, PathBuf};
        use kuku_proto::{
            RemoteAppEntry, RemoteTargetSummary, StreamQualityPreset, VideoFrameCodec,
        };
        use crate::{LIVE_H264_PACKET_MAGIC, RemoteHostBackend, spawn_krp_host_server};

        type MockRingEntry = (u32, bool, Arc<Vec<u8>>);
        struct MockSwapHost {
            ring: Mutex<std::collections::VecDeque<MockRingEntry>>,
            next_seq: std::sync::atomic::AtomicU32,
            last_cursor_capture: std::sync::atomic::AtomicI8,
            last_quality_br: std::sync::atomic::AtomicU32,
        }
        impl MockSwapHost {
            fn new() -> Self {
                let h = Self {
                    ring: Mutex::new(std::collections::VecDeque::new()),
                    next_seq: std::sync::atomic::AtomicU32::new(0),
                    last_cursor_capture: std::sync::atomic::AtomicI8::new(-1),
                    last_quality_br: std::sync::atomic::AtomicU32::new(0),
                };
                h.emit_idr();
                h
            }
            fn emit_idr(&self) -> u32 {
                let seq = self
                    .next_seq
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    + 1;
                let annex_b = Arc::new(vec![
                    0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x28,
                    0, 0, 0, 1, 0x68, 0xce, 0x38, 0x80,
                    0, 0, 0, 1, 0x65, 0x88, (seq & 0xff) as u8,
                ]);
                let mut q = self.ring.lock().unwrap();
                q.clear();
                q.push_back((seq, true, annex_b));
                seq
            }
        }
        impl RemoteHostBackend for MockSwapHost {
            fn host_identity(&self) -> (String, String, String) {
                ("host-swap".into(), "SwapHost".into(), "windows".into())
            }
            fn requires_pin(&self) -> bool {
                true
            }
            fn verify_pin(&self, pin: Option<&str>) -> bool {
                pin == Some("654321")
            }
            fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
                Some(crate::e2ee::verify_exact_pin_channel_binding(
                    tid, proof, "654321",
                ))
            }
            fn staging_dir(&self) -> PathBuf {
                std::env::temp_dir()
            }
            fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                vec![RemoteTargetSummary {
                    id: "display-0".into(),
                    name: "Display 1".into(),
                    status: "online".into(),
                    resolution: (1920, 1080),
                    refresh_rate: 60,
                    android_api: None,
                    capabilities: kuku_proto::TargetCapabilities::for_desktop_host(
                        kuku_proto::RemoteNodeKind::WindowsDesktop,
                        1,
                        60,
                    ),
                    battery_percent: None,
                }]
            }
            fn start_target(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn stop_target(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn clone_target(&self, _: &str, _: Option<&str>) -> Result<String, String> {
                Err("unsupported".into())
            }
            fn list_apps(&self, _: &str) -> Result<Vec<RemoteAppEntry>, String> {
                Ok(vec![])
            }
            fn launch_app(
                &self,
                _: &str,
                _: &str,
                _: bool,
                _: Option<&str>,
            ) -> Result<String, String> {
                Ok("ok".into())
            }
            fn install_staged_package(
                &self,
                _: &str,
                _: &Path,
                _: bool,
            ) -> Result<(Option<String>, String), String> {
                Ok((None, "ok".into()))
            }
            fn latest_frame_seq(&self, _: &str) -> Option<u32> {
                self.ring.lock().unwrap().back().map(|(s, _, _)| *s)
            }
            fn latest_rgba_frame(
                &self,
                _: &str,
            ) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                None
            }
            fn has_native_h264_ring(&self, _: &str) -> bool {
                true
            }
            fn latest_video_frame(
                &self,
                _: &str,
                after_seq: u32,
            ) -> Option<(VideoFrameCodec, u32, u32, u32, u16, bool, Arc<Vec<u8>>)> {
                let q = self.ring.lock().unwrap();
                let chosen = if after_seq == 0 {
                    q.iter().rev().find(|(_, k, _)| *k)
                } else {
                    q.iter()
                        .rev()
                        .find(|(s, k, _)| *s > after_seq && *k)
                        .or_else(|| q.iter().find(|(s, _, _)| *s > after_seq))
                }?;
                Some((
                    VideoFrameCodec::H264AnnexB,
                    1920,
                    1080,
                    chosen.0,
                    0,
                    chosen.1,
                    Arc::clone(&chosen.2),
                ))
            }
            fn request_h264_keyframe(&self, _: &str) {
                self.emit_idr();
            }
            fn set_h264_bitrate(&self, _: &str, bitrate_bps: u32) {
                self.last_quality_br
                    .store(bitrate_bps, std::sync::atomic::Ordering::SeqCst);
            }
            fn set_cursor_capture(&self, _: &str, capture_cursor: bool) {
                self.last_cursor_capture.store(
                    i8::from(capture_cursor),
                    std::sync::atomic::Ordering::SeqCst,
                );
            }
            fn dispatch_input(&self, _: &str, _: KrpInputPacket) -> Result<(), String> {
                Ok(())
            }
        }

        let host_old = Arc::new(MockSwapHost::new());
        let host_new = Arc::new(MockSwapHost::new());
        let (shut_old_tx, shut_old_rx) = tokio::sync::watch::channel(false);
        let (shut_new_tx, shut_new_rx) = tokio::sync::watch::channel(false);
        let port_old = spawn_krp_host_server("127.0.0.1:0", host_old.clone(), shut_old_rx).unwrap();
        let port_new = spawn_krp_host_server("127.0.0.1:0", host_new.clone(), shut_new_rx).unwrap();

        let existing = KrpRemoteClient::connect(
            &format!("127.0.0.1:{port_old}"),
            "Ctrl",
            "macos",
            Some("654321".into()),
            None,
        )
        .await
        .unwrap();
        existing.set_auto_clipboard(true).await.unwrap();
        existing
            .subscribe_stream_with_codecs("display-0", 60, vec![VideoFrameCodec::H264AnnexB])
            .await
            .unwrap();
        existing
            .set_stream_quality(
                "display-0",
                StreamQualityPreset::Ultra,
                Some(60),
                Some(1080),
                Some(12_000),
            )
            .await
            .unwrap();
        existing.set_cursor_capture("display-0", false).await.unwrap();

        let clients: ClientsMap = Arc::new(Mutex::new(HashMap::new()));
        clients
            .lock()
            .unwrap()
            .insert(existing.host_id.clone(), Arc::clone(&existing));
        let tickets = FrameWsTicketStore::new();
        let ws_port = spawn_frame_ws_server_on_handle(
            &tokio::runtime::Handle::current(),
            Arc::clone(&clients),
            tickets.clone(),
        );

        let ticket = tickets.issue(&existing.host_id);
        let mut ws = open_authenticated_frame_ws(ws_port, &ticket).await.unwrap();
        // Drain initial IDR from `existing` so `handle_ws_client` enters its idle 24ms `tokio::select!` sleep
        loop {
            let (op, payload) = tokio::time::timeout(
                Duration::from_secs(2),
                read_server_ws_frame(&mut ws),
            )
            .await
            .unwrap()
            .unwrap();
            if op == 0x2
                && payload.len() > 20
                && u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]])
                    == LIVE_H264_PACKET_MAGIC
            {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(4)).await;

        let new_client = KrpRemoteClient::connect(
            &format!("127.0.0.1:{port_new}"),
            "Ctrl",
            "macos",
            Some("654321".into()),
            None,
        )
        .await
        .unwrap();
        new_client.clone_stream_state_from(&existing).await;
        assert_eq!(
            host_new
                .last_cursor_capture
                .load(std::sync::atomic::Ordering::SeqCst),
            0,
            "clone_stream_state_from must replay cursor_capture=false onto new_client"
        );
        assert!(
            host_new
                .last_quality_br
                .load(std::sync::atomic::Ordering::SeqCst)
                > 0,
            "clone_stream_state_from must replay stream quality onto new_client"
        );
        assert!(
            new_client.frames.has_decodable_initial_frame(),
            "clone_stream_state_from must pre-warm an IDR keyframe before cutover"
        );

        // Perform atomic cutover + `existing.disconnect()` and measure wakeup latency on `ws`!
        let t_swap = Instant::now();
        clients
            .lock()
            .unwrap()
            .insert(existing.host_id.clone(), Arc::clone(&new_client));
        existing.disconnect();

        let swapped_idr = loop {
            let (op, payload) = tokio::time::timeout(
                Duration::from_millis(500),
                read_server_ws_frame(&mut ws),
            )
            .await
            .expect("frame_ws swap wakeup timed out")
            .unwrap();
            if op == 0x2
                && payload.len() > 20
                && u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]])
                    == LIVE_H264_PACKET_MAGIC
            {
                break payload;
            }
        };
        let swap_latency = t_swap.elapsed();
        assert!(
            swap_latency < Duration::from_millis(12),
            "expected instant (<12ms, beating 24ms sleep tick) frame_ws wakeup on client_disconnect_rx, got {swap_latency:?}"
        );
        let flags = u32::from_le_bytes([
            swapped_idr[16],
            swapped_idr[17],
            swapped_idr[18],
            swapped_idr[19],
        ]);
        assert_eq!(flags & 1, 1, "swapped client's first frame must be an IDR keyframe");

        drop(ws);
        new_client.disconnect();
        let _ = shut_old_tx.send(true);
        let _ = shut_new_tx.send(true);
    }

    #[tokio::test]
    async fn vectored_3_slice_ws_binary_sender_reassembles_across_short_partial_writes() {
        use std::pin::Pin;
        use std::task::{Context, Poll};
        use tokio::io::AsyncWrite;

        struct ShortVectoredWriter {
            max_step: usize,
            out: Vec<u8>,
        }

        impl AsyncWrite for ShortVectoredWriter {
            fn poll_write(
                mut self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &[u8],
            ) -> Poll<std::io::Result<usize>> {
                let n = buf.len().min(self.max_step);
                self.out.extend_from_slice(&buf[..n]);
                Poll::Ready(Ok(n))
            }

            fn poll_write_vectored(
                mut self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                bufs: &[std::io::IoSlice<'_>],
            ) -> Poll<std::io::Result<usize>> {
                let mut rem = self.max_step;
                let mut total = 0usize;
                for s in bufs {
                    if rem == 0 {
                        break;
                    }
                    let take = s.len().min(rem);
                    self.out.extend_from_slice(&s[..take]);
                    rem -= take;
                    total += take;
                }
                Poll::Ready(Ok(total))
            }

            fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
                Poll::Ready(Ok(()))
            }

            fn poll_shutdown(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
            ) -> Poll<std::io::Result<()>> {
                Poll::Ready(Ok(()))
            }
        }

        let magic_hdr: [u8; 20] = [
            0x4b, 0x55, 0x32, 0x36, 0x80, 0x07, 0x00, 0x00, 0x38, 0x04, 0x00, 0x00, 0x2a, 0x00,
            0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
        ];
        let payload: Vec<u8> = (0..300u16).map(|i| (i & 0xff) as u8).collect();
        let mut writer = ShortVectoredWriter {
            max_step: 3,
            out: Vec::new(),
        };
        write_ws_binary_header_and_payload(&mut writer, &magic_hdr, &payload)
            .await
            .expect("3-slice partial write succeeds");

        let total_payload_len = magic_hdr.len() + payload.len();
        assert_eq!(writer.out[0], 0x82);
        assert_eq!(writer.out[1], 126);
        assert_eq!(
            u16::from_be_bytes([writer.out[2], writer.out[3]]) as usize,
            total_payload_len
        );
        assert_eq!(&writer.out[4..24], &magic_hdr[..]);
        assert_eq!(&writer.out[24..], payload.as_slice());
    }

    fn encode_masked_client_binary(raw: &[u8]) -> Vec<u8> {
        let mask = [0x44, 0x91, 0x2c, 0xeb];
        let mut out = Vec::with_capacity(6 + raw.len());
        out.push(0x82);
        assert!(raw.len() < 126);
        out.push(0x80 | (raw.len() as u8));
        out.extend_from_slice(&mask);
        for (i, b) in raw.iter().enumerate() {
            out.push(b ^ mask[i & 3]);
        }
        out
    }

    #[tokio::test]
    async fn multi_display_concurrent_stream_slots_and_target_bind_route_frames_and_inputs_independently()
    {
        use std::path::{Path, PathBuf};
        use kuku_proto::{RemoteAppEntry, RemoteTargetSummary, VideoFrameCodec};
        use crate::{LIVE_H264_PACKET_MAGIC, RemoteHostBackend, spawn_krp_host_server};

        type DisplayRingEntry = (u32, u32, u32, bool, Arc<Vec<u8>>);

        struct DualMonitorHost {
            ring0: Mutex<std::collections::VecDeque<DisplayRingEntry>>,
            ring1: Mutex<std::collections::VecDeque<DisplayRingEntry>>,
            seq0: std::sync::atomic::AtomicU32,
            seq1: std::sync::atomic::AtomicU32,
            audio_ring: Mutex<std::collections::VecDeque<(u32, Arc<Vec<u8>>)>>,
            audio_enc: Mutex<kuku_proto::ImaAdpcmStereoEncoder>,
            inputs: Mutex<Vec<(String, KrpInputPacket)>>,
        }

        impl DualMonitorHost {
            fn new() -> Self {
                let h = Self {
                    ring0: Mutex::new(std::collections::VecDeque::new()),
                    ring1: Mutex::new(std::collections::VecDeque::new()),
                    seq0: std::sync::atomic::AtomicU32::new(0),
                    seq1: std::sync::atomic::AtomicU32::new(0),
                    audio_ring: Mutex::new(std::collections::VecDeque::new()),
                    audio_enc: Mutex::new(kuku_proto::ImaAdpcmStereoEncoder::new(24_000)),
                    inputs: Mutex::new(Vec::new()),
                };
                h.emit_idr("display-0");
                h.emit_idr("display-1");
                h
            }

            fn push_tone_audio(&self, freq_hz: f32) -> u32 {
                let mut pcm = Vec::with_capacity(480 * 2);
                for i in 0..480 {
                    let t = i as f32 / 24_000.0;
                    let s = ((t * freq_hz * std::f32::consts::TAU).sin() * 12_000.0) as i16;
                    pcm.push(s);
                    pcm.push(s);
                }
                let pkt = self
                    .audio_enc
                    .lock()
                    .unwrap()
                    .encode_frame(&pcm)
                    .expect("encode non-silent tone");
                let seq = u32::from_le_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
                self.audio_ring
                    .lock()
                    .unwrap()
                    .push_back((seq, Arc::new(pkt)));
                seq
            }

            fn emit_idr(&self, tid: &str) {
                let (seq_atom, ring, w, h_px, tag) = if tid == "display-1" {
                    (&self.seq1, &self.ring1, 2560u32, 1440u32, 0xd1u8)
                } else {
                    (&self.seq0, &self.ring0, 1920u32, 1080u32, 0xd0u8)
                };
                let seq = seq_atom.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                let annex_b = Arc::new(vec![
                    0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x28,
                    0, 0, 0, 1, 0x68, 0xce, 0x38, 0x80,
                    0, 0, 0, 1, 0x65, tag, (seq & 0xff) as u8,
                ]);
                let mut q = ring.lock().unwrap();
                q.clear();
                q.push_back((seq, w, h_px, true, annex_b));
            }
        }

        impl RemoteHostBackend for DualMonitorHost {
            fn host_identity(&self) -> (String, String, String) {
                ("dual-host".into(), "DualMac".into(), "macos".into())
            }
            fn requires_pin(&self) -> bool {
                true
            }
            fn verify_pin(&self, pin: Option<&str>) -> bool {
                pin == Some("654321")
            }
            fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
                Some(crate::e2ee::verify_exact_pin_channel_binding(
                    tid, proof, "654321",
                ))
            }
            fn staging_dir(&self) -> PathBuf {
                std::env::temp_dir()
            }
            fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                let caps = kuku_proto::TargetCapabilities::for_desktop_host(
                    kuku_proto::RemoteNodeKind::MacOsDesktop,
                    2,
                    120,
                );
                vec![
                    RemoteTargetSummary {
                        id: "display-0".into(),
                        name: "Display 1".into(),
                        status: "online".into(),
                        resolution: (1920, 1080),
                        refresh_rate: 120,
                        android_api: None,
                        capabilities: caps.clone(),
                        battery_percent: None,
                    },
                    RemoteTargetSummary {
                        id: "display-1".into(),
                        name: "Display 2".into(),
                        status: "online".into(),
                        resolution: (2560, 1440),
                        refresh_rate: 120,
                        android_api: None,
                        capabilities: caps,
                        battery_percent: None,
                    },
                ]
            }
            fn start_target(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn stop_target(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn clone_target(&self, _: &str, _: Option<&str>) -> Result<String, String> {
                Err("unsupported".into())
            }
            fn list_apps(&self, _: &str) -> Result<Vec<RemoteAppEntry>, String> {
                Ok(vec![])
            }
            fn launch_app(
                &self,
                _: &str,
                _: &str,
                _: bool,
                _: Option<&str>,
            ) -> Result<String, String> {
                Ok("ok".into())
            }
            fn install_staged_package(
                &self,
                _: &str,
                _: &Path,
                _: bool,
            ) -> Result<(Option<String>, String), String> {
                Ok((None, "ok".into()))
            }
            fn latest_frame_seq(&self, tid: &str) -> Option<u32> {
                let ring = if tid == "display-1" {
                    &self.ring1
                } else {
                    &self.ring0
                };
                ring.lock().unwrap().back().map(|(s, _, _, _, _)| *s)
            }
            fn latest_rgba_frame(
                &self,
                _: &str,
            ) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                None
            }
            fn has_native_h264_ring(&self, _: &str) -> bool {
                true
            }
            fn latest_video_frame(
                &self,
                tid: &str,
                after_seq: u32,
            ) -> Option<(VideoFrameCodec, u32, u32, u32, u16, bool, Arc<Vec<u8>>)> {
                let ring = if tid == "display-1" {
                    &self.ring1
                } else {
                    &self.ring0
                };
                let q = ring.lock().unwrap();
                let chosen = if after_seq == 0 {
                    q.iter().rev().find(|(_, _, _, k, _)| *k)
                } else {
                    q.iter()
                        .rev()
                        .find(|(s, _, _, k, _)| *s > after_seq && *k)
                        .or_else(|| q.iter().find(|(s, _, _, _, _)| *s > after_seq))
                }?;
                Some((
                    VideoFrameCodec::H264AnnexB,
                    chosen.1,
                    chosen.2,
                    chosen.0,
                    0,
                    chosen.3,
                    Arc::clone(&chosen.4),
                ))
            }
            fn request_h264_keyframe(&self, tid: &str) {
                self.emit_idr(tid);
            }
            fn next_audio_frame(
                &self,
                _target_id: &str,
                after_seq: u32,
            ) -> Option<(u32, Arc<Vec<u8>>)> {
                let q = self.audio_ring.lock().unwrap();
                if after_seq == 0 {
                    return q.back().cloned();
                }
                q.iter()
                    .find(|(s, _)| s.wrapping_sub(after_seq) < 0x8000_0000 && *s != after_seq)
                    .cloned()
            }
            fn dispatch_input(&self, target_id: &str, packet: KrpInputPacket) -> Result<(), String> {
                self.inputs
                    .lock()
                    .unwrap()
                    .push((target_id.to_owned(), packet));
                Ok(())
            }
        }

        let host = Arc::new(DualMonitorHost::new());
        let (shut_tx, shut_rx) = tokio::sync::watch::channel(false);
        let krp_port =
            spawn_krp_host_server("127.0.0.1:0", host.clone(), shut_rx).expect("spawn KRP server");

        let client = KrpRemoteClient::connect(
            &format!("127.0.0.1:{krp_port}"),
            "MultiDisplayCtrl",
            "macos",
            Some("654321".into()),
            None,
        )
        .await
        .expect("connect KRP client");
        assert!(client.supports_multi_display_streams());

        let slot1 = client.allocate_or_get_target_slot("display-1");
        assert_eq!(slot1, 1);
        assert_eq!(client.allocate_or_get_target_slot("display-1"), 1);

        let clients: ClientsMap = Arc::new(Mutex::new(HashMap::new()));
        clients
            .lock()
            .unwrap()
            .insert(client.host_id.clone(), Arc::clone(&client));
        let tickets = FrameWsTicketStore::new();
        let ws_port = spawn_frame_ws_server_on_handle(
            &tokio::runtime::Handle::current(),
            Arc::clone(&clients),
            tickets.clone(),
        );

        let bound0 = Arc::new(Mutex::new(Some("display-0".to_owned())));
        let bound1 = Arc::new(Mutex::new(Some("display-1".to_owned())));
        let t0 = tickets.issue_for_slot(&client.host_id, 0, Arc::clone(&bound0));
        let t1 = tickets.issue_for_slot(&client.host_id, slot1, Arc::clone(&bound1));

        let mut ws0 = open_authenticated_frame_ws(ws_port, &t0)
            .await
            .expect("open ws0");
        let mut ws1 = open_authenticated_frame_ws(ws_port, &t1)
            .await
            .expect("open ws1");

        client
            .subscribe_stream_for_slot(
                "display-0",
                60,
                vec![VideoFrameCodec::H264AnnexB],
                None,
            )
            .await
            .expect("subscribe slot 0");
        client
            .subscribe_stream_for_slot(
                "display-1",
                60,
                vec![VideoFrameCodec::H264AnnexB],
                Some(slot1),
            )
            .await
            .expect("subscribe slot 1");

        async fn read_first_h264_dims(stream: &mut TcpStream) -> (u32, u32) {
            loop {
                let (op, payload) = tokio::time::timeout(
                    Duration::from_secs(2),
                    read_server_ws_frame(stream),
                )
                .await
                .expect("read ws frame timeout")
                .expect("read ws frame");
                if op == 0x2
                    && payload.len() > 20
                    && u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]])
                        == LIVE_H264_PACKET_MAGIC
                {
                    let w = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
                    let h = u32::from_le_bytes([payload[8], payload[9], payload[10], payload[11]]);
                    return (w, h);
                }
            }
        }

        let dims0 = read_first_h264_dims(&mut ws0).await;
        let dims1 = read_first_h264_dims(&mut ws1).await;
        assert_eq!(dims0, (1920, 1080), "slot 0 must receive display-0 stream");
        assert_eq!(dims1, (2560, 1440), "slot 1 must receive display-1 stream");

        // Dispatch mouse click in secondary window (`ws1` -> `display-1`), then primary (`ws0` -> `display-0`).
        let click1 = KrpInputPacket::PointerMouse {
            relative: false,
            buttons: 0x01,
            x_or_dx: 12_000,
            y_or_dy: 24_000,
        };
        ws1.write_all(&encode_masked_client_binary(&click1.encode()))
            .await
            .unwrap();
        ws1.flush().await.unwrap();

        for _ in 0..40 {
            if !host.inputs.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        {
            let recorded = host.inputs.lock().unwrap();
            assert_eq!(recorded.len(), 1, "TargetBind must NOT leak into dispatch_input");
            assert_eq!(recorded[0].0, "display-1");
            assert_eq!(recorded[0].1, click1);
        }

        let click0 = KrpInputPacket::PointerMouse {
            relative: false,
            buttons: 0x02,
            x_or_dx: 5_000,
            y_or_dy: 8_000,
        };
        ws0.write_all(&encode_masked_client_binary(&click0.encode()))
            .await
            .unwrap();
        ws0.flush().await.unwrap();

        for _ in 0..40 {
            if host.inputs.lock().unwrap().len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        {
            let recorded = host.inputs.lock().unwrap();
            assert_eq!(recorded.len(), 2);
            assert_eq!(recorded[1].0, "display-0");
            assert_eq!(recorded[1].1, click0);
        }

        async fn read_first_audio_seq(stream: &mut TcpStream) -> u32 {
            loop {
                let (op, payload) = tokio::time::timeout(
                    Duration::from_secs(2),
                    read_server_ws_frame(stream),
                )
                .await
                .expect("read audio ws frame timeout")
                .expect("read audio ws frame");
                if op == 0x2
                    && payload.first().copied() == Some(kuku_proto::OP_AUDIO_FRAME)
                    && let Ok(hdr) = kuku_proto::AudioFrameHeader::decode(&payload)
                {
                    return hdr.seq;
                }
            }
        }

        // 1. With both `ws0` (slot 0) and `ws1` (slot 1) open, `ws0` is elected primary audio consumer.
        let expected_aseq1 = host.push_tone_audio(440.0);
        assert_eq!(read_first_audio_seq(&mut ws0).await, expected_aseq1);

        // 2. Close `ws0` AND unsubscribe slot 0 so ONLY `extra_stream_slots` (`slot 1`) remains active;
        //    host KRP server must continue streaming audio and `ws1` must immediately take over audio!
        client
            .unsubscribe_stream_slot(0)
            .await
            .expect("unsubscribe slot 0");
        drop(ws0);
        tokio::time::sleep(Duration::from_millis(30)).await;

        let expected_aseq2 = host.push_tone_audio(660.0);
        assert_eq!(
            read_first_audio_seq(&mut ws1).await,
            expected_aseq2,
            "secondary slot 1 window must automatically receive OP_AUDIO_FRAME when slot 0 closes"
        );

        client
            .unsubscribe_stream_slot(slot1)
            .await
            .expect("unsubscribe slot 1");
        assert!(client.frames_for_slot(0).is_some());

        drop(ws1);
        client.disconnect();
        let _ = shut_tx.send(true);
    }

    #[test]
    fn should_stop_tile_burst_bounds_count_bytes_and_allows_first_large_batch() {
        assert!(
            !should_stop_tile_burst(0, 0, MAX_DOWNSTREAM_BURST_TILE_BYTES * 2),
            "must always send at least one batch even if it exceeds 256 KiB"
        );
        assert!(
            !should_stop_tile_burst(3, 1024, 1024),
            "must allow sending the 4th batch while under byte budget"
        );
        assert!(
            should_stop_tile_burst(MAX_DOWNSTREAM_BURST_TILES, 1024, 1024),
            "must stop once 4 batches have been sent"
        );
        assert!(
            should_stop_tile_burst(1, MAX_DOWNSTREAM_BURST_TILE_BYTES, 1),
            "must stop once cumulative bytes reach 256 KiB"
        );
        assert!(
            should_stop_tile_burst(1, MAX_DOWNSTREAM_BURST_TILE_BYTES + 1024, 1),
            "must stop after a single oversized batch"
        );
        assert!(
            should_stop_tile_burst(1, 200 * 1024, 100 * 1024),
            "must stop before pushing cumulative bytes past 256 KiB"
        );
        assert!(
            !should_stop_tile_burst(1, 128 * 1024, 128 * 1024),
            "must allow a second batch that lands exactly on 256 KiB"
        );
    }
}
