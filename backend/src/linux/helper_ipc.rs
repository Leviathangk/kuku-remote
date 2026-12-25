//! Privileged Root Helper IPC (`/run/kuku-remote/helper.sock`) with `SO_PEERCRED` UID gate
//! and zero-copy `SYS_memfd_create` + `SCM_RIGHTS` shared framebuffer transport.
//!
//! Uses `libc::syscall(libc::SYS_memfd_create, ...)` instead of `libc::memfd_create` to keep
//! `kuku-remote-lite` compatible with `GLIBC <= 2.28` (`debian:10` gate).

#[cfg(target_os = "linux")]
use std::ffi::{CString, c_int, c_void};
#[cfg(target_os = "linux")]
use std::io::{Read, Write};
#[cfg(target_os = "linux")]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
#[cfg(target_os = "linux")]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(target_os = "linux")]
use std::path::Path;
#[cfg(target_os = "linux")]
use std::ptr;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
#[cfg(target_os = "linux")]
use std::sync::{Arc, Mutex, OnceLock};
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
use super::drm_capture::DrmProbeStatus;
#[cfg(target_os = "linux")]
use crate::desktop_host::DesktopMonitorInfo;

#[cfg(target_os = "linux")]
pub const HELPER_IPC_PROTOCOL_VER: u32 = 1;
#[cfg(target_os = "linux")]
pub const OP_HELLO: u8 = 0x01;
#[cfg(target_os = "linux")]
pub const OP_YIELD_PRELOGIN_HOST: u8 = 0x02;
#[cfg(target_os = "linux")]
pub const YIELD_MSG_PRELOGIN_WAS_ACTIVE: &str = "prelogin_was_active";
#[cfg(target_os = "linux")]
pub const OP_LIST_DRM_MONITORS: u8 = 0x03;
pub const OP_CAPTURE_DRM_FRAME: u8 = 0x04;
#[cfg(target_os = "linux")]
pub const OP_INJECT_UINPUT: u8 = 0x05;
#[cfg(target_os = "linux")]
pub const OP_SEND_KEY_COMBO: u8 = 0x06;
#[cfg(target_os = "linux")]
pub const OP_HEARTBEAT: u8 = 0x07;
#[cfg(target_os = "linux")]
pub const OP_CLEAR_SYSTEM_CLOUD_SESSION: u8 = 0x08;
#[cfg(target_os = "linux")]
pub const OP_RELEASE_ALL: u8 = 0x09;
#[cfg(target_os = "linux")]
pub const OP_SET_PRIVACY_BLACKOUT: u8 = 0x0A;
#[cfg(target_os = "linux")]
pub const OP_PRIVACY_HEARTBEAT: u8 = 0x0B;
#[cfg(target_os = "linux")]
pub const OP_READ_PRELOGIN_DIAG_TAIL: u8 = 0x0C;
#[cfg(target_os = "linux")]
pub const OP_DESKTOP_UNLOCK: u8 = 0x0D;
#[cfg(target_os = "linux")]
pub const PRELOGIN_DIAG_TAIL_MAX_BYTES: usize = 32 * 1024;

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloReq {
    pub protocol_ver: u32,
    pub pid: u32,
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloResp {
    pub ok: bool,
    pub protocol_ver: u32,
    pub prelogin_active: bool,
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListDrmMonitorsResp {
    pub monitors: Vec<DesktopMonitorInfo>,
    pub probe: DrmProbeStatus,
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureDrmFrameReq {
    pub monitor: DesktopMonitorInfo,
    pub max_short_edge: u32,
    pub include_cursor: bool,
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureDrmFrameResp {
    pub ok: bool,
    pub width: u32,
    pub height: u32,
    pub byte_len: u32,
    pub fd_updated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InjectUinputReq {
    pub monitor: DesktopMonitorInfo,
    pub packet_bytes: Vec<u8>,
    pub wheel_clicks: (i32, i32),
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendKeyComboReq {
    pub combo: String,
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseAllReq {
    pub held_buttons: u8,
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetPrivacyBlackoutReq {
    pub enabled: bool,
    pub grab_input: bool,
    pub dim_backlight: bool,
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PrivacyBlackoutResp {
    pub ok: bool,
    pub input_locked: bool,
    pub backlight_dimmed: bool,
    pub emergency_exited: bool,
    pub message: Option<String>,
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoolResp {
    pub ok: bool,
    pub message: Option<String>,
}

/// Encodes a length-prefixed helper IPC frame `[op:1][len:4 LE][payload]`.
pub fn encode_ipc_frame(op: u8, payload: &[u8]) -> Result<Vec<u8>, String> {
    if payload.len() > 4 * 1024 * 1024 {
        return Err("IPC payload too large".to_owned());
    }
    let mut out = Vec::with_capacity(5 + payload.len());
    out.push(op);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

/// Decodes a length-prefixed helper IPC frame from `buf` if complete, returning `(op, payload, consumed)`.
#[cfg(test)]
pub fn try_decode_ipc_frame(buf: &[u8]) -> Result<Option<(u8, Vec<u8>, usize)>, String> {
    if buf.len() < 5 {
        return Ok(None);
    }
    let op = buf[0];
    let len = u32::from_le_bytes([buf[1], buf[2], buf[3], buf[4]]) as usize;
    if len > 4 * 1024 * 1024 {
        return Err("IPC frame exceeds 4 MiB cap".to_owned());
    }
    if buf.len() < 5 + len {
        return Ok(None);
    }
    Ok(Some((op, buf[5..5 + len].to_vec(), 5 + len)))
}

#[cfg(target_os = "linux")]
fn write_exact_frame(stream: &mut UnixStream, op: u8, payload: &[u8]) -> Result<(), String> {
    let frame = encode_ipc_frame(op, payload)?;
    stream
        .write_all(&frame)
        .map_err(|e| format!("helper IPC write failed: {e}"))
}

#[cfg(target_os = "linux")]
fn read_exact_frame(stream: &mut UnixStream) -> Result<(u8, Vec<u8>), String> {
    let mut hdr = [0u8; 5];
    stream
        .read_exact(&mut hdr)
        .map_err(|e| format!("helper IPC read header failed: {e}"))?;
    let op = hdr[0];
    let len = u32::from_le_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
    if len > 4 * 1024 * 1024 {
        return Err("helper IPC frame exceeds 4 MiB limit".to_owned());
    }
    let mut payload = vec![0u8; len];
    if len > 0
        && let Err(e) = stream.read_exact(&mut payload)
    {
        if op == OP_DESKTOP_UNLOCK {
            kuku_remote::zeroize_bytes(&mut payload);
        }
        return Err(format!("helper IPC read payload failed: {e}"));
    }
    Ok((op, payload))
}

#[cfg(target_os = "linux")]
fn send_frame_with_optional_fd(
    stream: &mut UnixStream,
    op: u8,
    payload: &[u8],
    opt_fd: Option<c_int>,
) -> Result<(), String> {
    let Some(fd_to_send) = opt_fd else {
        return write_exact_frame(stream, op, payload);
    };
    let frame = encode_ipc_frame(op, payload)?;
    let mut iov = libc::iovec {
        iov_base: frame.as_ptr() as *mut c_void,
        iov_len: frame.len(),
    };
    #[repr(C)]
    union CmsgBuf {
        buf: [u8; 64],
        _align: libc::cmsghdr,
    }
    let cmsg_len = unsafe { libc::CMSG_LEN(std::mem::size_of::<c_int>() as u32) } as usize;
    let cmsg_space = unsafe { libc::CMSG_SPACE(std::mem::size_of::<c_int>() as u32) } as usize;
    let mut cmsg_buf = CmsgBuf { buf: [0u8; 64] };

    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = unsafe { cmsg_buf.buf.as_mut_ptr() }.cast::<c_void>();
    msg.msg_controllen = cmsg_space as _;

    unsafe {
        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = cmsg_len as _;
        ptr::copy_nonoverlapping(
            (&raw const fd_to_send).cast::<u8>(),
            libc::CMSG_DATA(cmsg),
            std::mem::size_of::<c_int>(),
        );
    }

    let sent = loop {
        let rc = unsafe { libc::sendmsg(stream.as_raw_fd(), &msg, libc::MSG_NOSIGNAL) };
        if rc < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        break rc;
    };
    if sent < 0 {
        return Err(format!(
            "helper IPC sendmsg SCM_RIGHTS failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    let sent_len = sent as usize;
    if sent_len < frame.len() {
        stream
            .write_all(&frame[sent_len..])
            .map_err(|e| format!("helper IPC write tail failed: {e}"))?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn recv_frame_with_optional_fd(stream: &mut UnixStream) -> Result<(u8, Vec<u8>, Option<OwnedFd>), String> {
    let mut hdr = [0u8; 5];
    let mut iov = libc::iovec {
        iov_base: hdr.as_mut_ptr().cast::<c_void>(),
        iov_len: hdr.len(),
    };
    #[repr(C)]
    union CmsgBuf {
        buf: [u8; 64],
        _align: libc::cmsghdr,
    }
    let mut cmsg_buf = CmsgBuf { buf: [0u8; 64] };
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = unsafe { cmsg_buf.buf.as_mut_ptr() }.cast::<c_void>();
    msg.msg_controllen = 64;

    let n = loop {
        let rc = unsafe { libc::recvmsg(stream.as_raw_fd(), &mut msg, libc::MSG_CMSG_CLOEXEC) };
        if rc < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        break rc;
    };
    if n <= 0 {
        return Err("helper IPC recvmsg closed".to_owned());
    }
    let mut got_fd: Option<OwnedFd> = None;
    let min_cmsg_len = unsafe { libc::CMSG_LEN(std::mem::size_of::<c_int>() as u32) } as usize;
    let hdr_cmsg_len = unsafe { libc::CMSG_LEN(0) } as usize;
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET
                && (*cmsg).cmsg_type == libc::SCM_RIGHTS
                && ((*cmsg).cmsg_len as usize) >= min_cmsg_len
            {
                let data_bytes = ((*cmsg).cmsg_len as usize).saturating_sub(hdr_cmsg_len);
                let fd_count = data_bytes / std::mem::size_of::<c_int>();
                let data_ptr = libc::CMSG_DATA(cmsg);
                for i in 0..fd_count {
                    let mut raw_fd: c_int = -1;
                    ptr::copy_nonoverlapping(
                        data_ptr.add(i * std::mem::size_of::<c_int>()),
                        (&raw mut raw_fd).cast::<u8>(),
                        std::mem::size_of::<c_int>(),
                    );
                    if raw_fd >= 0 {
                        if got_fd.is_none() {
                            got_fd = Some(OwnedFd::from_raw_fd(raw_fd));
                        } else {
                            let _ = libc::close(raw_fd);
                        }
                    }
                }
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
    }

    let read_hdr = n as usize;
    if read_hdr < 5 {
        stream
            .read_exact(&mut hdr[read_hdr..])
            .map_err(|e| format!("helper IPC read header remainder failed: {e}"))?;
    }
    let op = hdr[0];
    let len = u32::from_le_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
    if len > 4 * 1024 * 1024 {
        return Err("helper IPC frame exceeds 4 MiB".to_owned());
    }
    let mut payload = vec![0u8; len];
    if len > 0 {
        stream
            .read_exact(&mut payload)
            .map_err(|e| format!("helper IPC read payload failed: {e}"))?;
    }
    Ok((op, payload, got_fd))
}

#[cfg(target_os = "linux")]
#[repr(C)]
struct PeerUcred {
    pid: i32,
    uid: u32,
    gid: u32,
}

#[cfg(target_os = "linux")]
fn peer_cred_uid(stream: &UnixStream) -> Option<u32> {
    let mut cred = PeerUcred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut len = std::mem::size_of::<PeerUcred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast::<c_void>(),
            &mut len,
        )
    };
    if rc == 0 && len == std::mem::size_of::<PeerUcred>() as libc::socklen_t && cred.uid != u32::MAX {
        Some(cred.uid)
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn create_memfd_sized(size: usize) -> Option<OwnedFd> {
    const MFD_CLOEXEC: libc::c_uint = 0x0001;
    const MFD_ALLOW_SEALING: libc::c_uint = 0x0002;
    const F_ADD_SEALS: c_int = 1033;
    const F_SEAL_SEAL: c_int = 0x0001;
    const F_SEAL_SHRINK: c_int = 0x0002;
    const F_SEAL_GROW: c_int = 0x0004;

    let fd = unsafe {
        libc::syscall(
            libc::SYS_memfd_create,
            c"kuku-drm-fb".as_ptr(),
            MFD_CLOEXEC | MFD_ALLOW_SEALING,
        )
    } as c_int;
    if fd < 0 {
        return None;
    }
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    if unsafe { libc::ftruncate(owned.as_raw_fd(), size as libc::off_t) } < 0 {
        return None;
    }
    let _ = unsafe {
        libc::fcntl(
            owned.as_raw_fd(),
            F_ADD_SEALS,
            F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL,
        )
    };
    Some(owned)
}

// ============================================================================
// Helper IPC Server (Runs inside Root `kuku-remote.service`)
// ============================================================================

#[cfg(target_os = "linux")]
pub trait HelperServiceHandler: Send + Sync + 'static {
    fn on_user_gui_yield_request(&self) -> (bool, bool);
    fn on_user_gui_heartbeat(&self);
    fn on_user_gui_disconnected(&self);
    fn on_inject_uinput(
        &self,
        monitor: &DesktopMonitorInfo,
        packet: &kuku_proto::KrpInputPacket,
        wheel_clicks: (i32, i32),
    ) -> bool;
    fn on_send_key_combo(&self, combo: &str) -> Result<String, String>;
    fn on_clear_system_cloud_session(&self) -> bool;
    fn on_release_all(&self, held_buttons: u8) -> bool;
    fn on_set_privacy_blackout(
        &self,
        conn_id: u64,
        enabled: bool,
        grab_input: bool,
        dim_backlight: bool,
    ) -> PrivacyBlackoutResp;
    fn on_privacy_heartbeat(&self, conn_id: u64) -> PrivacyBlackoutResp;
    fn on_privacy_client_disconnected(&self, conn_id: u64);
    fn on_read_prelogin_diag_tail(&self) -> Option<String> {
        None
    }
    fn on_desktop_unlock(&self, _password: Option<&str>) -> bool {
        false
    }
}

#[cfg(target_os = "linux")]
struct ServerShmBuffer {
    fd: OwnedFd,
    cap: usize,
    ptr: *mut c_void,
}

#[cfg(target_os = "linux")]
impl Drop for ServerShmBuffer {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.cap > 0 {
            unsafe {
                let _ = libc::munmap(self.ptr, self.cap);
            }
            self.ptr = ptr::null_mut();
            self.cap = 0;
        }
    }
}

#[cfg(target_os = "linux")]
fn read_server_idle_frame(
    stream: &mut UnixStream,
    stop_flag: &AtomicBool,
) -> Result<(u8, Vec<u8>), String> {
    let mut first = [0u8; 1];
    loop {
        if stop_flag.load(Ordering::Acquire) {
            return Err("helper IPC server stopped".to_owned());
        }
        match stream.read(&mut first) {
            Ok(0) => return Err("helper IPC client disconnected".to_owned()),
            Ok(1) => break,
            Ok(_) => continue,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(e) => return Err(format!("helper IPC read header start failed: {e}")),
        }
    }

    let mut hdr = [first[0], 0, 0, 0, 0];
    stream
        .read_exact(&mut hdr[1..5])
        .map_err(|e| format!("helper IPC read header remainder failed: {e}"))?;
    let op = hdr[0];
    let len = u32::from_le_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
    if len > 4 * 1024 * 1024 {
        return Err("helper IPC frame exceeds 4 MiB limit".to_owned());
    }
    let mut payload = vec![0u8; len];
    if len > 0
        && let Err(e) = stream.read_exact(&mut payload)
    {
        if op == OP_DESKTOP_UNLOCK {
            kuku_remote::zeroize_bytes(&mut payload);
        }
        return Err(format!("helper IPC read payload failed: {e}"));
    }
    Ok((op, payload))
}

#[cfg(target_os = "linux")]
static NEXT_HELPER_CONN_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(target_os = "linux")]
fn handle_helper_client(
    mut stream: UnixStream,
    conn_id: u64,
    handler: &dyn HelperServiceHandler,
    stop_flag: &AtomicBool,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut shm: Option<ServerShmBuffer> = None;
    let mut frame_scratch: Vec<u8> = Vec::new();
    let mut registered_gui = false;
    let mut privacy_owned = false;

    while let Ok((op, payload)) = read_server_idle_frame(&mut stream, stop_flag) {
        match op {
            OP_HELLO => {
                let _req: Option<HelloReq> = serde_json::from_slice(&payload).ok();
                let resp = HelloResp {
                    ok: true,
                    protocol_ver: HELPER_IPC_PROTOCOL_VER,
                    prelogin_active: true,
                };
                if let Ok(bytes) = serde_json::to_vec(&resp)
                    && write_exact_frame(&mut stream, OP_HELLO, &bytes).is_err()
                {
                    break;
                }
            }
            OP_YIELD_PRELOGIN_HOST => {
                let (ok, prelogin_was_active) = if !registered_gui {
                    registered_gui = true;
                    handler.on_user_gui_yield_request()
                } else {
                    handler.on_user_gui_heartbeat();
                    (true, false)
                };
                let resp = BoolResp {
                    ok,
                    message: prelogin_was_active
                        .then(|| YIELD_MSG_PRELOGIN_WAS_ACTIVE.to_owned()),
                };
                if let Ok(bytes) = serde_json::to_vec(&resp)
                    && write_exact_frame(&mut stream, OP_YIELD_PRELOGIN_HOST, &bytes).is_err()
                {
                    break;
                }
            }
            OP_HEARTBEAT => {
                handler.on_user_gui_heartbeat();
                let resp = BoolResp {
                    ok: true,
                    message: None,
                };
                if let Ok(bytes) = serde_json::to_vec(&resp)
                    && write_exact_frame(&mut stream, OP_HEARTBEAT, &bytes).is_err()
                {
                    break;
                }
            }
            OP_LIST_DRM_MONITORS => {
                let descs = super::drm_capture::enumerate_drm_monitor_descs_fresh();
                let probe = super::drm_capture::probe_drm_kms_status_with_descs(&descs);
                let monitors = super::drm_capture::drm_descs_to_monitors(&descs);
                let resp = ListDrmMonitorsResp { monitors, probe };
                if let Ok(bytes) = serde_json::to_vec(&resp)
                    && write_exact_frame(&mut stream, OP_LIST_DRM_MONITORS, &bytes).is_err()
                {
                    break;
                }
            }
            OP_CAPTURE_DRM_FRAME => {
                let Ok(req) = serde_json::from_slice::<CaptureDrmFrameReq>(&payload) else {
                    break;
                };
                let captured = super::drm_capture::capture_drm_monitor_into(
                    &req.monitor,
                    req.max_short_edge,
                    req.include_cursor,
                    &mut frame_scratch,
                );
                if let Some((w, h)) = captured {
                    let need = frame_scratch.len();
                    let mut newly_allocated = false;
                    if shm.as_ref().is_none_or(|s| need > s.cap) {
                        shm = None;
                        let new_cap = need.next_power_of_two().max(4 * 1024 * 1024);
                        if let Some(mfd) = create_memfd_sized(new_cap) {
                            let map_ptr = unsafe {
                                libc::mmap(
                                    ptr::null_mut(),
                                    new_cap,
                                    libc::PROT_READ | libc::PROT_WRITE,
                                    libc::MAP_SHARED,
                                    mfd.as_raw_fd(),
                                    0,
                                )
                            };
                            if map_ptr != libc::MAP_FAILED && !map_ptr.is_null() {
                                newly_allocated = true;
                                shm = Some(ServerShmBuffer {
                                    fd: mfd,
                                    cap: new_cap,
                                    ptr: map_ptr,
                                });
                            }
                        }
                    }
                    if let Some(ref buf) = shm
                        && need > 0
                        && need <= buf.cap
                        && !buf.ptr.is_null()
                    {
                        let send_fd = if newly_allocated {
                            Some(buf.fd.as_raw_fd())
                        } else {
                            None
                        };
                        unsafe {
                            ptr::copy_nonoverlapping(
                                frame_scratch.as_ptr(),
                                buf.ptr.cast::<u8>(),
                                need,
                            );
                        }
                        let resp = CaptureDrmFrameResp {
                            ok: true,
                            width: w,
                            height: h,
                            byte_len: need as u32,
                            fd_updated: send_fd.is_some(),
                            error: None,
                        };
                        if let Ok(bytes) = serde_json::to_vec(&resp)
                            && send_frame_with_optional_fd(
                                &mut stream,
                                OP_CAPTURE_DRM_FRAME,
                                &bytes,
                                send_fd,
                            )
                            .is_err()
                        {
                            break;
                        }
                        continue;
                    }
                }
                let reason = if captured.is_some() {
                    "helper_shm_alloc_failed".to_owned()
                } else {
                    super::drm_capture::last_drm_capture_error()
                        .unwrap_or_else(|| "drm_capture_returned_none".to_owned())
                };
                let fail_resp = CaptureDrmFrameResp {
                    ok: false,
                    width: 0,
                    height: 0,
                    byte_len: 0,
                    fd_updated: false,
                    error: Some(reason),
                };
                if let Ok(bytes) = serde_json::to_vec(&fail_resp)
                    && write_exact_frame(&mut stream, OP_CAPTURE_DRM_FRAME, &bytes).is_err()
                {
                    break;
                }
            }
            OP_INJECT_UINPUT => {
                let ok = serde_json::from_slice::<InjectUinputReq>(&payload)
                    .ok()
                    .and_then(|r| {
                        kuku_proto::KrpInputPacket::decode(&r.packet_bytes)
                            .ok()
                            .map(|pkt| handler.on_inject_uinput(&r.monitor, &pkt, r.wheel_clicks))
                    })
                    .unwrap_or(false);
                let resp = BoolResp { ok, message: None };
                if let Ok(bytes) = serde_json::to_vec(&resp)
                    && write_exact_frame(&mut stream, OP_INJECT_UINPUT, &bytes).is_err()
                {
                    break;
                }
            }
            OP_SEND_KEY_COMBO => {
                let res = serde_json::from_slice::<SendKeyComboReq>(&payload)
                    .map_err(|e| e.to_string())
                    .and_then(|r| handler.on_send_key_combo(&r.combo));
                let resp = match res {
                    Ok(msg) => BoolResp {
                        ok: true,
                        message: Some(msg),
                    },
                    Err(e) => BoolResp {
                        ok: false,
                        message: Some(e),
                    },
                };
                if let Ok(bytes) = serde_json::to_vec(&resp)
                    && write_exact_frame(&mut stream, OP_SEND_KEY_COMBO, &bytes).is_err()
                {
                    break;
                }
            }
            OP_CLEAR_SYSTEM_CLOUD_SESSION => {
                let ok = handler.on_clear_system_cloud_session();
                let resp = BoolResp { ok, message: None };
                if let Ok(bytes) = serde_json::to_vec(&resp)
                    && write_exact_frame(&mut stream, OP_CLEAR_SYSTEM_CLOUD_SESSION, &bytes)
                        .is_err()
                {
                    break;
                }
            }
            OP_RELEASE_ALL => {
                let held_buttons = serde_json::from_slice::<ReleaseAllReq>(&payload)
                    .map(|r| r.held_buttons)
                    .unwrap_or(0);
                let ok = handler.on_release_all(held_buttons);
                let resp = BoolResp { ok, message: None };
                if let Ok(bytes) = serde_json::to_vec(&resp)
                    && write_exact_frame(&mut stream, OP_RELEASE_ALL, &bytes).is_err()
                {
                    break;
                }
            }
            OP_SET_PRIVACY_BLACKOUT => {
                let resp = match serde_json::from_slice::<SetPrivacyBlackoutReq>(&payload) {
                    Ok(req) => {
                        let r = handler.on_set_privacy_blackout(
                            conn_id,
                            req.enabled,
                            req.grab_input,
                            req.dim_backlight,
                        );
                        if req.enabled && (r.ok || r.input_locked || r.backlight_dimmed) {
                            privacy_owned = true;
                        } else if !req.enabled {
                            privacy_owned = false;
                        }
                        r
                    }
                    Err(e) => PrivacyBlackoutResp {
                        ok: false,
                        message: Some(e.to_string()),
                        ..Default::default()
                    },
                };
                if let Ok(bytes) = serde_json::to_vec(&resp)
                    && write_exact_frame(&mut stream, OP_SET_PRIVACY_BLACKOUT, &bytes).is_err()
                {
                    break;
                }
            }
            OP_PRIVACY_HEARTBEAT => {
                let resp = handler.on_privacy_heartbeat(conn_id);
                if resp.emergency_exited || !resp.ok {
                    privacy_owned = false;
                }
                if let Ok(bytes) = serde_json::to_vec(&resp)
                    && write_exact_frame(&mut stream, OP_PRIVACY_HEARTBEAT, &bytes).is_err()
                {
                    break;
                }
            }
            OP_READ_PRELOGIN_DIAG_TAIL => {
                let text = handler.on_read_prelogin_diag_tail().unwrap_or_default();
                let resp = BoolResp {
                    ok: !text.is_empty(),
                    message: (!text.is_empty()).then_some(text),
                };
                if let Ok(bytes) = serde_json::to_vec(&resp)
                    && write_exact_frame(&mut stream, OP_READ_PRELOGIN_DIAG_TAIL, &bytes).is_err()
                {
                    break;
                }
            }
            OP_DESKTOP_UNLOCK => {
                let mut payload = payload;
                let ok = payload.len() <= 1024
                    && std::str::from_utf8(&payload).is_ok_and(|s| {
                        !s.chars().any(char::is_control)
                            && handler.on_desktop_unlock((!s.is_empty()).then_some(s))
                    });
                kuku_remote::zeroize_bytes(&mut payload);
                let resp = BoolResp { ok, message: None };
                if let Ok(bytes) = serde_json::to_vec(&resp)
                    && write_exact_frame(&mut stream, OP_DESKTOP_UNLOCK, &bytes).is_err()
                {
                    break;
                }
            }
            other => {
                tracing::warn!(
                    conn_id,
                    op = other,
                    len = payload.len(),
                    "helper IPC received unknown opcode; replying unsupported"
                );
                let resp = BoolResp {
                    ok: false,
                    message: Some(format!("unsupported_opcode:{other}")),
                };
                if let Ok(bytes) = serde_json::to_vec(&resp)
                    && write_exact_frame(&mut stream, other, &bytes).is_err()
                {
                    break;
                }
            }
        }
    }

    if privacy_owned {
        handler.on_privacy_client_disconnected(conn_id);
    }
    if registered_gui {
        handler.on_user_gui_disconnected();
    }
}

#[cfg(target_os = "linux")]
struct ClientSlotGuard(Arc<AtomicUsize>);

#[cfg(target_os = "linux")]
impl Drop for ClientSlotGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(target_os = "linux")]
pub fn start_helper_ipc_server(
    run_dir: &Path,
    sock_path: &Path,
    allowed_uid: u32,
    handler: std::sync::Arc<dyn HelperServiceHandler>,
    stop_flag: std::sync::Arc<AtomicBool>,
) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    std::fs::create_dir_all(run_dir)
        .map_err(|e| format!("failed to create {}: {e}", run_dir.display()))?;
    let _ = std::fs::set_permissions(run_dir, std::fs::Permissions::from_mode(0o755));
    if std::fs::symlink_metadata(sock_path).is_ok() {
        let _ = std::fs::remove_file(sock_path);
    }

    let listener = UnixListener::bind(sock_path)
        .map_err(|e| format!("failed to bind {}: {e}", sock_path.display()))?;
    if allowed_uid != 0
        && let Some(c_sock) = sock_path.to_str().and_then(|s| CString::new(s).ok())
    {
        let _ = unsafe { libc::chown(c_sock.as_ptr(), allowed_uid as libc::uid_t, 0) };
    }
    let _ = std::fs::set_permissions(sock_path, std::fs::Permissions::from_mode(0o600));
    let _ = listener.set_nonblocking(true);

    let active_clients = Arc::new(AtomicUsize::new(0));
    const MAX_HELPER_CLIENTS: usize = 8;

    std::thread::Builder::new()
        .name("kuku-linux-helper-ipc".into())
        .spawn(move || {
            while !stop_flag.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let Some(peer_uid) = peer_cred_uid(&stream) else {
                            tracing::warn!("helper.sock rejected connection without SO_PEERCRED");
                            continue;
                        };
                        if peer_uid != allowed_uid && peer_uid != 0 {
                            tracing::warn!(
                                peer_uid,
                                allowed_uid,
                                "helper.sock rejected unauthorized UID via SO_PEERCRED"
                            );
                            continue;
                        }
                        let prev = active_clients.fetch_add(1, Ordering::AcqRel);
                        if prev >= MAX_HELPER_CLIENTS {
                            active_clients.fetch_sub(1, Ordering::AcqRel);
                            tracing::warn!("helper.sock rejected connection: client cap reached");
                            continue;
                        }
                        let _ = stream.set_nonblocking(false);
                        let h = Arc::clone(&handler);
                        let sf = Arc::clone(&stop_flag);
                        let conn_id = NEXT_HELPER_CONN_ID.fetch_add(1, Ordering::Relaxed);
                        let slot_guard = ClientSlotGuard(Arc::clone(&active_clients));
                        if std::thread::Builder::new()
                            .name("kuku-helper-cli".into())
                            .spawn(move || {
                                let _slot_guard = slot_guard;
                                handle_helper_client(stream, conn_id, &*h, &sf);
                            })
                            .is_err()
                        {
                            // slot_guard drops automatically if spawn fails
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(40));
                    }
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(120));
                    }
                }
            }
        })
        .map_err(|e| format!("failed to spawn helper IPC server thread: {e}"))?;

    Ok(())
}

// ============================================================================
// Helper IPC Client (Runs inside unprivileged User GUI)
// ============================================================================

#[cfg(target_os = "linux")]
struct HelperClientConn {
    stream: UnixStream,
    shm_fd: Option<OwnedFd>,
    shm_ptr: *mut c_void,
    shm_cap: usize,
}

#[cfg(target_os = "linux")]
unsafe impl Send for HelperClientConn {}

#[cfg(target_os = "linux")]
impl HelperClientConn {
    fn unmap_shm(&mut self) {
        if !self.shm_ptr.is_null() && self.shm_cap > 0 {
            unsafe {
                let _ = libc::munmap(self.shm_ptr, self.shm_cap);
            }
            self.shm_ptr = ptr::null_mut();
            self.shm_cap = 0;
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for HelperClientConn {
    fn drop(&mut self) {
        self.unmap_shm();
    }
}

#[cfg(target_os = "linux")]
struct HelperClientSlot {
    conn: Mutex<Option<HelperClientConn>>,
    last_fail_ms: AtomicU64,
}

#[cfg(target_os = "linux")]
impl HelperClientSlot {
    const fn new() -> Self {
        Self {
            conn: Mutex::new(None),
            last_fail_ms: AtomicU64::new(0),
        }
    }
}

#[cfg(target_os = "linux")]
static HELPER_CAPTURE_CLIENT: OnceLock<HelperClientSlot> = OnceLock::new();
#[cfg(target_os = "linux")]
static HELPER_CONTROL_CLIENT: OnceLock<HelperClientSlot> = OnceLock::new();
#[cfg(target_os = "linux")]
static HELPER_PRIVACY_CLIENT: OnceLock<HelperClientSlot> = OnceLock::new();
#[cfg(target_os = "linux")]
static HELPER_AVAIL_CACHE: OnceLock<Mutex<Option<(Instant, bool)>>> = OnceLock::new();

#[cfg(target_os = "linux")]
fn monotonic_ms() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    (EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64).saturating_add(1)
}

#[cfg(any(target_os = "linux", test))]
fn should_backoff_helper_connect(now_ms: u64, last_fail_ms: u64) -> bool {
    last_fail_ms != 0 && now_ms.saturating_sub(last_fail_ms) < 800
}

#[cfg(target_os = "linux")]
fn set_helper_avail_cache(avail: bool) {
    let cell = HELPER_AVAIL_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = cell.lock() {
        *g = Some((Instant::now(), avail));
    }
}

#[cfg(target_os = "linux")]
fn record_helper_slot_failure(slot: &HelperClientSlot) {
    slot.last_fail_ms.store(monotonic_ms(), Ordering::Release);
    set_helper_avail_cache(false);
}

#[cfg(target_os = "linux")]
fn log_helper_ipc_warn_rate_limited(msg: &str, err: &str) {
    static LAST_HELPER_ERR_LOG_MS: AtomicU64 = AtomicU64::new(0);
    let now_ms = monotonic_ms();
    let prev = LAST_HELPER_ERR_LOG_MS.load(Ordering::Relaxed);
    if (prev == 0 || now_ms.saturating_sub(prev) >= 5_000)
        && LAST_HELPER_ERR_LOG_MS
            .compare_exchange(prev, now_ms, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    {
        tracing::warn!(error = %err, "{msg}");
    }
}

#[cfg(target_os = "linux")]
pub fn invalidate_helper_avail_cache() {
    let cell = HELPER_AVAIL_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = cell.lock() {
        *g = None;
    }
    for slot_cell in [
        &HELPER_CONTROL_CLIENT,
        &HELPER_CAPTURE_CLIENT,
        &HELPER_PRIVACY_CLIENT,
    ] {
        if let Some(slot) = slot_cell.get() {
            slot.last_fail_ms.store(0, Ordering::Release);
        }
    }
}

#[cfg(any(target_os = "linux", test))]
const HELPER_IPC_DEFAULT_TIMEOUT_MS: u64 = 1500;
/// Capture read timeout strictly exceeds `EGL_DETILE_COLD_TIMEOUT_MS` (4000ms) so cold
/// EGL/DRM detile initialization on the helper never triggers a spurious client disconnect.
#[cfg(any(target_os = "linux", test))]
const HELPER_CAPTURE_READ_TIMEOUT_MS: u64 = 5500;

#[cfg(any(target_os = "linux", test))]
fn is_helper_disconnect_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("broken pipe")
        || lower.contains("connection reset")
        || lower.contains("unexpected eof")
        || lower.contains("not connected")
        || lower.contains("failed to fill whole buffer")
        || lower.contains("recvmsg closed")
}

#[cfg(any(target_os = "linux", test))]
fn should_retry_helper_call(allow_retry: bool, reused_existing: bool, err: &str) -> bool {
    allow_retry && reused_existing && is_helper_disconnect_error(err)
}

#[cfg(target_os = "linux")]
fn connect_helper_conn(
    slot: &HelperClientSlot,
    read_timeout_ms: u64,
    now: u64,
) -> Option<HelperClientConn> {
    let sock = Path::new(crate::linux_service::LINUX_HELPER_SOCK_PATH);
    if !sock.exists() {
        slot.last_fail_ms.store(now, Ordering::Release);
        set_helper_avail_cache(false);
        return None;
    }
    let Ok(mut stream) = UnixStream::connect(sock) else {
        slot.last_fail_ms.store(now, Ordering::Release);
        set_helper_avail_cache(false);
        return None;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(read_timeout_ms)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(HELPER_IPC_DEFAULT_TIMEOUT_MS)));
    let hello = HelloReq {
        protocol_ver: HELPER_IPC_PROTOCOL_VER,
        pid: std::process::id(),
    };
    let Ok(bytes) = serde_json::to_vec(&hello) else {
        return None;
    };
    let Ok((op, resp_bytes)) = write_exact_frame(&mut stream, OP_HELLO, &bytes)
        .and_then(|_| read_exact_frame(&mut stream))
    else {
        slot.last_fail_ms.store(now, Ordering::Release);
        set_helper_avail_cache(false);
        return None;
    };
    let Ok(hello_resp) = serde_json::from_slice::<HelloResp>(&resp_bytes) else {
        slot.last_fail_ms.store(now, Ordering::Release);
        return None;
    };
    if op != OP_HELLO || !hello_resp.ok || hello_resp.protocol_ver != HELPER_IPC_PROTOCOL_VER {
        slot.last_fail_ms.store(now, Ordering::Release);
        return None;
    }
    Some(HelperClientConn {
        stream,
        shm_fd: None,
        shm_ptr: ptr::null_mut(),
        shm_cap: 0,
    })
}

#[cfg(target_os = "linux")]
fn with_helper_slot<T>(
    slot: &HelperClientSlot,
    read_timeout_ms: u64,
    is_capture_slot: bool,
    allow_retry: bool,
    mut f: impl FnMut(&mut HelperClientConn) -> Result<T, String>,
) -> Option<T> {
    let mut g = slot.conn.lock().ok()?;
    let reused_existing = g.is_some();
    if g.is_none() {
        let now = monotonic_ms();
        let last_fail = slot.last_fail_ms.load(Ordering::Acquire);
        if should_backoff_helper_connect(now, last_fail) {
            return None;
        }
        *g = Some(connect_helper_conn(slot, read_timeout_ms, now)?);
    }

    let mut res = {
        let conn = g.as_mut()?;
        f(conn)
    };
    if let Err(ref e) = res
        && should_retry_helper_call(allow_retry, reused_existing, e)
    {
        // Stale cached connection (e.g. helper restarted): drop it (unmaps shm via Drop),
        // reconnect once immediately bypassing fail backoff, and retry idempotent `f` once.
        *g = None;
        let now = monotonic_ms();
        if let Some(new_conn) = connect_helper_conn(slot, read_timeout_ms, now) {
            *g = Some(new_conn);
            let conn = g.as_mut()?;
            res = f(conn);
        } else {
            log_helper_ipc_warn_rate_limited(
                "[video.linux] helper IPC reconnect failed after disconnect",
                e,
            );
            if is_capture_slot {
                set_last_helper_capture_error(format!("helper_ipc_err:{e}"));
            }
            record_helper_slot_failure(slot);
            return None;
        }
    }
    match res {
        Ok(v) => {
            slot.last_fail_ms.store(0, Ordering::Release);
            set_helper_avail_cache(true);
            Some(v)
        }
        Err(e) => {
            log_helper_ipc_warn_rate_limited("[video.linux] helper IPC call failed", &e);
            if is_capture_slot {
                set_last_helper_capture_error(format!("helper_ipc_err:{e}"));
            }
            *g = None;
            record_helper_slot_failure(slot);
            None
        }
    }
}

#[cfg(target_os = "linux")]
static LAST_HELPER_CAPTURE_ERR: OnceLock<Mutex<Option<String>>> = OnceLock::new();

#[cfg(target_os = "linux")]
fn set_last_helper_capture_error(msg: impl Into<String>) {
    let cell = LAST_HELPER_CAPTURE_ERR.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = cell.lock() {
        *g = Some(msg.into());
    }
}

#[cfg(target_os = "linux")]
fn clear_last_helper_capture_error() {
    if let Some(cell) = LAST_HELPER_CAPTURE_ERR.get()
        && let Ok(mut g) = cell.lock()
    {
        *g = None;
    }
}

#[cfg(target_os = "linux")]
pub fn last_helper_capture_error() -> Option<String> {
    LAST_HELPER_CAPTURE_ERR
        .get()
        .and_then(|cell| cell.lock().ok())
        .and_then(|g| g.clone())
}

#[cfg(target_os = "linux")]
fn with_capture_helper_client<T>(
    f: impl FnMut(&mut HelperClientConn) -> Result<T, String>,
) -> Option<T> {
    let slot = HELPER_CAPTURE_CLIENT.get_or_init(HelperClientSlot::new);
    with_helper_slot(slot, HELPER_CAPTURE_READ_TIMEOUT_MS, true, true, f)
}

#[cfg(target_os = "linux")]
fn with_control_helper_client<T>(
    allow_retry: bool,
    f: impl FnMut(&mut HelperClientConn) -> Result<T, String>,
) -> Option<T> {
    let slot = HELPER_CONTROL_CLIENT.get_or_init(HelperClientSlot::new);
    with_helper_slot(slot, HELPER_IPC_DEFAULT_TIMEOUT_MS, false, allow_retry, f)
}

#[cfg(target_os = "linux")]
fn with_privacy_helper_client<T>(
    f: impl FnMut(&mut HelperClientConn) -> Result<T, String>,
) -> Option<T> {
    let slot = HELPER_PRIVACY_CLIENT.get_or_init(HelperClientSlot::new);
    with_helper_slot(slot, HELPER_IPC_DEFAULT_TIMEOUT_MS, false, true, f)
}

#[cfg(target_os = "linux")]
pub fn is_helper_connected_or_available() -> bool {
    if crate::linux_service::is_linux_prelogin_service_mode() {
        return false;
    }
    let cell = HELPER_AVAIL_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(g) = cell.lock()
        && let Some((ts, val)) = *g
        && ts.elapsed() < Duration::from_millis(1500)
    {
        return val;
    }
    if !Path::new(crate::linux_service::LINUX_HELPER_SOCK_PATH).exists() {
        set_helper_avail_cache(false);
        return false;
    }
    let ok = with_control_helper_client(true, |conn| {
        write_exact_frame(&mut conn.stream, OP_HEARTBEAT, b"{}")?;
        let (_, _) = read_exact_frame(&mut conn.stream)?;
        Ok(())
    })
    .is_some();
    set_helper_avail_cache(ok);
    ok
}

#[cfg(target_os = "linux")]
pub fn helper_yield_prelogin_host_detailed() -> (bool, bool) {
    with_control_helper_client(true, |conn| {
        // Server waits up to 1500ms for the pre-login host loop to finish yielding;
        // raise read_timeout strictly above that bound so we don't time out mid-handoff.
        let _ = conn
            .stream
            .set_read_timeout(Some(Duration::from_millis(3500)));
        let io_res = write_exact_frame(&mut conn.stream, OP_YIELD_PRELOGIN_HOST, b"{}")
            .and_then(|_| read_exact_frame(&mut conn.stream));
        let _ = conn
            .stream
            .set_read_timeout(Some(Duration::from_millis(1500)));
        let (_, payload) = io_res?;
        let resp: BoolResp = serde_json::from_slice(&payload).map_err(|e| e.to_string())?;
        Ok((
            resp.ok,
            resp.message.as_deref() == Some(YIELD_MSG_PRELOGIN_WAS_ACTIVE),
        ))
    })
    .unwrap_or((false, false))
}

#[cfg(target_os = "linux")]
pub fn helper_yield_prelogin_host() -> bool {
    helper_yield_prelogin_host_detailed().0
}

#[cfg(target_os = "linux")]
pub fn helper_list_drm_monitors() -> Option<ListDrmMonitorsResp> {
    if crate::linux_service::is_linux_prelogin_service_mode() {
        return None;
    }
    // Small JSON probe (no memfd); route over control slot (1500ms timeout) so
    // permission_status()/list_monitors()/wake_capture() never stall behind frame capture I/O.
    with_control_helper_client(true, |conn| {
        write_exact_frame(&mut conn.stream, OP_LIST_DRM_MONITORS, b"{}")?;
        let (_, payload) = read_exact_frame(&mut conn.stream)?;
        serde_json::from_slice::<ListDrmMonitorsResp>(&payload).map_err(|e| e.to_string())
    })
}

#[cfg(target_os = "linux")]
pub fn helper_capture_drm_into(
    monitor: &DesktopMonitorInfo,
    max_short_edge: u32,
    include_cursor: bool,
    out_rgba: &mut Vec<u8>,
) -> Option<(u32, u32)> {
    if crate::linux_service::is_linux_prelogin_service_mode() {
        return None;
    }
    with_capture_helper_client(|conn| {
        let req = CaptureDrmFrameReq {
            monitor: monitor.clone(),
            max_short_edge,
            include_cursor,
        };
        let bytes = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
        write_exact_frame(&mut conn.stream, OP_CAPTURE_DRM_FRAME, &bytes)?;
        let (_, resp_bytes, opt_fd) = recv_frame_with_optional_fd(&mut conn.stream)?;
        if let Some(fd) = opt_fd {
            conn.unmap_shm();
            conn.shm_fd = Some(fd);
        }
        let resp: CaptureDrmFrameResp =
            serde_json::from_slice(&resp_bytes).map_err(|e| e.to_string())?;
        if !resp.ok || resp.byte_len == 0 {
            set_last_helper_capture_error(
                resp.error
                    .unwrap_or_else(|| "helper_capture_not_ok".to_owned()),
            );
            return Ok(None);
        }
        let len = resp.byte_len as usize;
        if conn.shm_ptr.is_null() || len > conn.shm_cap {
            conn.unmap_shm();
            let Some(ref mfd) = conn.shm_fd else {
                return Err("missing memfd from helper".to_owned());
            };
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            if unsafe { libc::fstat(mfd.as_raw_fd(), &mut st) } != 0
                || st.st_size < len as libc::off_t
            {
                return Err("helper memfd size invalid".to_owned());
            }
            let cap = st.st_size as usize;
            let mapped = unsafe {
                libc::mmap(
                    ptr::null_mut(),
                    cap,
                    libc::PROT_READ,
                    libc::MAP_SHARED,
                    mfd.as_raw_fd(),
                    0,
                )
            };
            if mapped == libc::MAP_FAILED || mapped.is_null() {
                return Err("helper client mmap failed".to_owned());
            }
            conn.shm_ptr = mapped;
            conn.shm_cap = cap;
        }
        out_rgba.resize(len, 0);
        unsafe {
            ptr::copy_nonoverlapping(conn.shm_ptr.cast::<u8>(), out_rgba.as_mut_ptr(), len);
        }
        clear_last_helper_capture_error();
        Ok(Some((resp.width, resp.height)))
    })
    .flatten()
}

#[cfg(target_os = "linux")]
pub fn helper_inject_uinput(
    monitor: &DesktopMonitorInfo,
    packet: &kuku_proto::KrpInputPacket,
    wheel_clicks: (i32, i32),
) -> bool {
    with_control_helper_client(false, |conn| {
        let req = InjectUinputReq {
            monitor: monitor.clone(),
            packet_bytes: packet.encode(),
            wheel_clicks,
        };
        let bytes = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
        write_exact_frame(&mut conn.stream, OP_INJECT_UINPUT, &bytes)?;
        let (_, resp_bytes) = read_exact_frame(&mut conn.stream)?;
        let resp: BoolResp = serde_json::from_slice(&resp_bytes).map_err(|e| e.to_string())?;
        Ok(resp.ok)
    })
    .unwrap_or(false)
}

#[cfg(target_os = "linux")]
pub fn helper_send_key_combo(combo: &str) -> Result<String, String> {
    with_control_helper_client(false, |conn| {
        let req = SendKeyComboReq {
            combo: combo.to_owned(),
        };
        let bytes = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
        write_exact_frame(&mut conn.stream, OP_SEND_KEY_COMBO, &bytes)?;
        let (_, resp_bytes) = read_exact_frame(&mut conn.stream)?;
        let resp: BoolResp = serde_json::from_slice(&resp_bytes).map_err(|e| e.to_string())?;
        if resp.ok {
            Ok(Ok(resp.message.unwrap_or_else(|| "ok".to_owned())))
        } else {
            Ok(Err(resp
                .message
                .unwrap_or_else(|| "helper key combo failed".to_owned())))
        }
    })
    .unwrap_or_else(|| Err("helper IPC unavailable".to_owned()))
}

#[cfg(target_os = "linux")]
pub fn helper_clear_system_cloud_session() -> bool {
    with_control_helper_client(true, |conn| {
        write_exact_frame(&mut conn.stream, OP_CLEAR_SYSTEM_CLOUD_SESSION, b"{}")?;
        let (_, resp_bytes) = read_exact_frame(&mut conn.stream)?;
        let resp: BoolResp = serde_json::from_slice(&resp_bytes).map_err(|e| e.to_string())?;
        Ok(resp.ok)
    })
    .unwrap_or(false)
}

#[cfg(target_os = "linux")]
pub fn helper_release_all(held_buttons: u8) -> bool {
    with_control_helper_client(true, |conn| {
        let req = ReleaseAllReq { held_buttons };
        let bytes = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
        write_exact_frame(&mut conn.stream, OP_RELEASE_ALL, &bytes)?;
        let (_, resp_bytes) = read_exact_frame(&mut conn.stream)?;
        let resp: BoolResp = serde_json::from_slice(&resp_bytes).map_err(|e| e.to_string())?;
        Ok(resp.ok)
    })
    .unwrap_or(false)
}

#[cfg(target_os = "linux")]
pub fn helper_set_privacy_blackout(
    enabled: bool,
    grab_input: bool,
    dim_backlight: bool,
) -> Option<PrivacyBlackoutResp> {
    with_privacy_helper_client(|conn| {
        let req = SetPrivacyBlackoutReq {
            enabled,
            grab_input,
            dim_backlight,
        };
        let bytes = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
        write_exact_frame(&mut conn.stream, OP_SET_PRIVACY_BLACKOUT, &bytes)?;
        let (_, resp_bytes) = read_exact_frame(&mut conn.stream)?;
        serde_json::from_slice::<PrivacyBlackoutResp>(&resp_bytes).map_err(|e| e.to_string())
    })
}

#[cfg(target_os = "linux")]
pub fn helper_read_prelogin_diag_tail() -> Option<String> {
    if crate::linux_service::is_linux_prelogin_service_mode() {
        return None;
    }
    with_control_helper_client(true, |conn| {
        write_exact_frame(&mut conn.stream, OP_READ_PRELOGIN_DIAG_TAIL, b"{}")?;
        let (_, resp_bytes) = read_exact_frame(&mut conn.stream)?;
        let resp = serde_json::from_slice::<BoolResp>(&resp_bytes).map_err(|e| e.to_string())?;
        Ok(if resp.ok { resp.message } else { None })
    })
    .flatten()
}

/// Sends a lockscreen / pre-login desktop unlock probe (`None`) or password (`Some`) over a
/// fresh, non-reused UNIX socket connection so credentials are never replayed on reconnect.
#[cfg(target_os = "linux")]
pub fn helper_desktop_unlock(password: Option<&str>) -> Option<bool> {
    if crate::linux_service::is_linux_prelogin_service_mode() {
        return None;
    }
    if password.is_some_and(|p| p.len() > 1024) {
        return Some(false);
    }
    let sock = Path::new(crate::linux_service::LINUX_HELPER_SOCK_PATH);
    if !sock.exists() {
        return None;
    }
    let mut stream = UnixStream::connect(sock).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(3_500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(HELPER_IPC_DEFAULT_TIMEOUT_MS)));
    let hello = HelloReq {
        protocol_ver: HELPER_IPC_PROTOCOL_VER,
        pid: std::process::id(),
    };
    let hello_bytes = serde_json::to_vec(&hello).ok()?;
    let (op, resp_bytes) = write_exact_frame(&mut stream, OP_HELLO, &hello_bytes)
        .and_then(|_| read_exact_frame(&mut stream))
        .ok()?;
    let hello_resp = serde_json::from_slice::<HelloResp>(&resp_bytes).ok()?;
    if op != OP_HELLO || !hello_resp.ok || hello_resp.protocol_ver != HELPER_IPC_PROTOCOL_VER {
        return None;
    }
    let data = password.unwrap_or_default().as_bytes();
    write_exact_frame(&mut stream, OP_DESKTOP_UNLOCK, data).ok()?;
    let (resp_op, unlock_bytes) = read_exact_frame(&mut stream).ok()?;
    if resp_op != OP_DESKTOP_UNLOCK {
        return Some(false);
    }
    let resp = serde_json::from_slice::<BoolResp>(&unlock_bytes).ok()?;
    Some(resp.ok)
}

#[cfg(target_os = "linux")]
pub fn helper_privacy_heartbeat() -> Option<PrivacyBlackoutResp> {
    with_privacy_helper_client(|conn| {
        write_exact_frame(&mut conn.stream, OP_PRIVACY_HEARTBEAT, b"{}")?;
        let (_, resp_bytes) = read_exact_frame(&mut conn.stream)?;
        serde_json::from_slice::<PrivacyBlackoutResp>(&resp_bytes).map_err(|e| e.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipc_frame_encode_decode_roundtrip_and_partial_handling() {
        let frame = encode_ipc_frame(OP_CAPTURE_DRM_FRAME, b"{\"ok\":true}").expect("encode");
        assert!(try_decode_ipc_frame(&frame[..3]).unwrap().is_none());
        let (op, payload, consumed) = try_decode_ipc_frame(&frame).unwrap().expect("complete");
        assert_eq!(op, OP_CAPTURE_DRM_FRAME);
        assert_eq!(payload, b"{\"ok\":true}");
        assert_eq!(consumed, frame.len());
    }

    #[test]
    fn helper_connect_backoff_treats_zero_as_never_failed() {
        assert!(!should_backoff_helper_connect(0, 0));
        assert!(!should_backoff_helper_connect(1, 0));
        assert!(!should_backoff_helper_connect(500, 0));
        assert!(should_backoff_helper_connect(100, 1));
        assert!(should_backoff_helper_connect(800, 1));
        assert!(!should_backoff_helper_connect(801, 1));
    }

    #[test]
    fn capture_read_timeout_exceeds_cold_egl_detile_timeout() {
        const {
            assert!(HELPER_CAPTURE_READ_TIMEOUT_MS >= 5_000);
            assert!(HELPER_CAPTURE_READ_TIMEOUT_MS > 4_000);
        }
        assert_eq!(HELPER_IPC_DEFAULT_TIMEOUT_MS, 1_500);
    }

    #[test]
    fn helper_disconnect_error_matches_expected_messages() {
        assert!(is_helper_disconnect_error(
            "helper IPC write failed: Broken pipe (os error 32)"
        ));
        assert!(is_helper_disconnect_error(
            "helper IPC read header failed: Connection reset by peer"
        ));
        assert!(is_helper_disconnect_error("unexpected EOF during read"));
        assert!(is_helper_disconnect_error("Transport endpoint is not connected"));
        assert!(is_helper_disconnect_error(
            "helper IPC read payload failed: failed to fill whole buffer"
        ));
        assert!(is_helper_disconnect_error("helper IPC recvmsg closed"));
        assert!(!is_helper_disconnect_error(
            "helper IPC frame exceeds 4 MiB limit"
        ));
        assert!(!is_helper_disconnect_error("helper memfd size invalid"));
        assert!(!is_helper_disconnect_error("Resource temporarily unavailable"));
    }

    #[test]
    fn helper_retry_gate_requires_allow_retry_reused_and_disconnect() {
        let broken_pipe = "helper IPC write failed: Broken pipe (os error 32)";
        assert!(should_retry_helper_call(true, true, broken_pipe));
        assert!(!should_retry_helper_call(false, true, broken_pipe));
        assert!(!should_retry_helper_call(true, false, broken_pipe));
        assert!(!should_retry_helper_call(
            true,
            true,
            "helper IPC frame exceeds 4 MiB limit"
        ));
    }
}
