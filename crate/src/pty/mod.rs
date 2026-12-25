//! Cross-Platform Native PTY & Persistent Multi-Session Multiplexer (`PtySessionManager`, `docs/11` §5–§6).
//!
//! Architectural guarantees:
//! 1. **Zero Idle Auto-Kill**: Persistent sessions (`persistent = true`, up to `MAX_CONCURRENT_TERMINALS = 32`)
//!    stay alive across controller disconnects, tab switches, and network drops until the session's root
//!    process naturally exits, the user explicitly calls `close_terminal`, or the host OS reboots.
//! 2. **Exited Session Tombstones**: Completed sessions transition to `state = "exited"` (retaining final
//!    screen snapshot, scrollback, and real `exit_code`, up to `MAX_EXITED_TOMBSTONES = 16`) until closed.
//! 3. **Dual-Track Zero-Garble Hydration**:
//!    - Fast `"delta"` replay from the `256 KiB` sliding raw byte ring when `known_offset` is still valid;
//!    - Full `"vt_snapshot"` ANSI state reconstruction from [`VtScreenBuffer`] (`3,000` scrollback lines +
//!      Alternate Screen `?1049h` + TrueColor grid) when attaching from a new device or after heavy output.
//! 4. **256 KiB Credit-Based Backpressure**: Prevents `yes` or `50 MB` log bursts from exhausting RAM or
//!    blocking out-of-band `OP_TERM_SIGNAL` (`SIGINT`), with zero dropped bytes.

pub mod vt;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
#[cfg(any(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))), windows))]
use std::time::Duration;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[cfg(any(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))), windows))]
use kuku_proto::MAX_TERM_DATA_CHUNK;
use kuku_proto::{
    DEFAULT_TERM_WINDOW_BYTES, RemoteSystemTelemetry, RemoteTerminalSummary,
    TermSignalCode,
};
use tokio::sync::mpsc;

pub use vt::{VtColor, VtFeedEvents, VtScreenBuffer, VtStyle};

pub const MAX_CONCURRENT_TERMINALS: usize = 32;
pub const MAX_EXITED_TOMBSTONES: usize = 16;
pub const RAW_DELTA_RING_CAPACITY: usize = 256 * 1024;
#[cfg(any(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))), windows))]
const DEFAULT_EXEC_TIMEOUT_MS: u64 = 30_000;
#[cfg(any(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))), windows))]
const MAX_EXEC_TIMEOUT_MS: u64 = 300_000;
#[cfg(any(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))), windows))]
const DEFAULT_EXEC_MAX_BYTES: usize = 256 * 1024;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
pub enum PtyOutboundEvent {
    /// Raw PTY output chunk (`OP_TERM_DATA = 0x20`) destined for a specific attached controller viewer.
    Output {
        term_id: String,
        term_num: u16,
        stream_offset: u64,
        data: Vec<u8>,
    },
    /// OSC 52 clipboard payload emitted by remote TUI (`claude` / `tmux` / `nvim`).
    OscClipboard {
        term_id: String,
        text: String,
    },
    /// Session metadata updated (`osc_title`, `cwd`, `bell_pending`, `foreground_cmd`, or `exited`).
    MetadataChanged {
        sessions: Vec<RemoteTerminalSummary>,
    },
    /// Root process exited (`KrpRpcMessage::TerminalExited`).
    Exited {
        term_id: String,
        term_num: u16,
        exit_code: Option<i32>,
        reason: String,
    },
}

#[derive(Debug, Clone)]
pub struct OpenPtyRequest {
    pub custom_title: Option<String>,
    pub shell: Option<String>,
    pub cols: u16,
    pub rows: u16,
    pub cwd: Option<String>,
    pub env: HashMap<String, String>,
    pub persistent: bool,
}

#[derive(Debug, Clone)]
pub struct HydratedTerminalSession {
    pub summary: RemoteTerminalSummary,
    pub term_num: u16,
    /// `"delta"` | `"vt_snapshot"`
    pub hydrate_mode: String,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExecCommandOutcome {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
    pub duration_ms: u64,
}

struct ViewerAttachment {
    #[allow(dead_code)]
    viewer_session_id: String,
    #[cfg_attr(any(target_os = "android", target_os = "ios", target_env = "ohos"), allow(dead_code))]
    term_num: u16,
    consumed_offset: u64,
    window_bytes: u32,
    #[cfg_attr(any(target_os = "android", target_os = "ios", target_env = "ohos"), allow(dead_code))]
    tx: mpsc::UnboundedSender<PtyOutboundEvent>,
    last_ack_at: Instant,
}

struct FlowGate {
    state: Mutex<PtyInnerState>,
    cv: Condvar,
}

struct PtyInnerState {
    term_id: String,
    custom_title: Option<String>,
    shell_name: String,
    pid: u32,
    created_at_ms: u64,
    persistent: bool,
    vt: VtScreenBuffer,
    raw_ring: VecDeque<u8>,
    ring_start_offset: u64,
    current_offset: u64,
    bell_pending: bool,
    exited: bool,
    exit_code: Option<i32>,
    closed_by_user: bool,
    cached_fg_cmd: String,
    cached_cwd: String,
    viewers: HashMap<(String, u16), ViewerAttachment>,
}

impl PtyInnerState {
    fn summary(&self) -> RemoteTerminalSummary {
        let (cols, rows) = self.vt.dimensions();
        let fg = if self.exited {
            String::new()
        } else if !self.cached_fg_cmd.is_empty() {
            self.cached_fg_cmd.clone()
        } else {
            probe_foreground_cmd(self.pid, &self.shell_name)
        };
        let state = if self.exited {
            "exited".to_owned()
        } else if !fg.is_empty() && !is_same_shell_name(&fg, &self.shell_name) {
            "running_task".to_owned()
        } else {
            "idle_shell".to_owned()
        };
        let cwd = if !self.vt.osc_cwd.is_empty() {
            self.vt.osc_cwd.clone()
        } else if !self.cached_cwd.is_empty() {
            self.cached_cwd.clone()
        } else {
            probe_process_cwd(self.pid).unwrap_or_default()
        };
        RemoteTerminalSummary {
            term_id: self.term_id.clone(),
            custom_title: self.custom_title.clone(),
            osc_title: self.vt.osc_title.clone(),
            shell: self.shell_name.clone(),
            foreground_cmd: if fg.is_empty() {
                self.shell_name.clone()
            } else {
                fg
            },
            cwd,
            pid: self.pid,
            cols,
            rows,
            state,
            exit_code: self.exit_code,
            current_offset: self.current_offset,
            bell_pending: self.bell_pending,
            created_at_ms: self.created_at_ms,
            attached_viewers: self.viewers.len().min(255) as u8,
        }
    }

    #[cfg(any(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))), windows))]
    fn is_credit_blocked(&self) -> bool {
        if self.closed_by_user || self.viewers.is_empty() {
            return false;
        }
        // Only block reader when ALL live viewers that have ACKed recently (< 6s) have exhausted
        // their credit window. Stalled/dead sockets (> 6s without ACK) never freeze the child PTY!
        let now = Instant::now();
        let mut active_checked = 0usize;
        for v in self.viewers.values() {
            if now.saturating_duration_since(v.last_ack_at) > Duration::from_secs(6) {
                continue;
            }
            active_checked += 1;
            let inflight = self.current_offset.saturating_sub(v.consumed_offset);
            if inflight < u64::from(v.window_bytes.max(16 * 1024)) {
                return false;
            }
        }
        active_checked > 0
    }

    #[cfg(any(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))), windows))]
    fn append_output(&mut self, chunk: &[u8]) -> (u64, VtFeedEvents) {
        let start_offset = self.current_offset;
        let ev = self.vt.feed(chunk);
        if ev.bell_triggered && self.viewers.is_empty() {
            // Highlight background tab with `[● 待确认]` when an unattached AI CLI rings BEL!
            self.bell_pending = true;
        } else if ev.bell_triggered {
            self.bell_pending = true;
        }
        if let Some(ref cwd) = ev.osc_cwd {
            self.cached_cwd = cwd.clone();
        }
        if self.raw_ring.len() + chunk.len() > RAW_DELTA_RING_CAPACITY {
            let overflow = (self.raw_ring.len() + chunk.len()) - RAW_DELTA_RING_CAPACITY;
            let drop_n = overflow.min(self.raw_ring.len());
            self.raw_ring.drain(..drop_n);
            self.ring_start_offset = self.ring_start_offset.saturating_add(drop_n as u64);
        }
        if chunk.len() >= RAW_DELTA_RING_CAPACITY {
            let tail = &chunk[chunk.len() - RAW_DELTA_RING_CAPACITY..];
            self.raw_ring.clear();
            self.raw_ring.extend(tail.iter().copied());
            self.ring_start_offset = start_offset
                .saturating_add(chunk.len() as u64)
                .saturating_sub(RAW_DELTA_RING_CAPACITY as u64);
        } else {
            self.raw_ring.extend(chunk.iter().copied());
        }
        self.current_offset = self.current_offset.saturating_add(chunk.len() as u64);
        (start_offset, ev)
    }
}

fn is_same_shell_name(fg: &str, shell: &str) -> bool {
    let clean_fg = fg.trim().trim_start_matches('-').to_ascii_lowercase();
    let clean_sh = shell.trim().trim_start_matches('-').to_ascii_lowercase();
    clean_fg == clean_sh
        || clean_fg.ends_with(&format!("/{clean_sh}"))
        || clean_fg.ends_with(&format!("\\{clean_sh}.exe"))
        || clean_fg == format!("{clean_sh}.exe")
}

#[derive(Debug, Clone)]
pub struct KukuMuxProbeInfo {
    pub mux_backend: String,
    pub mux_version: Option<String>,
    pub binary_path: Option<PathBuf>,
    pub socket_path: PathBuf,
    pub available_shells: Vec<String>,
    pub default_shell: String,
    pub supports_local_co_view: bool,
}

pub fn resolve_default_mux_dir(data_dir_hint: Option<&Path>) -> PathBuf {
    if let Some(d) = data_dir_hint {
        return d.join("kuku-mux");
    }
    #[cfg(unix)]
    {
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            return home.join(".kukuvm").join("kuku-mux");
        }
        let uid = unsafe { libc::geteuid() };
        std::env::temp_dir().join(format!("kuku-mux-{uid}"))
    }
    #[cfg(not(unix))]
    {
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("KuKuRemote")
            .join("kuku-mux")
    }
}

fn is_safe_mux_session_id(term_id: &str) -> bool {
    !term_id.is_empty()
        && term_id.len() <= 64
        && term_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

trait NativePtyControl: Send + Sync {
    fn write_input(&self, data: &[u8]) -> Result<(), String>;
    fn resize(&self, cols: u16, rows: u16, px_w: u16, px_h: u16) -> Result<(), String>;
    fn send_signal(&self, sig: TermSignalCode) -> Result<(), String>;
    fn rename_session(&self, _title: &str) {}
    fn terminate(&self, force_kill: bool);
}

struct ManagedPtyEntry {
    gate: Arc<FlowGate>,
    ctl: Option<Arc<dyn NativePtyControl>>,
}

/// Host-wide persistent multi-session PTY multiplexer (`docs/11` §6.5).
pub struct PtySessionManager {
    mux_dir: PathBuf,
    sessions: Arc<Mutex<HashMap<String, ManagedPtyEntry>>>,
    global_listeners: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<PtyOutboundEvent>>>>,
    #[cfg(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))))]
    last_orphan_scan_ms: std::sync::atomic::AtomicU64,
}

impl Default for PtySessionManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
impl Drop for PtySessionManager {
    fn drop(&mut self) {
        self.close_all_terminals(true);
        let _ = std::fs::remove_dir_all(&self.mux_dir);
    }
}

#[cfg(not(test))]
impl Drop for PtySessionManager {
    fn drop(&mut self) {
        self.close_non_persistent_terminals();
    }
}

impl PtySessionManager {
    pub fn new() -> Self {
        #[cfg(test)]
        let mux_dir = std::env::temp_dir().join(format!(
            "kmux-t-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..10]
        ));
        #[cfg(not(test))]
        let mux_dir = resolve_default_mux_dir(None);
        Self::with_mux_dir(mux_dir)
    }

    pub fn with_mux_dir(mux_dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&mux_dir);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&mux_dir, std::fs::Permissions::from_mode(0o700));
        }
        Self {
            mux_dir,
            sessions: Arc::new(Mutex::new(HashMap::new())),
            global_listeners: Arc::new(Mutex::new(HashMap::new())),
            #[cfg(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))))]
            last_orphan_scan_ms: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub fn mux_dir(&self) -> &Path {
        &self.mux_dir
    }

    pub fn probe_mux_info(&self) -> KukuMuxProbeInfo {
        probe_terminal_mux_info(Some(&self.mux_dir))
    }

    pub fn open_local_co_view(&self, term_id: &str) -> Result<String, String> {
        if !is_safe_mux_session_id(term_id) {
            return Err("invalid terminal session identifier".to_owned());
        }
        {
            let map = self
                .sessions
                .lock()
                .map_err(|_| "pty lock poisoned".to_owned())?;
            if !map.contains_key(term_id) {
                return Err(format!("terminal session '{term_id}' not found"));
            }
        }
        open_local_terminal_co_view_in_dir(&self.mux_dir, term_id)
    }

    pub fn active_count(&self) -> u32 {
        let Ok(map) = self.sessions.lock() else {
            return 0;
        };
        map.values()
            .filter(|e| e.gate.state.lock().map(|s| !s.exited).unwrap_or(false))
            .count() as u32
    }

    /// Registers a controller connection's event channel to receive live `MetadataChanged` snapshots.
    pub fn register_connection_listener(
        &self,
        viewer_session_id: &str,
        tx: mpsc::UnboundedSender<PtyOutboundEvent>,
    ) {
        if let Ok(mut g) = self.global_listeners.lock() {
            g.insert(viewer_session_id.to_owned(), tx);
        }
    }

    /// Detaches all terminal subscriptions held by `viewer_session_id` when a KRP connection drops.
    /// Persistent sessions keep running uninterrupted; non-persistent (`persistent == false`) sessions close.
    pub fn on_connection_disconnected(&self, viewer_session_id: &str) {
        if let Ok(mut g) = self.global_listeners.lock() {
            g.remove(viewer_session_id);
        }
        let mut non_persistent_to_close = Vec::new();
        if let Ok(map) = self.sessions.lock() {
            for (tid, entry) in map.iter() {
                let mut should_close = false;
                if let Ok(mut st) = entry.gate.state.lock() {
                    let before = st.viewers.len();
                    st.viewers.retain(|(vid, _), _| vid != viewer_session_id);
                    if st.viewers.len() < before {
                        entry.gate.cv.notify_all();
                        if !st.persistent && st.viewers.is_empty() {
                            should_close = true;
                        }
                    }
                }
                if should_close {
                    non_persistent_to_close.push(tid.clone());
                }
            }
        }
        for tid in non_persistent_to_close {
            let _ = self.close_terminal(&tid, true);
        }
        self.broadcast_metadata();
    }

    /// Discovers and re-bridges any surviving `kuku-mux` background sessions on `kuku-mux.sock`
    /// (for example after an in-place app/daemon upgrade or restart).
    fn adopt_orphan_mux_sessions(&self) {
        #[cfg(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))))]
        {
            let now = crate::cloud::now_epoch_ms();
            let prev = self
                .last_orphan_scan_ms
                .load(std::sync::atomic::Ordering::Relaxed);
            if prev > 0 && now.saturating_sub(prev) < 5_000 {
                return;
            }
            self.last_orphan_scan_ms
                .store(now, std::sync::atomic::Ordering::Relaxed);
            let orphans = platform_pty::discover_live_mux_sessions(&self.mux_dir);
            if orphans.is_empty() {
                return;
            }
            for item in orphans {
                let already_known = self
                    .sessions
                    .lock()
                    .ok()
                    .is_some_and(|m| m.contains_key(&item.term_id));
                if already_known {
                    continue;
                }
                let Ok((shell_name, pid, ctl, reader_handle)) =
                    platform_pty::attach_existing_mux_session(
                        &self.mux_dir,
                        &item.term_id,
                        item.cols,
                        item.rows,
                        &item.shell_name,
                        item.pane_pid,
                    )
                else {
                    continue;
                };
                let gate = Arc::new(FlowGate {
                    state: Mutex::new(PtyInnerState {
                        term_id: item.term_id.clone(),
                        custom_title: item.custom_title,
                        shell_name,
                        pid,
                        created_at_ms: item.created_at_ms,
                        persistent: true,
                        vt: VtScreenBuffer::new(item.cols, item.rows),
                        raw_ring: VecDeque::with_capacity(16 * 1024),
                        ring_start_offset: 0,
                        current_offset: 0,
                        bell_pending: false,
                        exited: false,
                        exit_code: None,
                        closed_by_user: false,
                        cached_fg_cmd: item.fg_cmd,
                        cached_cwd: item.cwd,
                        viewers: HashMap::new(),
                    }),
                    cv: Condvar::new(),
                });
                let mut inserted = false;
                if let Ok(mut map) = self.sessions.lock()
                    && !map.contains_key(&item.term_id) {
                        map.insert(
                            item.term_id.clone(),
                            ManagedPtyEntry {
                                gate: Arc::clone(&gate),
                                ctl: Some(ctl.clone()),
                            },
                        );
                        inserted = true;
                    }
                if inserted {
                    spawn_pty_reader_loop(
                        item.term_id,
                        gate,
                        reader_handle,
                        Arc::clone(&self.sessions),
                        Arc::clone(&self.global_listeners),
                    );
                } else {
                    ctl.terminate(false);
                }
            }
        }
    }

    pub fn list_terminals(&self) -> Vec<RemoteTerminalSummary> {
        self.adopt_orphan_mux_sessions();
        let Ok(map) = self.sessions.lock() else {
            return Vec::new();
        };
        let mut list: Vec<RemoteTerminalSummary> = map
            .values()
            .filter_map(|e| e.gate.state.lock().ok().map(|s| s.summary()))
            .collect();
        list.sort_by_key(|s| s.created_at_ms);
        list
    }

    /// Opens a brand-new PTY session, attaches `(viewer_session_id, term_num)`, and returns initial hydration.
    pub fn open_terminal(
        &self,
        viewer_session_id: &str,
        term_num: u16,
        req: OpenPtyRequest,
        viewer_tx: mpsc::UnboundedSender<PtyOutboundEvent>,
    ) -> Result<HydratedTerminalSession, String> {
        self.adopt_orphan_mux_sessions();
        self.prune_excess_tombstones();
        {
            let map = self
                .sessions
                .lock()
                .map_err(|_| "pty lock poisoned".to_owned())?;
            let running_cnt = map
                .values()
                .filter(|e| e.gate.state.lock().map(|s| !s.exited).unwrap_or(false))
                .count();
            if running_cnt >= MAX_CONCURRENT_TERMINALS {
                return Err(format!(
                    "SESSION_TERMINAL_LIMIT: reached maximum {MAX_CONCURRENT_TERMINALS} concurrent PTY sessions"
                ));
            }
        }

        let cols = req.cols.clamp(20, 400);
        let rows = req.rows.clamp(6, 200);
        let term_id = format!("term-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let created_at_ms = now_ms();
        let clean_title = req
            .custom_title
            .as_ref()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());

        let (shell_name, pid, ctl, reader_handle) = spawn_native_pty(
            &self.mux_dir,
            &term_id,
            clean_title.as_deref(),
            req.persistent,
            cols,
            rows,
            req.shell.as_deref(),
            req.cwd.as_deref(),
            &req.env,
        )?;

        let mut viewers = HashMap::new();
        viewers.insert(
            (viewer_session_id.to_owned(), term_num),
            ViewerAttachment {
                viewer_session_id: viewer_session_id.to_owned(),
                term_num,
                consumed_offset: 0,
                window_bytes: DEFAULT_TERM_WINDOW_BYTES,
                tx: viewer_tx,
                last_ack_at: Instant::now(),
            },
        );

        let gate = Arc::new(FlowGate {
            state: Mutex::new(PtyInnerState {
                term_id: term_id.clone(),
                custom_title: clean_title,
                shell_name: shell_name.clone(),
                pid,
                created_at_ms,
                persistent: req.persistent,
                vt: VtScreenBuffer::new(cols, rows),
                raw_ring: VecDeque::with_capacity(16 * 1024),
                ring_start_offset: 0,
                current_offset: 0,
                bell_pending: false,
                exited: false,
                exit_code: None,
                closed_by_user: false,
                cached_fg_cmd: String::new(),
                cached_cwd: req.cwd.unwrap_or_default(),
                viewers,
            }),
            cv: Condvar::new(),
        });

        let summary = gate
            .state
            .lock()
            .map_err(|_| "pty state lock failed".to_owned())?
            .summary();

        if let Ok(mut map) = self.sessions.lock() {
            map.insert(
                term_id.clone(),
                ManagedPtyEntry {
                    gate: Arc::clone(&gate),
                    ctl: Some(ctl),
                },
            );
        }

        spawn_pty_reader_loop(
            term_id,
            gate,
            reader_handle,
            Arc::clone(&self.sessions),
            Arc::clone(&self.global_listeners),
        );
        self.broadcast_metadata();

        Ok(HydratedTerminalSession {
            summary,
            term_num,
            hydrate_mode: "delta".to_owned(),
            payload: Vec::new(),
        })
    }

    /// Re-attaches `(viewer_session_id, term_num)` to an existing persistent session (`delta` or `vt_snapshot`).
    #[allow(clippy::too_many_arguments)]
    pub fn attach_terminal(
        &self,
        viewer_session_id: &str,
        term_id: &str,
        term_num: u16,
        cols: u16,
        rows: u16,
        known_offset: Option<u64>,
        viewer_tx: mpsc::UnboundedSender<PtyOutboundEvent>,
    ) -> Result<HydratedTerminalSession, String> {
        self.adopt_orphan_mux_sessions();
        let (gate, ctl_opt) = {
            let map = self
                .sessions
                .lock()
                .map_err(|_| "pty lock poisoned".to_owned())?;
            let entry = map
                .get(term_id)
                .ok_or_else(|| format!("terminal session '{term_id}' not found"))?;
            (Arc::clone(&entry.gate), entry.ctl.clone())
        };

        let preserve_size = cols == 0 || rows == 0;
        let new_c = cols.clamp(20, 400);
        let new_r = rows.clamp(6, 200);
        let mut need_pty_resize = false;

        let hydrated = {
            let mut st = gate
                .state
                .lock()
                .map_err(|_| "pty state lock poisoned".to_owned())?;
            st.bell_pending = false;
            let cur_off = st.current_offset;
            let (old_c, old_r) = st.vt.dimensions();
            if !preserve_size && !st.exited && (old_c != new_c || old_r != new_r) {
                st.vt.resize(new_c, new_r);
                need_pty_resize = true;
            }

            let (hydrate_mode, payload) = match known_offset {
                Some(off) if off <= cur_off && off >= st.ring_start_offset && !need_pty_resize => {
                    let skip = (off - st.ring_start_offset) as usize;
                    let delta: Vec<u8> = st.raw_ring.iter().skip(skip).copied().collect();
                    ("delta".to_owned(), delta)
                }
                _ => ("vt_snapshot".to_owned(), st.vt.serialize_ansi_snapshot()),
            };

            st.viewers.insert(
                (viewer_session_id.to_owned(), term_num),
                ViewerAttachment {
                    viewer_session_id: viewer_session_id.to_owned(),
                    term_num,
                    consumed_offset: cur_off,
                    window_bytes: DEFAULT_TERM_WINDOW_BYTES,
                    tx: viewer_tx,
                    last_ack_at: Instant::now(),
                },
            );
            gate.cv.notify_all();
            HydratedTerminalSession {
                summary: st.summary(),
                term_num,
                hydrate_mode,
                payload,
            }
        };

        if need_pty_resize
            && let Some(ctl) = ctl_opt {
                let _ = ctl.resize(new_c, new_r, 0, 0);
            }
        self.broadcast_metadata();
        Ok(hydrated)
    }

    /// Detaches `viewer_session_id` from `term_id` without interrupting the running process.
    pub fn detach_terminal(&self, viewer_session_id: &str, term_id: &str) -> Result<(), String> {
        if let Ok(map) = self.sessions.lock()
            && let Some(entry) = map.get(term_id)
                && let Ok(mut st) = entry.gate.state.lock() {
                    st.viewers.retain(|(vid, _), _| vid != viewer_session_id);
                    entry.gate.cv.notify_all();
                }
        self.broadcast_metadata();
        Ok(())
    }

    pub fn rename_terminal(
        &self,
        term_id: &str,
        custom_title: Option<String>,
    ) -> Result<Vec<RemoteTerminalSummary>, String> {
        let cleaned = custom_title
            .map(|t| t.trim().chars().take(64).collect::<String>())
            .filter(|t| !t.is_empty());
        let ctl_opt = {
            let map = self
                .sessions
                .lock()
                .map_err(|_| "pty lock poisoned".to_owned())?;
            let entry = map
                .get(term_id)
                .ok_or_else(|| format!("terminal session '{term_id}' not found"))?;
            if let Ok(mut st) = entry.gate.state.lock() {
                st.custom_title = cleaned.clone();
            }
            entry.ctl.clone()
        };
        if let (Some(ctl), Some(title)) = (ctl_opt, cleaned.as_deref()) {
            ctl.rename_session(title);
        }
        self.broadcast_metadata();
        Ok(self.list_terminals())
    }

    /// Explicitly terminates a PTY session's process tree and removes it from the pool.
    pub fn close_terminal(&self, term_id: &str, force_kill: bool) -> Result<(), String> {
        let removed = self
            .sessions
            .lock()
            .map_err(|_| "pty lock poisoned".to_owned())?
            .remove(term_id);
        if let Some(entry) = removed {
            if let Ok(mut st) = entry.gate.state.lock() {
                st.closed_by_user = true;
                st.viewers.clear();
            }
            entry.gate.cv.notify_all();
            if let Some(ctl) = entry.ctl {
                ctl.terminate(force_kill);
            }
        }
        self.broadcast_metadata();
        Ok(())
    }

    /// Terminates every active or tombstone PTY session (invoked on host emergency kill switch).
    pub fn close_all_terminals(&self, force_kill: bool) {
        let drained: Vec<ManagedPtyEntry> = self
            .sessions
            .lock()
            .map(|mut map| map.drain().map(|(_, v)| v).collect())
            .unwrap_or_default();
        for entry in drained {
            if let Ok(mut st) = entry.gate.state.lock() {
                st.closed_by_user = true;
                st.viewers.clear();
            }
            entry.gate.cv.notify_all();
            if let Some(ctl) = entry.ctl {
                ctl.terminate(force_kill);
            }
        }
        self.broadcast_metadata();
    }

    /// Reaps all non-persistent (`persistent == false`) terminal child processes while leaving
    /// persistent (`persistent == true`) `kuku-mux` sessions untouched.
    pub fn close_non_persistent_terminals(&self) {
        let to_close: Vec<String> = self
            .sessions
            .lock()
            .map(|map| {
                map.iter()
                    .filter(|(_, entry)| {
                        entry
                            .gate
                            .state
                            .lock()
                            .map(|st| !st.persistent)
                            .unwrap_or(false)
                    })
                    .map(|(tid, _)| tid.clone())
                    .collect()
            })
            .unwrap_or_default();
        for tid in to_close {
            let _ = self.close_terminal(&tid, true);
        }
    }

    /// Writes upstream stdin bytes from `OP_TERM_DATA` (`0x20`) into the session mapped to `(viewer, term_num)`.
    pub fn write_by_term_num(
        &self,
        viewer_session_id: &str,
        term_num: u16,
        data: &[u8],
    ) -> Result<(), String> {
        let ctl = self.find_control_by_term_num(viewer_session_id, term_num, true)?;
        ctl.write_input(data)
    }

    /// Writes input directly by `term_id` (used by local MCP `kuku_terminal_write` or server-side tools).
    pub fn write_by_term_id(&self, term_id: &str, data: &[u8]) -> Result<(), String> {
        let ctl = {
            let map = self
                .sessions
                .lock()
                .map_err(|_| "pty lock poisoned".to_owned())?;
            let entry = map
                .get(term_id)
                .ok_or_else(|| format!("terminal '{term_id}' not found"))?;
            if let Ok(mut st) = entry.gate.state.lock() {
                if st.exited {
                    return Err("terminal process has already exited".to_owned());
                }
                st.bell_pending = false;
            }
            entry
                .ctl
                .clone()
                .ok_or_else(|| "terminal has already exited".to_owned())?
        };
        ctl.write_input(data)
    }

    /// Reads either incremental raw UTF-8 output since `since_offset` or a clean plain-text VT screen snapshot.
    pub fn read_by_term_id(
        &self,
        term_id: &str,
        screen_snapshot: bool,
        since_offset: Option<u64>,
    ) -> Result<(RemoteTerminalSummary, String, u64), String> {
        let gate = {
            let map = self
                .sessions
                .lock()
                .map_err(|_| "pty lock poisoned".to_owned())?;
            let entry = map
                .get(term_id)
                .ok_or_else(|| format!("terminal '{term_id}' not found"))?;
            Arc::clone(&entry.gate)
        };
        let mut st = gate
            .state
            .lock()
            .map_err(|_| "pty state lock poisoned".to_owned())?;
        st.bell_pending = false;
        let cur = st.current_offset;
        let text = if screen_snapshot {
            st.vt.render_plain_text(40)
        } else {
            let start = since_offset.unwrap_or(st.ring_start_offset).max(st.ring_start_offset);
            if start >= cur {
                String::new()
            } else {
                let skip = (start - st.ring_start_offset) as usize;
                let raw: Vec<u8> = st.raw_ring.iter().skip(skip).copied().collect();
                strip_ansi_for_incremental(&raw)
            }
        };
        Ok((st.summary(), text, cur))
    }

    pub fn resize_by_term_num(
        &self,
        viewer_session_id: &str,
        term_num: u16,
        cols: u16,
        rows: u16,
        px_w: u16,
        px_h: u16,
    ) -> Result<(), String> {
        let new_c = cols.clamp(10, 500);
        let new_r = rows.clamp(4, 240);
        let mut target_ctl = None;
        if let Ok(map) = self.sessions.lock() {
            let key = (viewer_session_id.to_owned(), term_num);
            for entry in map.values() {
                if let Ok(mut st) = entry.gate.state.lock()
                    && st.viewers.contains_key(&key)
                {
                    if !st.exited {
                        st.vt.resize(new_c, new_r);
                        target_ctl = entry.ctl.clone();
                    }
                    break;
                }
            }
        }
        if let Some(ctl) = target_ctl {
            ctl.resize(new_c, new_r, px_w, px_h)?;
        }
        Ok(())
    }

    /// Updates credit window for `(viewer_session_id, term_num)` (`OP_TERM_ACK = 0x22`) and wakes paused PTY reader.
    pub fn ack_by_term_num(
        &self,
        viewer_session_id: &str,
        term_num: u16,
        consumed_offset: u64,
        window_bytes: u32,
    ) {
        if let Ok(map) = self.sessions.lock() {
            let key = (viewer_session_id.to_owned(), term_num);
            for entry in map.values() {
                if let Ok(mut st) = entry.gate.state.lock()
                    && let Some(v) = st.viewers.get_mut(&key)
                {
                    v.consumed_offset = v.consumed_offset.max(consumed_offset);
                    if window_bytes >= 16 * 1024 {
                        v.window_bytes = window_bytes;
                    }
                    v.last_ack_at = Instant::now();
                    entry.gate.cv.notify_all();
                    break;
                }
            }
        }
    }

    /// Delivers an out-of-band priority signal (`OP_TERM_SIGNAL = 0x23`) even when the output window is full!
    pub fn signal_by_term_num(
        &self,
        viewer_session_id: &str,
        term_num: u16,
        sig: TermSignalCode,
    ) -> Result<(), String> {
        let ctl = self.find_control_by_term_num(viewer_session_id, term_num, false)?;
        ctl.send_signal(sig)
    }

    pub fn signal_by_term_id(&self, term_id: &str, sig: TermSignalCode) -> Result<(), String> {
        let ctl = {
            let map = self
                .sessions
                .lock()
                .map_err(|_| "pty lock poisoned".to_owned())?;
            let entry = map
                .get(term_id)
                .ok_or_else(|| format!("terminal '{term_id}' not found"))?;
            entry
                .ctl
                .clone()
                .ok_or_else(|| "terminal has already exited".to_owned())?
        };
        ctl.send_signal(sig)
    }

    fn find_control_by_term_num(
        &self,
        viewer_session_id: &str,
        term_num: u16,
        clear_bell: bool,
    ) -> Result<Arc<dyn NativePtyControl>, String> {
        let map = self
            .sessions
            .lock()
            .map_err(|_| "pty lock poisoned".to_owned())?;
        let key = (viewer_session_id.to_owned(), term_num);
        for entry in map.values() {
            if let Ok(mut st) = entry.gate.state.lock()
                && st.viewers.contains_key(&key)
            {
                if clear_bell {
                    st.bell_pending = false;
                }
                return entry
                    .ctl
                    .clone()
                    .ok_or_else(|| "terminal session has exited".to_owned());
            }
        }
        Err(format!("no attached terminal for term_num {term_num}"))
    }

    fn prune_excess_tombstones(&self) {
        let Ok(mut map) = self.sessions.lock() else {
            return;
        };
        let mut exited_list: Vec<(String, u64)> = map
            .iter()
            .filter_map(|(k, e)| {
                e.gate
                    .state
                    .lock()
                    .ok()
                    .filter(|s| s.exited)
                    .map(|s| (k.clone(), s.created_at_ms))
            })
            .collect();
        if exited_list.len() >= MAX_EXITED_TOMBSTONES {
            exited_list.sort_by_key(|(_, ts)| *ts);
            let remove_n = exited_list.len() + 1 - MAX_EXITED_TOMBSTONES;
            for (k, _) in exited_list.into_iter().take(remove_n) {
                map.remove(&k);
            }
        }
    }

    fn broadcast_metadata(&self) {
        let snapshot = self.list_terminals();
        let Ok(mut listeners) = self.global_listeners.lock() else {
            return;
        };
        listeners.retain(|_, tx| {
            tx.send(PtyOutboundEvent::MetadataChanged {
                sessions: snapshot.clone(),
            })
            .is_ok()
        });
    }
}

/// Strips CSI/OSC escape codes from raw incremental bytes while preserving UTF-8 & newlines.
pub fn strip_ansi_for_incremental(raw: &[u8]) -> String {
    let lossy = String::from_utf8_lossy(raw);
    let mut out = String::with_capacity(lossy.len());
    let mut chars = lossy.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    let _ = chars.next();
                    for nc in chars.by_ref() {
                        if ('@'..='~').contains(&nc) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    let _ = chars.next();
                    while let Some(nc) = chars.next() {
                        if nc == '\x07' {
                            break;
                        }
                        if nc == '\x1b' && chars.peek() == Some(&'\\') {
                            let _ = chars.next();
                            break;
                        }
                    }
                }
                Some(_) => {
                    let _ = chars.next();
                }
                None => {}
            }
        } else if c == '\r' {
            // Normalize CRLF -> LF
            if chars.peek() != Some(&'\n') {
                out.push('\n');
            }
        } else if !c.is_control() || c == '\n' || c == '\t' {
            out.push(c);
        }
    }
    out
}

/// Decodes raw stdout/stderr pipe bytes cleanly:
/// - Fast zero-loss UTF-8 path when `raw` is valid UTF-8;
/// - On Windows, line-by-line `CP_ACP` (`MultiByteToWideChar`) fallback for legacy native tools
///   (such as `ipconfig` / `ping` / `netstat` emitting GBK/CP936/CP1252) so mixed UTF-8 + legacy
///   native tool outputs never degrade into `U+FFFD` mojibake.
pub fn decode_pipe_bytes_smart(raw: &[u8]) -> String {
    if raw.is_empty() {
        return String::new();
    }
    if let Ok(valid) = std::str::from_utf8(raw) {
        return valid.to_owned();
    }
    #[cfg(target_os = "windows")]
    {
        platform_pty::decode_pipe_bytes_win_acp_fallback(raw)
    }
    #[cfg(not(target_os = "windows"))]
    {
        String::from_utf8_lossy(raw).into_owned()
    }
}

fn decode_xml_entities_once(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp_idx) = rest.find('&') {
        out.push_str(&rest[..amp_idx]);
        let after_amp = &rest[amp_idx + 1..];
        if let Some(semi_idx) = after_amp.find(';')
            && semi_idx <= 12
        {
            let ent = &after_amp[..semi_idx];
            let decoded_char = match ent {
                "lt" => Some('<'),
                "gt" => Some('>'),
                "amp" => Some('&'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
                }
                _ if ent.starts_with('#') => {
                    ent[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(ch) = decoded_char {
                out.push(ch);
                rest = &after_amp[semi_idx + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after_amp;
    }
    out.push_str(rest);
    out
}

fn parse_clixml_hex_escape(bytes: &[u8]) -> Option<u16> {
    if bytes.len() < 7
        || bytes[0] != b'_'
        || (bytes[1] != b'x' && bytes[1] != b'X')
        || bytes[6] != b'_'
    {
        return None;
    }
    let hex_str = std::str::from_utf8(&bytes[2..6]).ok()?;
    if !hex_str.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u16::from_str_radix(hex_str, 16).ok()
}

fn unescape_clixml_text(raw: &str) -> String {
    let xml_unescaped = decode_xml_entities_once(raw);
    let bytes = xml_unescaped.as_bytes();
    let mut decoded = String::with_capacity(xml_unescaped.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(code1) = parse_clixml_hex_escape(&bytes[i..]) {
            if (0xD800..=0xDBFF).contains(&code1)
                && let Some(code2) = parse_clixml_hex_escape(bytes.get(i + 7..).unwrap_or(&[]))
                && (0xDC00..=0xDFFF).contains(&code2)
            {
                let cp = 0x10000
                    + (((u32::from(code1) - 0xD800) << 10) | (u32::from(code2) - 0xDC00));
                if let Some(ch) = char::from_u32(cp) {
                    decoded.push(ch);
                    i += 14;
                    continue;
                }
            }
            if let Some(ch) = char::from_u32(u32::from(code1)) {
                decoded.push(ch);
                i += 7;
                continue;
            }
        }
        let Some(ch) = xml_unescaped[i..].chars().next() else {
            break;
        };
        decoded.push(ch);
        i += ch.len_utf8();
    }
    decoded.replace("\r\n", "\n")
}

fn extract_clixml_objs_errors_and_warnings(objs_xml: &str) -> String {
    let bytes = objs_xml.as_bytes();
    let mut out = String::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let Some(rel_lt) = objs_xml[pos..].find('<') else {
            break;
        };
        let tag_start = pos + rel_lt;
        let Some(rel_gt) = objs_xml[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + rel_gt;
        let tag_inner = &objs_xml[tag_start + 1..tag_end];
        let self_closing = tag_inner.trim_end().ends_with('/');

        // Strip `<Obj S="progress" ...>...</Obj>` subtrees completely (handling nested `<Obj>`).
        if (tag_inner == "Obj"
            || tag_inner
                .strip_prefix("Obj")
                .is_some_and(|r| r.starts_with(char::is_whitespace) || r.starts_with('/')))
            && !self_closing
        {
            let lower = tag_inner.to_ascii_lowercase();
            if lower.contains("s=\"progress\"") || lower.contains("s='progress'") {
                let mut depth = 1usize;
                let mut scan = tag_end + 1;
                while scan < bytes.len() && depth > 0 {
                    let Some(next_lt_rel) = objs_xml[scan..].find('<') else {
                        scan = bytes.len();
                        break;
                    };
                    let lt = scan + next_lt_rel;
                    let Some(next_gt_rel) = objs_xml[lt..].find('>') else {
                        scan = bytes.len();
                        break;
                    };
                    let gt = lt + next_gt_rel;
                    let inner = objs_xml[lt + 1..gt].trim();
                    if inner == "/Obj" || inner.starts_with("/Obj ") {
                        depth -= 1;
                    } else if (inner == "Obj"
                        || inner
                            .strip_prefix("Obj")
                            .is_some_and(|r| r.starts_with(char::is_whitespace)))
                        && !inner.ends_with('/')
                    {
                        depth += 1;
                    }
                    scan = gt + 1;
                }
                pos = scan;
                continue;
            }
        }

        // Also strip standalone `<PR ...>...</PR>` progress records if emitted outside `S="progress"`.
        if (tag_inner == "PR"
            || tag_inner
                .strip_prefix("PR")
                .is_some_and(|r| r.starts_with(char::is_whitespace)))
            && !self_closing
            && let Some(close_pr) = objs_xml[tag_end + 1..].find("</PR>")
        {
            pos = tag_end + 1 + close_pr + "</PR>".len();
            continue;
        }

        // Extract `<S S="Error">...</S>` and `<S S="Warning">...</S>`.
        if tag_inner
            .strip_prefix('S')
            .is_some_and(|r| r.starts_with(char::is_whitespace))
            && !self_closing
        {
            let lower = tag_inner.to_ascii_lowercase();
            let is_err_or_warn = lower.contains("s=\"error\"")
                || lower.contains("s='error'")
                || lower.contains("s=\"warning\"")
                || lower.contains("s='warning'");
            let content_start = tag_end + 1;
            if let Some(close_s_rel) = objs_xml[content_start..].find("</S>") {
                let content_end = content_start + close_s_rel;
                if is_err_or_warn {
                    let text = unescape_clixml_text(&objs_xml[content_start..content_end]);
                    out.push_str(&text);
                }
                pos = content_end + "</S>".len();
                continue;
            }
        }

        pos = tag_end + 1;
    }
    out
}

/// Sanitizes PowerShell `#< CLIXML` serialized stderr records (`P1-5`):
/// - Strips `<Obj S="progress">...</Obj>` / `<PR>` progress records completely;
/// - Extracts `<S S="Error">...</S>` and `<S S="Warning">...</S>` text (unescaping `_x000D__x000A_`
///   and XML entities `&lt;` / `&gt;` / `&amp;` / `&quot;` / `&apos;`);
/// - Preserves all normal non-CLIXML stderr lines (e.g. `git push`, `cargo`, `curl` output) verbatim.
pub fn strip_powershell_clixml(stderr: &str) -> String {
    if !stderr.contains("#< CLIXML") {
        return stderr.to_owned();
    }
    let mut out = String::with_capacity(stderr.len());
    let mut pos = 0usize;
    while pos < stderr.len() {
        let Some(rel_marker) = stderr[pos..].find("#< CLIXML") else {
            out.push_str(&stderr[pos..]);
            break;
        };
        let marker_idx = pos + rel_marker;
        out.push_str(&stderr[pos..marker_idx]);
        let mut cursor = marker_idx + "#< CLIXML".len();
        while cursor < stderr.len() && matches!(stderr.as_bytes()[cursor], b' ' | b'\t') {
            cursor += 1;
        }
        if stderr[cursor..].starts_with("\r\n") {
            cursor += 2;
        } else if stderr[cursor..].starts_with('\n') {
            cursor += 1;
        }
        let mut ws_cursor = cursor;
        while ws_cursor < stderr.len() && matches!(stderr.as_bytes()[ws_cursor], b' ' | b'\t') {
            ws_cursor += 1;
        }
        if stderr[ws_cursor..].starts_with("<Objs") {
            let (objs_slice, mut after_objs) = match stderr[ws_cursor..].find("</Objs>") {
                Some(close_rel) => {
                    let end = ws_cursor + close_rel + "</Objs>".len();
                    (&stderr[ws_cursor..end], end)
                }
                None => (&stderr[ws_cursor..], stderr.len()),
            };
            let extracted = extract_clixml_objs_errors_and_warnings(objs_slice);
            if extracted.is_empty() || extracted.ends_with('\n') {
                if stderr[after_objs..].starts_with("\r\n") {
                    after_objs += 2;
                } else if stderr[after_objs..].starts_with('\n') {
                    after_objs += 1;
                }
            }
            out.push_str(&extracted);
            pos = after_objs;
        } else {
            pos = cursor;
        }
    }
    out
}

/// Normalizes a cross-platform `cwd` path string (`~` / `~/...`, `%USERPROFILE%\...` / `%VAR%`,
/// and MSYS/URL-style `/C:/Users/...` -> `C:\Users\...` on Windows or `C:/Users/...`).
pub fn normalize_exec_cwd_string(raw_cwd: &str, home_dir: &Path, target_windows: bool) -> String {
    let trimmed = raw_cwd.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    // 1. Expand `%VAR%` environment placeholders (e.g. `%USERPROFILE%\Desktop`, `%TEMP%`).
    let mut expanded = String::with_capacity(trimmed.len());
    let mut rest = trimmed;
    while let Some(p1) = rest.find('%') {
        expanded.push_str(&rest[..p1]);
        let after_p1 = &rest[p1 + 1..];
        if let Some(p2) = after_p1.find('%')
            && (1..=64).contains(&p2)
            && after_p1[..p2]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            let var_name = &after_p1[..p2];
            let resolved_val = std::env::var(var_name)
                .ok()
                .or_else(|| {
                    std::env::vars()
                        .find(|(k, _)| k.eq_ignore_ascii_case(var_name))
                        .map(|(_, v)| v)
                })
                .or_else(|| {
                    if var_name.eq_ignore_ascii_case("USERPROFILE")
                        || var_name.eq_ignore_ascii_case("HOME")
                    {
                        Some(home_dir.to_string_lossy().into_owned())
                    } else {
                        None
                    }
                });
            if let Some(val) = resolved_val {
                expanded.push_str(&val);
                rest = &after_p1[p2 + 1..];
                continue;
            }
        }
        expanded.push('%');
        rest = after_p1;
    }
    expanded.push_str(rest);

    // 2. Expand leading `~` or `~/...` / `~\...`
    let tilde_expanded = if expanded == "~" {
        home_dir.to_string_lossy().into_owned()
    } else if let Some(sub) = expanded
        .strip_prefix("~/")
        .or_else(|| expanded.strip_prefix("~\\"))
    {
        home_dir.join(sub).to_string_lossy().into_owned()
    } else {
        expanded
    };

    // 3. Normalize `/C:/Users/...` or `\C:\Users\...` drive-prefixed paths
    let bytes = tilde_expanded.as_bytes();
    let drive_stripped = if bytes.len() >= 3
        && (bytes[0] == b'/' || bytes[0] == b'\\')
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
        && (bytes.len() == 3 || bytes[3] == b'/' || bytes[3] == b'\\')
    {
        tilde_expanded[1..].to_owned()
    } else {
        tilde_expanded
    };

    let dbytes = drive_stripped.as_bytes();
    let has_win_drive = dbytes.len() >= 2 && dbytes[0].is_ascii_alphabetic() && dbytes[1] == b':';
    if target_windows || has_win_drive {
        let mut win_norm = drive_stripped.replace('/', "\\");
        if win_norm.len() == 2 && has_win_drive {
            win_norm.push('\\');
        }
        win_norm
    } else {
        drive_stripped
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
fn resolve_and_validate_exec_cwd(raw_cwd: Option<&str>, default_home: &Path) -> Result<PathBuf, String> {
    let Some(raw) = raw_cwd.map(str::trim).filter(|s| !s.is_empty()) else {
        if default_home.is_dir() {
            return Ok(default_home.to_path_buf());
        }
        return Ok(std::env::temp_dir());
    };
    let normalized = normalize_exec_cwd_string(raw, default_home, cfg!(target_os = "windows"));
    let resolved = PathBuf::from(&normalized);
    if !resolved.is_dir() {
        return Err(format!(
            "INVALID_ARGUMENT: working directory '{}' does not exist or is not a directory",
            raw
        ));
    }
    Ok(resolved)
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
fn is_dangerous_extra_env_key(key: &str) -> bool {
    let clean = key.trim();
    clean.eq_ignore_ascii_case("LD_PRELOAD")
        || clean.eq_ignore_ascii_case("LD_LIBRARY_PATH")
        || clean.eq_ignore_ascii_case("LD_AUDIT")
        || clean.eq_ignore_ascii_case("DYLD_INSERT_LIBRARIES")
        || clean.eq_ignore_ascii_case("DYLD_LIBRARY_PATH")
        || clean.eq_ignore_ascii_case("DYLD_FRAMEWORK_PATH")
        || clean.eq_ignore_ascii_case("BASH_ENV")
        || clean.eq_ignore_ascii_case("ENV")
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
fn validate_extra_env_no_nul(extra_env: &HashMap<String, String>) -> Result<(), String> {
    for (k, v) in extra_env {
        if k.contains('\0') || v.contains('\0') {
            return Err(
                "INVALID_ARGUMENT: environment variable keys and values must not contain NUL bytes"
                    .to_owned(),
            );
        }
    }
    Ok(())
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
fn is_direct_exec_mode(args: &[String], shell_hint: Option<&str>) -> bool {
    !args.is_empty()
        || shell_hint
            .map(str::trim)
            .is_some_and(|s| s.eq_ignore_ascii_case("none") || s.eq_ignore_ascii_case("direct"))
}

/// Executes a stateless login-shell command (`ExecCommand` / `kuku_exec_command`, `docs/11` §6.1.4).
pub async fn exec_login_shell_command(
    command: &str,
    shell_hint: Option<&str>,
    cwd: Option<&str>,
    extra_env: &HashMap<String, String>,
    timeout_ms: Option<u64>,
    max_output_bytes: Option<u32>,
) -> Result<ExecCommandOutcome, String> {
    exec_login_shell_command_ext(
        command,
        &[],
        None,
        shell_hint,
        cwd,
        extra_env,
        timeout_ms,
        max_output_bytes,
    )
    .await
}

/// Extended stateless command executor supporting direct-argv (`args` / `shell = "none" | "direct"`),
/// piped `stdin_data` with automatic EOF close, strict `cwd` validation, partial `stdout`/`stderr`
/// retention on timeout, Win32 JobObject tree kill, and PowerShell `#< CLIXML` sanitization (`P1-5`).
#[allow(clippy::too_many_arguments)]
pub async fn exec_login_shell_command_ext(
    command: &str,
    args: &[String],
    stdin_data: Option<&str>,
    shell_hint: Option<&str>,
    cwd: Option<&str>,
    extra_env: &HashMap<String, String>,
    timeout_ms: Option<u64>,
    max_output_bytes: Option<u32>,
) -> Result<ExecCommandOutcome, String> {
    #[cfg(any(target_os = "android", target_os = "ios", target_env = "ohos"))]
    {
        let _ = (
            command,
            args,
            stdin_data,
            shell_hint,
            cwd,
            extra_env,
            timeout_ms,
            max_output_bytes,
        );
        Err("PLATFORM_CAP_UNSUPPORTED: host shell execution unavailable on mobile OS".into())
    }

    #[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        if command.contains('\0') {
            return Err("INVALID_ARGUMENT: command must not contain NUL bytes".to_owned());
        }
        if args.iter().any(|a| a.contains('\0')) {
            return Err("INVALID_ARGUMENT: command arguments must not contain NUL bytes".to_owned());
        }
        if shell_hint.is_some_and(|s| s.contains('\0')) || cwd.is_some_and(|c| c.contains('\0')) {
            return Err("INVALID_ARGUMENT: shell and cwd must not contain NUL bytes".to_owned());
        }
        validate_extra_env_no_nul(extra_env)?;

        let trimmed = command.trim();
        if trimmed.is_empty() {
            return Err("INVALID_ARGUMENT: command must not be empty".to_owned());
        }
        let dur = Duration::from_millis(
            timeout_ms
                .unwrap_or(DEFAULT_EXEC_TIMEOUT_MS)
                .clamp(200, MAX_EXEC_TIMEOUT_MS),
        );
        let cap = (max_output_bytes
            .map(|v| v as usize)
            .unwrap_or(DEFAULT_EXEC_MAX_BYTES))
        .clamp(4096, 2 * 1024 * 1024);

        let mut cmd =
            build_stateless_login_command(trimmed, args, shell_hint, cwd, extra_env)?;
        if stdin_data.is_some() {
            cmd.stdin(std::process::Stdio::piped());
        } else {
            cmd.stdin(std::process::Stdio::null());
        }
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());

        #[cfg(unix)]
        unsafe {
            cmd.pre_exec(|| {
                let _ = libc::setsid();
                Ok(())
            });
        }

        let t0 = Instant::now();
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to spawn command: {e}"))?;
        #[cfg(unix)]
        let child_pid = child.id();
        #[cfg(target_os = "windows")]
        let mut win_job_guard = platform_pty::StatelessProcessJobGuard::attach(&child);

        let stdin_fut = if let Some(s) = stdin_data
            && let Some(mut child_in) = child.stdin.take()
        {
            let stdin_bytes = s.as_bytes().to_vec();
            Some(tokio::spawn(async move {
                if !stdin_bytes.is_empty() {
                    let _ = child_in.write_all(&stdin_bytes).await;
                }
                let _ = child_in.flush().await;
                drop(child_in);
            }))
        } else {
            None
        };

        let out_pipe = child.stdout.take();
        let err_pipe = child.stderr.take();

        let stdout_acc = Arc::new(Mutex::new((Vec::new(), false)));
        let stderr_acc = Arc::new(Mutex::new((Vec::new(), false)));

        let out_acc_task = Arc::clone(&stdout_acc);
        let mut stdout_fut = tokio::spawn(async move {
            if let Some(mut p) = out_pipe {
                let mut tmp = [0u8; 8192];
                while let Ok(n) = p.read(&mut tmp).await {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut guard) = out_acc_task.lock() {
                        let (ref mut buf, ref mut truncated) = *guard;
                        if buf.len() < cap {
                            let rem = cap - buf.len();
                            let take = rem.min(n);
                            buf.extend_from_slice(&tmp[..take]);
                            if take < n {
                                *truncated = true;
                            }
                        } else {
                            *truncated = true;
                        }
                    }
                }
            }
        });

        let err_acc_task = Arc::clone(&stderr_acc);
        let mut stderr_fut = tokio::spawn(async move {
            if let Some(mut p) = err_pipe {
                let mut tmp = [0u8; 8192];
                while let Ok(n) = p.read(&mut tmp).await {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut guard) = err_acc_task.lock() {
                        let (ref mut buf, ref mut truncated) = *guard;
                        if buf.len() < cap {
                            let rem = cap - buf.len();
                            let take = rem.min(n);
                            buf.extend_from_slice(&tmp[..take]);
                            if take < n {
                                *truncated = true;
                            }
                        } else {
                            *truncated = true;
                        }
                    }
                }
            }
        });

        let wait_res = tokio::time::timeout(dur, child.wait()).await;
        if let Some(h) = stdin_fut {
            h.abort();
        }
        let (exit_code, timed_out) = match wait_res {
            Ok(Ok(status)) => (status.code(), false),
            Ok(Err(e)) => {
                stdout_fut.abort();
                stderr_fut.abort();
                return Err(format!("wait error: {e}"));
            }
            Err(_) => {
                #[cfg(unix)]
                if let Some(pid) = child_pid {
                    unsafe {
                        let _ = libc::kill(-(pid as i32), libc::SIGKILL);
                    }
                }
                #[cfg(target_os = "windows")]
                {
                    win_job_guard.terminate_tree_now();
                }
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
                (None, true)
            }
        };

        if tokio::time::timeout(Duration::from_millis(500), async {
            let _ = tokio::join!(&mut stdout_fut, &mut stderr_fut);
        })
        .await
        .is_err()
        {
            stdout_fut.abort();
            stderr_fut.abort();
        }

        let (raw_out, out_trunc) = stdout_acc
            .lock()
            .map(|mut g| (std::mem::take(&mut g.0), g.1))
            .unwrap_or_default();
        let (raw_err, err_trunc) = stderr_acc
            .lock()
            .map(|mut g| (std::mem::take(&mut g.0), g.1))
            .unwrap_or_default();

        let stdout = decode_pipe_bytes_smart(&raw_out);
        let stderr = strip_powershell_clixml(&decode_pipe_bytes_smart(&raw_err));

        Ok(ExecCommandOutcome {
            exit_code,
            timed_out,
            stdout,
            stderr,
            truncated: out_trunc || err_trunc,
            duration_ms: t0.elapsed().as_millis() as u64,
        })
    }
}

/// Samples lightweight OS resource metrics (`CPU`, `RAM`, `Disk`, `NIC Rate`, `Uptime`) for server cards & MCP `kuku_system_state`.
pub fn collect_host_system_telemetry(active_terminals: u32, screen_locked: bool) -> RemoteSystemTelemetry {
    let os_name = detect_os_pretty_name();
    let arch = std::env::consts::ARCH.to_owned();
    let hostname = detect_hostname();
    let cpu_cores = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(1);
    let (uptime_secs, cpu_usage_pct, mem_total_bytes, mem_used_bytes) = sample_os_mem_and_load(cpu_cores);
    let (disk_total_bytes, disk_free_bytes, disk_label) = sample_root_disk_space();
    let (net_rx_bps, net_tx_bps) = sample_nic_rates_bps();

    RemoteSystemTelemetry {
        os_name,
        arch,
        hostname,
        uptime_secs,
        cpu_cores,
        cpu_usage_pct,
        mem_total_bytes,
        mem_used_bytes,
        disk_total_bytes,
        disk_free_bytes,
        active_terminals,
        screen_locked,
        net_rx_bps,
        net_tx_bps,
        disk_label,
    }
}

fn detect_hostname() -> String {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
        if rc == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            if let Ok(s) = std::str::from_utf8(&buf[..end]) {
                let t = s.trim();
                if !t.is_empty() {
                    return t.to_owned();
                }
            }
        }
    }
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "kuku-host".to_owned())
}

fn detect_os_pretty_name() -> String {
    #[cfg(target_env = "ohos")]
    {
        return "HarmonyOS".to_owned();
    }
    #[cfg(all(target_os = "linux", not(target_env = "ohos")))]
    {
        if let Ok(raw) = std::fs::read_to_string("/etc/os-release") {
            for line in raw.lines() {
                if let Some(val) = line.strip_prefix("PRETTY_NAME=") {
                    let clean = val.trim().trim_matches('"');
                    if !clean.is_empty() {
                        return clean.to_owned();
                    }
                }
            }
        }
        "Linux".to_owned()
    }
    #[cfg(target_os = "macos")]
    {
        let mut buf = [0u8; 64];
        let mut len = buf.len();
        let name = c"kern.osproductversion";
        let ver_opt = unsafe {
            if libc::sysctlbyname(
                name.as_ptr(),
                buf.as_mut_ptr() as *mut libc::c_void,
                &mut len,
                std::ptr::null_mut(),
                0,
            ) == 0
                && len > 0
            {
                let end = buf[..len].iter().position(|&b| b == 0).unwrap_or(len);
                std::str::from_utf8(&buf[..end]).ok().map(|s| s.trim().to_owned())
            } else {
                None
            }
        };
        if let Some(v) = ver_opt.filter(|s| !s.is_empty()) {
            format!("macOS {v}")
        } else {
            "macOS".to_owned()
        }
    }
    #[cfg(target_os = "windows")]
    {
        detect_windows_pretty_name()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        std::env::consts::OS.to_owned()
    }
}

fn sample_os_mem_and_load(cpu_cores: u32) -> (u64, f32, u64, u64) {
    #[cfg(target_os = "linux")]
    {
        let uptime = std::fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
            .map(|v| v as u64)
            .unwrap_or(0);
        let load1 = std::fs::read_to_string("/proc/loadavg")
            .ok()
            .and_then(|s| s.split_whitespace().next()?.parse::<f32>().ok())
            .unwrap_or(0.0);
        let cpu_pct = ((load1 / (cpu_cores.max(1) as f32)) * 100.0).clamp(0.0, 100.0);

        let mut mem_total_kb = 0u64;
        let mut mem_avail_kb = 0u64;
        if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
            for line in meminfo.lines() {
                if let Some(rest) = line.strip_prefix("MemTotal:") {
                    mem_total_kb = rest
                        .split_whitespace()
                        .next()
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0);
                } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                    mem_avail_kb = rest
                        .split_whitespace()
                        .next()
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0);
                }
            }
        }
        let total = mem_total_kb * 1024;
        let used = total.saturating_sub(mem_avail_kb * 1024);
        (uptime, cpu_pct, total, used)
    }
    #[cfg(target_os = "macos")]
    {
        let mut load = [0f64; 3];
        let n = unsafe { libc::getloadavg(load.as_mut_ptr(), 3) };
        let cpu_pct = if n > 0 {
            (((load[0] as f32) / (cpu_cores.max(1) as f32)) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        let mut memsize: u64 = 0;
        let mut len = std::mem::size_of::<u64>();
        let name = b"hw.memsize\0";
        unsafe {
            let _ = libc::sysctlbyname(
                name.as_ptr() as *const libc::c_char,
                &mut memsize as *mut u64 as *mut libc::c_void,
                &mut len,
                std::ptr::null_mut(),
                0,
            );
        }
        let mut boottime = libc::timeval {
            tv_sec: 0,
            tv_usec: 0,
        };
        let mut bt_len = std::mem::size_of::<libc::timeval>();
        let bt_name = b"kern.boottime\0";
        let uptime = unsafe {
            if libc::sysctlbyname(
                bt_name.as_ptr() as *const libc::c_char,
                &mut boottime as *mut libc::timeval as *mut libc::c_void,
                &mut bt_len,
                std::ptr::null_mut(),
                0,
            ) == 0
                && boottime.tv_sec > 0
            {
                (now_ms() / 1000).saturating_sub(boottime.tv_sec as u64)
            } else {
                0
            }
        };
        let used_mem = sample_macos_used_memory(memsize);
        (uptime, cpu_pct, memsize, used_mem)
    }
    #[cfg(target_os = "windows")]
    {
        let _ = cpu_cores;
        #[repr(C)]
        struct MemoryStatusEx {
            dw_length: u32,
            dw_memory_load: u32,
            ull_total_phys: u64,
            ull_avail_phys: u64,
            ull_total_page_file: u64,
            ull_avail_page_file: u64,
            ull_total_virtual: u64,
            ull_avail_virtual: u64,
            ull_avail_extended_virtual: u64,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
            fn GetTickCount64() -> u64;
        }
        let uptime = unsafe { GetTickCount64() / 1000 };
        let cpu_pct = sample_windows_cpu_pct();
        let mut st = MemoryStatusEx {
            dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
            dw_memory_load: 0,
            ull_total_phys: 0,
            ull_avail_phys: 0,
            ull_total_page_file: 0,
            ull_avail_page_file: 0,
            ull_total_virtual: 0,
            ull_avail_virtual: 0,
            ull_avail_extended_virtual: 0,
        };
        if unsafe { GlobalMemoryStatusEx(&mut st) } != 0 {
            let used_phys = st.ull_total_phys.saturating_sub(st.ull_avail_phys);
            (uptime, cpu_pct, st.ull_total_phys, used_phys)
        } else {
            (uptime, cpu_pct, 0, 0)
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = cpu_cores;
        (0, 0.0, 0, 0)
    }
}

fn sample_root_disk_space() -> (u64, u64, Option<String>) {
    #[cfg(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))))]
    {
        unsafe {
            let mut st: libc::statvfs = std::mem::zeroed();
            if libc::statvfs(c"/".as_ptr(), &mut st) == 0 {
                #[allow(clippy::unnecessary_cast)]
                let frsize = if st.f_frsize > 0 {
                    st.f_frsize as u64
                } else {
                    st.f_bsize as u64
                };
                #[allow(clippy::unnecessary_cast)]
                let total = (st.f_blocks as u64).saturating_mul(frsize);
                #[allow(clippy::unnecessary_cast)]
                let free = (st.f_bavail as u64).saturating_mul(frsize);
                return (total, free, Some("/".to_owned()));
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetDiskFreeSpaceExW(
                lp_directory_name: *const u16,
                lp_free_bytes_available_to_caller: *mut u64,
                lp_total_number_of_bytes: *mut u64,
                lp_total_number_of_free_bytes: *mut u64,
            ) -> i32;
        }
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_owned());
        let root_w: Vec<u16> = format!("{drive}\\")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut avail = 0u64;
        let mut total = 0u64;
        let mut free_total = 0u64;
        if unsafe { GetDiskFreeSpaceExW(root_w.as_ptr(), &mut avail, &mut total, &mut free_total) }
            != 0
        {
            return (total, avail, Some(drive));
        }
    }
    (0, 0, None)
}

#[cfg(any(
    target_os = "macos",
    all(
        test,
        unix,
        not(any(target_os = "android", target_os = "ios", target_env = "ohos"))
    )
))]
fn compute_macos_memory_used_bytes(
    internal_pages: u64,
    purgeable_pages: u64,
    wired_pages: u64,
    compressor_pages: u64,
    page_size: u64,
    total_bytes: u64,
) -> u64 {
    if total_bytes == 0 || page_size == 0 {
        return 0;
    }
    // Match macOS Activity Monitor ("Memory Used = App Memory (internal - purgeable) + Wired + Compressed"),
    // deliberately excluding `external_page_count` (Cached Files / reclaimable file-backed cache).
    let app_pages = internal_pages.saturating_sub(purgeable_pages);
    let used_pages = app_pages
        .saturating_add(wired_pages)
        .saturating_add(compressor_pages);
    used_pages.saturating_mul(page_size).min(total_bytes)
}

#[cfg(target_os = "macos")]
fn sample_macos_used_memory(total_bytes: u64) -> u64 {
    if total_bytes == 0 {
        return 0;
    }
    #[repr(C)]
    #[derive(Default)]
    struct VmStatistics64Rev1 {
        free_count: u32,
        active_count: u32,
        inactive_count: u32,
        wire_count: u32,
        zero_fill_count: u64,
        reactivations: u64,
        pageins: u64,
        pageouts: u64,
        faults: u64,
        cow_faults: u64,
        lookups: u64,
        hits: u64,
        purges: u64,
        purgeable_count: u32,
        speculative_count: u32,
        decompressions: u64,
        compressions: u64,
        swapins: u64,
        swapouts: u64,
        compressor_page_count: u32,
        throttled_count: u32,
        external_page_count: u32,
        internal_page_count: u32,
        total_uncompressed_pages_in_compressor: u64,
    }
    const _: () = assert!(std::mem::size_of::<VmStatistics64Rev1>() == 152);
    const HOST_VM_INFO64: i32 = 4;
    const KERN_SUCCESS: i32 = 0;

    unsafe extern "C" {
        fn mach_host_self() -> u32;
        fn host_statistics64(
            host_priv: u32,
            flavor: i32,
            host_info64_out: *mut VmStatistics64Rev1,
            host_info64_out_cnt: *mut u32,
        ) -> i32;
        fn host_page_size(host: u32, page_size: *mut usize) -> i32;
    }

    unsafe fn read_sysctl_u64(key: &std::ffi::CStr) -> Option<u64> {
        let mut val32: u32 = 0;
        let mut val64: u64 = 0;
        let mut len = std::mem::size_of::<u64>();
        let rc = unsafe {
            libc::sysctlbyname(
                key.as_ptr(),
                &mut val64 as *mut u64 as *mut libc::c_void,
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc == 0 {
            if len == std::mem::size_of::<u32>() {
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        &val64 as *const u64 as *const u8,
                        &mut val32 as *mut u32 as *mut u8,
                        4,
                    );
                }
                return Some(val32 as u64);
            }
            return Some(val64);
        }
        None
    }

    let mut page_size_usize: usize = 0;
    let host = unsafe { mach_host_self() };
    let page_size = if unsafe { host_page_size(host, &mut page_size_usize) } == KERN_SUCCESS
        && page_size_usize > 0
    {
        page_size_usize as u64
    } else {
        unsafe { read_sysctl_u64(c"hw.pagesize") }.unwrap_or(16384)
    };

    let mut vm_stat = VmStatistics64Rev1::default();
    let mut count =
        (std::mem::size_of::<VmStatistics64Rev1>() / std::mem::size_of::<u32>()) as u32;
    let kr = unsafe { host_statistics64(host, HOST_VM_INFO64, &mut vm_stat, &mut count) };
    if kr == KERN_SUCCESS {
        return compute_macos_memory_used_bytes(
            u64::from(vm_stat.internal_page_count),
            u64::from(vm_stat.purgeable_count),
            u64::from(vm_stat.wire_count),
            u64::from(vm_stat.compressor_page_count),
            page_size,
            total_bytes,
        );
    }

    let free_pages = unsafe { read_sysctl_u64(c"vm.page_free_count") }.unwrap_or(0);
    let spec_pages = unsafe { read_sysctl_u64(c"vm.page_speculative_count") }.unwrap_or(0);
    let reclaim_pages = unsafe { read_sysctl_u64(c"vm.page_purgeable_count") }.unwrap_or(0);
    let avail = free_pages
        .saturating_add(spec_pages)
        .saturating_add(reclaim_pages)
        .saturating_mul(page_size);
    if avail > 0 && avail < total_bytes {
        total_bytes.saturating_sub(avail)
    } else {
        total_bytes / 2
    }
}

#[cfg(target_os = "windows")]
fn detect_windows_pretty_name() -> String {
    #[repr(C)]
    struct OsVersionInfoExW {
        dw_os_version_info_size: u32,
        dw_major_version: u32,
        dw_minor_version: u32,
        dw_build_number: u32,
        dw_platform_id: u32,
        sz_csd_version: [u16; 128],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> *mut std::ffi::c_void;
        fn GetProcAddress(
            h_module: *mut std::ffi::c_void,
            lp_proc_name: *const i8,
        ) -> *const std::ffi::c_void;
    }
    let ntdll_w: [u16; 10] = [
        b'n' as u16,
        b't' as u16,
        b'd' as u16,
        b'l' as u16,
        b'l' as u16,
        b'.' as u16,
        b'd' as u16,
        b'l' as u16,
        b'l' as u16,
        0,
    ];
    unsafe {
        let hmod = GetModuleHandleW(ntdll_w.as_ptr());
        if !hmod.is_null() {
            let proc = GetProcAddress(hmod, c"RtlGetVersion".as_ptr());
            if !proc.is_null() {
                let rtl_get_ver: unsafe extern "system" fn(*mut OsVersionInfoExW) -> i32 =
                    std::mem::transmute(proc);
                let mut info: OsVersionInfoExW = std::mem::zeroed();
                info.dw_os_version_info_size = std::mem::size_of::<OsVersionInfoExW>() as u32;
                if rtl_get_ver(&mut info) == 0 {
                    if info.dw_build_number >= 26100 {
                        return "Windows 11 24H2".to_owned();
                    }
                    if info.dw_build_number >= 22631 {
                        return "Windows 11 23H2".to_owned();
                    }
                    if info.dw_build_number >= 22000 {
                        return "Windows 11".to_owned();
                    }
                    if info.dw_major_version >= 10 {
                        return "Windows 10".to_owned();
                    }
                }
            }
        }
    }
    "Windows".to_owned()
}

#[cfg(target_os = "windows")]
fn sample_windows_cpu_pct() -> f32 {
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    impl FileTime {
        fn to_u64(self) -> u64 {
            ((self.high as u64) << 32) | (self.low as u64)
        }
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemTimes(
            lp_idle_time: *mut FileTime,
            lp_kernel_time: *mut FileTime,
            lp_user_time: *mut FileTime,
        ) -> i32;
    }
    static PREV_CPU: std::sync::OnceLock<std::sync::Mutex<(u64, u64, f32)>> =
        std::sync::OnceLock::new();
    let mut idle = FileTime::default();
    let mut kernel = FileTime::default();
    let mut user = FileTime::default();
    if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
        return 0.0;
    }
    let idle_ticks = idle.to_u64();
    let total_ticks = kernel.to_u64().saturating_add(user.to_u64());
    let lock = PREV_CPU.get_or_init(|| std::sync::Mutex::new((idle_ticks, total_ticks, 0.0)));
    if let Ok(mut g) = lock.lock() {
        let d_total = total_ticks.saturating_sub(g.1);
        let d_idle = idle_ticks.saturating_sub(g.0);
        if d_total > 50_000 {
            let busy = d_total.saturating_sub(d_idle);
            let pct = ((busy as f64 / d_total as f64) * 100.0) as f32;
            *g = (idle_ticks, total_ticks, pct.clamp(0.0, 100.0));
        }
        return g.2;
    }
    0.0
}

fn sample_raw_nic_octets() -> Option<(u64, u64)> {
    #[cfg(all(target_os = "linux", not(target_env = "ohos")))]
    {
        let raw = std::fs::read_to_string("/proc/net/dev").ok()?;
        let mut rx_sum = 0u64;
        let mut tx_sum = 0u64;
        for line in raw.lines().skip(2) {
            let (iface, rest) = line.split_once(':')?;
            let name = iface.trim();
            if name == "lo" || name.is_empty() {
                continue;
            }
            let mut cols = rest.split_whitespace();
            let rx = cols.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let tx = cols.nth(7).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            rx_sum = rx_sum.saturating_add(rx);
            tx_sum = tx_sum.saturating_add(tx);
        }
        Some((rx_sum, tx_sum))
    }
    #[cfg(target_os = "macos")]
    {
        unsafe {
            let mut addrs: *mut libc::ifaddrs = std::ptr::null_mut();
            if libc::getifaddrs(&mut addrs) != 0 || addrs.is_null() {
                return None;
            }
            let mut rx_sum = 0u64;
            let mut tx_sum = 0u64;
            let mut cur = addrs;
            while !cur.is_null() {
                let ifa = &*cur;
                if !ifa.ifa_addr.is_null()
                    && !ifa.ifa_data.is_null()
                    && (*ifa.ifa_addr).sa_family as i32 == libc::AF_LINK
                    && !ifa.ifa_name.is_null()
                {
                    let name = std::ffi::CStr::from_ptr(ifa.ifa_name).to_string_lossy();
                    if !name.starts_with("lo") {
                        let data = &*(ifa.ifa_data as *const libc::if_data);
                        rx_sum = rx_sum.saturating_add(data.ifi_ibytes as u64);
                        tx_sum = tx_sum.saturating_add(data.ifi_obytes as u64);
                    }
                }
                cur = ifa.ifa_next;
            }
            libc::freeifaddrs(addrs);
            Some((rx_sum, tx_sum))
        }
    }
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        struct MibIfRow {
            wsz_name: [u16; 256],
            dw_index: u32,
            dw_type: u32,
            dw_mtu: u32,
            dw_speed: u32,
            dw_phys_addr_len: u32,
            b_phys_addr: [u8; 8],
            dw_admin_status: u32,
            dw_oper_status: u32,
            dw_last_change: u32,
            dw_in_octets: u32,
            dw_in_ucast_pkts: u32,
            dw_in_nucast_pkts: u32,
            dw_in_discards: u32,
            dw_in_errors: u32,
            dw_in_unknown_protos: u32,
            dw_out_octets: u32,
            dw_out_ucast_pkts: u32,
            dw_out_nucast_pkts: u32,
            dw_out_discards: u32,
            dw_out_errors: u32,
            dw_out_qlen: u32,
            dw_descr_len: u32,
            b_descr: [u8; 256],
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut std::ffi::c_void;
            fn GetProcAddress(
                h_module: *mut std::ffi::c_void,
                lp_proc_name: *const i8,
            ) -> *const std::ffi::c_void;
        }
        type GetIfTableFn = unsafe extern "system" fn(*mut u8, *mut u32, i32) -> u32;
        static GET_IF_TABLE: std::sync::OnceLock<Option<GetIfTableFn>> =
            std::sync::OnceLock::new();
        let func = (*GET_IF_TABLE.get_or_init(|| unsafe {
            let dll: Vec<u16> = "iphlpapi.dll\0".encode_utf16().collect();
            let hmod = LoadLibraryW(dll.as_ptr());
            if hmod.is_null() {
                return None;
            }
            let p = GetProcAddress(hmod, c"GetIfTable".as_ptr());
            if p.is_null() {
                None
            } else {
                Some(std::mem::transmute::<*const std::ffi::c_void, GetIfTableFn>(p))
            }
        }))?;
        unsafe {
            let mut size: u32 = 0;
            let _ = func(std::ptr::null_mut(), &mut size, 0);
            if !(4..=4 * 1024 * 1024).contains(&size) {
                return None;
            }
            let mut buf = vec![0u8; size as usize];
            if func(buf.as_mut_ptr(), &mut size, 0) != 0 {
                return None;
            }
            let num_entries = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
            let row_size = std::mem::size_of::<MibIfRow>();
            let rows_offset = 4usize;
            let mut rx_sum = 0u64;
            let mut tx_sum = 0u64;
            for i in 0..num_entries {
                let off = rows_offset + i * row_size;
                if off + row_size > buf.len() {
                    break;
                }
                let row: MibIfRow =
                    std::ptr::read_unaligned(buf.as_ptr().add(off) as *const MibIfRow);
                if row.dw_type != 24 {
                    rx_sum = rx_sum.saturating_add(row.dw_in_octets as u64);
                    tx_sum = tx_sum.saturating_add(row.dw_out_octets as u64);
                }
            }
            Some((rx_sum, tx_sum))
        }
    }
    #[cfg(not(any(
        all(target_os = "linux", not(target_env = "ohos")),
        target_os = "macos",
        target_os = "windows"
    )))]
    {
        None
    }
}

struct NicRateSample {
    sampled_at: std::time::Instant,
    prev_rx: u64,
    prev_tx: u64,
    rx_bps: u64,
    tx_bps: u64,
}

fn sample_nic_rates_bps() -> (Option<u64>, Option<u64>) {
    static NIC_STATE: std::sync::OnceLock<std::sync::Mutex<NicRateSample>> =
        std::sync::OnceLock::new();
    let Some((rx_now, tx_now)) = sample_raw_nic_octets() else {
        return (None, None);
    };
    let now = std::time::Instant::now();
    let lock = NIC_STATE.get_or_init(|| {
        std::sync::Mutex::new(NicRateSample {
            sampled_at: now,
            prev_rx: rx_now,
            prev_tx: tx_now,
            rx_bps: 0,
            tx_bps: 0,
        })
    });
    if let Ok(mut g) = lock.lock() {
        let dt = now.duration_since(g.sampled_at).as_secs_f64();
        if dt >= 0.45 {
            let drx = rx_now.saturating_sub(g.prev_rx);
            let dtx = tx_now.saturating_sub(g.prev_tx);
            g.rx_bps = (drx as f64 / dt) as u64;
            g.tx_bps = (dtx as f64 / dt) as u64;
            g.sampled_at = now;
            g.prev_rx = rx_now;
            g.prev_tx = tx_now;
        }
        return (Some(g.rx_bps), Some(g.tx_bps));
    }
    (Some(0), Some(0))
}

// ============================================================================
// Platform-Specific Native PTY Implementation (Unix `openpty` vs Win32 `ConPTY`)
// ============================================================================

#[cfg(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))))]
mod platform_pty {
    use super::*;
    use std::ffi::CString;
    use std::fs::{File, OpenOptions};
    use std::io::{Read, Write};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::os::unix::io::{AsRawFd, FromRawFd, RawFd};
    use std::os::unix::process::CommandExt;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicI32, Ordering as AtomicOrdering};

    static PTSNAME_LOCK: Mutex<()> = Mutex::new(());
    static CACHED_MUX_BIN: OnceLock<Option<(PathBuf, String, Option<PathBuf>)>> = OnceLock::new();

    #[derive(Debug, Clone)]
    pub struct DiscoveredMuxSession {
        pub term_id: String,
        pub created_at_ms: u64,
        pub custom_title: Option<String>,
        pub pane_pid: u32,
        pub shell_name: String,
        pub fg_cmd: String,
        pub cwd: String,
        pub cols: u16,
        pub rows: u16,
    }

    #[derive(Debug, Clone)]
    struct MuxBinding {
        mux_bin: PathBuf,
        sock_path: PathBuf,
        conf_path: PathBuf,
        exit_path: PathBuf,
        term_id: String,
    }

    pub struct UnixPtyReader {
        master_read: File,
        child: std::process::Child,
        reaped: bool,
        cached_exit_code: Option<i32>,
        exit_path: Option<PathBuf>,
        conf_path: Option<PathBuf>,
    }

    impl UnixPtyReader {
        fn try_poll_child_exit(&mut self) -> bool {
            if self.reaped {
                return true;
            }
            if let Ok(Some(status)) = self.child.try_wait() {
                self.reaped = true;
                self.cached_exit_code = status.code();
                return true;
            }
            false
        }

        fn reap_child_bounded(&mut self, allow_sigkill: bool) -> Option<i32> {
            if self.reaped {
                return self.cached_exit_code;
            }
            for _ in 0..8 {
                if let Ok(Some(status)) = self.child.try_wait() {
                    self.reaped = true;
                    self.cached_exit_code = status.code();
                    return self.cached_exit_code;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            if allow_sigkill {
                let pid = self.child.id();
                if pid > 0 {
                    unsafe {
                        let _ = libc::kill(-(pid as i32), libc::SIGKILL);
                    }
                }
                let _ = self.child.kill();
            }
            if let Ok(status) = self.child.wait() {
                self.reaped = true;
                self.cached_exit_code = status.code();
            }
            self.cached_exit_code
        }
    }

    impl Drop for UnixPtyReader {
        fn drop(&mut self) {
            if !self.reaped {
                let _ = self.reap_child_bounded(true);
            }
        }
    }

    struct UnixPtyControl {
        master_fd: AtomicI32,
        writer: Mutex<Option<File>>,
        child_pid: u32,
        mux: Option<MuxBinding>,
    }

    impl Drop for UnixPtyControl {
        fn drop(&mut self) {
            let fd = self.master_fd.swap(-1, AtomicOrdering::SeqCst);
            if fd >= 0 {
                unsafe {
                    let _ = libc::close(fd);
                }
            }
        }
    }

    impl NativePtyControl for UnixPtyControl {
        fn write_input(&self, data: &[u8]) -> Result<(), String> {
            let mut guard = self
                .writer
                .lock()
                .map_err(|_| "pty writer lock poisoned".to_owned())?;
            let Some(ref mut w) = *guard else {
                return Err("pty session already closed".to_owned());
            };
            w.write_all(data)
                .and_then(|_| w.flush())
                .map_err(|e| format!("pty write error: {e}"))
        }

        fn resize(&self, cols: u16, rows: u16, px_w: u16, px_h: u16) -> Result<(), String> {
            let fd = self.master_fd.load(AtomicOrdering::Relaxed);
            if fd < 0 {
                return Err("pty master already closed".to_owned());
            }
            let ws = libc::winsize {
                ws_row: rows,
                ws_col: cols,
                ws_xpixel: px_w,
                ws_ypixel: px_h,
            };
            let rc = unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &ws) };
            if rc < 0 {
                return Err(format!(
                    "TIOCSWINSZ failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
            if let Some(ref mux) = self.mux {
                let _ = std::process::Command::new(&mux.mux_bin)
                    .arg("-S")
                    .arg(&mux.sock_path)
                    .args([
                        "resize-window",
                        "-t",
                        &format!("{}:0", mux.term_id),
                        "-x",
                        &cols.to_string(),
                        "-y",
                        &rows.to_string(),
                    ])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
            Ok(())
        }

        fn send_signal(&self, sig: TermSignalCode) -> Result<(), String> {
            if self.mux.is_some() {
                return match sig {
                    TermSignalCode::SigInt => self.write_input(&[0x03]),
                    TermSignalCode::SigTstp => self.write_input(&[0x1A]),
                    TermSignalCode::SigTerm | TermSignalCode::SigKill | TermSignalCode::SigHup => {
                        self.terminate(matches!(sig, TermSignalCode::SigKill));
                        Ok(())
                    }
                };
            }
            let signo = match sig {
                TermSignalCode::SigInt => libc::SIGINT,
                TermSignalCode::SigTerm => libc::SIGTERM,
                TermSignalCode::SigKill => libc::SIGKILL,
                TermSignalCode::SigTstp => libc::SIGTSTP,
                TermSignalCode::SigHup => libc::SIGHUP,
            };
            let fd = self.master_fd.load(AtomicOrdering::Relaxed);
            unsafe {
                if fd >= 0 {
                    let pgrp = libc::tcgetpgrp(fd);
                    if pgrp > 0 {
                        let _ = libc::kill(-pgrp, signo);
                        return Ok(());
                    }
                }
                if self.child_pid > 0 {
                    let _ = libc::kill(-(self.child_pid as i32), signo);
                }
            }
            Ok(())
        }

        fn rename_session(&self, title: &str) {
            if let Some(ref mux) = self.mux {
                let clean: String = title
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(64)
                    .collect();
                if !clean.is_empty() {
                    let _ = std::process::Command::new(&mux.mux_bin)
                        .arg("-S")
                        .arg(&mux.sock_path)
                        .args(["rename-window", "-t", &format!("{}:0", mux.term_id), &clean])
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .status();
                }
            }
        }

        fn terminate(&self, force_kill: bool) {
            if let Ok(mut w) = self.writer.lock() {
                let _ = w.take();
            }
            if let Some(ref mux) = self.mux {
                let _ = std::process::Command::new(&mux.mux_bin)
                    .arg("-S")
                    .arg(&mux.sock_path)
                    .args(["kill-session", "-t", &mux.term_id])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
                let _ = std::fs::remove_file(&mux.conf_path);
                let _ = std::fs::remove_file(&mux.exit_path);
            }
            let sig = if force_kill {
                libc::SIGKILL
            } else {
                libc::SIGHUP
            };
            let fd = self.master_fd.swap(-1, AtomicOrdering::SeqCst);
            unsafe {
                if fd >= 0 {
                    let pgrp = libc::tcgetpgrp(fd);
                    if pgrp > 0 {
                        let _ = libc::kill(-pgrp, sig);
                    }
                    let _ = libc::close(fd);
                }
                if self.child_pid > 0 {
                    let _ = libc::kill(-(self.child_pid as i32), sig);
                    let _ = libc::kill(self.child_pid as i32, libc::SIGKILL);
                }
            }
        }
    }

    fn probe_mux_binary_uncached() -> Option<(PathBuf, String, Option<PathBuf>)> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(custom) = std::env::var("KUKU_MUX_BIN") {
            let t = custom.trim();
            if !t.is_empty() {
                candidates.push(PathBuf::from(t));
            }
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(exe_dir) = exe.parent() {
                candidates.push(exe_dir.join("kuku-mux").join("kuku-mux"));
                candidates.push(exe_dir.join("kuku-mux"));
                if let Some(contents_dir) = exe_dir.parent() {
                    candidates.push(contents_dir.join("Helpers").join("kuku-mux").join("kuku-mux"));
                    candidates.push(contents_dir.join("Resources").join("kuku-mux").join("kuku-mux"));
                }
            }
        for sys in [
            "/usr/local/bin/kuku-mux",
            "/opt/homebrew/bin/tmux",
            "/usr/local/bin/tmux",
            "/usr/bin/tmux",
            "/bin/tmux",
        ] {
            candidates.push(PathBuf::from(sys));
        }
        for bin in candidates {
            if !bin.is_file() {
                continue;
            }
            let Ok(out) = std::process::Command::new(&bin)
                .arg("-V")
                .stdin(std::process::Stdio::null())
                .output()
            else {
                continue;
            };
            if !out.status.success() {
                continue;
            }
            let raw = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if raw.is_empty() {
                continue;
            }
            let ver_num = raw
                .split_whitespace()
                .nth(1)
                .unwrap_or(&raw)
                .trim()
                .to_owned();
            let display_ver = format!("kuku-mux {ver_num}");
            let bundled_terminfo = bin
                .parent()
                .map(|d| d.join("terminfo"))
                .filter(|p| p.is_dir())
                .or_else(|| {
                    bin.parent()
                        .and_then(|d| d.parent())
                        .map(|contents| contents.join("Resources").join("kuku-mux").join("terminfo"))
                        .filter(|p| p.is_dir())
                });
            return Some((bin, display_ver, bundled_terminfo));
        }
        None
    }

    pub fn probe_kuku_mux_binary() -> Option<(PathBuf, String, Option<PathBuf>)> {
        CACHED_MUX_BIN.get_or_init(probe_mux_binary_uncached).clone()
    }

    fn has_tmux_256color_terminfo(bundled_terminfo: Option<&Path>) -> bool {
        if let Some(dir) = bundled_terminfo
            && (dir.join("74").join("tmux-256color").is_file()
                || dir.join("t").join("tmux-256color").is_file())
            {
                return true;
            }
        for p in [
            "/usr/share/terminfo/74/tmux-256color",
            "/usr/share/terminfo/t/tmux-256color",
            "/lib/terminfo/t/tmux-256color",
            "/opt/homebrew/opt/ncurses/share/terminfo/74/tmux-256color",
        ] {
            if Path::new(p).is_file() {
                return true;
            }
        }
        false
    }

    fn shell_single_quote(raw: &str) -> String {
        format!("'{}'", raw.replace('\'', "'\"'\"'"))
    }

    pub fn write_mux_session_conf(
        conf_path: &Path,
        default_term: &str,
        shell_command: &str,
    ) -> Result<(), String> {
        let escaped_cmd = shell_command.replace('\\', "\\\\").replace('"', "\\\"");
        let content = format!(
            "set -g prefix C-]\n\
             unbind C-b\n\
             set -g status off\n\
             set -g set-titles on\n\
             set -g set-titles-string \"#{{window_name}}\"\n\
             set -g automatic-rename off\n\
             set -g allow-rename off\n\
             set -g default-command \"{escaped_cmd}\"\n\
             set -g default-terminal \"{default_term}\"\n\
             set -g window-size latest\n\
             set -g history-limit 50000\n\
             set -g destroy-unattached off\n\
             set -g remain-on-exit off\n\
             set -g escape-time 0\n\
             set -g bell-action any\n\
             set -g visual-bell off\n\
             set -g set-clipboard on\n\
             set -ga terminal-overrides \",*:Ms=\\\\E]52;%p1%s;%p2%s\\\\007\"\n\
             bind -Tcopy-mode WheelUpPane {{ select-pane; send -N1 -X scroll-up }}\n\
             bind -Tcopy-mode WheelDownPane {{ select-pane; send -N1 -X scroll-down }}\n\
             bind -Tcopy-mode-vi WheelUpPane {{ select-pane; send -N1 -X scroll-up }}\n\
             bind -Tcopy-mode-vi WheelDownPane {{ select-pane; send -N1 -X scroll-down }}\n"
        );
        if let Some(parent) = conf_path.parent() {
            let _ = std::fs::create_dir_all(parent);
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(conf_path)
            .map_err(|e| format!("unable to create mux config {}: {e}", conf_path.display()))?;
        f.write_all(content.as_bytes())
            .map_err(|e| format!("unable to write mux config: {e}"))
    }

    pub fn resolve_user_home_and_shell(shell_hint: Option<&str>) -> (PathBuf, PathBuf, String) {
        let mut pw_home: Option<PathBuf> = None;
        let mut pw_shell: Option<PathBuf> = None;
        let mut pw_user = std::env::var("USER")
            .or_else(|_| std::env::var("LOGNAME"))
            .unwrap_or_default();

        unsafe {
            let uid = libc::geteuid();
            let pwd = libc::getpwuid(uid);
            if !pwd.is_null() {
                if !(*pwd).pw_dir.is_null() {
                    let s = std::ffi::CStr::from_ptr((*pwd).pw_dir).to_string_lossy();
                    if !s.is_empty() {
                        pw_home = Some(PathBuf::from(s.into_owned()));
                    }
                }
                if !(*pwd).pw_shell.is_null() {
                    let s = std::ffi::CStr::from_ptr((*pwd).pw_shell).to_string_lossy();
                    if !s.is_empty() {
                        pw_shell = Some(PathBuf::from(s.into_owned()));
                    }
                }
                if pw_user.is_empty() && !(*pwd).pw_name.is_null() {
                    pw_user = std::ffi::CStr::from_ptr((*pwd).pw_name)
                        .to_string_lossy()
                        .into_owned();
                }
            }
        }

        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .or(pw_home)
            .unwrap_or_else(|| PathBuf::from("/tmp"));

        let resolve_candidate = |raw: &str| -> Option<PathBuf> {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            if trimmed.contains('/') {
                let p = PathBuf::from(trimmed);
                if p.is_file() {
                    return Some(p);
                }
            } else {
                for dir in ["/bin", "/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"] {
                    let p = Path::new(dir).join(trimmed);
                    if p.is_file() {
                        return Some(p);
                    }
                }
            }
            None
        };

        let shell = shell_hint
            .and_then(resolve_candidate)
            .or_else(|| std::env::var("SHELL").ok().and_then(|s| resolve_candidate(&s)))
            .or_else(|| pw_shell.filter(|p| p.is_file()))
            .or_else(|| {
                if cfg!(target_os = "macos") {
                    resolve_candidate("/bin/zsh")
                } else {
                    resolve_candidate("/bin/bash")
                }
            })
            .or_else(|| resolve_candidate("/bin/sh"))
            .unwrap_or_else(|| PathBuf::from("/bin/sh"));

        if pw_user.is_empty() {
            pw_user = "user".to_owned();
        }
        (home, shell, pw_user)
    }

    pub fn list_available_shells() -> (Vec<String>, String) {
        let (_, default_sh, _) = resolve_user_home_and_shell(None);
        let default_str = default_sh.to_string_lossy().into_owned();
        let mut shells = Vec::new();
        for cand in [
            default_str.as_str(),
            "/bin/zsh",
            "/bin/bash",
            "/opt/homebrew/bin/fish",
            "/usr/bin/fish",
            "/bin/sh",
        ] {
            if Path::new(cand).is_file() && !shells.iter().any(|s| s == cand) {
                shells.push(cand.to_owned());
            }
        }
        (shells, default_str)
    }

    /// Hydrates `$PATH` so GUI LaunchAgents / systemd daemons find `claude`, `codex`, `gemini`, `node`, `cargo`, Homebrew, etc.
    pub fn build_hydrated_path(home: &Path) -> String {
        let mut entries: Vec<PathBuf> = Vec::new();
        let candidates = [
            home.join(".local/bin"),
            home.join(".cargo/bin"),
            home.join(".bun/bin"),
            home.join(".npm-global/bin"),
            home.join(".volta/bin"),
            home.join(".fnm/current/bin"),
            home.join("Library/pnpm"),
            home.join(".local/share/pnpm"),
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/opt/homebrew/sbin"),
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/usr/local/sbin"),
            PathBuf::from("/usr/bin"),
            PathBuf::from("/bin"),
            PathBuf::from("/usr/sbin"),
            PathBuf::from("/sbin"),
        ];
        for c in candidates {
            if c.is_dir() && !entries.contains(&c) {
                entries.push(c);
            }
        }
        let nvm_versions = home.join(".nvm/versions/node");
        if let Ok(rd) = std::fs::read_dir(&nvm_versions) {
            let mut vers: Vec<PathBuf> = rd
                .filter_map(|e| e.ok().map(|d| d.path()))
                .filter(|p| p.join("bin").is_dir())
                .collect();
            vers.sort();
            if let Some(latest) = vers.pop() {
                entries.insert(0, latest.join("bin"));
            }
        }
        if let Ok(existing) = std::env::var("PATH") {
            for seg in existing.split(':').filter(|s| !s.is_empty()) {
                let p = PathBuf::from(seg);
                if !entries.contains(&p) {
                    entries.push(p);
                }
            }
        }
        entries
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(":")
    }

    pub fn ensure_utf8_locale() -> String {
        if let Ok(lang) = std::env::var("LANG") {
            let up = lang.to_ascii_uppercase();
            if up.contains("UTF-8") || up.contains("UTF8") {
                return lang;
            }
        }
        if cfg!(target_os = "macos") {
            "en_US.UTF-8".to_owned()
        } else {
            "C.UTF-8".to_owned()
        }
    }

    fn open_pty_pair(cols: u16, rows: u16) -> Result<(RawFd, RawFd), String> {
        let master_fd = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY) };
        if master_fd < 0 {
            return Err(format!(
                "posix_openpt failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        unsafe {
            let _ = libc::fcntl(master_fd, libc::F_SETFD, libc::FD_CLOEXEC);
            if libc::grantpt(master_fd) != 0 || libc::unlockpt(master_fd) != 0 {
                let err = std::io::Error::last_os_error();
                let _ = libc::close(master_fd);
                return Err(format!("grantpt/unlockpt failed: {err}"));
            }
        }

        let slave_cstr = {
            let _guard = PTSNAME_LOCK
                .lock()
                .map_err(|_| "ptsname lock poisoned".to_owned())?;
            let ptr = unsafe { libc::ptsname(master_fd) };
            if ptr.is_null() {
                unsafe {
                    let _ = libc::close(master_fd);
                }
                return Err("ptsname returned null".to_owned());
            }
            let cstr = unsafe { std::ffi::CStr::from_ptr(ptr) };
            CString::new(cstr.to_bytes()).map_err(|e| format!("invalid ptsname: {e}"))?
        };

        let slave_fd = unsafe { libc::open(slave_cstr.as_ptr(), libc::O_RDWR | libc::O_NOCTTY) };
        if slave_fd < 0 {
            let err = std::io::Error::last_os_error();
            unsafe {
                let _ = libc::close(master_fd);
            }
            return Err(format!("open slave pty failed: {err}"));
        }

        let ws = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        unsafe {
            let _ = libc::ioctl(master_fd, libc::TIOCSWINSZ, &ws);
        }
        Ok((master_fd, slave_fd))
    }

    unsafe fn harden_child_process_state(slave_fd: RawFd) -> std::io::Result<()> {
        unsafe {
            let _ = libc::umask(0o022);
            let mut rl: libc::rlimit = std::mem::zeroed();
            if libc::getrlimit(libc::RLIMIT_NOFILE, &mut rl) == 0 && rl.rlim_cur < rl.rlim_max {
                #[cfg(target_os = "macos")]
                let cap: libc::rlim_t = 10_240;
                #[cfg(not(target_os = "macos"))]
                let cap: libc::rlim_t = 65_536;
                let desired = if rl.rlim_max == libc::RLIM_INFINITY || rl.rlim_max > cap {
                    cap
                } else {
                    rl.rlim_max
                };
                if desired > rl.rlim_cur {
                    let updated = libc::rlimit {
                        rlim_cur: desired,
                        rlim_max: rl.rlim_max,
                    };
                    if libc::setrlimit(libc::RLIMIT_NOFILE, &updated) != 0 {
                        let fallback = libc::rlimit {
                            rlim_cur: 10_240.min(rl.rlim_max),
                            rlim_max: rl.rlim_max,
                        };
                        let _ = libc::setrlimit(libc::RLIMIT_NOFILE, &fallback);
                    }
                }
            }
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let _ = libc::ioctl(slave_fd, libc::TIOCSCTTY as _, 0);
            if libc::dup2(slave_fd, libc::STDIN_FILENO) < 0
                || libc::dup2(slave_fd, libc::STDOUT_FILENO) < 0
                || libc::dup2(slave_fd, libc::STDERR_FILENO) < 0
            {
                return Err(std::io::Error::last_os_error());
            }
            if slave_fd > 2 {
                let _ = libc::close(slave_fd);
            }
            Ok(())
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_attach_client_on_pty(
        mux_bin: &Path,
        bundled_terminfo: Option<&Path>,
        sock_path: &Path,
        conf_path: PathBuf,
        exit_path: PathBuf,
        term_id: &str,
        cols: u16,
        rows: u16,
        home: &Path,
        user_name: &str,
        shell_path: &Path,
        work_dir: &Path,
    ) -> Result<(u32, Arc<dyn NativePtyControl>, UnixPtyReader), String> {
        let (master_fd, slave_fd) = open_pty_pair(cols, rows)?;
        let mut attach_cmd = std::process::Command::new(mux_bin);
        attach_cmd
            .arg("-S")
            .arg(sock_path)
            .args(["attach-session", "-t", term_id]);
        attach_cmd.current_dir(work_dir);
        attach_cmd.env_remove("TMUX");
        attach_cmd.env_remove("TMUX_PANE");
        attach_cmd.env("HOME", home);
        attach_cmd.env("USER", user_name);
        attach_cmd.env("LOGNAME", user_name);
        attach_cmd.env("SHELL", shell_path);
        attach_cmd.env("PATH", build_hydrated_path(home));
        attach_cmd.env("TERM", "xterm-256color");
        attach_cmd.env("COLORTERM", "truecolor");
        attach_cmd.env("TERM_PROGRAM", "KuKuRemote");
        attach_cmd.env("LANG", ensure_utf8_locale());
        if let Some(ti) = bundled_terminfo {
            attach_cmd.env("TERMINFO", ti);
        }

        unsafe {
            attach_cmd.pre_exec(move || harden_child_process_state(slave_fd));
        }

        let child = match attach_cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                unsafe {
                    let _ = libc::close(slave_fd);
                    let _ = libc::close(master_fd);
                }
                return Err(format!("failed to attach kuku-mux session {term_id}: {e}"));
            }
        };
        unsafe {
            let _ = libc::close(slave_fd);
        }

        let read_fd = unsafe { libc::dup(master_fd) };
        let write_fd = unsafe { libc::dup(master_fd) };
        if read_fd < 0 || write_fd < 0 {
            let mut doomed = child;
            let _ = doomed.kill();
            let _ = doomed.wait();
            unsafe {
                if read_fd >= 0 {
                    let _ = libc::close(read_fd);
                }
                if write_fd >= 0 {
                    let _ = libc::close(write_fd);
                }
                let _ = libc::close(master_fd);
            }
            return Err("dup(master_fd) failed".to_owned());
        }

        let child_pid = child.id();
        let binding = MuxBinding {
            mux_bin: mux_bin.to_path_buf(),
            sock_path: sock_path.to_path_buf(),
            conf_path: conf_path.clone(),
            exit_path: exit_path.clone(),
            term_id: term_id.to_owned(),
        };
        let ctl: Arc<dyn NativePtyControl> = Arc::new(UnixPtyControl {
            master_fd: AtomicI32::new(master_fd),
            writer: Mutex::new(Some(unsafe { File::from_raw_fd(write_fd) })),
            child_pid,
            mux: Some(binding),
        });
        let reader = UnixPtyReader {
            master_read: unsafe { File::from_raw_fd(read_fd) },
            child,
            reaped: false,
            cached_exit_code: None,
            exit_path: Some(exit_path),
            conf_path: Some(conf_path),
        };
        Ok((child_pid, ctl, reader))
    }

    pub fn discover_live_mux_sessions(mux_dir: &Path) -> Vec<DiscoveredMuxSession> {
        let sock_path = mux_dir.join("kuku-mux.sock");
        if !sock_path.exists() {
            return Vec::new();
        }
        let Some((mux_bin, _, _)) = probe_kuku_mux_binary() else {
            return Vec::new();
        };
        let Ok(out) = std::process::Command::new(&mux_bin)
            .arg("-S")
            .arg(&sock_path)
            .args([
                "list-sessions",
                "-F",
                "#{session_name}\t#{session_created}\t#{window_name}\t#{pane_pid}\t#{pane_current_command}\t#{pane_current_path}\t#{window_width}\t#{window_height}",
            ])
            .stdin(std::process::Stdio::null())
            .output()
        else {
            return Vec::new();
        };
        if !out.status.success() {
            return Vec::new();
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut list = Vec::new();
        for line in text.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 8 {
                continue;
            }
            let term_id = parts[0].trim();
            if !super::is_safe_mux_session_id(term_id) {
                continue;
            }
            let created_sec = parts[1].trim().parse::<u64>().unwrap_or(0);
            let win_name = parts[2].trim();
            let pane_pid = parts[3].trim().parse::<u32>().unwrap_or(0);
            let fg_cmd = parts[4].trim().to_owned();
            let cwd = parts[5].trim().to_owned();
            let cols = parts[6].trim().parse::<u16>().unwrap_or(80).clamp(20, 400);
            let rows = parts[7].trim().parse::<u16>().unwrap_or(24).clamp(6, 200);
            let shell_name = if fg_cmd.is_empty() {
                "zsh".to_owned()
            } else {
                fg_cmd.clone()
            };
            list.push(DiscoveredMuxSession {
                term_id: term_id.to_owned(),
                created_at_ms: if created_sec > 0 {
                    created_sec.saturating_mul(1000)
                } else {
                    now_ms()
                },
                custom_title: if win_name.is_empty() || win_name == term_id {
                    None
                } else {
                    Some(win_name.to_owned())
                },
                pane_pid,
                shell_name,
                fg_cmd,
                cwd,
                cols,
                rows,
            });
        }
        list
    }

    pub fn attach_existing_mux_session(
        mux_dir: &Path,
        term_id: &str,
        cols: u16,
        rows: u16,
        shell_name: &str,
        pane_pid: u32,
    ) -> Result<(String, u32, Arc<dyn NativePtyControl>, UnixPtyReader), String> {
        let (mux_bin, _, bundled_terminfo) =
            probe_kuku_mux_binary().ok_or_else(|| "kuku-mux binary unavailable".to_owned())?;
        let sock_path = mux_dir.join("kuku-mux.sock");
        let conf_path = mux_dir.join(format!("{term_id}.conf"));
        let exit_path = mux_dir.join(format!("{term_id}.exit"));
        let (home, shell_path, user_name) = resolve_user_home_and_shell(None);
        let (attach_pid, ctl, reader) = spawn_attach_client_on_pty(
            &mux_bin,
            bundled_terminfo.as_deref(),
            &sock_path,
            conf_path,
            exit_path,
            term_id,
            cols,
            rows,
            &home,
            &user_name,
            &shell_path,
            &home,
        )?;
        Ok((
            shell_name.to_owned(),
            if pane_pid > 0 { pane_pid } else { attach_pid },
            ctl,
            reader,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn_native_pty(
        mux_dir: &Path,
        term_id: &str,
        title_hint: Option<&str>,
        persistent: bool,
        cols: u16,
        rows: u16,
        shell_hint: Option<&str>,
        cwd_hint: Option<&str>,
        extra_env: &HashMap<String, String>,
    ) -> Result<(String, u32, Arc<dyn NativePtyControl>, UnixPtyReader), String> {
        if title_hint.is_some_and(|t| t.contains('\0'))
            || shell_hint.is_some_and(|s| s.contains('\0'))
            || cwd_hint.is_some_and(|c| c.contains('\0'))
        {
            return Err("INVALID_ARGUMENT: terminal options must not contain NUL bytes".to_owned());
        }
        super::validate_extra_env_no_nul(extra_env)?;
        let (home, shell_path, user_name) = resolve_user_home_and_shell(shell_hint);
        let shell_name = shell_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("sh")
            .to_owned();
        let work_dir = cwd_hint
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| home.clone());

        // Primary Path: Persistent `kuku-mux` (`tmux` session server) with isolated private socket & UUID `.conf`.
        if persistent
            && std::env::var("KUKU_DISABLE_MUX").ok().as_deref() != Some("1")
            && let Some((mux_bin, _, bundled_terminfo)) = probe_kuku_mux_binary()
        {
            let _ = std::fs::create_dir_all(mux_dir);
            let _ = std::fs::set_permissions(mux_dir, std::fs::Permissions::from_mode(0o700));
            let sock_path = mux_dir.join("kuku-mux.sock");
            let conf_path = mux_dir.join(format!("{term_id}.conf"));
            let exit_path = mux_dir.join(format!("{term_id}.exit"));
            let _ = std::fs::remove_file(&exit_path);

            let default_term = if has_tmux_256color_terminfo(bundled_terminfo.as_deref()) {
                "tmux-256color"
            } else {
                "xterm-256color"
            };
            let shell_q = shell_single_quote(&shell_path.to_string_lossy());
            let exit_q = shell_single_quote(&exit_path.to_string_lossy());
            let login_flag = if matches!(shell_name.as_str(), "zsh" | "bash" | "fish" | "ksh") {
                " -l"
            } else {
                ""
            };
            let wrapper_cmd = format!(
                "umask 022; ulimit -Sn 65536 2>/dev/null || ulimit -Sn 10240 2>/dev/null || true; \
                 unset TMUX TMUX_PANE; export KUKU_IN_MUX=1; \
                 {shell_q}{login_flag}; rc=$?; printf '%s' \"$rc\" > {exit_q}; exit \"$rc\""
            );

            if write_mux_session_conf(&conf_path, default_term, &wrapper_cmd).is_ok() {
                let win_title: String = title_hint
                    .unwrap_or(&shell_name)
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(64)
                    .collect();
                let mut new_sess = std::process::Command::new(&mux_bin);
                new_sess
                    .arg("-f")
                    .arg(&conf_path)
                    .arg("-S")
                    .arg(&sock_path)
                    .args([
                        "new-session",
                        "-d",
                        "-s",
                        term_id,
                        "-n",
                        if win_title.is_empty() { &shell_name } else { &win_title },
                        "-x",
                        &cols.to_string(),
                        "-y",
                        &rows.to_string(),
                        "-c",
                        &work_dir.to_string_lossy(),
                    ]);
                new_sess.current_dir(&work_dir);
                new_sess.env_remove("TMUX");
                new_sess.env_remove("TMUX_PANE");
                new_sess.env("HOME", &home);
                new_sess.env("USER", &user_name);
                new_sess.env("LOGNAME", &user_name);
                new_sess.env("SHELL", &shell_path);
                new_sess.env("PATH", build_hydrated_path(&home));
                new_sess.env("COLORTERM", "truecolor");
                new_sess.env("TERM_PROGRAM", "KuKuRemote");
                new_sess.env("LANG", ensure_utf8_locale());
                if let Some(ref ti) = bundled_terminfo {
                    new_sess.env("TERMINFO", ti);
                }
                for (k, v) in extra_env {
                    let kt = k.trim();
                    if !kt.is_empty()
                        && !kt.contains('=')
                        && !kt.contains('\0')
                        && !v.contains('\0')
                        && !super::is_dangerous_extra_env_key(kt)
                    {
                        new_sess.args(["-e", &format!("{kt}={v}")]);
                    }
                }
                new_sess.arg("/bin/sh").arg("-c").arg(&wrapper_cmd);

                if new_sess
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
                {
                    let pane_pid = std::process::Command::new(&mux_bin)
                        .arg("-S")
                        .arg(&sock_path)
                        .args(["display-message", "-p", "-t", term_id, "#{pane_pid}"])
                        .output()
                        .ok()
                        .and_then(|o| {
                            String::from_utf8_lossy(&o.stdout)
                                .trim()
                                .parse::<u32>()
                                .ok()
                        })
                        .unwrap_or(0);

                    if let Ok((attach_pid, ctl, reader)) = spawn_attach_client_on_pty(
                        &mux_bin,
                        bundled_terminfo.as_deref(),
                        &sock_path,
                        conf_path.clone(),
                        exit_path.clone(),
                        term_id,
                        cols,
                        rows,
                        &home,
                        &user_name,
                        &shell_path,
                        &work_dir,
                    ) {
                        return Ok((
                            shell_name,
                            if pane_pid > 0 { pane_pid } else { attach_pid },
                            ctl,
                            reader,
                        ));
                    }
                    let _ = std::process::Command::new(&mux_bin)
                        .arg("-S")
                        .arg(&sock_path)
                        .args(["kill-session", "-t", term_id])
                        .status();
                }
                let _ = std::fs::remove_file(&conf_path);
            }
        }

        // Fallback Path: Direct hardened `openpty` login shell (`KUKU_IN_MUX=1`, `umask 022`, `RLIMIT_NOFILE`).
        let (master_fd, slave_fd) = open_pty_pair(cols, rows)?;

        let mut cmd = std::process::Command::new(&shell_path);
        cmd.arg0(format!("-{shell_name}"));
        cmd.current_dir(&work_dir);
        cmd.env_remove("TMUX");
        cmd.env_remove("TMUX_PANE");
        cmd.env("KUKU_IN_MUX", "1");
        cmd.env("HOME", &home);
        cmd.env("USER", &user_name);
        cmd.env("LOGNAME", &user_name);
        cmd.env("SHELL", &shell_path);
        cmd.env("PATH", build_hydrated_path(&home));
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "KuKuRemote");
        cmd.env("LANG", ensure_utf8_locale());
        for (k, v) in extra_env {
            let kt = k.trim();
            if !kt.is_empty()
                && !kt.contains('=')
                && !kt.contains('\0')
                && !v.contains('\0')
                && !super::is_dangerous_extra_env_key(kt)
            {
                cmd.env(kt, v);
            }
        }

        unsafe {
            cmd.pre_exec(move || harden_child_process_state(slave_fd));
        }

        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                unsafe {
                    let _ = libc::close(slave_fd);
                    let _ = libc::close(master_fd);
                }
                return Err(format!("failed to spawn shell {}: {e}", shell_path.display()));
            }
        };
        unsafe {
            let _ = libc::close(slave_fd);
        }

        let read_fd = unsafe { libc::dup(master_fd) };
        let write_fd = unsafe { libc::dup(master_fd) };
        if read_fd < 0 || write_fd < 0 {
            let mut doomed = child;
            let _ = doomed.kill();
            let _ = doomed.wait();
            unsafe {
                if read_fd >= 0 {
                    let _ = libc::close(read_fd);
                }
                if write_fd >= 0 {
                    let _ = libc::close(write_fd);
                }
                let _ = libc::close(master_fd);
            }
            return Err("dup(master_fd) failed".to_owned());
        }

        let child_pid = child.id();
        let ctl: Arc<dyn NativePtyControl> = Arc::new(UnixPtyControl {
            master_fd: AtomicI32::new(master_fd),
            writer: Mutex::new(Some(unsafe { File::from_raw_fd(write_fd) })),
            child_pid,
            mux: None,
        });
        let reader = UnixPtyReader {
            master_read: unsafe { File::from_raw_fd(read_fd) },
            child,
            reaped: false,
            cached_exit_code: None,
            exit_path: None,
            conf_path: None,
        };
        Ok((shell_name, child_pid, ctl, reader))
    }

    pub fn spawn_pty_reader_loop(
        term_id: String,
        gate: Arc<FlowGate>,
        mut reader: UnixPtyReader,
        sessions: Arc<Mutex<HashMap<String, ManagedPtyEntry>>>,
        global_listeners: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<PtyOutboundEvent>>>>,
    ) {
        let _ = std::thread::Builder::new()
            .name(format!("kuku-pty-{term_id}"))
            .spawn(move || {
                let mut buf = [0u8; 16 * 1024];
                let raw_fd = reader.master_read.as_raw_fd();
                let mut user_closed = false;
                'read_loop: loop {
                    {
                        let Ok(mut st) = gate.state.lock() else {
                            break 'read_loop;
                        };
                        while st.is_credit_blocked() {
                            match gate.cv.wait_timeout(st, Duration::from_millis(250)) {
                                Ok((next_st, _)) => st = next_st,
                                Err(_) => break 'read_loop,
                            }
                        }
                        if st.closed_by_user {
                            user_closed = true;
                            break 'read_loop;
                        }
                    }

                    let mut pfd = libc::pollfd {
                        fd: raw_fd,
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    let poll_rc = unsafe { libc::poll(&mut pfd, 1, 200) };
                    if poll_rc < 0 {
                        let e = std::io::Error::last_os_error();
                        if e.kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }
                    if poll_rc == 0 {
                        // Reap immediately via `try_wait` if the root shell exited while an
                        // orphaned background grandchild still holds the slave PTY fd open!
                        if reader.try_poll_child_exit() {
                            break;
                        }
                        continue;
                    }
                    if (pfd.revents & libc::POLLIN) == 0
                        && (pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0
                    {
                        break;
                    }

                    match reader.master_read.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            dispatch_pty_chunk(&term_id, &gate, &sessions, &global_listeners, &buf[..n]);
                        }
                        Err(err) => {
                            if err.kind() == std::io::ErrorKind::Interrupted {
                                continue;
                            }
                            break;
                        }
                    }
                }

                let wait_code = reader.reap_child_bounded(user_closed);
                let recorded_exit = reader.exit_path.as_ref().and_then(|p| {
                    let v = std::fs::read_to_string(p)
                        .ok()
                        .and_then(|s| s.trim().parse::<i32>().ok());
                    let _ = std::fs::remove_file(p);
                    v
                });
                if let Some(ref conf) = reader.conf_path {
                    let _ = std::fs::remove_file(conf);
                }
                let exit_code = recorded_exit.or(wait_code);
                finalize_exited_session(
                    &term_id,
                    &gate,
                    &sessions,
                    &global_listeners,
                    exit_code,
                );
            });
    }

    pub fn build_stateless_login_command(
        command: &str,
        args: &[String],
        shell_hint: Option<&str>,
        cwd: Option<&str>,
        extra_env: &HashMap<String, String>,
    ) -> Result<tokio::process::Command, String> {
        if command.contains('\0') || args.iter().any(|a| a.contains('\0')) {
            return Err("INVALID_ARGUMENT: command and arguments must not contain NUL bytes".to_owned());
        }
        if shell_hint.is_some_and(|s| s.contains('\0')) || cwd.is_some_and(|c| c.contains('\0')) {
            return Err("INVALID_ARGUMENT: shell and cwd must not contain NUL bytes".to_owned());
        }
        super::validate_extra_env_no_nul(extra_env)?;
        let direct = super::is_direct_exec_mode(args, shell_hint);
        let (home, shell_path, user_name) =
            resolve_user_home_and_shell(if direct { None } else { shell_hint });
        let work_dir = super::resolve_and_validate_exec_cwd(cwd, &home)?;
        let mut cmd = if direct {
            let mut c = tokio::process::Command::new(command);
            c.args(args);
            c
        } else {
            let mut c = tokio::process::Command::new(&shell_path);
            let shell_base = shell_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("sh");
            if shell_base == "zsh" || shell_base == "bash" {
                c.args(["-lc", command]);
            } else {
                c.args(["-c", command]);
            }
            c
        };
        cmd.current_dir(work_dir);
        cmd.env_remove("TMUX");
        cmd.env_remove("TMUX_PANE");
        cmd.env("HOME", &home);
        cmd.env("USER", &user_name);
        cmd.env("LOGNAME", &user_name);
        cmd.env("SHELL", &shell_path);
        cmd.env("PATH", build_hydrated_path(&home));
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("LANG", ensure_utf8_locale());
        for (k, v) in extra_env {
            let kt = k.trim();
            if !kt.is_empty()
                && !kt.contains('=')
                && !kt.contains('\0')
                && !v.contains('\0')
                && !super::is_dangerous_extra_env_key(kt)
            {
                cmd.env(kt, v);
            }
        }
        let _ = OsStrExt::as_bytes(shell_path.as_os_str());
        Ok(cmd)
    }

    pub fn probe_foreground_cmd(pid: u32, fallback: &str) -> String {
        #[cfg(target_os = "linux")]
        {
            if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat"))
                && let Some((_, after_comm)) = stat.rsplit_once(')')
            {
                let fields: Vec<&str> = after_comm.split_whitespace().collect();
                if let Some(tpgid_str) = fields.get(5)
                    && let Ok(tpgid) = tpgid_str.parse::<u32>()
                    && tpgid > 0
                    && let Ok(comm) = std::fs::read_to_string(format!("/proc/{tpgid}/comm"))
                {
                    let t = comm.trim();
                    if !t.is_empty() {
                        return t.to_owned();
                    }
                }
            }
        }
        let _ = pid;
        fallback.to_owned()
    }

    pub fn probe_process_cwd(pid: u32) -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            if let Ok(link) = std::fs::read_link(format!("/proc/{pid}/cwd")) {
                return Some(link.to_string_lossy().into_owned());
            }
        }
        let _ = pid;
        None
    }

    pub fn verify_os_password_non_unlocking(username_hint: Option<&str>, password: &str) -> bool {
        if password.is_empty() || password.contains('\0') {
            return false;
        }
        #[cfg(target_os = "macos")]
        {
            let (_, _, resolved_user) = resolve_user_home_and_shell(None);
            let user = username_hint
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.contains('\0'))
                .unwrap_or(&resolved_user);
            if user.is_empty() {
                return false;
            }
            std::process::Command::new("/usr/bin/dscl")
                .args([".", "-authonly", user, password])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = username_hint;
            false
        }
    }

    pub fn open_local_co_view(mux_dir: &Path, term_id: &str) -> Result<String, String> {
        if !super::is_safe_mux_session_id(term_id) {
            return Err("invalid session id".to_owned());
        }
        let (mux_bin, _, bundled_terminfo) = probe_kuku_mux_binary().ok_or_else(|| {
            "local terminal co-viewing requires kuku-mux session server".to_owned()
        })?;
        let sock_path = mux_dir.join("kuku-mux.sock");
        if !sock_path.exists() {
            return Err("kuku-mux socket is not active for this session".to_owned());
        }
        let env_ti = bundled_terminfo
            .as_ref()
            .map(|p| format!("TERMINFO={} ", shell_single_quote(&p.to_string_lossy())))
            .unwrap_or_default();
        let attach_sh = format!(
            "{env_ti}{} -S {} attach-session -f ignore-size -t {}",
            shell_single_quote(&mux_bin.to_string_lossy()),
            shell_single_quote(&sock_path.to_string_lossy()),
            shell_single_quote(term_id)
        );
        #[cfg(target_os = "macos")]
        {
            let osa_escaped = attach_sh.replace('\\', "\\\\").replace('"', "\\\"");
            let script = format!(
                "tell application \"Terminal\"\nactivate\ndo script \"{osa_escaped}\"\nend tell"
            );
            let out = std::process::Command::new("/usr/bin/osascript")
                .arg("-e")
                .arg(&script)
                .output()
                .map_err(|e| format!("unable to invoke Terminal.app: {e}"))?;
            if !out.status.success() {
                return Err(format!(
                    "Terminal.app launch rejected: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            Ok("Terminal.app".to_owned())
        }
        #[cfg(not(target_os = "macos"))]
        {
            for (bin, flag) in [
                ("x-terminal-emulator", "-e"),
                ("gnome-terminal", "--"),
                ("konsole", "-e"),
                ("xfce4-terminal", "-e"),
                ("kitty", "-e"),
                ("alacritty", "-e"),
            ] {
                if let Ok(mut child) = std::process::Command::new(bin)
                    .arg(flag)
                    .arg("/bin/sh")
                    .arg("-c")
                    .arg(&attach_sh)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                {
                    let _ = std::thread::Builder::new()
                        .name("kuku-coview-reap".into())
                        .spawn(move || {
                            let _ = child.wait();
                        });
                    return Ok(bin.to_owned());
                }
            }
            Err("no local graphical terminal emulator found on host".to_owned())
        }
    }
}

#[cfg(target_os = "windows")]
mod platform_pty {
    use super::*;
    use std::ffi::c_void;
    use std::io::{Read, Write};
    use std::os::windows::io::FromRawHandle;
    use std::ptr;

    #[allow(clippy::upper_case_acronyms)]
    type HPCON = *mut c_void;
    #[allow(clippy::upper_case_acronyms)]
    type HANDLE = *mut c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(clippy::upper_case_acronyms)]
    struct COORD {
        x: i16,
        y: i16,
    }

    #[repr(C)]
    struct SECURITY_ATTRIBUTES {
        n_length: u32,
        lp_security_descriptor: *mut c_void,
        b_inherit_handle: i32,
    }

    #[repr(C)]
    #[allow(clippy::upper_case_acronyms)]
    struct STARTUPINFOW {
        cb: u32,
        lp_reserved: *mut u16,
        lp_desktop: *mut u16,
        lp_title: *mut u16,
        dw_x: u32,
        dw_y: u32,
        dw_x_size: u32,
        dw_y_size: u32,
        dw_x_count_chars: u32,
        dw_y_count_chars: u32,
        dw_fill_attribute: u32,
        dw_flags: u32,
        w_show_window: u16,
        cb_reserved2: u16,
        lp_reserved2: *mut u8,
        h_std_input: HANDLE,
        h_std_output: HANDLE,
        h_std_error: HANDLE,
    }

    #[repr(C)]
    #[allow(clippy::upper_case_acronyms)]
    struct STARTUPINFOEXW {
        startup_info: STARTUPINFOW,
        lp_attribute_list: *mut c_void,
    }

    #[repr(C)]
    struct PROCESS_INFORMATION {
        h_process: HANDLE,
        h_thread: HANDLE,
        dw_process_id: u32,
        dw_thread_id: u32,
    }

    #[repr(C)]
    struct JOBOBJECT_BASIC_LIMIT_INFORMATION {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    struct IO_COUNTERS {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
        basic_limit_information: JOBOBJECT_BASIC_LIMIT_INFORMATION,
        io_info: IO_COUNTERS,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x0008_0000;
    const PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE: usize = 0x0002_0016;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
    const JOB_OBJECT_EXTENDED_LIMIT_CLASS: i32 = 9;
    const LOGON32_LOGON_INTERACTIVE: u32 = 2;
    const LOGON32_PROVIDER_DEFAULT: u32 = 0;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const i8) -> *const c_void;
        fn CreatePipe(
            h_read_pipe: *mut HANDLE,
            h_write_pipe: *mut HANDLE,
            lp_pipe_attributes: *const SECURITY_ATTRIBUTES,
            n_size: u32,
        ) -> i32;
        fn InitializeProcThreadAttributeList(
            lp_attribute_list: *mut c_void,
            dw_attribute_count: u32,
            dw_flags: u32,
            lp_size: *mut usize,
        ) -> i32;
        fn UpdateProcThreadAttribute(
            lp_attribute_list: *mut c_void,
            dw_flags: u32,
            attribute: usize,
            lp_value: *mut c_void,
            cb_size: usize,
            lp_previous_value: *mut c_void,
            lp_return_size: *mut usize,
        ) -> i32;
        fn DeleteProcThreadAttributeList(lp_attribute_list: *mut c_void);
        fn CreateProcessW(
            lp_application_name: *const u16,
            lp_command_line: *mut u16,
            lp_process_attributes: *const SECURITY_ATTRIBUTES,
            lp_thread_attributes: *const SECURITY_ATTRIBUTES,
            b_inherit_handles: i32,
            dw_creation_flags: u32,
            lp_environment: *const c_void,
            lp_current_directory: *const u16,
            lp_startup_info: *const STARTUPINFOEXW,
            lp_process_information: *mut PROCESS_INFORMATION,
        ) -> i32;
        fn CreateJobObjectW(lp_job_attributes: *const SECURITY_ATTRIBUTES, lp_name: *const u16) -> HANDLE;
        fn SetInformationJobObject(
            h_job: HANDLE,
            job_object_info_class: i32,
            lp_job_object_info: *const c_void,
            cb_job_object_info_length: u32,
        ) -> i32;
        fn AssignProcessToJobObject(h_job: HANDLE, h_process: HANDLE) -> i32;
        fn TerminateJobObject(h_job: HANDLE, u_exit_code: u32) -> i32;
        fn WaitForSingleObject(h_handle: HANDLE, dw_milliseconds: u32) -> u32;
        fn GetExitCodeProcess(h_process: HANDLE, lp_exit_code: *mut u32) -> i32;
        fn CloseHandle(h_object: HANDLE) -> i32;
        fn MultiByteToWideChar(
            code_page: u32,
            dw_flags: u32,
            lp_multi_byte_str: *const u8,
            cb_multi_byte: i32,
            lp_wide_char_str: *mut u16,
            cch_wide_char: i32,
        ) -> i32;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn LogonUserW(
            lpsz_username: *const u16,
            lpsz_domain: *const u16,
            lpsz_password: *const u16,
            dw_logon_type: u32,
            dw_logon_provider: u32,
            ph_token: *mut HANDLE,
        ) -> i32;
    }

    pub struct WinPtyReader {
        pipe_read: std::fs::File,
        h_process: usize,
    }

    impl Drop for WinPtyReader {
        fn drop(&mut self) {
            if self.h_process != 0 {
                unsafe {
                    let h = self.h_process as HANDLE;
                    let _ = WaitForSingleObject(h, 100);
                    let _ = CloseHandle(h);
                }
                self.h_process = 0;
            }
        }
    }

    #[derive(Clone, Copy)]
    struct ConPtyFns {
        create: unsafe extern "system" fn(COORD, HANDLE, HANDLE, u32, *mut HPCON) -> i32,
        resize: unsafe extern "system" fn(HPCON, COORD) -> i32,
        close: unsafe extern "system" fn(HPCON),
    }

    fn conpty_fns() -> Option<ConPtyFns> {
        static CACHE: std::sync::OnceLock<Option<ConPtyFns>> = std::sync::OnceLock::new();
        *CACHE.get_or_init(|| unsafe {
            let k32_w: [u16; 13] = [
                b'k' as u16, b'e' as u16, b'r' as u16, b'n' as u16, b'e' as u16, b'l' as u16,
                b'3' as u16, b'2' as u16, b'.' as u16, b'd' as u16, b'l' as u16, b'l' as u16,
                0,
            ];
            let hmod = GetModuleHandleW(k32_w.as_ptr());
            if hmod.is_null() {
                return None;
            }
            let p_create = GetProcAddress(hmod, c"CreatePseudoConsole".as_ptr());
            let p_resize = GetProcAddress(hmod, c"ResizePseudoConsole".as_ptr());
            let p_close = GetProcAddress(hmod, c"ClosePseudoConsole".as_ptr());
            if p_create.is_null() || p_resize.is_null() || p_close.is_null() {
                return None;
            }
            Some(ConPtyFns {
                create: std::mem::transmute::<
                    *const c_void,
                    unsafe extern "system" fn(COORD, HANDLE, HANDLE, u32, *mut HPCON) -> i32,
                >(p_create),
                resize: std::mem::transmute::<
                    *const c_void,
                    unsafe extern "system" fn(HPCON, COORD) -> i32,
                >(p_resize),
                close: std::mem::transmute::<
                    *const c_void,
                    unsafe extern "system" fn(HPCON),
                >(p_close),
            })
        })
    }

    struct WinPtyControl {
        hpc: Mutex<usize>,
        h_job: Mutex<usize>,
        writer: Mutex<std::fs::File>,
    }

    unsafe impl Send for WinPtyControl {}
    unsafe impl Sync for WinPtyControl {}

    impl Drop for WinPtyControl {
        fn drop(&mut self) {
            self.terminate(true);
        }
    }

    impl NativePtyControl for WinPtyControl {
        fn write_input(&self, data: &[u8]) -> Result<(), String> {
            let mut w = self
                .writer
                .lock()
                .map_err(|_| "conpty writer lock poisoned".to_owned())?;
            w.write_all(data)
                .and_then(|_| w.flush())
                .map_err(|e| format!("conpty write error: {e}"))
        }

        fn resize(&self, cols: u16, rows: u16, _px_w: u16, _px_h: u16) -> Result<(), String> {
            let hpc = *self.hpc.lock().map_err(|_| "conpty lock poisoned".to_owned())?;
            if hpc != 0
                && let Some(fns) = conpty_fns()
            {
                let sz = COORD {
                    x: cols as i16,
                    y: rows as i16,
                };
                unsafe {
                    let _ = (fns.resize)(hpc as HPCON, sz);
                }
            }
            Ok(())
        }

        fn send_signal(&self, sig: TermSignalCode) -> Result<(), String> {
            match sig {
                TermSignalCode::SigInt => self.write_input(&[0x03]),
                TermSignalCode::SigTstp => self.write_input(&[0x1A]),
                TermSignalCode::SigKill | TermSignalCode::SigTerm | TermSignalCode::SigHup => {
                    self.terminate(true);
                    Ok(())
                }
            }
        }

        fn terminate(&self, _force_kill: bool) {
            if let Ok(mut hpc) = self.hpc.lock()
                && *hpc != 0
            {
                if let Some(fns) = conpty_fns() {
                    unsafe { (fns.close)(*hpc as HPCON) };
                }
                *hpc = 0;
            }
            if let Ok(mut job) = self.h_job.lock()
                && *job != 0
            {
                unsafe {
                    let _ = TerminateJobObject(*job as HANDLE, 1);
                    let _ = CloseHandle(*job as HANDLE);
                }
                *job = 0;
            }
        }
    }

    fn resolve_win_shell(shell_hint: Option<&str>) -> (String, String) {
        let hint = shell_hint.unwrap_or("powershell").trim().to_ascii_lowercase();
        match hint.as_str() {
            "cmd" | "cmd.exe" => ("cmd".to_owned(), "cmd.exe".to_owned()),
            "wsl" | "wsl.exe" => ("wsl".to_owned(), "wsl.exe".to_owned()),
            "pwsh" | "pwsh.exe" => ("pwsh".to_owned(), "pwsh.exe -NoLogo".to_owned()),
            _ => ("powershell".to_owned(), "powershell.exe -NoLogo".to_owned()),
        }
    }

    fn win_exe_exists(exe_name: &str) -> bool {
        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                if dir.join(exe_name).is_file() {
                    return true;
                }
            }
        }
        false
    }

    pub fn list_available_shells() -> (Vec<String>, String) {
        let mut shells = Vec::new();
        if win_exe_exists("pwsh.exe") {
            shells.push("pwsh".to_owned());
        }
        shells.push("powershell".to_owned());
        shells.push("cmd".to_owned());
        if win_exe_exists("wsl.exe") {
            shells.push("wsl".to_owned());
        }
        let default_shell = if shells.first().is_some_and(|s| s == "pwsh") {
            "pwsh".to_owned()
        } else {
            "powershell".to_owned()
        };
        (shells, default_shell)
    }

    fn read_win_registry_env_path() -> Option<String> {
        #[link(name = "advapi32")]
        unsafe extern "system" {
            fn RegOpenKeyExW(
                h_key: isize,
                lp_sub_key: *const u16,
                ul_options: u32,
                sam_desired: u32,
                phk_result: *mut isize,
            ) -> i32;
            fn RegQueryValueExW(
                h_key: isize,
                lp_value_name: *const u16,
                lp_reserved: *mut u32,
                lp_type: *mut u32,
                lp_data: *mut u8,
                lpcb_data: *mut u32,
            ) -> i32;
            fn RegCloseKey(h_key: isize) -> i32;
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn ExpandEnvironmentStringsW(lp_src: *const u16, lp_dst: *mut u16, n_size: u32) -> u32;
        }
        const HKEY_CURRENT_USER: isize = -2147483647isize;
        const HKEY_LOCAL_MACHINE: isize = -2147483646isize;
        const KEY_READ: u32 = 0x20019;

        let read_one = |root: isize, sub: &str| -> Option<String> {
            let sub_w: Vec<u16> = sub.encode_utf16().chain(std::iter::once(0)).collect();
            let val_w: Vec<u16> = "Path".encode_utf16().chain(std::iter::once(0)).collect();
            let mut hkey: isize = 0;
            if unsafe { RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) } != 0 {
                return None;
            }
            let mut ty: u32 = 0;
            let mut bytes_len: u32 = 0;
            let rc = unsafe {
                RegQueryValueExW(
                    hkey,
                    val_w.as_ptr(),
                    ptr::null_mut(),
                    &mut ty,
                    ptr::null_mut(),
                    &mut bytes_len,
                )
            };
            if rc != 0 || bytes_len == 0 || bytes_len > 128 * 1024 {
                unsafe {
                    let _ = RegCloseKey(hkey);
                }
                return None;
            }
            let mut buf = vec![0u8; bytes_len as usize];
            let rc2 = unsafe {
                RegQueryValueExW(
                    hkey,
                    val_w.as_ptr(),
                    ptr::null_mut(),
                    &mut ty,
                    buf.as_mut_ptr(),
                    &mut bytes_len,
                )
            };
            unsafe {
                let _ = RegCloseKey(hkey);
            }
            if rc2 != 0 {
                return None;
            }
            let mut wide: Vec<u16> = buf
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            while wide.last() == Some(&0) {
                wide.pop();
            }
            wide.push(0);
            let mut expanded = vec![0u16; (wide.len() * 2).clamp(1024, 32_768)];
            let n = unsafe {
                ExpandEnvironmentStringsW(wide.as_ptr(), expanded.as_mut_ptr(), expanded.len() as u32)
            };
            let s = if n > 1 && (n as usize) <= expanded.len() {
                String::from_utf16_lossy(&expanded[..(n as usize - 1)])
            } else {
                String::from_utf16_lossy(&wide[..wide.len().saturating_sub(1)])
            };
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_owned())
            }
        };

        let mut parts: Vec<String> = Vec::new();
        for p in [
            read_one(
                HKEY_LOCAL_MACHINE,
                r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
            ),
            read_one(HKEY_CURRENT_USER, "Environment"),
        ]
        .into_iter()
        .flatten()
        {
            for seg in p.split(';').map(str::trim).filter(|s| !s.is_empty()) {
                if !parts.iter().any(|existing| existing.eq_ignore_ascii_case(seg)) {
                    parts.push(seg.to_owned());
                }
            }
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(";"))
        }
    }

    fn build_win32_unicode_env_block(extra_env: &HashMap<String, String>) -> Vec<u16> {
        let mut merged: std::collections::BTreeMap<String, (String, String)> =
            std::collections::BTreeMap::new();
        for (k, v) in std::env::vars() {
            if !k.is_empty() && !k.contains('\0') && !v.contains('\0') {
                merged.insert(k.to_ascii_uppercase(), (k, v));
            }
        }
        if let Some(reg_path) = read_win_registry_env_path() {
            let mut combined: Vec<String> = reg_path
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            if let Some((_, cur_path)) = merged.get("PATH") {
                for seg in cur_path.split(';').map(str::trim).filter(|s| !s.is_empty()) {
                    if !combined.iter().any(|e| e.eq_ignore_ascii_case(seg)) {
                        combined.push(seg.to_owned());
                    }
                }
            }
            merged.insert("PATH".to_owned(), ("Path".to_owned(), combined.join(";")));
        }
        merged.remove("TMUX");
        merged.remove("TMUX_PANE");
        for (k, v) in [
            ("KUKU_IN_MUX", "1"),
            ("TERM", "xterm-256color"),
            ("COLORTERM", "truecolor"),
            ("TERM_PROGRAM", "KuKuRemote"),
        ] {
            merged.insert(k.to_owned(), (k.to_owned(), v.to_owned()));
        }
        for (k, v) in extra_env {
            let clean = k.trim();
            if !clean.is_empty()
                && !clean.contains('=')
                && !clean.contains('\0')
                && !v.contains('\0')
                && !super::is_dangerous_extra_env_key(clean)
            {
                merged.insert(clean.to_ascii_uppercase(), (clean.to_owned(), v.clone()));
            }
        }
        let mut block: Vec<u16> = Vec::with_capacity(2048);
        for (_, (k, v)) in merged {
            block.extend(k.encode_utf16());
            block.push('=' as u16);
            block.extend(v.encode_utf16());
            block.push(0);
        }
        block.push(0);
        block
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn_native_pty(
        _mux_dir: &Path,
        _term_id: &str,
        title_hint: Option<&str>,
        _persistent: bool,
        cols: u16,
        rows: u16,
        shell_hint: Option<&str>,
        cwd_hint: Option<&str>,
        extra_env: &HashMap<String, String>,
    ) -> Result<(String, u32, Arc<dyn NativePtyControl>, WinPtyReader), String> {
        if title_hint.is_some_and(|t| t.contains('\0'))
            || shell_hint.is_some_and(|s| s.contains('\0'))
            || cwd_hint.is_some_and(|c| c.contains('\0'))
        {
            return Err("INVALID_ARGUMENT: terminal options must not contain NUL bytes".to_owned());
        }
        super::validate_extra_env_no_nul(extra_env)?;
        let fns = conpty_fns().ok_or_else(|| {
            "Windows ConPTY requires Windows 10 1809+ (CreatePseudoConsole unavailable on this OS)"
                .to_owned()
        })?;
        unsafe {
            let mut in_read: HANDLE = ptr::null_mut();
            let mut in_write: HANDLE = ptr::null_mut();
            let mut out_read: HANDLE = ptr::null_mut();
            let mut out_write: HANDLE = ptr::null_mut();
            if CreatePipe(&mut in_read, &mut in_write, ptr::null(), 0) == 0
                || CreatePipe(&mut out_read, &mut out_write, ptr::null(), 0) == 0
            {
                return Err("CreatePipe for ConPTY failed".into());
            }

            let mut hpc: HPCON = ptr::null_mut();
            let hr = (fns.create)(
                COORD {
                    x: cols as i16,
                    y: rows as i16,
                },
                in_read,
                out_write,
                0,
                &mut hpc,
            );
            let _ = CloseHandle(in_read);
            let _ = CloseHandle(out_write);
            if hr != 0 || hpc.is_null() {
                let _ = CloseHandle(in_write);
                let _ = CloseHandle(out_read);
                return Err(format!("CreatePseudoConsole failed (HRESULT 0x{hr:08x})"));
            }

            let mut attr_size: usize = 0;
            let _ = InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut attr_size);
            let mut attr_buf = vec![0u8; attr_size.max(64)];
            let attr_ptr = attr_buf.as_mut_ptr() as *mut c_void;
            if InitializeProcThreadAttributeList(attr_ptr, 1, 0, &mut attr_size) == 0 {
                (fns.close)(hpc);
                let _ = CloseHandle(in_write);
                let _ = CloseHandle(out_read);
                return Err("InitializeProcThreadAttributeList failed".into());
            }
            if UpdateProcThreadAttribute(
                attr_ptr,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
                hpc,
                std::mem::size_of::<HPCON>(),
                ptr::null_mut(),
                ptr::null_mut(),
            ) == 0
            {
                DeleteProcThreadAttributeList(attr_ptr);
                (fns.close)(hpc);
                let _ = CloseHandle(in_write);
                let _ = CloseHandle(out_read);
                return Err("UpdateProcThreadAttribute(PSEUDOCONSOLE) failed".into());
            }

            let (shell_name, cmd_str) = resolve_win_shell(shell_hint);
            let mut cmd_wide: Vec<u16> = cmd_str.encode_utf16().chain(std::iter::once(0)).collect();
            let home_dir = cwd_hint
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
                .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
                .unwrap_or_else(|| PathBuf::from(r"C:\"));
            let cwd_wide: Vec<u16> = home_dir
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let env_block = build_win32_unicode_env_block(extra_env);

            let mut si: STARTUPINFOEXW = std::mem::zeroed();
            si.startup_info.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            si.lp_attribute_list = attr_ptr;
            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();

            let ok = CreateProcessW(
                ptr::null(),
                cmd_wide.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                env_block.as_ptr() as *const c_void,
                cwd_wide.as_ptr(),
                &si,
                &mut pi,
            );
            DeleteProcThreadAttributeList(attr_ptr);
            if ok == 0 {
                (fns.close)(hpc);
                let _ = CloseHandle(in_write);
                let _ = CloseHandle(out_read);
                return Err("CreateProcessW for ConPTY shell failed".into());
            }
            let _ = CloseHandle(pi.h_thread);

            let h_job = CreateJobObjectW(ptr::null(), ptr::null());
            if !h_job.is_null() {
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let _ = SetInformationJobObject(
                    h_job,
                    JOB_OBJECT_EXTENDED_LIMIT_CLASS,
                    &info as *const _ as *const c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                let _ = AssignProcessToJobObject(h_job, pi.h_process);
            }

            let ctl: Arc<dyn NativePtyControl> = Arc::new(WinPtyControl {
                hpc: Mutex::new(hpc as usize),
                h_job: Mutex::new(h_job as usize),
                writer: Mutex::new(std::fs::File::from_raw_handle(in_write as _)),
            });
            let reader = WinPtyReader {
                pipe_read: std::fs::File::from_raw_handle(out_read as _),
                h_process: pi.h_process as usize,
            };
            Ok((shell_name, pi.dw_process_id, ctl, reader))
        }
    }

    pub fn spawn_pty_reader_loop(
        term_id: String,
        gate: Arc<FlowGate>,
        mut reader: WinPtyReader,
        sessions: Arc<Mutex<HashMap<String, ManagedPtyEntry>>>,
        global_listeners: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<PtyOutboundEvent>>>>,
    ) {
        let _ = std::thread::Builder::new()
            .name(format!("kuku-conpty-{term_id}"))
            .spawn(move || {
                let mut buf = [0u8; 16 * 1024];
                'read_loop: loop {
                    {
                        let Ok(mut st) = gate.state.lock() else {
                            break 'read_loop;
                        };
                        while st.is_credit_blocked() {
                            match gate.cv.wait_timeout(st, Duration::from_millis(250)) {
                                Ok((next_st, _)) => st = next_st,
                                Err(_) => break 'read_loop,
                            }
                        }
                        if st.closed_by_user {
                            break 'read_loop;
                        }
                    }
                    match reader.pipe_read.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            dispatch_pty_chunk(&term_id, &gate, &sessions, &global_listeners, &buf[..n]);
                        }
                        Err(_) => break,
                    }
                }
                let exit_code = unsafe {
                    let h = std::mem::replace(&mut reader.h_process, 0) as HANDLE;
                    if !h.is_null() {
                        let _ = WaitForSingleObject(h, 500);
                        let mut code: u32 = 0;
                        let got = if GetExitCodeProcess(h, &mut code) != 0 && code != 259 {
                            Some(code as i32)
                        } else {
                            None
                        };
                        let _ = CloseHandle(h);
                        got
                    } else {
                        None
                    }
                };
                finalize_exited_session(&term_id, &gate, &sessions, &global_listeners, exit_code);
            });
    }

    const POWERSHELL_EXEC_BOOTSTRAP: &str = "$ProgressPreference = 'SilentlyContinue'; \
$utf8 = [System.Text.UTF8Encoding]::new($false); \
[Console]::InputEncoding = $utf8; \
[Console]::OutputEncoding = $utf8; \
$OutputEncoding = $utf8; \
try { chcp.com 65001 >$null 2>$null } catch {}; \
$global:LASTEXITCODE = 0; \
$__kuku_s = $env:KUKU_EXEC_SCRIPT; \
Remove-Item Env:KUKU_EXEC_SCRIPT -ErrorAction SilentlyContinue; \
& ([ScriptBlock]::Create($__kuku_s)); \
if ($LASTEXITCODE -ne $null -and $LASTEXITCODE -ne 0) { exit $LASTEXITCODE }";

    pub struct StatelessProcessJobGuard {
        h_job: usize,
    }

    impl StatelessProcessJobGuard {
        pub fn attach(child: &tokio::process::Child) -> Self {
            let Some(raw_proc) = child.raw_handle() else {
                return Self { h_job: 0 };
            };
            unsafe {
                let h_job = CreateJobObjectW(ptr::null(), ptr::null());
                if h_job.is_null() {
                    return Self { h_job: 0 };
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let _ = SetInformationJobObject(
                    h_job,
                    JOB_OBJECT_EXTENDED_LIMIT_CLASS,
                    &info as *const _ as *const c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if AssignProcessToJobObject(h_job, raw_proc as HANDLE) == 0 {
                    let _ = CloseHandle(h_job);
                    return Self { h_job: 0 };
                }
                Self {
                    h_job: h_job as usize,
                }
            }
        }

        pub fn terminate_tree_now(&mut self) {
            if self.h_job != 0 {
                unsafe {
                    let _ = TerminateJobObject(self.h_job as HANDLE, 1);
                    let _ = CloseHandle(self.h_job as HANDLE);
                }
                self.h_job = 0;
            }
        }
    }

    impl Drop for StatelessProcessJobGuard {
        fn drop(&mut self) {
            if self.h_job != 0 {
                unsafe {
                    let _ = CloseHandle(self.h_job as HANDLE);
                }
                self.h_job = 0;
            }
        }
    }

    fn decode_win_acp_slice(slice: &[u8]) -> String {
        if slice.is_empty() {
            return String::new();
        }
        if let Ok(s) = std::str::from_utf8(slice) {
            return s.to_owned();
        }
        if slice.len() > i32::MAX as usize {
            return String::from_utf8_lossy(slice).into_owned();
        }
        unsafe {
            let needed = MultiByteToWideChar(
                0, // CP_ACP
                0,
                slice.as_ptr(),
                slice.len() as i32,
                ptr::null_mut(),
                0,
            );
            if needed <= 0 {
                return String::from_utf8_lossy(slice).into_owned();
            }
            let mut wide = vec![0u16; needed as usize];
            let written = MultiByteToWideChar(
                0, // CP_ACP
                0,
                slice.as_ptr(),
                slice.len() as i32,
                wide.as_mut_ptr(),
                needed,
            );
            if written <= 0 {
                return String::from_utf8_lossy(slice).into_owned();
            }
            String::from_utf16_lossy(&wide[..written as usize])
        }
    }

    pub fn decode_pipe_bytes_win_acp_fallback(raw: &[u8]) -> String {
        let mut out = String::with_capacity(raw.len());
        let mut start = 0usize;
        for (idx, &b) in raw.iter().enumerate() {
            if b == b'\n' {
                out.push_str(&decode_win_acp_slice(&raw[start..=idx]));
                start = idx + 1;
            }
        }
        if start < raw.len() {
            out.push_str(&decode_win_acp_slice(&raw[start..]));
        }
        out
    }

    pub fn build_stateless_login_command(
        command: &str,
        args: &[String],
        shell_hint: Option<&str>,
        cwd: Option<&str>,
        extra_env: &HashMap<String, String>,
    ) -> Result<tokio::process::Command, String> {
        use std::os::windows::process::CommandExt;

        if command.contains('\0') || args.iter().any(|a| a.contains('\0')) {
            return Err("INVALID_ARGUMENT: command and arguments must not contain NUL bytes".to_owned());
        }
        if shell_hint.is_some_and(|s| s.contains('\0')) || cwd.is_some_and(|c| c.contains('\0')) {
            return Err("INVALID_ARGUMENT: shell and cwd must not contain NUL bytes".to_owned());
        }
        super::validate_extra_env_no_nul(extra_env)?;

        let default_home = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| PathBuf::from(r"C:\"));
        let work_dir = super::resolve_and_validate_exec_cwd(cwd, &default_home)?;
        let direct = super::is_direct_exec_mode(args, shell_hint);

        let mut is_powershell_bootstrap = false;
        let mut std_cmd = if direct {
            let mut c = std::process::Command::new(command);
            c.args(args);
            c
        } else {
            let hint = shell_hint.unwrap_or("powershell").trim().to_ascii_lowercase();
            if hint == "cmd" || hint == "cmd.exe" {
                let mut c = std::process::Command::new("cmd.exe");
                c.raw_arg(format!("/D /S /C \"chcp 65001 >nul 2>nul & {command}\""));
                c
            } else if hint == "wsl" || hint == "wsl.exe" {
                let mut c = std::process::Command::new("wsl.exe");
                c.args(["--", "sh", "-lc", command]);
                c
            } else {
                let ps_exe = if hint == "pwsh" || hint == "pwsh.exe" {
                    "pwsh.exe"
                } else {
                    "powershell.exe"
                };
                is_powershell_bootstrap = true;
                let mut c = std::process::Command::new(ps_exe);
                c.args([
                    "-NoLogo",
                    "-NoProfile",
                    "-NonInteractive",
                    "-InputFormat",
                    "None",
                    "-OutputFormat",
                    "Text",
                    "-Command",
                    POWERSHELL_EXEC_BOOTSTRAP,
                ]);
                c
            }
        };
        std_cmd.creation_flags(CREATE_NO_WINDOW);
        if let Some(reg_path) = read_win_registry_env_path() {
            let cur = std::env::var("PATH").unwrap_or_default();
            let mut merged_parts: Vec<String> = reg_path
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            for seg in cur.split(';').map(str::trim).filter(|s| !s.is_empty()) {
                if !merged_parts.iter().any(|e| e.eq_ignore_ascii_case(seg)) {
                    merged_parts.push(seg.to_owned());
                }
            }
            std_cmd.env("Path", merged_parts.join(";"));
        }
        std_cmd.current_dir(work_dir);
        for (k, v) in extra_env {
            let kt = k.trim();
            if !kt.is_empty()
                && !kt.contains('=')
                && !kt.contains('\0')
                && !v.contains('\0')
                && !super::is_dangerous_extra_env_key(kt)
            {
                std_cmd.env(kt, v);
            }
        }
        if is_powershell_bootstrap {
            std_cmd.env("KUKU_EXEC_SCRIPT", command);
        }
        Ok(tokio::process::Command::from(std_cmd))
    }

    pub fn probe_foreground_cmd(_pid: u32, fallback: &str) -> String {
        fallback.to_owned()
    }

    pub fn probe_process_cwd(_pid: u32) -> Option<String> {
        None
    }

    pub fn verify_os_password_non_unlocking(username_hint: Option<&str>, password: &str) -> bool {
        if password.is_empty() || password.contains('\0') {
            return false;
        }
        let fallback_user = std::env::var("USERNAME").unwrap_or_default();
        let raw_user = username_hint
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .unwrap_or(&fallback_user);
        if raw_user.is_empty() {
            return false;
        }
        let (domain, account) = if let Some((d, u)) = raw_user.split_once('\\') {
            (d, u)
        } else {
            (".", raw_user)
        };
        let user_w: Vec<u16> = account.encode_utf16().chain(std::iter::once(0)).collect();
        let domain_w: Vec<u16> = domain.encode_utf16().chain(std::iter::once(0)).collect();
        let pass_w: Vec<u16> = password.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let mut h_tok: HANDLE = ptr::null_mut();
            let ok = LogonUserW(
                user_w.as_ptr(),
                domain_w.as_ptr(),
                pass_w.as_ptr(),
                LOGON32_LOGON_INTERACTIVE,
                LOGON32_PROVIDER_DEFAULT,
                &mut h_tok,
            );
            if ok != 0 && !h_tok.is_null() {
                let _ = CloseHandle(h_tok);
                return true;
            }
        }
        false
    }

    pub fn open_local_co_view(_mux_dir: &Path, term_id: &str) -> Result<String, String> {
        if !super::is_safe_mux_session_id(term_id) {
            return Err("invalid session id".to_owned());
        }
        if let Some(local_app) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            let wt = local_app
                .join("Microsoft")
                .join("WindowsApps")
                .join("wt.exe");
            if wt.is_file()
                && std::process::Command::new(&wt)
                    .args(["--title", &format!("KuKu Terminal ({term_id})")])
                    .spawn()
                    .is_ok()
            {
                return Ok("Windows Terminal".to_owned());
            }
        }
        {
            use std::os::windows::process::CommandExt;
            std::process::Command::new("cmd.exe")
                .creation_flags(CREATE_NO_WINDOW)
                .args(["/C", "start", "", "powershell.exe", "-NoLogo"])
                .spawn()
                .map_err(|e| format!("unable to open local console window: {e}"))?;
        }
        Ok("PowerShell".to_owned())
    }
}

#[cfg(any(target_os = "android", target_os = "ios", target_env = "ohos"))]
mod platform_pty {
    use super::*;

    pub struct MobileStubReader;

    #[allow(clippy::too_many_arguments)]
    pub fn spawn_native_pty(
        _mux_dir: &Path,
        _term_id: &str,
        _title_hint: Option<&str>,
        _persistent: bool,
        _cols: u16,
        _rows: u16,
        _shell_hint: Option<&str>,
        _cwd_hint: Option<&str>,
        _extra_env: &HashMap<String, String>,
    ) -> Result<(String, u32, Arc<dyn NativePtyControl>, MobileStubReader), String> {
        Err("PLATFORM_CAP_UNSUPPORTED: interactive PTY server is not supported on mobile sandbox".into())
    }

    pub fn spawn_pty_reader_loop(
        _term_id: String,
        _gate: Arc<FlowGate>,
        _reader: MobileStubReader,
        _sessions: Arc<Mutex<HashMap<String, ManagedPtyEntry>>>,
        _global_listeners: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<PtyOutboundEvent>>>>,
    ) {
    }

    pub fn probe_foreground_cmd(_pid: u32, fallback: &str) -> String {
        fallback.to_owned()
    }

    pub fn probe_process_cwd(_pid: u32) -> Option<String> {
        None
    }

    pub fn verify_os_password_non_unlocking(_username_hint: Option<&str>, _password: &str) -> bool {
        false
    }

    pub fn open_local_co_view(_mux_dir: &Path, _term_id: &str) -> Result<String, String> {
        Err("local terminal co-viewing is unavailable on mobile OS".into())
    }
}

use platform_pty::{
    probe_foreground_cmd, probe_process_cwd, spawn_native_pty, spawn_pty_reader_loop,
};
#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
use platform_pty::build_stateless_login_command;

/// Probes the host's terminal multiplexer backend (`kuku-mux` / `conpty` / `native-pty`), version, and shells.
pub fn probe_terminal_mux_info(mux_dir_opt: Option<&Path>) -> KukuMuxProbeInfo {
    let mux_dir = mux_dir_opt
        .map(Path::to_path_buf)
        .unwrap_or_else(|| resolve_default_mux_dir(None));
    let socket_path = mux_dir.join("kuku-mux.sock");
    #[cfg(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))))]
    {
        let (available_shells, default_shell) = platform_pty::list_available_shells();
        if let Some((bin, ver, _)) = platform_pty::probe_kuku_mux_binary() {
            return KukuMuxProbeInfo {
                mux_backend: "kuku-mux".to_owned(),
                mux_version: Some(ver),
                binary_path: Some(bin),
                socket_path,
                available_shells,
                default_shell,
                supports_local_co_view: cfg!(target_os = "macos")
                    || std::env::var_os("DISPLAY").is_some()
                    || std::env::var_os("WAYLAND_DISPLAY").is_some(),
            };
        }
        KukuMuxProbeInfo {
            mux_backend: "native-pty".to_owned(),
            mux_version: None,
            binary_path: None,
            socket_path,
            available_shells,
            default_shell,
            supports_local_co_view: false,
        }
    }
    #[cfg(target_os = "windows")]
    {
        let (available_shells, default_shell) = platform_pty::list_available_shells();
        KukuMuxProbeInfo {
            mux_backend: "conpty".to_owned(),
            mux_version: Some("ConPTY".to_owned()),
            binary_path: None,
            socket_path,
            available_shells,
            default_shell,
            supports_local_co_view: false,
        }
    }
    #[cfg(any(target_os = "android", target_os = "ios", target_env = "ohos"))]
    {
        KukuMuxProbeInfo {
            mux_backend: "unsupported".to_owned(),
            mux_version: None,
            binary_path: None,
            socket_path,
            available_shells: Vec::new(),
            default_shell: String::new(),
            supports_local_co_view: false,
        }
    }
}

/// Verifies the host OS user account password (`dscl -authonly` on macOS, `LogonUserW` on Windows)
/// WITHOUT unlocking the physical lock screen.
pub fn verify_host_os_password_non_unlocking(username_hint: Option<&str>, password: &str) -> bool {
    platform_pty::verify_os_password_non_unlocking(username_hint, password)
}

/// Opens a visible local terminal window (`Terminal.app` / `Windows Terminal` / desktop terminal)
/// attached to `term_id` on the host machine for dual-end real-time co-viewing.
pub fn open_local_terminal_co_view_in_dir(mux_dir: &Path, term_id: &str) -> Result<String, String> {
    platform_pty::open_local_co_view(mux_dir, term_id)
}

/// Lists active local `kuku-mux` sessions directly from `mux_dir` for `kuku-remote-agent lterm list`.
pub fn cli_local_mux_list(mux_dir: &Path) -> Result<Vec<RemoteTerminalSummary>, String> {
    #[cfg(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))))]
    {
        let items = platform_pty::discover_live_mux_sessions(mux_dir);
        Ok(items
            .into_iter()
            .map(|it| RemoteTerminalSummary {
                term_id: it.term_id,
                custom_title: it.custom_title,
                osc_title: String::new(),
                shell: it.shell_name.clone(),
                foreground_cmd: it.fg_cmd,
                cwd: it.cwd,
                pid: it.pane_pid,
                cols: it.cols,
                rows: it.rows,
                state: "idle_shell".to_owned(),
                exit_code: None,
                current_offset: 0,
                bell_pending: false,
                created_at_ms: it.created_at_ms,
                attached_viewers: 0,
            })
            .collect())
    }
    #[cfg(not(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos")))))]
    {
        let _ = mux_dir;
        Ok(Vec::new())
    }
}

pub fn cli_local_mux_has(mux_dir: &Path, term_id: &str) -> bool {
    if !is_safe_mux_session_id(term_id) {
        return false;
    }
    #[cfg(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))))]
    {
        let sock = mux_dir.join("kuku-mux.sock");
        if !sock.exists() {
            return false;
        }
        if let Some((bin, _, _)) = platform_pty::probe_kuku_mux_binary() {
            return std::process::Command::new(bin)
                .arg("-S")
                .arg(&sock)
                .args(["has-session", "-t", term_id])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
        }
    }
    let _ = mux_dir;
    false
}

pub fn cli_local_mux_kill(mux_dir: &Path, term_id: &str) -> Result<(), String> {
    if !is_safe_mux_session_id(term_id) {
        return Err("invalid session id".to_owned());
    }
    #[cfg(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))))]
    {
        let (bin, _, _) = platform_pty::probe_kuku_mux_binary()
            .ok_or_else(|| "kuku-mux session binary not found".to_owned())?;
        let sock = mux_dir.join("kuku-mux.sock");
        let st = std::process::Command::new(bin)
            .arg("-S")
            .arg(&sock)
            .args(["kill-session", "-t", term_id])
            .output()
            .map_err(|e| format!("kill-session failed: {e}"))?;
        let _ = std::fs::remove_file(mux_dir.join(format!("{term_id}.conf")));
        let _ = std::fs::remove_file(mux_dir.join(format!("{term_id}.exit")));
        if !st.status.success() {
            return Err(String::from_utf8_lossy(&st.stderr).trim().to_owned());
        }
        Ok(())
    }
    #[cfg(not(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos")))))]
    {
        let _ = mux_dir;
        Err("local mux kill requires Unix kuku-mux".to_owned())
    }
}

pub fn cli_local_mux_rename(mux_dir: &Path, term_id: &str, title: &str) -> Result<(), String> {
    if !is_safe_mux_session_id(term_id) {
        return Err("invalid session id".to_owned());
    }
    #[cfg(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))))]
    {
        let (bin, _, _) = platform_pty::probe_kuku_mux_binary()
            .ok_or_else(|| "kuku-mux session binary not found".to_owned())?;
        let clean: String = title.chars().filter(|c| !c.is_control()).take(64).collect();
        let sock = mux_dir.join("kuku-mux.sock");
        let st = std::process::Command::new(bin)
            .arg("-S")
            .arg(&sock)
            .args(["rename-window", "-t", &format!("{term_id}:0"), &clean])
            .output()
            .map_err(|e| format!("rename-window failed: {e}"))?;
        if !st.status.success() {
            return Err(String::from_utf8_lossy(&st.stderr).trim().to_owned());
        }
        Ok(())
    }
    #[cfg(not(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos")))))]
    {
        let _ = (mux_dir, title);
        Err("local mux rename requires Unix kuku-mux".to_owned())
    }
}

pub fn cli_local_mux_new_or_attach(
    mux_dir: &Path,
    term_id_opt: Option<&str>,
    title_opt: Option<&str>,
    detached: bool,
) -> Result<String, String> {
    if std::env::var("KUKU_IN_MUX").ok().as_deref() == Some("1") {
        return Err(
            "Local terminal operations are not allowed inside an active KuKu mux session"
                .to_owned(),
        );
    }
    #[cfg(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))))]
    {
        let (bin, _, bundled_terminfo) = platform_pty::probe_kuku_mux_binary()
            .ok_or_else(|| "kuku-mux session binary not found".to_owned())?;
        let _ = std::fs::create_dir_all(mux_dir);
        let sock = mux_dir.join("kuku-mux.sock");
        let term_id = match term_id_opt.map(str::trim).filter(|s| !s.is_empty()) {
            Some(existing) => {
                if !is_safe_mux_session_id(existing) {
                    return Err("invalid session id".to_owned());
                }
                existing.to_owned()
            }
            None => format!("term-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
        };

        if !cli_local_mux_has(mux_dir, &term_id) {
            if term_id_opt.is_some() {
                return Err(format!("session '{term_id}' does not exist"));
            }
            let conf_path = mux_dir.join(format!("{term_id}.conf"));
            let (_, shell_path, _) = platform_pty::resolve_user_home_and_shell(None);
            let shell_str = shell_path.to_string_lossy();
            let cmd_str = format!(
                "umask 022; unset TMUX TMUX_PANE; export KUKU_IN_MUX=1; exec '{shell_str}' -l"
            );
            platform_pty::write_mux_session_conf(&conf_path, "xterm-256color", &cmd_str)?;
            let mut create = std::process::Command::new(&bin);
            create
                .arg("-f")
                .arg(&conf_path)
                .arg("-S")
                .arg(&sock)
                .args([
                    "new-session",
                    "-d",
                    "-s",
                    &term_id,
                    "-n",
                    title_opt.unwrap_or("shell"),
                ]);
            if let Some(ref ti) = bundled_terminfo {
                create.env("TERMINFO", ti);
            }
            let out = create
                .output()
                .map_err(|e| format!("new-session failed: {e}"))?;
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
            }
        }
        if !detached {
            let mut att = std::process::Command::new(&bin);
            att.arg("-S")
                .arg(&sock)
                .args(["attach-session", "-f", "ignore-size", "-t", &term_id]);
            if let Some(ref ti) = bundled_terminfo {
                att.env("TERMINFO", ti);
            }
            let _ = att.status();
        }
        Ok(term_id)
    }
    #[cfg(not(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos")))))]
    {
        let _ = (mux_dir, term_id_opt, title_opt, detached);
        Err("local mux attach requires Unix kuku-mux".to_owned())
    }
}

#[cfg(any(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))), windows))]
fn dispatch_pty_chunk(
    term_id: &str,
    gate: &Arc<FlowGate>,
    sessions: &Arc<Mutex<HashMap<String, ManagedPtyEntry>>>,
    global_listeners: &Arc<Mutex<HashMap<String, mpsc::UnboundedSender<PtyOutboundEvent>>>>,
    raw: &[u8],
) {
    let mut notify_meta = false;
    let mut osc_clip_txt: Option<String> = None;
    let mut targets: Vec<(u16, u64, mpsc::UnboundedSender<PtyOutboundEvent>)> = Vec::new();

    if let Ok(mut st) = gate.state.lock() {
        let (start_off, ev) = st.append_output(raw);
        if ev.bell_triggered || ev.osc_title.is_some() || ev.osc_cwd.is_some() {
            notify_meta = true;
        }
        if let Some(b64) = ev.osc_clipboard_b64
            && let Some(decoded) = crate::ws::base64_decode(&b64)
                && let Ok(txt) = String::from_utf8(decoded) {
                    osc_clip_txt = Some(txt);
                }
        st.viewers.retain(|_, v| !v.tx.is_closed());
        for v in st.viewers.values() {
            targets.push((v.term_num, start_off, v.tx.clone()));
        }
    }

    for (term_num, base_off, tx) in targets {
        let mut cursor = 0usize;
        while cursor < raw.len() {
            let end = (cursor + MAX_TERM_DATA_CHUNK).min(raw.len());
            let _ = tx.send(PtyOutboundEvent::Output {
                term_id: term_id.to_owned(),
                term_num,
                stream_offset: base_off + (cursor as u64),
                data: raw[cursor..end].to_vec(),
            });
            cursor = end;
        }
        if let Some(ref clip) = osc_clip_txt {
            let _ = tx.send(PtyOutboundEvent::OscClipboard {
                term_id: term_id.to_owned(),
                text: clip.clone(),
            });
        }
    }

    if notify_meta {
        let all_summaries: Vec<RemoteTerminalSummary> = sessions
            .lock()
            .ok()
            .map(|m| {
                let mut v: Vec<_> = m
                    .values()
                    .filter_map(|e| e.gate.state.lock().ok().map(|s| s.summary()))
                    .collect();
                v.sort_by_key(|s| s.created_at_ms);
                v
            })
            .unwrap_or_default();
        if !all_summaries.is_empty()
            && let Ok(mut listeners) = global_listeners.lock() {
                listeners.retain(|_, tx| {
                    tx.send(PtyOutboundEvent::MetadataChanged {
                        sessions: all_summaries.clone(),
                    })
                    .is_ok()
                });
            }
    }
}

#[cfg(any(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))), windows))]
fn finalize_exited_session(
    term_id: &str,
    gate: &Arc<FlowGate>,
    sessions: &Arc<Mutex<HashMap<String, ManagedPtyEntry>>>,
    global_listeners: &Arc<Mutex<HashMap<String, mpsc::UnboundedSender<PtyOutboundEvent>>>>,
    exit_code: Option<i32>,
) {
    let mut attached = Vec::new();
    let mut closed_by_user = false;
    if let Ok(mut st) = gate.state.lock() {
        st.exited = true;
        st.exit_code = exit_code;
        st.raw_ring.clear();
        st.raw_ring.shrink_to_fit();
        st.ring_start_offset = st.current_offset;
        st.vt.cap_scrollback(500);
        closed_by_user = st.closed_by_user;
        for v in st.viewers.values() {
            attached.push((v.term_num, v.tx.clone()));
        }
    }
    gate.cv.notify_all();

    if !closed_by_user
        && let Ok(mut map) = sessions.lock()
            && let Some(entry) = map.get_mut(term_id) {
                entry.ctl = None;
            }

    let reason = match exit_code {
        Some(0) => "exited_ok".to_owned(),
        Some(code) => format!("exited_code_{code}"),
        None => "terminated".to_owned(),
    };
    for (term_num, tx) in attached {
        let _ = tx.send(PtyOutboundEvent::Exited {
            term_id: term_id.to_owned(),
            term_num,
            exit_code,
            reason: reason.clone(),
        });
    }

    let all_summaries: Vec<RemoteTerminalSummary> = sessions
        .lock()
        .ok()
        .map(|m| {
            let mut v: Vec<_> = m
                .values()
                .filter_map(|e| e.gate.state.lock().ok().map(|s| s.summary()))
                .collect();
            v.sort_by_key(|s| s.created_at_ms);
            v
        })
        .unwrap_or_default();

    if let Ok(mut listeners) = global_listeners.lock() {
        listeners.retain(|_, tx| {
            tx.send(PtyOutboundEvent::MetadataChanged {
                sessions: all_summaries.clone(),
            })
            .is_ok()
        });
    }
}

#[cfg(all(test, unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn multi_session_pty_survives_detach_reattaches_both_delta_and_snapshot_and_keeps_tombstone() {
        let mgr = PtySessionManager::new();
        let (tx1, mut rx1) = mpsc::unbounded_channel();
        let opened1 = mgr
            .open_terminal(
                "viewer-a",
                1,
                OpenPtyRequest {
                    custom_title: Some("Claude-Task-1".into()),
                    shell: Some("/bin/sh".into()),
                    cols: 80,
                    rows: 24,
                    cwd: None,
                    env: HashMap::new(),
                    persistent: true,
                },
                tx1.clone(),
            )
            .expect("open session 1");

        let opened2 = mgr
            .open_terminal(
                "viewer-a",
                2,
                OpenPtyRequest {
                    custom_title: Some("Codex-Task-2".into()),
                    shell: Some("/bin/sh".into()),
                    cols: 80,
                    rows: 24,
                    cwd: None,
                    env: HashMap::new(),
                    persistent: true,
                },
                tx1,
            )
            .expect("open session 2");

        assert_eq!(mgr.list_terminals().len(), 2);

        mgr.write_by_term_num("viewer-a", 1, b"echo KUKU_MULTI_SESS_ONE\n")
            .unwrap();
        mgr.write_by_term_num(
            "viewer-a",
            2,
            b"printf '\\033[?1049h\\033[2;2HTUI_ALT_ALIVE\\007'\n",
        )
        .unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        let mut got1 = Vec::new();
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(60), rx1.recv()).await
                && let PtyOutboundEvent::Output { term_num: 1, data, .. } = ev {
                    got1.extend_from_slice(&data);
                    if String::from_utf8_lossy(&got1).contains("KUKU_MULTI_SESS_ONE") {
                        break;
                    }
                }
        }
        assert!(String::from_utf8_lossy(&got1).contains("KUKU_MULTI_SESS_ONE"));

        // Disconnect viewer-a completely -> BOTH persistent sessions MUST stay alive!
        mgr.on_connection_disconnected("viewer-a");
        tokio::time::sleep(Duration::from_millis(80)).await;
        let list_after_drop = mgr.list_terminals();
        assert_eq!(list_after_drop.len(), 2);
        assert!(list_after_drop.iter().all(|s| s.state != "exited"));

        // Reconnect from a brand-new viewer-b (e.g. mobile phone) with `known_offset = None` -> `vt_snapshot`!
        let (tx2, _rx2) = mpsc::unbounded_channel();
        let reattached_tui = mgr
            .attach_terminal("viewer-b", &opened2.summary.term_id, 5, 80, 24, None, tx2.clone())
            .expect("reattach session 2 via vt_snapshot");
        assert_eq!(reattached_tui.hydrate_mode, "vt_snapshot");
        let (_, plain_snap, _) = mgr
            .read_by_term_id(&opened2.summary.term_id, true, None)
            .unwrap();
        assert!(
            plain_snap.contains("TUI_ALT_ALIVE"),
            "alternate screen TUI must reconstruct cleanly without garbling: {plain_snap}"
        );

        // Exit session 1 naturally (`exit 0`) while detached -> must remain as `exited` tombstone with exit_code 0!
        mgr.write_by_term_id(&opened1.summary.term_id, b"exit 0\n")
            .unwrap();
        let mut saw_tombstone = false;
        for _ in 0..40 {
            let list = mgr.list_terminals();
            if let Some(s1) = list.iter().find(|s| s.term_id == opened1.summary.term_id)
                && s1.state == "exited" && s1.exit_code == Some(0) {
                    saw_tombstone = true;
                    break;
                }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        assert!(saw_tombstone, "completed task must retain exited tombstone with exit_code=0");

        mgr.close_terminal(&opened1.summary.term_id, true).unwrap();
        mgr.close_terminal(&opened2.summary.term_id, true).unwrap();
        assert!(mgr.list_terminals().is_empty());
    }

    #[tokio::test]
    async fn stateless_exec_command_hydrates_env_and_enforces_timeout() {
        let mut env = HashMap::new();
        env.insert("KUKU_TEST_VAR".into(), "ok_2026".into());
        let res = exec_login_shell_command(
            "printf \"%s\" \"$KUKU_TEST_VAR\"",
            Some("/bin/sh"),
            None,
            &env,
            Some(5_000),
            None,
        )
        .await
        .unwrap();
        assert_eq!(res.exit_code, Some(0));
        assert!(!res.timed_out);
        assert_eq!(res.stdout.trim(), "ok_2026");

        let timed_out = exec_login_shell_command(
            "sleep 5",
            Some("/bin/sh"),
            None,
            &HashMap::new(),
            Some(250),
            None,
        )
        .await
        .unwrap();
        assert!(timed_out.timed_out);
    }

    #[tokio::test]
    async fn osc_title_and_bell_broadcast_metadata_changed_in_realtime() {
        let mgr = PtySessionManager::new();
        let (global_tx, mut global_rx) = mpsc::unbounded_channel();
        mgr.register_connection_listener("observer-1", global_tx);

        let (viewer_tx, _viewer_rx) = mpsc::unbounded_channel();
        let opened = mgr
            .open_terminal(
                "viewer-meta",
                1,
                OpenPtyRequest {
                    custom_title: Some("Initial".into()),
                    shell: Some("/bin/sh".into()),
                    cols: 80,
                    rows: 24,
                    cwd: None,
                    env: HashMap::new(),
                    persistent: true,
                },
                viewer_tx,
            )
            .expect("open session");

        // 1. Live shell BEL rings through the PTY reader -> triggers real-time MetadataChanged
        mgr.write_by_term_id(&opened.summary.term_id, b"printf '\\007'\n")
            .unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        let mut saw_bell_meta = false;
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(ev)) =
                tokio::time::timeout(Duration::from_millis(80), global_rx.recv()).await
                && let PtyOutboundEvent::MetadataChanged { sessions } = ev
                    && sessions
                        .iter()
                        .any(|s| s.term_id == opened.summary.term_id && s.bell_pending)
                    {
                        saw_bell_meta = true;
                        break;
                    }
        }
        assert!(
            saw_bell_meta,
            "global listener must receive MetadataChanged immediately when PTY emits BEL"
        );

        // 2. Direct OSC 0 title chunk -> triggers real-time MetadataChanged with updated osc_title
        let gate = mgr
            .sessions
            .lock()
            .unwrap()
            .get(&opened.summary.term_id)
            .unwrap()
            .gate
            .clone();
        dispatch_pty_chunk(
            &opened.summary.term_id,
            &gate,
            &mgr.sessions,
            &mgr.global_listeners,
            b"\x1b]0;LiveTitle123\x07",
        );
        let mut saw_live_title = false;
        while let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(120), global_rx.recv()).await
        {
            if let PtyOutboundEvent::MetadataChanged { sessions } = ev
                && sessions
                    .iter()
                    .any(|s| s.term_id == opened.summary.term_id && s.osc_title == "LiveTitle123")
                {
                    saw_live_title = true;
                    break;
                }
        }
        assert!(
            saw_live_title,
            "global listener must receive MetadataChanged immediately when OSC title updates"
        );
        mgr.close_terminal(&opened.summary.term_id, true).unwrap();
    }

    #[cfg(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))))]
    #[tokio::test]
    async fn closed_pty_sessions_reap_child_processes_with_zero_zombies() {
        let mgr = PtySessionManager::new();
        let (viewer_tx, _viewer_rx) = mpsc::unbounded_channel();
        // Open a non-persistent direct `openpty` session (`persistent: false` bypasses `kuku-mux`)
        let opened = mgr
            .open_terminal(
                "viewer-reap",
                1,
                OpenPtyRequest {
                    custom_title: Some("ReapCheck".into()),
                    shell: Some("/bin/sh".into()),
                    cols: 80,
                    rows: 24,
                    cwd: None,
                    env: HashMap::new(),
                    persistent: false,
                },
                viewer_tx,
            )
            .expect("open non-persistent pty");
        let child_pid = opened.summary.pid as libc::pid_t;
        assert!(child_pid > 0);

        // Spawn an orphan background grandchild holding inherited fds, then close the terminal
        mgr.write_by_term_id(&opened.summary.term_id, b"(sleep 2 >/dev/null 2>&1 &)\n")
            .unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        mgr.close_terminal(&opened.summary.term_id, true).unwrap();

        // Within <= 500ms, `waitpid(child_pid, ..., WNOHANG)` MUST return -1 (ECHILD), proving
        // `UnixPtyReader` reaped the child and zero `<defunct>` zombie remains!
        let deadline = std::time::Instant::now() + Duration::from_millis(600);
        let mut reaped = false;
        while std::time::Instant::now() < deadline {
            let mut status: libc::c_int = 0;
            let rc = unsafe { libc::waitpid(child_pid, &mut status, libc::WNOHANG) };
            if rc == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD) {
                reaped = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            reaped,
            "closed PTY child pid={child_pid} must be reaped (`ECHILD`), never left `<defunct>`"
        );
    }

    #[test]
    fn strip_powershell_clixml_removes_progress_unescapes_errors_and_preserves_normal_stderr() {
        let raw = concat!(
            "Enumerating objects: 12, done.\n",
            "#< CLIXML\r\n",
            "<Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\">",
            "<Obj S=\"progress\" RefId=\"0\"><TN RefId=\"0\"><T>System.Management.Automation.PSCustomObject</T></TN>",
            "<MS><I64 N=\"SourceId\">1</I64><Obj N=\"Record\" RefId=\"1\"><MS><S N=\"Activity\">Preparing modules for first use.</S>",
            "<PR><AV>Preparing modules...</AV><PC>45</PC></PR></MS></Obj></MS></Obj>",
            "<S S=\"Warning\">warn &lt;alpha&gt; &amp; &quot;beta&quot;_x000D__x000A_</S>",
            "<S S=\"Error\">fatal: path &apos;C:\\repo&apos; failed _xD83D__xDE80__x000A_</S>",
            "<S S=\"verbose\">hidden verbose stream</S>",
            "</Objs>\r\n",
            "To github.com:kukuvm/kukuvm.git\n"
        );
        let cleaned = strip_powershell_clixml(raw);
        assert!(
            !cleaned.contains("CLIXML")
                && !cleaned.contains("<Objs")
                && !cleaned.contains("Preparing modules")
                && !cleaned.contains("hidden verbose stream"),
            "CLIXML tags and progress records must be stripped completely: {cleaned}"
        );
        assert_eq!(
            cleaned,
            concat!(
                "Enumerating objects: 12, done.\n",
                "warn <alpha> & \"beta\"\n",
                "fatal: path 'C:\\repo' failed \u{1F680}\n",
                "To github.com:kukuvm/kukuvm.git\n"
            )
        );

        // Plain non-CLIXML stderr passes through untouched
        let plain = "remote: Counting objects: 100% (8/8), done.\n";
        assert_eq!(strip_powershell_clixml(plain), plain);
    }

    #[tokio::test]
    async fn normalize_exec_cwd_and_strict_invalid_cwd_rejection() {
        assert_eq!(
            normalize_exec_cwd_string(
                "/C:/Users/Administrator/repo",
                Path::new(r"C:\Users\Administrator"),
                true
            ),
            r"C:\Users\Administrator\repo"
        );
        assert_eq!(
            normalize_exec_cwd_string("~/workspace/kuku", Path::new("/Users/tester"), false),
            "/Users/tester/workspace/kuku"
        );
        let win_home = Path::new(r"C:\Users\FallbackDev");
        let expanded_win = normalize_exec_cwd_string(r"%USERPROFILE%\Desktop\demo", win_home, true);
        assert!(
            expanded_win.ends_with(r"\Desktop\demo") && !expanded_win.contains("%USERPROFILE%"),
            "unexpected expandedUSERPROFILE path: {expanded_win}"
        );

        #[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
        {
            let missing_cwd = "/definitely/nonexistent/kuku_invalid_cwd_99887766";
            let err = exec_login_shell_command_ext(
                "pwd",
                &[],
                None,
                None,
                Some(missing_cwd),
                &HashMap::new(),
                Some(3_000),
                None,
            )
            .await
            .expect_err("non-existent non-empty cwd must return INVALID_ARGUMENT error");
            assert!(
                err.starts_with("INVALID_ARGUMENT:") && err.contains(missing_cwd),
                "expected INVALID_ARGUMENT mentioning missing cwd, got: {err}"
            );
        }
    }

    #[cfg(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))))]
    #[tokio::test]
    async fn exec_login_shell_command_ext_direct_argv_stdin_and_timeout_partial_output() {
        let special_arg = "$UNEXPANDED_VAR \"double\" 'single' ; echo not_injected";
        let args = vec![
            "-c".to_owned(),
            "printf 'ARG=%s|IN=' \"$1\"; cat".to_owned(),
            "sh".to_owned(),
            special_arg.to_owned(),
        ];
        let res = exec_login_shell_command_ext(
            "/bin/sh",
            &args,
            Some("piped-payload-line\n"),
            Some("direct"),
            None,
            &HashMap::new(),
            Some(5_000),
            None,
        )
        .await
        .expect("direct argv + stdin execution");
        assert_eq!(res.exit_code, Some(0));
        assert!(!res.timed_out);
        assert_eq!(
            res.stdout,
            format!("ARG={special_arg}|IN=piped-payload-line\n")
        );

        // Partial stdout + stderr MUST be preserved when command times out while holding FDs open!
        let partial = exec_login_shell_command_ext(
            "printf 'PARTIAL_OUT_777\\n'; printf 'PARTIAL_ERR_888\\n' >&2; (sleep 10 &); sleep 10",
            &[],
            None,
            Some("/bin/sh"),
            None,
            &HashMap::new(),
            Some(300),
            None,
        )
        .await
        .expect("timeout returns Ok(ExecCommandOutcome { timed_out: true, .. })");
        assert!(partial.timed_out, "expected command to time out");
        assert!(
            partial.stdout.contains("PARTIAL_OUT_777"),
            "partial stdout must not be wiped on timeout: {:?}",
            partial.stdout
        );
        assert!(
            partial.stderr.contains("PARTIAL_ERR_888"),
            "partial stderr must not be wiped on timeout: {:?}",
            partial.stderr
        );
    }

    #[cfg(all(unix, not(any(target_os = "android", target_os = "ios", target_env = "ohos"))))]
    #[tokio::test]
    async fn exec_and_pty_reject_nul_bytes_and_filter_dangerous_loader_env_keys() {
        let nul_cmd = exec_login_shell_command_ext(
            "echo\0evil",
            &[],
            None,
            Some("/bin/sh"),
            None,
            &HashMap::new(),
            Some(2_000),
            None,
        )
        .await;
        assert!(nul_cmd.is_err());

        let nul_arg = exec_login_shell_command_ext(
            "/bin/echo",
            &["ok\0bad".to_owned()],
            None,
            Some("direct"),
            None,
            &HashMap::new(),
            Some(2_000),
            None,
        )
        .await;
        assert!(nul_arg.is_err());

        let mut nul_env = HashMap::new();
        nul_env.insert("SAFE_KEY".to_owned(), "bad\0val".to_owned());
        let nul_env_res = exec_login_shell_command_ext(
            "true",
            &[],
            None,
            Some("/bin/sh"),
            None,
            &nul_env,
            Some(2_000),
            None,
        )
        .await;
        assert!(nul_env_res.is_err());

        let mut hijack_env = HashMap::new();
        hijack_env.insert("LD_PRELOAD".to_owned(), "/tmp/evil.so".to_owned());
        hijack_env.insert("DYLD_INSERT_LIBRARIES".to_owned(), "/tmp/evil.dylib".to_owned());
        hijack_env.insert("BASH_ENV".to_owned(), "/tmp/evil.sh".to_owned());
        hijack_env.insert("ENV".to_owned(), "/tmp/evil_sh.sh".to_owned());
        hijack_env.insert("KUKU_SAFE_VAR".to_owned(), "allowed_val".to_owned());
        let res = exec_login_shell_command_ext(
            "printf '%s|%s|%s|%s|%s' \"${LD_PRELOAD:-}\" \"${DYLD_INSERT_LIBRARIES:-}\" \"${BASH_ENV:-}\" \"${ENV:-}\" \"${KUKU_SAFE_VAR:-}\"",
            &[],
            None,
            Some("/bin/sh"),
            None,
            &hijack_env,
            Some(3_000),
            None,
        )
        .await
        .expect("filtered env exec");
        assert_eq!(res.stdout, "||||allowed_val");
    }

    #[test]
    fn macos_used_memory_excludes_cached_files_and_clamps() {
        let gib = 1024 * 1024 * 1024u64;
        let total = 16 * gib;
        // 16 KB pages: internal=200k (~3.05G), purgeable=20k (~0.31G), wired=150k (~2.29G), compressor=50k (~0.76G)
        // Expected Activity Monitor Memory Used = (200k - 20k + 150k + 50k) * 16384 = 380k * 16384 = 6_225_920_000 (~5.80G),
        // independent of how many GB of external file cache exist!
        let used = compute_macos_memory_used_bytes(200_000, 20_000, 150_000, 50_000, 16_384, total);
        assert_eq!(used, 380_000 * 16_384);

        // Purgeable > internal saturates at 0 without underflow
        let sat = compute_macos_memory_used_bytes(100, 500, 1000, 200, 16_384, total);
        assert_eq!(sat, 1200 * 16_384);

        // Huge values clamp to total_bytes
        let clamped = compute_macos_memory_used_bytes(2_000_000, 0, 500_000, 500_000, 16_384, total);
        assert_eq!(clamped, total);

        #[cfg(target_os = "macos")]
        {
            let (_, _, hw_total, hw_used) = super::sample_os_mem_and_load(8);
            assert!(hw_total > 0);
            assert!(hw_used > 0 && hw_used <= hw_total);
        }
    }
}
