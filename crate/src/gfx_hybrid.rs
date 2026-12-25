//! Experimental KuKu-GFX v1 hybrid desktop encoding scheduler & sequence-watermark tracker
//! (`docs/34-KUKU-GFX-HYBRID-TILE-CODEC-ARCHITECTURE.md`).
//!
//! Keeps default `ClassicVideo` sessions at 0% overhead. When negotiated (`HybridGfxV1` or
//! `PureTileLite`):
//! - Tiny typing/UI updates (`<= 8%` dirty tiles) bypass the lossy video encoder via lossless
//!   `kuku-gfx` patches (`TilePatchBatch`).
//! - Larger motion frames (`> 8%` dirty tiles) skip GPU readback and attach an atomic
//!   `R8UI`-aligned dirty bitmap to `OP_VIDEO_FRAME` (`VIDEO_FLAG_HYBRID_MASK`).
//! - After `idle_delay_ms` (default `150ms`, `300ms` in Data Saver / narrowband), dirty tiles
//!   converge to pixel-exact sRGB under a token-bucket bitrate cap and `<= 48 KiB` batch ceiling.
//! - Consecutive `> 5ms` tile encode passes (15 strikes) emit `CircuitBreak(CpuOverload)`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use kuku_proto::{
    EXT_ID_GFX_TILE_PATCH_BATCH_V1, EXT_ID_GFX_TILE_PATCH_BATCH_V2, GfxCursorBitmapPacket,
    HybridGfxFallbackReason, HybridVideoPrefix, KrpError, MAX_EXT_ENVELOPE_PAYLOAD,
    MAX_TILE_MOVE_RECTS, MAX_TILE_PATCH_ITEMS, MoveRectOp, OP_EXT_ENVELOPE,
    TILE_PATCH_BATCH_V2_FLAG_HISTORY_CACHE, TILE_PATCH_BATCH_V2_FLAG_LZ4,
    TILE_PATCH_HISTORY_CACHE_SLOTS, TILE_PATCH_V2_HEADER_LEN, TILE_PATCH_V2_MAX_DIRECT_LITERAL_LEN,
    TILE_PATCH_V2_OP_DEDUP_RUN_TAG, TILE_PATCH_V2_OP_ESCAPE_LEN, TILE_PATCH_V2_OP_HISTORY_REF_BASE,
    TILE_PATCH_V2_OP_HISTORY_REF_END, TilePatchBatch, TilePatchItem,
};
use kuku_gfx::{
    DEFAULT_TILE_DIM, MAX_TILE_DIM, PixelFormat, SampleMode, ScrollScratch, TileEncoder, TileView,
    detect_2d_rect_move, detect_vertical_scroll_in_band, has_tile_changed, lz4_compress_block_into,
    lz4_decompress_block_into, lz4_max_compressed_size,
};

/// Owned counterpart to [`HybridVideoPrefix`] for storing on frame queues and returning across borrows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedHybridVideoPrefix {
    pub color_flags: u8,
    pub grid_cols: u8,
    pub dirty_tile_bitmap: Vec<u8>,
}

impl OwnedHybridVideoPrefix {
    pub fn as_wire(&self) -> HybridVideoPrefix<'_> {
        HybridVideoPrefix {
            color_flags: self.color_flags,
            grid_cols: self.grid_cols,
            dirty_tile_bitmap: &self.dirty_tile_bitmap,
        }
    }

    pub fn from_wire(p: HybridVideoPrefix<'_>) -> Self {
        Self {
            color_flags: p.color_flags,
            grid_cols: p.grid_cols,
            dirty_tile_bitmap: p.dirty_tile_bitmap.to_vec(),
        }
    }
}

/// Global host policy toggle controlling whether this desktop host accepts experimental KuKu-GFX.
static ALLOW_HOST_HYBRID_GFX: AtomicBool = AtomicBool::new(true);

pub fn host_allows_hybrid_gfx() -> bool {
    ALLOW_HOST_HYBRID_GFX.load(Ordering::Relaxed)
}

pub fn set_host_allows_hybrid_gfx(allow: bool) -> bool {
    ALLOW_HOST_HYBRID_GFX.store(allow, Ordering::Relaxed);
    allow
}

/// Little-Endian magic `"TILE"` (`0x454C4954`) for localhost `frame_ws` KuKu-GFX tile packets.
pub const LIVE_TILE_PATCH_MAGIC: u32 = 0x454C_4954;
/// Flag bit in `LIVE_H264_PACKET_MAGIC` 20-byte `pkt_flags` signaling an atomic `HybridVideoPrefix`.
pub const LIVE_H264_FLAG_HYBRID_MASK: u32 = 1 << 5;
/// Dirty-tile percentage threshold (`<= 8%`) for direct typing micro-bypass.
pub const MICRO_BYPASS_MAX_DIRTY_PCT: usize = 8;
/// Soft cap on encoded bytes emitted inside a single idle-convergence `TilePatchBatch`.
pub const MAX_IDLE_BATCH_BYTES: usize = 48 * 1024;
/// Safety ceiling on uncompressed V1 staging bytes accumulated before V2 packing so a screen full
/// of `HistoryCacheRef` hits stays bounded in RAM even when emitting hundreds of 4-byte refs.
const MAX_IDLE_V1_STAGING_WIRE_BYTES: usize = 512 * 1024;
/// Transient staging ceiling when `TilePatchBatch v2` is active so intra-batch `DedupRun` and
/// cross-frame `HistoryCacheRef` hits collapse into a single compact wire packet before shrinking.
const MAX_IDLE_V2_STAGING_WIRE_BYTES: usize = 16 * 1024 * 1024;
/// Per-pass tile encode duration threshold above which overload strikes increment.
pub const CPU_OVERLOAD_PASS_US: u128 = 5_000;
/// Per-tile encode cost ceiling (`µs`) paired with `CPU_OVERLOAD_PASS_US` to detect genuine CPU starvation
/// without false-tripping on large 2K/4K batch sweeps running at `15–50 µs/tile`.
#[cfg(not(debug_assertions))]
pub const CPU_OVERLOAD_PER_TILE_US: u128 = 450;
/// Relaxed ceiling under unoptimized debug/test builds (`opt-level = 0`) so parallel CI suites
/// do not false-trip on QHD debug tile sweeps while `record_encode_duration_for_test(6_000)` still trips.
#[cfg(debug_assertions)]
pub const CPU_OVERLOAD_PER_TILE_US: u128 = 4_500;
/// Deterministic CPU work-unit budget per idle convergence tick (`1` for solid `<= 32B` tiles, `8` for complex tiles = max `192` complex tiles/tick).
pub const MAX_IDLE_WORK_UNITS_PER_PASS: usize = 1_536;
/// Per-frame encoded batch ceiling for `PureTileLite` so dragged windows update atomically without mid-window splits.
pub const MAX_PURE_LITE_BATCH_BYTES: usize = 384 * 1024;
/// Consecutive overload passes before tripping automatic circuit breaker.
pub const CPU_OVERLOAD_STRIKE_LIMIT: u32 = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostTileState {
    SharpClean,
    LossyDirty { last_change_ms: u64, video_seq: u32 },
    PatchQueued { target_seq: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HybridHostStepOutcome {
    IdleNoChange,
    MicroTileBypass(TilePatchBatch),
    MotionVideoMask {
        dirty_tile_bitmap: Vec<u8>,
        grid_cols: u8,
        dirty_tiles: usize,
    },
    CircuitBreak(HybridGfxFallbackReason),
}

/// Outcome of attempting lossless pre-video bypass (micro-typing, 2D window drag, or scroll)
/// before submitting a frame to the hardware video encoder (`docs/34` §12.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreVideoBypassOutcome {
    Unchanged,
    Bypassed {
        ext_packet: Vec<u8>,
        is_drag_or_scroll: bool,
    },
    NeedFullVideo,
}

#[derive(Debug, Clone)]
struct PendingIdleStage {
    epoch: u64,
    tiles: Vec<(usize, u64, u32)>,
    history_commits: Vec<(u16, HostHistoryEntry)>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct HostHistoryEntry {
    h1: u64,
    h2: u64,
    len: u32,
    valid: bool,
}

/// Synchronized 1024-slot direct-mapped cross-frame tile payload cache (`docs/34` §12.2).
#[derive(Debug, Clone)]
pub struct KukuTileHistoryCache {
    slots: Vec<Option<Vec<u8>>>,
}

impl Default for KukuTileHistoryCache {
    fn default() -> Self {
        Self::new()
    }
}

impl KukuTileHistoryCache {
    pub fn new() -> Self {
        Self {
            slots: vec![None; TILE_PATCH_HISTORY_CACHE_SLOTS],
        }
    }

    pub fn clear(&mut self) {
        self.slots.fill(None);
    }

    #[inline]
    pub fn get(&self, slot: u16) -> Option<&[u8]> {
        self.slots
            .get(usize::from(slot))
            .and_then(|entry| entry.as_deref())
    }

    #[inline]
    pub fn insert(&mut self, payload: &[u8]) -> u16 {
        let slot = tile_payload_history_slot(payload);
        self.slots[usize::from(slot)] = Some(payload.to_vec());
        slot
    }
}

/// Computes the 10-bit direct-mapped slot index (`FNV-1a 64-bit & 1023`), matching TS `fnv1a64Slot10`.
#[inline]
pub fn tile_payload_history_slot(payload: &[u8]) -> u16 {
    (fnv1a_64(payload) & ((TILE_PATCH_HISTORY_CACHE_SLOTS - 1) as u64)) as u16
}

/// Structured host-side KuKu-GFX telemetry snapshot exported to `host.gfx` diagnostic logs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HybridGfxHostDiagStats {
    pub full_motion_frames: u64,
    pub exact_partial_frames: u64,
    pub static_refine_frames: u64,
    pub micro_bypass_batches: u64,
    pub idle_batches: u64,
    pub pure_lite_batches: u64,
    pub tiles_encoded: u64,
    pub patch_bytes_emitted: u64,
    pub move_rects_emitted: u64,
    pub max_pass_us: u64,
    pub max_pass_tiles: usize,
    pub max_per_tile_us: u64,
    pub current_overload_strikes: u32,
    pub peak_overload_strikes: u32,
    pub sharp_coverage_pct: f32,
    pub pending_dirty_tiles: usize,
    pub total_grid_tiles: usize,
    pub reached_full_converge_once: bool,
}

/// Hot-tile churn threshold (`0..=255`) above which idle sharpening is deferred & deprioritized
/// so video-in-window / animated GIF regions do not starve static text convergence.
pub const HOT_TILE_CHURN_THRESHOLD: u8 = 120;
/// Maximum newly-dirty low-churn tiles eligible for `0ms` active-typing companion micro-sharpening.
pub const INSTANT_MICRO_SHARPEN_MAX_TILES: usize = 8;
/// Updates spaced closer than this window (`> 5 Hz`) accumulate hot-tile churn heat; low-frequency
/// events such as a `~500ms` blinking text cursor decay heat instead of staying pinned as LossyDirty.
const HIGH_FREQ_CHURN_WINDOW_MS: u64 = 200;

pub struct HybridGfxHostScheduler {
    idle_delay_ms: u64,
    max_patch_kbps: u32,
    width: u32,
    height: u32,
    grid_cols: usize,
    grid_rows: usize,
    states: Vec<HostTileState>,
    churn_ema: Vec<u8>,
    ref_rgba: Vec<u8>,
    encoder: TileEncoder,
    scroll_scratch: ScrollScratch,
    phase: u8,
    token_bytes: f64,
    last_refill_ms: u64,
    overload_strikes: u32,
    scratch_tile: Vec<u8>,
    wire_buf: Vec<u8>,
    dirty_indices_scratch: Vec<(usize, usize)>,
    focus_norm: Option<(u16, u16)>,
    candidate_scratch: Vec<(u32, u32, usize, usize)>,
    stashed_idle_tile: Option<(u32, usize, usize, Vec<u8>)>,
    stashed_idle_buf: Vec<u8>,
    batch_v2_enabled: bool,
    history_cache_enabled: bool,
    host_history: Vec<HostHistoryEntry>,
    pending_idle_stage: Option<PendingIdleStage>,
    staged_tiles_scratch: Vec<(usize, u64, u32)>,
    next_idle_commit_epoch: u64,
    last_drag_delta: Option<(i32, i32)>,
    dirty_mask_scratch: Vec<u8>,
    move_tile_extents_scratch: Vec<(usize, usize, usize, usize)>,
    v2_items_scratch: Vec<(u8, u8, usize, usize)>,
    v2_dedup_hashes: Vec<(u64, u64, u16, usize, usize)>,
    v2_body_scratch: Vec<u8>,
    v2_lz4_scratch: Vec<u8>,
    v2_commit_scratch: Vec<(u16, HostHistoryEntry)>,
    v2_stage_seen_hashes: Vec<(u64, u64, u32)>,
    v2_stage_slot_overrides: Vec<(u16, HostHistoryEntry)>,
    diag_full_motion_frames: u64,
    diag_exact_partial_frames: u64,
    diag_static_refine_frames: u64,
    diag_micro_bypass_batches: u64,
    diag_idle_batches: u64,
    diag_pure_lite_batches: u64,
    diag_tiles_encoded: u64,
    diag_patch_bytes_emitted: u64,
    diag_move_rects_emitted: u64,
    diag_max_pass_us: u64,
    diag_max_pass_tiles: usize,
    diag_max_per_tile_us: u64,
    diag_peak_overload_strikes: u32,
    reached_full_converge_once: bool,
    first_converge_pending_report: bool,
}

impl HybridGfxHostScheduler {
    pub fn new(idle_delay_ms: u64, max_patch_kbps: u32) -> Self {
        let clamped_kbps = max_patch_kbps.max(256);
        let init_burst = Self::compute_max_token_burst(clamped_kbps);
        Self {
            idle_delay_ms: idle_delay_ms.clamp(50, 2_000),
            max_patch_kbps: clamped_kbps,
            width: 0,
            height: 0,
            grid_cols: 0,
            grid_rows: 0,
            states: Vec::new(),
            churn_ema: Vec::new(),
            ref_rgba: Vec::new(),
            encoder: TileEncoder::new(),
            scroll_scratch: ScrollScratch::new(),
            phase: 0,
            token_bytes: init_burst,
            last_refill_ms: 0,
            overload_strikes: 0,
            scratch_tile: Vec::with_capacity(4096),
            wire_buf: Vec::with_capacity(MAX_IDLE_BATCH_BYTES + 256),
            dirty_indices_scratch: Vec::with_capacity(256),
            focus_norm: None,
            candidate_scratch: Vec::new(),
            stashed_idle_tile: None,
            stashed_idle_buf: Vec::new(),
            batch_v2_enabled: false,
            history_cache_enabled: false,
            host_history: vec![HostHistoryEntry::default(); TILE_PATCH_HISTORY_CACHE_SLOTS],
            pending_idle_stage: None,
            staged_tiles_scratch: Vec::new(),
            next_idle_commit_epoch: 1,
            last_drag_delta: None,
            dirty_mask_scratch: Vec::new(),
            move_tile_extents_scratch: Vec::new(),
            v2_items_scratch: Vec::new(),
            v2_dedup_hashes: Vec::new(),
            v2_body_scratch: Vec::new(),
            v2_lz4_scratch: Vec::new(),
            v2_commit_scratch: Vec::new(),
            v2_stage_seen_hashes: Vec::new(),
            v2_stage_slot_overrides: Vec::new(),
            diag_full_motion_frames: 0,
            diag_exact_partial_frames: 0,
            diag_static_refine_frames: 0,
            diag_micro_bypass_batches: 0,
            diag_idle_batches: 0,
            diag_pure_lite_batches: 0,
            diag_tiles_encoded: 0,
            diag_patch_bytes_emitted: 0,
            diag_move_rects_emitted: 0,
            diag_max_pass_us: 0,
            diag_max_pass_tiles: 0,
            diag_max_per_tile_us: 0,
            diag_peak_overload_strikes: 0,
            reached_full_converge_once: false,
            first_converge_pending_report: false,
        }
    }

    /// Enables or disables negotiated `TilePatchBatch v2` (`EXT_ID_GFX_TILE_PATCH_BATCH_V2 = 0x0104`).
    pub fn set_batch_v2_enabled(&mut self, enabled: bool) {
        self.batch_v2_enabled = enabled;
    }

    pub fn batch_v2_enabled(&self) -> bool {
        self.batch_v2_enabled
    }

    /// Enables or disables negotiated cross-frame 1024-slot `HistoryCacheRef` (`docs/34` §12.2).
    pub fn set_history_cache_enabled(&mut self, enabled: bool) {
        if self.history_cache_enabled != enabled {
            self.history_cache_enabled = enabled;
            self.clear_history_cache();
        }
    }

    pub fn history_cache_enabled(&self) -> bool {
        self.history_cache_enabled
    }

    pub fn clear_history_cache(&mut self) {
        self.host_history.fill(HostHistoryEntry::default());
        self.pending_idle_stage = None;
        self.staged_tiles_scratch.clear();
        self.v2_stage_seen_hashes.clear();
        self.v2_stage_slot_overrides.clear();
    }

    /// Returns the monotonic epoch tag for the currently staged idle batch in `PreemptibleTilePatchSlot`.
    pub fn last_staged_idle_epoch(&self) -> Option<u64> {
        self.pending_idle_stage.as_ref().map(|s| s.epoch)
    }

    /// Linearizes the staged idle batch against `writer_handle`'s atomically updated `taken_epoch`:
    /// - If `taken_epoch >= stage.epoch`, the writer already popped and owns the packet, so its
    ///   `history_commits` are committed into `host_history`.
    /// - Otherwise the packet was preempted before reaching the wire, so `history_commits` are
    ///   discarded and any staged `SharpClean` tiles revert to `LossyDirty` for re-emission.
    pub fn reconcile_staged_idle_batch(&mut self, taken_epoch: u64) {
        let Some(stage) = self.pending_idle_stage.take() else {
            return;
        };
        if taken_epoch >= stage.epoch {
            for (slot, entry) in stage.history_commits {
                if let Some(dst) = self.host_history.get_mut(usize::from(slot)) {
                    *dst = entry;
                }
            }
        } else {
            let mut reverted_any = false;
            for (idx, prev_ms, prev_seq) in stage.tiles {
                if let Some(state) = self.states.get_mut(idx)
                    && matches!(state, HostTileState::SharpClean)
                {
                    *state = HostTileState::LossyDirty {
                        last_change_ms: prev_ms,
                        video_seq: prev_seq,
                    };
                    reverted_any = true;
                }
            }
            if reverted_any && self.has_pending_dirty_tiles() {
                self.reached_full_converge_once = false;
                self.first_converge_pending_report = false;
            }
        }
    }

    /// Seeds `ref_rgba` from the initial captured frame if not yet initialized for `(width, height)`.
    pub fn seed_ref_rgba_from_video(
        &mut self,
        width: u32,
        height: u32,
        frame_bytes: &[u8],
        frame_seq: u32,
        now_ms: u64,
    ) {
        let Some(expected) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return;
        };
        if width == 0 || height == 0 || frame_bytes.len() < expected {
            return;
        }
        if !self.has_ref_frame(width, height) {
            self.ensure_grid_matches(width, height);
            self.ref_rgba.resize(expected, 0);
            self.ref_rgba.copy_from_slice(&frame_bytes[..expected]);
            self.states.fill(HostTileState::LossyDirty {
                last_change_ms: now_ms,
                video_seq: frame_seq,
            });
        }
    }

    /// Overwrites `ref_rgba` with the latest full frame without resetting tile convergence states
    /// or `last_change_ms` timers (used after keyframes and full-motion fallbacks so subsequent
    /// partial diffs track the current screen instead of a stale Frame 1 snapshot).
    pub fn refresh_ref_rgba_only(&mut self, width: u32, height: u32, frame_bytes: &[u8]) {
        let Some(expected) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return;
        };
        if width == 0 || height == 0 || frame_bytes.len() < expected {
            return;
        }
        self.ensure_grid_matches(width, height);
        if self.ref_rgba.len() != expected {
            self.ref_rgba.resize(expected, 0);
        }
        self.ref_rgba.copy_from_slice(&frame_bytes[..expected]);
    }

    /// Updates the normalized pointer/touch focus coordinate (`0..=65535`) used for foveated
    /// cursor-first idle tile convergence.
    pub fn set_focus_norm(&mut self, x_norm: u16, y_norm: u16) {
        self.focus_norm = Some((x_norm, y_norm));
    }

    pub fn set_tuning(&mut self, idle_delay_ms: u64, max_patch_kbps: u32) {
        self.idle_delay_ms = idle_delay_ms.clamp(50, 2_000);
        self.max_patch_kbps = max_patch_kbps.max(256);
        self.token_bytes = self
            .token_bytes
            .min(Self::compute_max_token_burst(self.max_patch_kbps));
    }

    pub fn set_idle_sharpen_delay_ms(&mut self, idle_delay_ms: u64) {
        self.idle_delay_ms = idle_delay_ms.clamp(50, 2_000);
    }

    pub fn idle_sharpen_delay_ms(&self) -> u64 {
        self.idle_delay_ms
    }

    /// Returns `true` when `ref_rgba` holds a valid previous frame for `(width, height)`.
    pub fn has_ref_frame(&self, width: u32, height: u32) -> bool {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4));
        expected.is_some_and(|n| self.width == width && self.height == height && self.ref_rgba.len() == n)
    }

    /// Initializes or resets the tile grid for `(width, height)`, marking all tiles `LossyDirty`
    /// so the next idle convergence window upgrades the entire viewport to lossless sRGB.
    pub fn reset_for_activation(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
        self.grid_cols = (width as usize).div_ceil(DEFAULT_TILE_DIM);
        self.grid_rows = (height as usize).div_ceil(DEFAULT_TILE_DIM);
        self.states.clear();
        self.states.resize(
            self.grid_cols * self.grid_rows,
            HostTileState::LossyDirty {
                last_change_ms: 0,
                video_seq: 0,
            },
        );
        self.churn_ema.clear();
        self.churn_ema.resize(self.grid_cols * self.grid_rows, 0);
        self.ref_rgba.clear();
        self.phase = 0;
        self.overload_strikes = 0;
        self.token_bytes = (f64::from(self.max_patch_kbps) * 125.0)
            .clamp((MAX_IDLE_BATCH_BYTES * 2) as f64, (MAX_IDLE_BATCH_BYTES * 6) as f64);
        self.last_refill_ms = 0;
        self.stashed_idle_tile = None;
        self.stashed_idle_buf.clear();
        self.dirty_indices_scratch.clear();
        self.clear_history_cache();
        self.last_drag_delta = None;
        self.dirty_mask_scratch.clear();
        self.move_tile_extents_scratch.clear();
        self.reset_diag_window_counters();
        self.reached_full_converge_once = false;
        self.first_converge_pending_report = false;
    }

    fn reset_diag_window_counters(&mut self) {
        self.diag_full_motion_frames = 0;
        self.diag_exact_partial_frames = 0;
        self.diag_static_refine_frames = 0;
        self.diag_micro_bypass_batches = 0;
        self.diag_idle_batches = 0;
        self.diag_pure_lite_batches = 0;
        self.diag_tiles_encoded = 0;
        self.diag_patch_bytes_emitted = 0;
        self.diag_move_rects_emitted = 0;
        self.diag_max_pass_us = 0;
        self.diag_max_pass_tiles = 0;
        self.diag_max_per_tile_us = 0;
        self.diag_peak_overload_strikes = self.overload_strikes;
    }

    /// Returns `(max_pass_us, max_per_tile_us, grid_cols, grid_rows)` exactly once per activation
    /// when the viewport first reaches 100% `SharpClean` lossless convergence.
    pub fn take_first_full_converge_milestone(&mut self) -> Option<(u64, u64, usize, usize)> {
        if self.first_converge_pending_report {
            self.first_converge_pending_report = false;
            Some((
                self.diag_max_pass_us,
                self.diag_max_per_tile_us,
                self.grid_cols,
                self.grid_rows,
            ))
        } else {
            None
        }
    }

    /// Returns a non-resetting snapshot of current KuKu-GFX scheduler diagnostics (for fallback logs).
    pub fn peek_diag_stats(&self) -> HybridGfxHostDiagStats {
        let pending_dirty_tiles = self
            .states
            .iter()
            .filter(|s| matches!(s, HostTileState::LossyDirty { .. }))
            .count();
        HybridGfxHostDiagStats {
            full_motion_frames: self.diag_full_motion_frames,
            exact_partial_frames: self.diag_exact_partial_frames,
            static_refine_frames: self.diag_static_refine_frames,
            micro_bypass_batches: self.diag_micro_bypass_batches,
            idle_batches: self.diag_idle_batches,
            pure_lite_batches: self.diag_pure_lite_batches,
            tiles_encoded: self.diag_tiles_encoded,
            patch_bytes_emitted: self.diag_patch_bytes_emitted,
            move_rects_emitted: self.diag_move_rects_emitted,
            max_pass_us: self.diag_max_pass_us,
            max_pass_tiles: self.diag_max_pass_tiles,
            max_per_tile_us: self.diag_max_per_tile_us,
            current_overload_strikes: self.overload_strikes,
            peak_overload_strikes: self.diag_peak_overload_strikes,
            sharp_coverage_pct: self.sharp_coverage_pct(),
            pending_dirty_tiles,
            total_grid_tiles: self.states.len(),
            reached_full_converge_once: self.reached_full_converge_once,
        }
    }

    /// Returns current KuKu-GFX diagnostics and resets per-window counters for the next 10s summary.
    pub fn take_periodic_diag_snapshot(&mut self) -> HybridGfxHostDiagStats {
        let snap = self.peek_diag_stats();
        self.reset_diag_window_counters();
        snap
    }

    /// Immediately erases cached pixel buffers and clears pending state when privacy blackout activates.
    pub fn on_privacy_blackout(&mut self) {
        self.encoder.clear_sensitive_buffers();
        self.scroll_scratch.clear();
        self.ref_rgba.fill(0);
        self.ref_rgba.clear();
        self.states.clear();
        self.churn_ema.clear();
        self.wire_buf.fill(0);
        self.wire_buf.clear();
        self.dirty_indices_scratch.clear();
        self.stashed_idle_buf.fill(0);
        self.stashed_idle_buf.clear();
        self.width = 0;
        self.height = 0;
        self.grid_cols = 0;
        self.grid_rows = 0;
        self.overload_strikes = 0;
        self.focus_norm = None;
        self.candidate_scratch.clear();
        self.stashed_idle_tile = None;
        self.clear_history_cache();
        self.v2_stage_seen_hashes.clear();
        self.v2_stage_slot_overrides.clear();
        self.last_drag_delta = None;
        self.dirty_mask_scratch.clear();
        self.move_tile_extents_scratch.clear();
        self.reset_diag_window_counters();
        self.reached_full_converge_once = false;
        self.first_converge_pending_report = false;
    }

    pub fn sharp_coverage_pct(&self) -> f32 {
        if self.states.is_empty() {
            return 100.0;
        }
        let clean = self
            .states
            .iter()
            .filter(|s| matches!(s, HostTileState::SharpClean))
            .count();
        (clean as f32 * 100.0) / (self.states.len() as f32)
    }

    /// Returns `true` when at least one grid tile is currently awaiting idle lossless convergence.
    pub fn has_pending_dirty_tiles(&self) -> bool {
        self.states
            .iter()
            .any(|s| matches!(s, HostTileState::LossyDirty { .. }))
    }

    /// Returns `true` when the token bucket can afford a patch AND at least one `LossyDirty` tile
    /// has aged past its effective convergence delay (`idle_delay_ms`, or hot-tile cooldown),
    /// enabling per-tile lossless convergence even while another region streams at high FPS.
    pub fn has_convergeable_dirty_tiles(&self, now_ms: u64) -> bool {
        if self.projected_token_bytes(now_ms) < 16.0 {
            return false;
        }
        self.states.iter().enumerate().any(|(idx, s)| {
            let HostTileState::LossyDirty { last_change_ms, .. } = s else {
                return false;
            };
            let is_hot = self
                .churn_ema
                .get(idx)
                .copied()
                .unwrap_or(0)
                >= HOT_TILE_CHURN_THRESHOLD;
            let req_delay = if is_hot {
                self.idle_delay_ms.saturating_mul(4).clamp(450, 900)
            } else {
                self.idle_delay_ms
            };
            now_ms.saturating_sub(*last_change_ms) >= req_delay
        })
    }

    /// Returns `true` when at least one grid tile is currently converged to lossless `SharpClean`.
    pub fn has_any_sharp_clean_tiles(&self) -> bool {
        self.states
            .iter()
            .any(|s| matches!(s, HostTileState::SharpClean))
    }

    /// Builds an exact (`SampleMode::Exact`) partial `dirty_tile_bitmap` for a hardware-encoded
    /// video frame when only a small region changed (`<= max_dirty_pct` new dirty tiles and `<= 25%`
    /// total non-sharp tiles). Short-circuits immediately to `None` on large window moves/drags so
    /// the caller falls back cleanly to a full-grid atomic motion mask with zero torn tiles.
    #[allow(clippy::too_many_arguments)]
    pub fn build_exact_video_mask_if_small(
        &mut self,
        width: u32,
        height: u32,
        format: PixelFormat,
        frame_bytes: &[u8],
        frame_seq: u32,
        now_ms: u64,
        max_dirty_pct: usize,
    ) -> Option<OwnedHybridVideoPrefix> {
        self.build_exact_video_mask_and_micro_patch_inner(
            0,
            width,
            height,
            format,
            frame_bytes,
            frame_seq,
            now_ms,
            max_dirty_pct,
            false,
            true,
        )
        .map(|(prefix, _)| prefix)
    }

    /// High-refresh (`87–144Hz`) async encoder variant: when `exact_frame_match` is `false`
    /// (`rseq` is 1–2 capture frames ahead of `unit.cap_seq`), protects untouched `SharpClean`
    /// tiles and marks changed tiles `LossyDirty` without mutating `ref_rgba` or emitting a
    /// seq-mismatched micro-patch.
    #[allow(clippy::too_many_arguments)]
    pub fn build_exact_video_mask_with_tolerance(
        &mut self,
        source_id: u16,
        width: u32,
        height: u32,
        format: PixelFormat,
        frame_bytes: &[u8],
        frame_seq: u32,
        now_ms: u64,
        max_dirty_pct: usize,
        exact_frame_match: bool,
    ) -> Option<(OwnedHybridVideoPrefix, Option<Vec<u8>>)> {
        self.build_exact_video_mask_and_micro_patch_inner(
            source_id,
            width,
            height,
            format,
            frame_bytes,
            frame_seq,
            now_ms,
            max_dirty_pct,
            exact_frame_match,
            exact_frame_match,
        )
    }

    /// Same exact `SharpClean` diff as [`Self::build_exact_video_mask_if_small`], plus **0ms
    /// active-typing companion micro-sharpening**: when `1..=INSTANT_MICRO_SHARPEN_MAX_TILES`
    /// low-churn tiles changed and token budget permits, immediately packs them into an
    /// `OP_EXT_ENVELOPE (0x0102)` packet anchored at `ref_frame_seq = frame_seq` while keeping
    /// their bits `1` in `dirty_tile_bitmap` (safe under client equal-sequence commutativity!).
    #[allow(clippy::too_many_arguments)]
    pub fn build_exact_video_mask_and_micro_patch(
        &mut self,
        source_id: u16,
        width: u32,
        height: u32,
        format: PixelFormat,
        frame_bytes: &[u8],
        frame_seq: u32,
        now_ms: u64,
        max_dirty_pct: usize,
    ) -> Option<(OwnedHybridVideoPrefix, Option<Vec<u8>>)> {
        self.build_exact_video_mask_and_micro_patch_inner(
            source_id,
            width,
            height,
            format,
            frame_bytes,
            frame_seq,
            now_ms,
            max_dirty_pct,
            true,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build_exact_video_mask_and_micro_patch_inner(
        &mut self,
        source_id: u16,
        width: u32,
        height: u32,
        format: PixelFormat,
        frame_bytes: &[u8],
        frame_seq: u32,
        now_ms: u64,
        max_dirty_pct: usize,
        emit_micro_patch: bool,
        exact_frame_match: bool,
    ) -> Option<(OwnedHybridVideoPrefix, Option<Vec<u8>>)> {
        let expected_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))?;
        if width == 0
            || height == 0
            || width > u16::MAX as u32
            || height > u16::MAX as u32
            || frame_bytes.len() < expected_len
            || !self.has_ref_frame(width, height)
            || self.grid_cols == 0
            || self.grid_rows == 0
            || self.grid_cols > u8::MAX as usize
            || self.grid_rows > u8::MAX as usize
        {
            return None;
        }
        if self.churn_ema.len() != self.states.len() {
            self.churn_ema.resize(self.states.len(), 0);
        }
        let stride = (width as usize) * 4;
        let total_tiles = self.states.len();
        let max_new_dirty = (total_tiles.saturating_mul(max_dirty_pct.min(100)) / 100).max(1);
        self.dirty_indices_scratch.clear();

        for gy in 0..self.grid_rows {
            for gx in 0..self.grid_cols {
                let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                let base_off = y0 * stride + x0 * 4;
                let prev_view = TileView {
                    data: &self.ref_rgba[base_off..],
                    width: tw,
                    height: th,
                    stride,
                    format,
                };
                let curr_view = TileView {
                    data: &frame_bytes[base_off..],
                    width: tw,
                    height: th,
                    stride,
                    format,
                };
                if has_tile_changed(&prev_view, &curr_view, SampleMode::Exact) {
                    self.dirty_indices_scratch.push((gx, gy));
                    if self.dirty_indices_scratch.len() > max_new_dirty {
                        return None;
                    }
                }
            }
        }

        self.stashed_idle_tile = None;
        let row_bytes_mask = self.grid_cols.div_ceil(8);
        let mut bitmap = vec![0u8; row_bytes_mask * self.grid_rows];

        // Mark already-dirty tiles in bitmap (preserving `last_change_ms` so static tiles keep
        // aging toward `idle_delay_ms`) and decay churn on unchanged `SharpClean` tiles.
        for gy in 0..self.grid_rows {
            for gx in 0..self.grid_cols {
                let idx = gy * self.grid_cols + gx;
                match self.states[idx] {
                    HostTileState::LossyDirty { last_change_ms, .. } => {
                        bitmap[gy * row_bytes_mask + (gx >> 3)] |= 1u8 << (gx & 7);
                        self.states[idx] = HostTileState::LossyDirty {
                            last_change_ms,
                            video_seq: frame_seq,
                        };
                    }
                    HostTileState::PatchQueued { .. } => {
                        bitmap[gy * row_bytes_mask + (gx >> 3)] |= 1u8 << (gx & 7);
                    }
                    HostTileState::SharpClean => {
                        if let Some(c) = self.churn_ema.get_mut(idx) {
                            *c >>= 1;
                        }
                    }
                }
            }
        }

        let new_count = self.dirty_indices_scratch.len();
        for ci in 0..new_count {
            let (gx, gy) = self.dirty_indices_scratch[ci];
            let idx = gy * self.grid_cols + gx;
            let was_sharp = matches!(self.states[idx], HostTileState::SharpClean);
            if let HostTileState::LossyDirty {
                last_change_ms: prev_ms,
                ..
            } = self.states[idx]
            {
                if now_ms.saturating_sub(prev_ms) < HIGH_FREQ_CHURN_WINDOW_MS {
                    self.churn_ema[idx] = self.churn_ema[idx].saturating_add(40);
                } else {
                    self.churn_ema[idx] >>= 1;
                }
            }
            if exact_frame_match || !was_sharp {
                let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                let base_off = y0 * stride + x0 * 4;
                for y in 0..th {
                    let row_off = base_off + y * stride;
                    self.ref_rgba[row_off..row_off + tw * 4]
                        .copy_from_slice(&frame_bytes[row_off..row_off + tw * 4]);
                }
            }
            bitmap[gy * row_bytes_mask + (gx >> 3)] |= 1u8 << (gx & 7);
            self.states[idx] = HostTileState::LossyDirty {
                last_change_ms: now_ms,
                video_seq: frame_seq,
            };
        }

        let mut micro_ext_bytes: Option<Vec<u8>> = None;
        if emit_micro_patch
            && new_count > 0
            && new_count <= INSTANT_MICRO_SHARPEN_MAX_TILES
            && self
                .dirty_indices_scratch
                .iter()
                .all(|&(gx, gy)| self.churn_ema.get(gy * self.grid_cols + gx).copied().unwrap_or(0) < HOT_TILE_CHURN_THRESHOLD)
        {
            self.refill_tokens(now_ms);
            if self.token_bytes >= 4096.0 {
                let started = Instant::now();
                let mut wire_buf = std::mem::take(&mut self.wire_buf);
                let move_hdr_end = write_ext_batch_header(
                    &mut wire_buf,
                    source_id,
                    frame_seq,
                    width as u16,
                    height as u16,
                    &[],
                );
                let mut encoded_count = 0usize;
                let mut encoded_bytes = 0usize;
                let mut ok = true;
                for ci in 0..new_count {
                    let (gx, gy) = self.dirty_indices_scratch[ci];
                    let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                    let base_off = y0 * stride + x0 * 4;
                    let view = TileView {
                        data: &frame_bytes[base_off..],
                        width: tw,
                        height: th,
                        stride,
                        format,
                    };
                    match encode_tile_item_into(
                        &mut self.encoder,
                        &mut wire_buf,
                        gx as u8,
                        gy as u8,
                        &view,
                    ) {
                        Ok(item_cost) => {
                            if encoded_bytes + item_cost > MAX_IDLE_BATCH_BYTES
                                || (item_cost as f64) > self.token_bytes
                            {
                                ok = false;
                                break;
                            }
                            encoded_bytes += item_cost;
                            self.token_bytes = (self.token_bytes - item_cost as f64).max(0.0);
                            encoded_count += 1;
                        }
                        Err(_) => {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok && encoded_count == new_count {
                    finalize_ext_batch_header(&mut wire_buf, move_hdr_end, encoded_count);
                    if !self.record_tiles_elapsed(started.elapsed().as_micros(), encoded_count) {
                        for ci in 0..new_count {
                            let (gx, gy) = self.dirty_indices_scratch[ci];
                            self.states[gy * self.grid_cols + gx] = HostTileState::SharpClean;
                        }
                        self.diag_micro_bypass_batches =
                            self.diag_micro_bypass_batches.saturating_add(1);
                        self.diag_tiles_encoded =
                            self.diag_tiles_encoded.saturating_add(encoded_count as u64);
                        self.diag_patch_bytes_emitted = self
                            .diag_patch_bytes_emitted
                            .saturating_add(encoded_bytes as u64);
                        micro_ext_bytes = Some(if self.batch_v2_enabled {
                            let use_hist = self.history_cache_enabled;
                            self.v2_commit_scratch.clear();
                            let (pkt, used_v2) = pack_v1_ext_buf_as_v2(
                                &wire_buf,
                                move_hdr_end,
                                encoded_count,
                                use_hist,
                                if use_hist {
                                    Some(self.host_history.as_slice())
                                } else {
                                    None
                                },
                                &mut self.v2_commit_scratch,
                                &mut self.v2_items_scratch,
                                &mut self.v2_dedup_hashes,
                                &mut self.v2_body_scratch,
                                &mut self.v2_lz4_scratch,
                            );
                            if used_v2 && use_hist {
                                for &(slot, entry) in &self.v2_commit_scratch {
                                    self.host_history[usize::from(slot)] = entry;
                                }
                            }
                            pkt
                        } else {
                            wire_buf.clone()
                        });
                    }
                }
                self.wire_buf = wire_buf;
            }
        }

        self.diag_exact_partial_frames = self.diag_exact_partial_frames.saturating_add(1);
        Some((
            OwnedHybridVideoPrefix {
                color_flags: 0,
                grid_cols: self.grid_cols as u8,
                dirty_tile_bitmap: bitmap,
            },
            micro_ext_bytes,
        ))
    }

    /// Builds a zero-readback `dirty_tile_bitmap` for a post-IDR static QP refinement P-frame
    /// encoding the **exact same `cap_seq`**: preserves all already-converged `SharpClean` tiles
    /// (`bit = 0`, `discard;` on client) and preserves `last_change_ms` on `LossyDirty` tiles so
    /// static QP refinements never reset the lossless convergence countdown.
    pub fn build_non_sharp_only_video_mask(
        &mut self,
        width: u32,
        height: u32,
        frame_seq: u32,
    ) -> Option<OwnedHybridVideoPrefix> {
        if width == 0
            || height == 0
            || self.width != width
            || self.height != height
            || self.states.is_empty()
            || self.grid_cols == 0
            || self.grid_rows == 0
            || self.grid_cols > u8::MAX as usize
            || self.grid_rows > u8::MAX as usize
        {
            return None;
        }
        let row_bytes_mask = self.grid_cols.div_ceil(8);
        let mut bitmap = vec![0u8; row_bytes_mask * self.grid_rows];
        for gy in 0..self.grid_rows {
            for gx in 0..self.grid_cols {
                let idx = gy * self.grid_cols + gx;
                match self.states[idx] {
                    HostTileState::SharpClean => {}
                    HostTileState::LossyDirty { last_change_ms, .. } => {
                        bitmap[gy * row_bytes_mask + (gx >> 3)] |= 1u8 << (gx & 7);
                        self.states[idx] = HostTileState::LossyDirty {
                            last_change_ms,
                            video_seq: frame_seq,
                        };
                    }
                    HostTileState::PatchQueued { .. } => {
                        bitmap[gy * row_bytes_mask + (gx >> 3)] |= 1u8 << (gx & 7);
                    }
                }
            }
        }
        self.diag_static_refine_frames = self.diag_static_refine_frames.saturating_add(1);
        Some(OwnedHybridVideoPrefix {
            color_flags: 0,
            grid_cols: self.grid_cols as u8,
            dirty_tile_bitmap: bitmap,
        })
    }

    /// Applies a zero-readback OS compositor dirty-tile bitmap (e.g. macOS `SCStreamFrameInfoDirtyRects`)
    /// to the scheduler without touching pixels, preserving all untouched `SharpClean` tiles and
    /// keeping existing `LossyDirty` convergence timestamps intact.
    ///
    /// Returns `(prefix_opt, is_full_frame_reset)` where `is_full_frame_reset == true` indicates the
    /// whole grid was reset to `LossyDirty` (keyframe, resize, or missing/mismatched native mask).
    #[allow(clippy::too_many_arguments)]
    pub fn note_native_dirty_video_frame(
        &mut self,
        width: u32,
        height: u32,
        frame_seq: u32,
        now_ms: u64,
        is_keyframe: bool,
        native_grid_cols: u8,
        native_dirty_mask: &[u8],
    ) -> (Option<OwnedHybridVideoPrefix>, bool) {
        if is_keyframe || width == 0 || height == 0 || self.width != width || self.height != height || self.states.is_empty() {
            return (
                self.note_motion_video_frame(width, height, frame_seq, now_ms),
                true,
            );
        }
        let row_bytes_mask = self.grid_cols.div_ceil(8);
        let expected_len = row_bytes_mask * self.grid_rows;
        if self.grid_cols == 0
            || self.grid_rows == 0
            || self.grid_cols > u8::MAX as usize
            || self.grid_rows > u8::MAX as usize
            || usize::from(native_grid_cols) != self.grid_cols
            || native_dirty_mask.len() != expected_len
        {
            return (
                self.note_motion_video_frame(width, height, frame_seq, now_ms),
                true,
            );
        }
        self.stashed_idle_tile = None;
        if self.churn_ema.len() != self.states.len() {
            self.churn_ema.resize(self.states.len(), 0);
        }
        let mut bitmap = vec![0u8; expected_len];
        for gy in 0..self.grid_rows {
            let row_off = gy * row_bytes_mask;
            for gx in 0..self.grid_cols {
                let idx = gy * self.grid_cols + gx;
                let byte_idx = row_off + (gx >> 3);
                let bit = 1u8 << (gx & 7);
                let newly_dirty = (native_dirty_mask[byte_idx] & bit) != 0;
                if newly_dirty {
                    bitmap[byte_idx] |= bit;
                    if let HostTileState::LossyDirty {
                        last_change_ms: prev_ms,
                        ..
                    } = self.states[idx]
                    {
                        if now_ms.saturating_sub(prev_ms) < HIGH_FREQ_CHURN_WINDOW_MS {
                            self.churn_ema[idx] = self.churn_ema[idx].saturating_add(40);
                        } else {
                            self.churn_ema[idx] >>= 1;
                        }
                    }
                    self.states[idx] = HostTileState::LossyDirty {
                        last_change_ms: now_ms,
                        video_seq: frame_seq,
                    };
                } else {
                    match self.states[idx] {
                        HostTileState::SharpClean => {
                            self.churn_ema[idx] >>= 1;
                        }
                        HostTileState::LossyDirty { last_change_ms, .. } => {
                            bitmap[byte_idx] |= bit;
                            self.states[idx] = HostTileState::LossyDirty {
                                last_change_ms,
                                video_seq: frame_seq,
                            };
                        }
                        HostTileState::PatchQueued { .. } => {
                            bitmap[byte_idx] |= bit;
                        }
                    }
                }
            }
        }
        self.diag_exact_partial_frames = self.diag_exact_partial_frames.saturating_add(1);
        (
            Some(OwnedHybridVideoPrefix {
                color_flags: 0,
                grid_cols: self.grid_cols as u8,
                dirty_tile_bitmap: bitmap,
            }),
            false,
        )
    }

    /// Encodes `1..=INSTANT_MICRO_SHARPEN_MAX_TILES` low-churn dirty tiles reported by a native
    /// compositor mask (e.g. macOS `SCStreamFrameInfoDirtyRects`) into an immediate lossless
    /// `OP_EXT_ENVELOPE` micro-patch anchored at `frame_seq`. Returns `None` without touching
    /// buffers or tokens when more than `4` tiles changed (motion/scroll stays zero-readback).
    #[allow(clippy::too_many_arguments)]
    pub fn try_encode_native_dirty_micro_patch(
        &mut self,
        source_id: u16,
        width: u32,
        height: u32,
        format: PixelFormat,
        frame_bytes: &[u8],
        frame_seq: u32,
        now_ms: u64,
        native_grid_cols: u8,
        native_dirty_mask: &[u8],
    ) -> Option<Vec<u8>> {
        let expected_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))?;
        let row_bytes_mask = self.grid_cols.div_ceil(8);
        let expected_mask_len = row_bytes_mask * self.grid_rows;
        if width == 0
            || height == 0
            || width > u16::MAX as u32
            || height > u16::MAX as u32
            || self.width != width
            || self.height != height
            || usize::from(native_grid_cols) != self.grid_cols
            || native_dirty_mask.len() != expected_mask_len
            || frame_bytes.len() < expected_len
        {
            return None;
        }
        if self.churn_ema.len() != self.states.len() {
            self.churn_ema.resize(self.states.len(), 0);
        }
        self.dirty_indices_scratch.clear();
        for gy in 0..self.grid_rows {
            let row_off = gy * row_bytes_mask;
            for gx in 0..self.grid_cols {
                let byte_idx = row_off + (gx >> 3);
                if (native_dirty_mask[byte_idx] & (1u8 << (gx & 7))) == 0 {
                    continue;
                }
                let idx = gy * self.grid_cols + gx;
                if self.churn_ema[idx] >= HOT_TILE_CHURN_THRESHOLD {
                    return None;
                }
                self.dirty_indices_scratch.push((gx, gy));
                if self.dirty_indices_scratch.len() > INSTANT_MICRO_SHARPEN_MAX_TILES {
                    return None;
                }
            }
        }
        let count = self.dirty_indices_scratch.len();
        if count == 0 {
            return None;
        }
        self.refill_tokens(now_ms);
        if self.token_bytes < 4096.0 {
            return None;
        }

        let stride = (width as usize) * 4;
        let started = Instant::now();
        let mut wire_buf = std::mem::take(&mut self.wire_buf);
        let move_hdr_end = write_ext_batch_header(
            &mut wire_buf,
            source_id,
            frame_seq,
            width as u16,
            height as u16,
            &[],
        );
        let mut encoded_count = 0usize;
        let mut encoded_bytes = 0usize;
        let mut ok = true;
        for ci in 0..count {
            let (gx, gy) = self.dirty_indices_scratch[ci];
            let (x0, y0, tw, th) = self.tile_rect(gx, gy);
            let base_off = y0 * stride + x0 * 4;
            let view = TileView {
                data: &frame_bytes[base_off..],
                width: tw,
                height: th,
                stride,
                format,
            };
            match encode_tile_item_into(
                &mut self.encoder,
                &mut wire_buf,
                gx as u8,
                gy as u8,
                &view,
            ) {
                Ok(item_cost) => {
                    if encoded_bytes + item_cost > MAX_IDLE_BATCH_BYTES
                        || (item_cost as f64) > self.token_bytes
                    {
                        ok = false;
                        break;
                    }
                    encoded_bytes += item_cost;
                    self.token_bytes = (self.token_bytes - item_cost as f64).max(0.0);
                    encoded_count += 1;
                }
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
        let mut out_pkt: Option<Vec<u8>> = None;
        if ok
            && encoded_count == count
            && !self.record_tiles_elapsed(started.elapsed().as_micros(), encoded_count)
        {
            finalize_ext_batch_header(&mut wire_buf, move_hdr_end, encoded_count);
            if self.ref_rgba.len() != expected_len {
                self.ref_rgba.resize(expected_len, 0);
            }
            for ci in 0..count {
                let (gx, gy) = self.dirty_indices_scratch[ci];
                let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                let base_off = y0 * stride + x0 * 4;
                for y in 0..th {
                    let row_off = base_off + y * stride;
                    self.ref_rgba[row_off..row_off + tw * 4]
                        .copy_from_slice(&frame_bytes[row_off..row_off + tw * 4]);
                }
                self.states[gy * self.grid_cols + gx] = HostTileState::SharpClean;
            }
            let pkt = if self.batch_v2_enabled {
                let use_hist = self.history_cache_enabled;
                self.v2_commit_scratch.clear();
                let (v2_pkt, used_v2) = pack_v1_ext_buf_as_v2(
                    &wire_buf,
                    move_hdr_end,
                    encoded_count,
                    use_hist,
                    if use_hist {
                        Some(self.host_history.as_slice())
                    } else {
                        None
                    },
                    &mut self.v2_commit_scratch,
                    &mut self.v2_items_scratch,
                    &mut self.v2_dedup_hashes,
                    &mut self.v2_body_scratch,
                    &mut self.v2_lz4_scratch,
                );
                if used_v2 && use_hist {
                    for &(slot, entry) in &self.v2_commit_scratch {
                        self.host_history[usize::from(slot)] = entry;
                    }
                }
                v2_pkt
            } else {
                wire_buf.clone()
            };
            self.diag_micro_bypass_batches = self.diag_micro_bypass_batches.saturating_add(1);
            self.diag_tiles_encoded = self.diag_tiles_encoded.saturating_add(encoded_count as u64);
            self.diag_patch_bytes_emitted = self
                .diag_patch_bytes_emitted
                .saturating_add(pkt.len().saturating_sub(8) as u64);
            out_pkt = Some(pkt);
        }
        self.wire_buf = wire_buf;
        out_pkt
    }

    /// Marks the entire grid `LossyDirty` for a motion H.264/HEVC frame **without any RGBA readback**,
    /// returning an `R8UI`-row-aligned [`OwnedHybridVideoPrefix`] for atomic frame attachment.
    pub fn note_motion_video_frame(
        &mut self,
        width: u32,
        height: u32,
        frame_seq: u32,
        now_ms: u64,
    ) -> Option<OwnedHybridVideoPrefix> {
        if width == 0 || height == 0 {
            return None;
        }
        let grid_cols = (width as usize).div_ceil(DEFAULT_TILE_DIM);
        let grid_rows = (height as usize).div_ceil(DEFAULT_TILE_DIM);
        if grid_cols == 0 || grid_rows == 0 || grid_cols > u8::MAX as usize || grid_rows > u8::MAX as usize {
            return None;
        }
        self.ensure_grid_matches(width, height);
        self.stashed_idle_tile = None;
        if self.churn_ema.len() != self.states.len() {
            self.churn_ema.resize(self.states.len(), 0);
        }
        for (idx, state) in self.states.iter_mut().enumerate() {
            if let HostTileState::LossyDirty {
                last_change_ms: prev_ms,
                ..
            } = *state
            {
                if now_ms.saturating_sub(prev_ms) < HIGH_FREQ_CHURN_WINDOW_MS {
                    self.churn_ema[idx] = self.churn_ema[idx].saturating_add(40);
                } else {
                    self.churn_ema[idx] >>= 1;
                }
            }
            *state = HostTileState::LossyDirty {
                last_change_ms: now_ms,
                video_seq: frame_seq,
            };
        }
        let row_bytes_mask = self.grid_cols.div_ceil(8);
        let mut bitmap = vec![0xFFu8; row_bytes_mask * self.grid_rows];
        let tail_bits = self.grid_cols & 7;
        if tail_bits != 0 {
            let row_tail_mask = (1u8 << tail_bits) - 1;
            for gy in 0..self.grid_rows {
                bitmap[gy * row_bytes_mask + row_bytes_mask - 1] = row_tail_mask;
            }
        }
        self.diag_full_motion_frames = self.diag_full_motion_frames.saturating_add(1);
        Some(OwnedHybridVideoPrefix {
            color_flags: 0,
            grid_cols: self.grid_cols as u8,
            dirty_tile_bitmap: bitmap,
        })
    }

    #[cfg(test)]
    pub(crate) fn ref_rgba_is_empty(&self) -> bool {
        self.ref_rgba.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn record_encode_duration_for_test(&mut self, elapsed_us: u128) -> bool {
        self.record_tiles_elapsed(elapsed_us, 1)
    }

    fn record_tiles_elapsed(&mut self, elapsed_us: u128, tiles_encoded: usize) -> bool {
        let count = tiles_encoded.max(1);
        let per_tile_us = elapsed_us / (count as u128);
        let el_u64 = elapsed_us.min(u64::MAX as u128) as u64;
        let pt_u64 = per_tile_us.min(u64::MAX as u128) as u64;
        if el_u64 > self.diag_max_pass_us {
            self.diag_max_pass_us = el_u64;
            self.diag_max_pass_tiles = tiles_encoded;
        }
        if pt_u64 > self.diag_max_per_tile_us {
            self.diag_max_per_tile_us = pt_u64;
        }
        if elapsed_us > CPU_OVERLOAD_PASS_US && per_tile_us > CPU_OVERLOAD_PER_TILE_US {
            self.overload_strikes = self.overload_strikes.saturating_add(1);
            if self.overload_strikes > self.diag_peak_overload_strikes {
                self.diag_peak_overload_strikes = self.overload_strikes;
            }
            self.overload_strikes >= CPU_OVERLOAD_STRIKE_LIMIT
        } else {
            self.overload_strikes = 0;
            false
        }
    }

    #[inline]
    fn compute_max_token_burst(max_patch_kbps: u32) -> f64 {
        let rate_bytes_per_ms = f64::from(max_patch_kbps) / 8.0;
        (rate_bytes_per_ms * 160.0).clamp(16_384.0, 262_144.0)
    }

    fn projected_token_bytes(&self, now_ms: u64) -> f64 {
        let rate_bytes_per_ms = f64::from(self.max_patch_kbps) / 8.0;
        let max_burst = Self::compute_max_token_burst(self.max_patch_kbps);
        if self.last_refill_ms == 0 || now_ms < self.last_refill_ms {
            return max_burst;
        }
        let delta = now_ms - self.last_refill_ms;
        if delta > 0 {
            (self.token_bytes + (delta as f64) * rate_bytes_per_ms).min(max_burst)
        } else {
            self.token_bytes
        }
    }

    fn refill_tokens(&mut self, now_ms: u64) {
        self.token_bytes = self.projected_token_bytes(now_ms);
        if self.last_refill_ms == 0 || now_ms != self.last_refill_ms {
            self.last_refill_ms = now_ms;
        }
    }

    fn tile_rect(&self, gx: usize, gy: usize) -> (usize, usize, usize, usize) {
        let x0 = gx * DEFAULT_TILE_DIM;
        let y0 = gy * DEFAULT_TILE_DIM;
        let tw = (self.width as usize).saturating_sub(x0).min(DEFAULT_TILE_DIM);
        let th = (self.height as usize).saturating_sub(y0).min(DEFAULT_TILE_DIM);
        (x0, y0, tw, th)
    }

    fn ensure_grid_matches(&mut self, width: u32, height: u32) -> bool {
        if self.width != width || self.height != height || self.states.is_empty() {
            self.reset_for_activation(width, height);
            return true;
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    pub fn classify_and_step_rgba(
        &mut self,
        source_id: u16,
        width: u32,
        height: u32,
        format: PixelFormat,
        frame_bytes: &[u8],
        frame_seq: u32,
        now_ms: u64,
    ) -> HybridHostStepOutcome {
        let Some(expected_len) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return HybridHostStepOutcome::CircuitBreak(HybridGfxFallbackReason::Unsupported);
        };
        if width == 0 || height == 0 || frame_bytes.len() < expected_len {
            return HybridHostStepOutcome::IdleNoChange;
        }

        let stride = (width as usize) * 4;
        let reset = self.ensure_grid_matches(width, height);
        self.stashed_idle_tile = None;
        let total_tiles = self.states.len();
        let row_bytes_mask = self.grid_cols.div_ceil(8);
        let mut dirty_indices = Vec::new();

        if reset || self.ref_rgba.len() != expected_len {
            self.ref_rgba.resize(expected_len, 0);
            self.ref_rgba.copy_from_slice(&frame_bytes[..expected_len]);
            let mut bitmap = vec![0xFFu8; row_bytes_mask * self.grid_rows];
            // Clear unused trailing bits in each row for clean R8UI uploads.
            let tail_bits = self.grid_cols & 7;
            if tail_bits != 0 {
                let row_tail_mask = (1u8 << tail_bits) - 1;
                for gy in 0..self.grid_rows {
                    bitmap[gy * row_bytes_mask + row_bytes_mask - 1] = row_tail_mask;
                }
            }
            self.states.fill(HostTileState::LossyDirty {
                last_change_ms: now_ms,
                video_seq: frame_seq,
            });
            self.diag_full_motion_frames = self.diag_full_motion_frames.saturating_add(1);
            return HybridHostStepOutcome::MotionVideoMask {
                dirty_tile_bitmap: bitmap,
                grid_cols: self.grid_cols.min(u8::MAX as usize) as u8,
                dirty_tiles: total_tiles,
            };
        }

        let sample_mode = SampleMode::Exact;
        self.phase = self.phase.wrapping_add(1);

        for gy in 0..self.grid_rows {
            for gx in 0..self.grid_cols {
                let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                let base_off = y0 * stride + x0 * 4;
                let prev_view = TileView {
                    data: &self.ref_rgba[base_off..],
                    width: tw,
                    height: th,
                    stride,
                    format,
                };
                let curr_view = TileView {
                    data: &frame_bytes[base_off..],
                    width: tw,
                    height: th,
                    stride,
                    format,
                };
                if has_tile_changed(&prev_view, &curr_view, sample_mode) {
                    dirty_indices.push((gx, gy));
                }
            }
        }

        if dirty_indices.is_empty() {
            return HybridHostStepOutcome::IdleNoChange;
        }

        let is_micro_bypass = dirty_indices.len().saturating_mul(100)
            <= total_tiles.saturating_mul(MICRO_BYPASS_MAX_DIRTY_PCT)
            && width <= u16::MAX as u32
            && height <= u16::MAX as u32
            && self.grid_cols <= 255
            && self.grid_rows <= 255;

        if is_micro_bypass {
            let started = Instant::now();
            let mut patches = Vec::with_capacity(dirty_indices.len());
            for &(gx, gy) in &dirty_indices {
                let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                let base_off = y0 * stride + x0 * 4;
                let view = TileView {
                    data: &frame_bytes[base_off..],
                    width: tw,
                    height: th,
                    stride,
                    format,
                };
                self.scratch_tile.clear();
                if self.encoder.encode(&view, &mut self.scratch_tile).is_err() {
                    return HybridHostStepOutcome::CircuitBreak(
                        HybridGfxFallbackReason::DecodeError,
                    );
                }
                for y in 0..th {
                    let row_off = base_off + y * stride;
                    self.ref_rgba[row_off..row_off + tw * 4]
                        .copy_from_slice(&frame_bytes[row_off..row_off + tw * 4]);
                }
                let idx = gy * self.grid_cols + gx;
                self.states[idx] = HostTileState::SharpClean;
                patches.push(TilePatchItem {
                    grid_x: gx as u8,
                    grid_y: gy as u8,
                    payload: self.scratch_tile.clone(),
                });
            }
            if self.record_tiles_elapsed(started.elapsed().as_micros(), patches.len()) {
                return HybridHostStepOutcome::CircuitBreak(HybridGfxFallbackReason::CpuOverload);
            }
            let bytes_emitted: u64 = patches.iter().map(|p| p.payload.len() as u64).sum();
            self.diag_micro_bypass_batches = self.diag_micro_bypass_batches.saturating_add(1);
            self.diag_tiles_encoded = self.diag_tiles_encoded.saturating_add(patches.len() as u64);
            self.diag_patch_bytes_emitted = self.diag_patch_bytes_emitted.saturating_add(bytes_emitted);
            return HybridHostStepOutcome::MicroTileBypass(TilePatchBatch {
                source_id,
                ref_frame_seq: frame_seq,
                canvas_w: width as u16,
                canvas_h: height as u16,
                move_rects: Vec::new(),
                patches,
            });
        }

        // Check dominant vertical scroll shift inside the dirty column band before falling back to lossy motion video.
        if !is_micro_bypass
            && width <= u16::MAX as u32
            && height <= u16::MAX as u32
            && self.grid_cols <= 255
            && self.grid_rows <= 255
        {
            let mut min_gx = self.grid_cols;
            let mut max_gx = 0usize;
            let mut min_gy = self.grid_rows;
            let mut max_gy = 0usize;
            for &(gx, gy) in &dirty_indices {
                min_gx = min_gx.min(gx);
                max_gx = max_gx.max(gx);
                min_gy = min_gy.min(gy);
                max_gy = max_gy.max(gy);
            }
            let band_x0 = min_gx.saturating_mul(DEFAULT_TILE_DIM);
            let band_x1 = max_gx
                .saturating_add(1)
                .saturating_mul(DEFAULT_TILE_DIM)
                .min(width as usize);
            let band_w = band_x1.saturating_sub(band_x0);
            let band_y0 = min_gy.saturating_mul(DEFAULT_TILE_DIM);
            let band_y1 = max_gy
                .saturating_add(1)
                .saturating_mul(DEFAULT_TILE_DIM)
                .min(height as usize);
            let band_h = band_y1.saturating_sub(band_y0);
            let y_byte_off = band_y0 * stride;
            if band_w >= 128
                && band_h >= 128
                && let Some(scroll) = detect_vertical_scroll_in_band(
                    &TileView {
                        data: &self.ref_rgba[y_byte_off..],
                        width: width as usize,
                        height: band_h,
                        stride,
                        format,
                    },
                    &TileView {
                        data: &frame_bytes[y_byte_off..expected_len],
                        width: width as usize,
                        height: band_h,
                        stride,
                        format,
                    },
                    band_x0,
                    band_w,
                    (band_h / 2).min(512),
                    &mut self.scroll_scratch,
                )
            {
                let mv = MoveRectOp {
                    src_x: band_x0 as u16,
                    src_y: (band_y0 as u16).saturating_add(scroll.src_y),
                    width: band_w as u16,
                    height: scroll.height,
                    dst_x: band_x0 as u16,
                    dst_y: (band_y0 as u16).saturating_add(scroll.dst_y),
                };
                let mut uncovered_tiles = Vec::new();
                let dst_start = mv.dst_y as usize;
                let dst_end = dst_start + scroll.height as usize;
                for gy in 0..self.grid_rows {
                    for gx in min_gx..=max_gx {
                        let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                        let in_moved_band = y0 >= dst_start && (y0 + th) <= dst_end;
                        if !in_moved_band {
                            uncovered_tiles.push((gx, gy));
                            continue;
                        }
                        let mapped_src_y = (y0 as i32 - scroll.dy) as usize;
                        let prev_off = mapped_src_y * stride + x0 * 4;
                        let curr_off = y0 * stride + x0 * 4;
                        let prev_view = TileView {
                            data: &self.ref_rgba[prev_off..],
                            width: tw,
                            height: th,
                            stride,
                            format,
                        };
                        let curr_view = TileView {
                            data: &frame_bytes[curr_off..],
                            width: tw,
                            height: th,
                            stride,
                            format,
                        };
                        if has_tile_changed(&prev_view, &curr_view, SampleMode::Exact) {
                            uncovered_tiles.push((gx, gy));
                        }
                    }
                }
                if uncovered_tiles.len().saturating_mul(100) <= total_tiles.saturating_mul(35) {
                    let started = Instant::now();
                    let mut patches = Vec::with_capacity(uncovered_tiles.len());
                    for &(gx, gy) in &uncovered_tiles {
                        let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                        let base_off = y0 * stride + x0 * 4;
                        let view = TileView {
                            data: &frame_bytes[base_off..],
                            width: tw,
                            height: th,
                            stride,
                            format,
                        };
                        self.scratch_tile.clear();
                        if self.encoder.encode(&view, &mut self.scratch_tile).is_err() {
                            return HybridHostStepOutcome::CircuitBreak(
                                HybridGfxFallbackReason::DecodeError,
                            );
                        }
                        patches.push(TilePatchItem {
                            grid_x: gx as u8,
                            grid_y: gy as u8,
                            payload: self.scratch_tile.clone(),
                        });
                    }
                    self.ref_rgba.copy_from_slice(&frame_bytes[..expected_len]);
                    self.states.fill(HostTileState::SharpClean);
                    if self.record_tiles_elapsed(started.elapsed().as_micros(), patches.len()) {
                        return HybridHostStepOutcome::CircuitBreak(
                            HybridGfxFallbackReason::CpuOverload,
                        );
                    }
                    let bytes_emitted: u64 = patches.iter().map(|p| p.payload.len() as u64).sum();
                    self.diag_micro_bypass_batches =
                        self.diag_micro_bypass_batches.saturating_add(1);
                    self.diag_tiles_encoded =
                        self.diag_tiles_encoded.saturating_add(patches.len() as u64);
                    self.diag_patch_bytes_emitted =
                        self.diag_patch_bytes_emitted.saturating_add(bytes_emitted);
                    self.diag_move_rects_emitted = self.diag_move_rects_emitted.saturating_add(1);
                    return HybridHostStepOutcome::MicroTileBypass(TilePatchBatch {
                        source_id,
                        ref_frame_seq: frame_seq,
                        canvas_w: width as u16,
                        canvas_h: height as u16,
                        move_rects: vec![mv],
                        patches,
                    });
                }
            }
        }

        // Motion path (`> 8%` dirty tiles): update reference snapshot (dirty tiles only when < 66%) and return atomic mask.
        if self.churn_ema.len() != self.states.len() {
            self.churn_ema.resize(self.states.len(), 0);
        }
        let mut bitmap = vec![0u8; row_bytes_mask * self.grid_rows];
        let partial_ref_copy = dirty_indices.len().saturating_mul(3) < total_tiles.saturating_mul(2);
        for &(gx, gy) in &dirty_indices {
            bitmap[gy * row_bytes_mask + (gx >> 3)] |= 1u8 << (gx & 7);
            let idx = gy * self.grid_cols + gx;
            if let HostTileState::LossyDirty {
                last_change_ms: prev_ms,
                ..
            } = self.states[idx]
            {
                if now_ms.saturating_sub(prev_ms) < HIGH_FREQ_CHURN_WINDOW_MS {
                    self.churn_ema[idx] = self.churn_ema[idx].saturating_add(40);
                } else {
                    self.churn_ema[idx] >>= 1;
                }
            }
            self.states[idx] = HostTileState::LossyDirty {
                last_change_ms: now_ms,
                video_seq: frame_seq,
            };
            if partial_ref_copy {
                let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                let base_off = y0 * stride + x0 * 4;
                for y in 0..th {
                    let row_off = base_off + y * stride;
                    self.ref_rgba[row_off..row_off + tw * 4]
                        .copy_from_slice(&frame_bytes[row_off..row_off + tw * 4]);
                }
            }
        }
        if !partial_ref_copy {
            self.ref_rgba.copy_from_slice(&frame_bytes[..expected_len]);
        }
        self.diag_full_motion_frames = self.diag_full_motion_frames.saturating_add(1);
        HybridHostStepOutcome::MotionVideoMask {
            dirty_tile_bitmap: bitmap,
            grid_cols: self.grid_cols.min(u8::MAX as usize) as u8,
            dirty_tiles: dirty_indices.len(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn poll_idle_convergence(
        &mut self,
        source_id: u16,
        width: u32,
        height: u32,
        format: PixelFormat,
        frame_bytes: &[u8],
        ref_frame_seq: u32,
        now_ms: u64,
    ) -> Result<Option<TilePatchBatch>, HybridGfxFallbackReason> {
        let Some(expected_len) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return Err(HybridGfxFallbackReason::Unsupported);
        };
        if width == 0
            || height == 0
            || self.width != width
            || self.height != height
            || frame_bytes.len() < expected_len
            || width > u16::MAX as u32
            || height > u16::MAX as u32
            || self.grid_cols > 255
            || self.grid_rows > 255
        {
            return Ok(None);
        }

        self.refill_tokens(now_ms);
        if self.token_bytes < 16.0 {
            return Ok(None);
        }
        if self.ref_rgba.len() != expected_len {
            self.ref_rgba.resize(expected_len, 0);
        }

        let focus_gx = self
            .focus_norm
            .map(|(fx, _)| ((fx as usize) * self.grid_cols) / 65_536)
            .unwrap_or(self.grid_cols / 2)
            .min(self.grid_cols.saturating_sub(1));
        let focus_gy = self
            .focus_norm
            .map(|(_, fy)| ((fy as usize) * self.grid_rows) / 65_536)
            .unwrap_or(self.grid_rows / 2)
            .min(self.grid_rows.saturating_sub(1));

        if self.churn_ema.len() != self.states.len() {
            self.churn_ema.resize(self.states.len(), 0);
        }
        self.candidate_scratch.clear();
        for gy in 0..self.grid_rows {
            for gx in 0..self.grid_cols {
                let idx = gy * self.grid_cols + gx;
                let HostTileState::LossyDirty { last_change_ms, .. } = self.states[idx] else {
                    continue;
                };
                let is_hot = self.churn_ema[idx] >= HOT_TILE_CHURN_THRESHOLD;
                let req_delay = if is_hot {
                    self.idle_delay_ms.saturating_mul(4).clamp(450, 900)
                } else {
                    self.idle_delay_ms
                };
                if now_ms.saturating_sub(last_change_ms) < req_delay {
                    continue;
                }
                let focus_rx = (self.grid_cols / 5).clamp(5, 14);
                let focus_ry = (self.grid_rows / 4).clamp(3, 10);
                let in_focus_box =
                    gx.abs_diff(focus_gx) <= focus_rx && gy.abs_diff(focus_gy) <= focus_ry;
                let band = if gx == focus_gx && gy == focus_gy {
                    0u32
                } else if in_focus_box {
                    1u32
                } else {
                    2u32 + (gy.abs_diff(focus_gy) as u32 / 4)
                };
                self.candidate_scratch
                    .push((u32::from(is_hot), band, gy, gx));
            }
        }
        if self.candidate_scratch.is_empty() {
            return Ok(None);
        }
        self.candidate_scratch.sort_unstable();

        let stride = (width as usize) * 4;
        let started = Instant::now();
        let mut patches = Vec::new();
        let mut batch_bytes = 0usize;
        let mut work_units = 0usize;

        for ci in 0..self.candidate_scratch.len() {
            let (_, _, gy, gx) = self.candidate_scratch[ci];
            let idx = gy * self.grid_cols + gx;
            let (x0, y0, tw, th) = self.tile_rect(gx, gy);
            let base_off = y0 * stride + x0 * 4;
            let payload = if let Some((s_seq, s_gx, s_gy, stashed)) = self.stashed_idle_tile.take()
                && s_seq == ref_frame_seq
                && s_gx == gx
                && s_gy == gy
            {
                stashed
            } else {
                let view = TileView {
                    data: &frame_bytes[base_off..],
                    width: tw,
                    height: th,
                    stride,
                    format,
                };
                self.scratch_tile.clear();
                if self.encoder.encode(&view, &mut self.scratch_tile).is_err() {
                    return Err(HybridGfxFallbackReason::DecodeError);
                }
                self.scratch_tile.clone()
            };
            let item_cost = payload.len() + 4;
            if !patches.is_empty()
                && (batch_bytes + item_cost > MAX_IDLE_BATCH_BYTES
                    || (item_cost as f64) > self.token_bytes)
            {
                self.stashed_idle_tile = Some((ref_frame_seq, gx, gy, payload));
                break;
            }
            batch_bytes += item_cost;
            self.token_bytes = (self.token_bytes - item_cost as f64).max(0.0);
            for y in 0..th {
                let row_off = base_off + y * stride;
                self.ref_rgba[row_off..row_off + tw * 4]
                    .copy_from_slice(&frame_bytes[row_off..row_off + tw * 4]);
            }
            self.states[idx] = HostTileState::SharpClean;
            self.churn_ema[idx] >>= 1;
            patches.push(TilePatchItem {
                grid_x: gx as u8,
                grid_y: gy as u8,
                payload,
            });
            work_units += if item_cost <= 36 { 1 } else { 8 };
            if self.token_bytes < 16.0
                || batch_bytes >= MAX_IDLE_BATCH_BYTES
                || work_units >= MAX_IDLE_WORK_UNITS_PER_PASS
            {
                break;
            }
        }

        if patches.is_empty() {
            return Ok(None);
        }
        if self.record_tiles_elapsed(started.elapsed().as_micros(), patches.len()) {
            return Err(HybridGfxFallbackReason::CpuOverload);
        }
        self.diag_idle_batches = self.diag_idle_batches.saturating_add(1);
        self.diag_tiles_encoded = self.diag_tiles_encoded.saturating_add(patches.len() as u64);
        self.diag_patch_bytes_emitted = self
            .diag_patch_bytes_emitted
            .saturating_add(batch_bytes as u64);
        if !self.reached_full_converge_once
            && !self.states.is_empty()
            && !self.has_pending_dirty_tiles()
        {
            self.reached_full_converge_once = true;
            self.first_converge_pending_report = true;
        }
        Ok(Some(TilePatchBatch {
            source_id,
            ref_frame_seq,
            canvas_w: width as u16,
            canvas_h: height as u16,
            move_rects: Vec::new(),
            patches,
        }))
    }

    /// Zero-per-tile-allocation flat-arena counterpart of [`Self::poll_idle_convergence`],
    /// encoding directly into a ready-to-send `OP_EXT_ENVELOPE (0x0102)` packet buffer.
    #[allow(clippy::too_many_arguments)]
    pub fn poll_idle_convergence_packed(
        &mut self,
        source_id: u16,
        width: u32,
        height: u32,
        format: PixelFormat,
        frame_bytes: &[u8],
        ref_frame_seq: u32,
        now_ms: u64,
    ) -> Result<Option<Vec<u8>>, HybridGfxFallbackReason> {
        let Some(expected_len) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return Err(HybridGfxFallbackReason::Unsupported);
        };
        if width == 0
            || height == 0
            || self.width != width
            || self.height != height
            || frame_bytes.len() < expected_len
            || width > u16::MAX as u32
            || height > u16::MAX as u32
            || self.grid_cols > 255
            || self.grid_rows > 255
        {
            return Ok(None);
        }

        self.refill_tokens(now_ms);
        if self.token_bytes < 16.0 {
            return Ok(None);
        }
        if self.ref_rgba.len() != expected_len {
            self.ref_rgba.resize(expected_len, 0);
        }
        if self.churn_ema.len() != self.states.len() {
            self.churn_ema.resize(self.states.len(), 0);
        }

        let focus_gx = self
            .focus_norm
            .map(|(fx, _)| ((fx as usize) * self.grid_cols) / 65_536)
            .unwrap_or(self.grid_cols / 2)
            .min(self.grid_cols.saturating_sub(1));
        let focus_gy = self
            .focus_norm
            .map(|(_, fy)| ((fy as usize) * self.grid_rows) / 65_536)
            .unwrap_or(self.grid_rows / 2)
            .min(self.grid_rows.saturating_sub(1));

        self.candidate_scratch.clear();
        for gy in 0..self.grid_rows {
            for gx in 0..self.grid_cols {
                let idx = gy * self.grid_cols + gx;
                let HostTileState::LossyDirty { last_change_ms, .. } = self.states[idx] else {
                    continue;
                };
                let is_hot = self.churn_ema[idx] >= HOT_TILE_CHURN_THRESHOLD;
                let req_delay = if is_hot {
                    self.idle_delay_ms.saturating_mul(4).clamp(450, 900)
                } else {
                    self.idle_delay_ms
                };
                if now_ms.saturating_sub(last_change_ms) < req_delay {
                    continue;
                }
                let focus_rx = (self.grid_cols / 5).clamp(5, 14);
                let focus_ry = (self.grid_rows / 4).clamp(3, 10);
                let in_focus_box =
                    gx.abs_diff(focus_gx) <= focus_rx && gy.abs_diff(focus_gy) <= focus_ry;
                let band = if gx == focus_gx && gy == focus_gy {
                    0u32
                } else if in_focus_box {
                    1u32
                } else {
                    2u32 + (gy.abs_diff(focus_gy) as u32 / 4)
                };
                self.candidate_scratch
                    .push((u32::from(is_hot), band, gy, gx));
            }
        }
        if self.candidate_scratch.is_empty() {
            return Ok(None);
        }
        self.candidate_scratch.sort_unstable();

        let stride = (width as usize) * 4;
        let started = Instant::now();
        let mut wire_buf = std::mem::take(&mut self.wire_buf);
        let move_hdr_end = write_ext_batch_header(
            &mut wire_buf,
            source_id,
            ref_frame_seq,
            width as u16,
            height as u16,
            &[],
        );
        let effective_max_batch_bytes = if self.batch_v2_enabled {
            MAX_IDLE_BATCH_BYTES * 2
        } else {
            MAX_IDLE_BATCH_BYTES
        };
        let effective_work_units = if self.batch_v2_enabled
            && self.token_bytes >= (MAX_IDLE_BATCH_BYTES as f64)
        {
            MAX_IDLE_WORK_UNITS_PER_PASS * 2
        } else {
            MAX_IDLE_WORK_UNITS_PER_PASS
        };
        let max_staging_wire_bytes = if self.batch_v2_enabled {
            MAX_IDLE_V2_STAGING_WIRE_BYTES
        } else {
            MAX_IDLE_V1_STAGING_WIRE_BYTES
        };
        let mut patch_count = 0usize;
        let mut batch_bytes = 0usize;
        let mut work_units = 0usize;
        self.staged_tiles_scratch.clear();
        self.v2_stage_seen_hashes.clear();
        self.v2_stage_slot_overrides.clear();

        for ci in 0..self.candidate_scratch.len() {
            let (_, _, gy, gx) = self.candidate_scratch[ci];
            let idx = gy * self.grid_cols + gx;
            let (x0, y0, tw, th) = self.tile_rect(gx, gy);
            let base_off = y0 * stride + x0 * 4;
            let item_start = wire_buf.len();

            let item_cost = if let Some((s_seq, s_gx, s_gy, stashed)) = self.stashed_idle_tile.take()
                && s_seq == ref_frame_seq
                && s_gx == gx
                && s_gy == gy
            {
                let item_len = stashed.len();
                wire_buf.push(gx as u8);
                wire_buf.push(gy as u8);
                wire_buf.extend_from_slice(&(item_len as u16).to_le_bytes());
                wire_buf.extend_from_slice(&stashed);
                self.stashed_idle_buf = stashed;
                item_len + 4
            } else {
                let view = TileView {
                    data: &frame_bytes[base_off..],
                    width: tw,
                    height: th,
                    stride,
                    format,
                };
                match encode_tile_item_into(
                    &mut self.encoder,
                    &mut wire_buf,
                    gx as u8,
                    gy as u8,
                    &view,
                ) {
                    Ok(cost) => cost,
                    Err(reason) => {
                        wire_buf.clear();
                        if wire_buf.capacity() > MAX_IDLE_V1_STAGING_WIRE_BYTES {
                            wire_buf.shrink_to(256 * 1024);
                        }
                        self.wire_buf = wire_buf;
                        return Err(reason);
                    }
                }
            };

            let (v2_entry_opt, in_batch_dedup, is_v2_ref_hit) = if self.batch_v2_enabled {
                let tile_payload = &wire_buf[item_start + 4..];
                let (hslot, hentry) = make_host_history_entry(tile_payload);
                let in_batch_dedup = self
                    .v2_stage_seen_hashes
                    .contains(&(hentry.h1, hentry.h2, hentry.len));
                let in_hist_cache = !in_batch_dedup
                    && self.history_cache_enabled
                    && self
                        .v2_stage_slot_overrides
                        .iter()
                        .rev()
                        .find(|&&(s, _)| s == hslot)
                        .map(|&(_, e)| e)
                        .or_else(|| self.host_history.get(usize::from(hslot)).copied())
                        .is_some_and(|e| {
                            e.valid && e.h1 == hentry.h1 && e.h2 == hentry.h2 && e.len == hentry.len
                        });
                (Some((hslot, hentry)), in_batch_dedup, in_batch_dedup || in_hist_cache)
            } else {
                (None, false, false)
            };
            let effective_cost = if is_v2_ref_hit { 4usize } else { item_cost };
            if patch_count > 0
                && (batch_bytes + effective_cost > effective_max_batch_bytes
                    || wire_buf.len() > max_staging_wire_bytes
                    || (effective_cost as f64) > self.token_bytes
                    || patch_count >= MAX_TILE_PATCH_ITEMS)
            {
                self.stashed_idle_buf.clear();
                self.stashed_idle_buf
                    .extend_from_slice(&wire_buf[item_start + 4..]);
                wire_buf.truncate(item_start);
                let saved = std::mem::take(&mut self.stashed_idle_buf);
                self.stashed_idle_tile = Some((ref_frame_seq, gx, gy, saved));
                break;
            }
            if let Some((hslot, hentry)) = v2_entry_opt {
                if !in_batch_dedup && self.v2_stage_seen_hashes.len() < MAX_V2_DEDUP_SLOTS {
                    self.v2_stage_seen_hashes
                        .push((hentry.h1, hentry.h2, hentry.len));
                }
                if !is_v2_ref_hit && self.history_cache_enabled {
                    self.v2_stage_slot_overrides.push((hslot, hentry));
                }
            }
            batch_bytes += effective_cost;
            self.token_bytes = (self.token_bytes - effective_cost as f64).max(0.0);
            for y in 0..th {
                let row_off = base_off + y * stride;
                self.ref_rgba[row_off..row_off + tw * 4]
                    .copy_from_slice(&frame_bytes[row_off..row_off + tw * 4]);
            }
            let (prev_ms, prev_seq) = match self.states[idx] {
                HostTileState::LossyDirty {
                    last_change_ms,
                    video_seq,
                } => (last_change_ms, video_seq),
                _ => (now_ms, ref_frame_seq),
            };
            self.staged_tiles_scratch.push((idx, prev_ms, prev_seq));
            self.states[idx] = HostTileState::SharpClean;
            self.churn_ema[idx] >>= 1;
            patch_count += 1;
            work_units += if item_cost <= 36 {
                1
            } else if is_v2_ref_hit {
                2
            } else {
                8
            };
            if self.token_bytes < 16.0
                || batch_bytes >= effective_max_batch_bytes
                || wire_buf.len() >= max_staging_wire_bytes
                || work_units >= effective_work_units
                || patch_count >= MAX_TILE_PATCH_ITEMS
            {
                break;
            }
        }

        if patch_count == 0 {
            wire_buf.clear();
            if wire_buf.capacity() > MAX_IDLE_V1_STAGING_WIRE_BYTES {
                wire_buf.shrink_to(256 * 1024);
            }
            self.wire_buf = wire_buf;
            return Ok(None);
        }
        finalize_ext_batch_header(&mut wire_buf, move_hdr_end, patch_count);
        let mut staged_history_commits = Vec::new();
        let out = if self.batch_v2_enabled {
            let use_hist = self.history_cache_enabled;
            self.v2_commit_scratch.clear();
            let (pkt, used_v2) = pack_v1_ext_buf_as_v2(
                &wire_buf,
                move_hdr_end,
                patch_count,
                use_hist,
                if use_hist {
                    Some(self.host_history.as_slice())
                } else {
                    None
                },
                &mut self.v2_commit_scratch,
                &mut self.v2_items_scratch,
                &mut self.v2_dedup_hashes,
                &mut self.v2_body_scratch,
                &mut self.v2_lz4_scratch,
            );
            if used_v2 && use_hist && !self.v2_commit_scratch.is_empty() {
                staged_history_commits = self.v2_commit_scratch.clone();
            }
            pkt
        } else {
            wire_buf.clone()
        };
        let emitted_bytes = out.len().saturating_sub(8);
        if self.batch_v2_enabled {
            if batch_bytes > emitted_bytes {
                let saved = (batch_bytes - emitted_bytes) as f64;
                let max_burst = Self::compute_max_token_burst(self.max_patch_kbps);
                self.token_bytes = (self.token_bytes + saved).min(max_burst);
            } else if emitted_bytes > batch_bytes {
                let extra = (emitted_bytes - batch_bytes) as f64;
                self.token_bytes = (self.token_bytes - extra).max(0.0);
            }
        }
        wire_buf.clear();
        if wire_buf.capacity() > MAX_IDLE_V1_STAGING_WIRE_BYTES {
            wire_buf.shrink_to(256 * 1024);
        }
        self.wire_buf = wire_buf;
        if self.record_tiles_elapsed(started.elapsed().as_micros(), patch_count) {
            self.pending_idle_stage = None;
            return Err(HybridGfxFallbackReason::CpuOverload);
        }
        let epoch = self.next_idle_commit_epoch;
        self.next_idle_commit_epoch = self.next_idle_commit_epoch.wrapping_add(1).max(1);
        self.pending_idle_stage = Some(PendingIdleStage {
            epoch,
            tiles: self.staged_tiles_scratch.clone(),
            history_commits: staged_history_commits,
        });
        self.diag_idle_batches = self.diag_idle_batches.saturating_add(1);
        self.diag_tiles_encoded = self.diag_tiles_encoded.saturating_add(patch_count as u64);
        self.diag_patch_bytes_emitted = self
            .diag_patch_bytes_emitted
            .saturating_add(emitted_bytes as u64);
        if !self.reached_full_converge_once
            && !self.states.is_empty()
            && !self.has_pending_dirty_tiles()
        {
            self.reached_full_converge_once = true;
            self.first_converge_pending_report = true;
        }
        Ok(Some(out))
    }

    /// Drives pure lossless `PureTileLite` streaming (full-frame initial sweep, then vertical scroll
    /// `MoveRectOp` + 4-phase rotating dirty tiles, paced under the configured token bucket).
    #[allow(clippy::too_many_arguments)]
    pub fn step_pure_tile_lite(
        &mut self,
        source_id: u16,
        width: u32,
        height: u32,
        format: PixelFormat,
        frame_bytes: &[u8],
        frame_seq: u32,
        now_ms: u64,
    ) -> Result<Option<TilePatchBatch>, HybridGfxFallbackReason> {
        let Some(expected_len) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return Err(HybridGfxFallbackReason::Unsupported);
        };
        if width == 0
            || height == 0
            || width > u16::MAX as u32
            || height > u16::MAX as u32
            || frame_bytes.len() < expected_len
        {
            return Ok(None);
        }
        let stride = (width as usize) * 4;
        let reset = self.ensure_grid_matches(width, height);
        self.stashed_idle_tile = None;
        if self.grid_cols > 255 || self.grid_rows > 255 {
            return Err(HybridGfxFallbackReason::Unsupported);
        }

        if reset || self.ref_rgba.len() != expected_len {
            let started = Instant::now();
            self.ref_rgba.resize(expected_len, 0);
            self.ref_rgba.copy_from_slice(&frame_bytes[..expected_len]);
            let mut patches = Vec::with_capacity(self.states.len());
            for gy in 0..self.grid_rows {
                for gx in 0..self.grid_cols {
                    let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                    let base_off = y0 * stride + x0 * 4;
                    let view = TileView {
                        data: &frame_bytes[base_off..],
                        width: tw,
                        height: th,
                        stride,
                        format,
                    };
                    self.scratch_tile.clear();
                    if self.encoder.encode(&view, &mut self.scratch_tile).is_err() {
                        return Err(HybridGfxFallbackReason::DecodeError);
                    }
                    let idx = gy * self.grid_cols + gx;
                    self.states[idx] = HostTileState::SharpClean;
                    patches.push(TilePatchItem {
                        grid_x: gx as u8,
                        grid_y: gy as u8,
                        payload: self.scratch_tile.clone(),
                    });
                }
            }
            if self.record_tiles_elapsed(started.elapsed().as_micros(), patches.len()) {
                return Err(HybridGfxFallbackReason::CpuOverload);
            }
            let bytes_emitted: u64 = patches.iter().map(|p| p.payload.len() as u64).sum();
            self.diag_pure_lite_batches = self.diag_pure_lite_batches.saturating_add(1);
            self.diag_tiles_encoded = self.diag_tiles_encoded.saturating_add(patches.len() as u64);
            self.diag_patch_bytes_emitted = self.diag_patch_bytes_emitted.saturating_add(bytes_emitted);
            return Ok(Some(TilePatchBatch {
                source_id,
                ref_frame_seq: frame_seq,
                canvas_w: width as u16,
                canvas_h: height as u16,
                move_rects: Vec::new(),
                patches,
            }));
        }

        let mut move_rects = Vec::new();
        let mut dirty_tiles = Vec::new();
        let prev_view_full = TileView {
            data: &self.ref_rgba,
            width: width as usize,
            height: height as usize,
            stride,
            format,
        };
        let curr_view_full = TileView {
            data: &frame_bytes[..expected_len],
            width: width as usize,
            height: height as usize,
            stride,
            format,
        };

        if let Some(scroll) = detect_vertical_scroll_in_band(
            &prev_view_full,
            &curr_view_full,
            0,
            width as usize,
            (height as usize / 2).min(512),
            &mut self.scroll_scratch,
        ) {
            move_rects.push(MoveRectOp {
                src_x: 0,
                src_y: scroll.src_y,
                width: width as u16,
                height: scroll.height,
                dst_x: 0,
                dst_y: scroll.dst_y,
            });
            let dst_start = scroll.dst_y as usize;
            let dst_end = dst_start + scroll.height as usize;
            for gy in 0..self.grid_rows {
                for gx in 0..self.grid_cols {
                    let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                    let in_moved_band = y0 >= dst_start && (y0 + th) <= dst_end;
                    if !in_moved_band {
                        dirty_tiles.push((gx, gy));
                        continue;
                    }
                    let mapped_src_y = (y0 as i32 - scroll.dy) as usize;
                    let prev_off = mapped_src_y * stride + x0 * 4;
                    let curr_off = y0 * stride + x0 * 4;
                    let pv = TileView {
                        data: &self.ref_rgba[prev_off..],
                        width: tw,
                        height: th,
                        stride,
                        format,
                    };
                    let cv = TileView {
                        data: &frame_bytes[curr_off..],
                        width: tw,
                        height: th,
                        stride,
                        format,
                    };
                    if has_tile_changed(&pv, &cv, SampleMode::Exact) {
                        dirty_tiles.push((gx, gy));
                    }
                }
            }
        } else {
            let sample_mode = SampleMode::Exact;
            self.phase = self.phase.wrapping_add(1);
            for gy in 0..self.grid_rows {
                for gx in 0..self.grid_cols {
                    let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                    let base_off = y0 * stride + x0 * 4;
                    let pv = TileView {
                        data: &self.ref_rgba[base_off..],
                        width: tw,
                        height: th,
                        stride,
                        format,
                    };
                    let cv = TileView {
                        data: &frame_bytes[base_off..],
                        width: tw,
                        height: th,
                        stride,
                        format,
                    };
                    if has_tile_changed(&pv, &cv, sample_mode) {
                        dirty_tiles.push((gx, gy));
                    }
                }
            }
        }

        if move_rects.is_empty() && dirty_tiles.is_empty() {
            return Ok(None);
        }

        self.refill_tokens(now_ms);
        let started = Instant::now();
        let mut patches = Vec::with_capacity(dirty_tiles.len());
        let mut batch_bytes = 0usize;
        for &(gx, gy) in &dirty_tiles {
            let (x0, y0, tw, th) = self.tile_rect(gx, gy);
            let base_off = y0 * stride + x0 * 4;
            let view = TileView {
                data: &frame_bytes[base_off..],
                width: tw,
                height: th,
                stride,
                format,
            };
            self.scratch_tile.clear();
            if self.encoder.encode(&view, &mut self.scratch_tile).is_err() {
                return Err(HybridGfxFallbackReason::DecodeError);
            }
            let item_cost = self.scratch_tile.len() + 4;
            if !patches.is_empty()
                && move_rects.is_empty()
                && batch_bytes + item_cost > MAX_PURE_LITE_BATCH_BYTES
            {
                // Keep remaining dirty tiles un-copied in ref_rgba so next tick flushes them.
                self.states[gy * self.grid_cols + gx] = HostTileState::LossyDirty {
                    last_change_ms: now_ms,
                    video_seq: frame_seq,
                };
                continue;
            }
            batch_bytes += item_cost;
            self.token_bytes = (self.token_bytes - item_cost as f64).max(0.0);
            for y in 0..th {
                let row_off = base_off + y * stride;
                self.ref_rgba[row_off..row_off + tw * 4]
                    .copy_from_slice(&frame_bytes[row_off..row_off + tw * 4]);
            }
            self.states[gy * self.grid_cols + gx] = HostTileState::SharpClean;
            patches.push(TilePatchItem {
                grid_x: gx as u8,
                grid_y: gy as u8,
                payload: self.scratch_tile.clone(),
            });
        }
        if !move_rects.is_empty() {
            self.ref_rgba.copy_from_slice(&frame_bytes[..expected_len]);
        }
        if self.record_tiles_elapsed(started.elapsed().as_micros(), patches.len()) {
            return Err(HybridGfxFallbackReason::CpuOverload);
        }
        self.diag_pure_lite_batches = self.diag_pure_lite_batches.saturating_add(1);
        self.diag_tiles_encoded = self.diag_tiles_encoded.saturating_add(patches.len() as u64);
        self.diag_patch_bytes_emitted = self
            .diag_patch_bytes_emitted
            .saturating_add(batch_bytes as u64);
        self.diag_move_rects_emitted = self
            .diag_move_rects_emitted
            .saturating_add(move_rects.len() as u64);
        Ok(Some(TilePatchBatch {
            source_id,
            ref_frame_seq: frame_seq,
            canvas_w: width as u16,
            canvas_h: height as u16,
            move_rects,
            patches,
        }))
    }

    /// Zero-per-tile-allocation flat-arena counterpart of [`Self::step_pure_tile_lite`],
    /// supporting sub-band vertical scroll `MoveRectOp` for split-pane IDEs & sidebars.
    #[allow(clippy::too_many_arguments)]
    pub fn step_pure_tile_lite_packed(
        &mut self,
        source_id: u16,
        width: u32,
        height: u32,
        format: PixelFormat,
        frame_bytes: &[u8],
        frame_seq: u32,
        now_ms: u64,
    ) -> Result<Option<Vec<u8>>, HybridGfxFallbackReason> {
        let Some(expected_len) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return Err(HybridGfxFallbackReason::Unsupported);
        };
        if width == 0
            || height == 0
            || width > u16::MAX as u32
            || height > u16::MAX as u32
            || frame_bytes.len() < expected_len
        {
            return Ok(None);
        }
        let stride = (width as usize) * 4;
        let reset = self.ensure_grid_matches(width, height);
        self.stashed_idle_tile = None;
        if self.grid_cols > 255 || self.grid_rows > 255 {
            return Err(HybridGfxFallbackReason::Unsupported);
        }

        if reset || self.ref_rgba.len() != expected_len {
            let started = Instant::now();
            self.ref_rgba.resize(expected_len, 0);
            self.ref_rgba.copy_from_slice(&frame_bytes[..expected_len]);
            let mut wire_buf = std::mem::take(&mut self.wire_buf);
            let move_hdr_end = write_ext_batch_header(
                &mut wire_buf,
                source_id,
                frame_seq,
                width as u16,
                height as u16,
                &[],
            );
            let mut patch_count = 0usize;
            let mut batch_bytes = 0usize;
            for gy in 0..self.grid_rows {
                for gx in 0..self.grid_cols {
                    let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                    let base_off = y0 * stride + x0 * 4;
                    let view = TileView {
                        data: &frame_bytes[base_off..],
                        width: tw,
                        height: th,
                        stride,
                        format,
                    };
                    match encode_tile_item_into(
                        &mut self.encoder,
                        &mut wire_buf,
                        gx as u8,
                        gy as u8,
                        &view,
                    ) {
                        Ok(cost) => batch_bytes += cost,
                        Err(reason) => {
                            self.wire_buf = wire_buf;
                            return Err(reason);
                        }
                    }
                    self.states[gy * self.grid_cols + gx] = HostTileState::SharpClean;
                    patch_count += 1;
                }
            }
            finalize_ext_batch_header(&mut wire_buf, move_hdr_end, patch_count);
            let out = wire_buf.clone();
            self.wire_buf = wire_buf;
            if self.record_tiles_elapsed(started.elapsed().as_micros(), patch_count) {
                return Err(HybridGfxFallbackReason::CpuOverload);
            }
            self.diag_pure_lite_batches = self.diag_pure_lite_batches.saturating_add(1);
            self.diag_tiles_encoded = self.diag_tiles_encoded.saturating_add(patch_count as u64);
            self.diag_patch_bytes_emitted = self
                .diag_patch_bytes_emitted
                .saturating_add(batch_bytes as u64);
            return Ok(Some(out));
        }

        // Exact dirty scan first to locate the dirty horizontal column band for sub-band scroll detection.
        self.dirty_indices_scratch.clear();
        let mut min_gx = self.grid_cols;
        let mut max_gx = 0usize;
        for gy in 0..self.grid_rows {
            for gx in 0..self.grid_cols {
                let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                let base_off = y0 * stride + x0 * 4;
                let pv = TileView {
                    data: &self.ref_rgba[base_off..],
                    width: tw,
                    height: th,
                    stride,
                    format,
                };
                let cv = TileView {
                    data: &frame_bytes[base_off..],
                    width: tw,
                    height: th,
                    stride,
                    format,
                };
                if has_tile_changed(&pv, &cv, SampleMode::Exact) {
                    self.dirty_indices_scratch.push((gx, gy));
                    min_gx = min_gx.min(gx);
                    max_gx = max_gx.max(gx);
                }
            }
        }
        if self.dirty_indices_scratch.is_empty() {
            return Ok(None);
        }

        let mut move_rects = Vec::new();
        self.move_tile_extents_scratch.clear();
        let band_x0 = min_gx.saturating_mul(DEFAULT_TILE_DIM);
        let band_x1 = max_gx
            .saturating_add(1)
            .saturating_mul(DEFAULT_TILE_DIM)
            .min(width as usize);
        let band_w = band_x1.saturating_sub(band_x0);
        if band_w >= 128 && self.dirty_indices_scratch.len() >= 4 {
            let prev_view_full = TileView {
                data: &self.ref_rgba,
                width: width as usize,
                height: height as usize,
                stride,
                format,
            };
            let curr_view_full = TileView {
                data: &frame_bytes[..expected_len],
                width: width as usize,
                height: height as usize,
                stride,
                format,
            };
            if let Some(scroll) = detect_vertical_scroll_in_band(
                &prev_view_full,
                &curr_view_full,
                band_x0,
                band_w,
                (height as usize / 2).min(512),
                &mut self.scroll_scratch,
            ) {
                self.last_drag_delta = Some((0, scroll.dy));
                let mv = MoveRectOp {
                    src_x: band_x0 as u16,
                    src_y: scroll.src_y,
                    width: band_w as u16,
                    height: scroll.height,
                    dst_x: band_x0 as u16,
                    dst_y: scroll.dst_y,
                };
                move_rects.push(mv);
                self.dirty_indices_scratch.clear();
                let allow_crop = self.history_cache_enabled;
                for gy in 0..self.grid_rows {
                    for gx in 0..self.grid_cols {
                        let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                        if let Some((ew, eh)) = tile_diff_extent_after_move_rect(
                            &self.ref_rgba,
                            &frame_bytes[..expected_len],
                            stride,
                            &mv,
                            x0,
                            y0,
                            tw,
                            th,
                            allow_crop,
                        ) {
                            self.dirty_indices_scratch.push((gx, gy));
                            self.move_tile_extents_scratch.push((gx, gy, ew, eh));
                        }
                    }
                }
            } else {
                let row_bytes_mask = self.grid_cols.div_ceil(8);
                let mask_len = row_bytes_mask * self.grid_rows;
                self.dirty_mask_scratch.clear();
                self.dirty_mask_scratch.resize(mask_len, 0);
                for &(gx, gy) in &self.dirty_indices_scratch {
                    self.dirty_mask_scratch[gy * row_bytes_mask + (gx >> 3)] |= 1u8 << (gx & 7);
                }
                if let Some(drag) = detect_2d_rect_move(
                    &prev_view_full,
                    &curr_view_full,
                    &self.dirty_mask_scratch,
                    self.grid_cols,
                    self.grid_rows,
                    self.last_drag_delta,
                    &mut self.scroll_scratch,
                ) {
                    self.last_drag_delta = Some((drag.dx, drag.dy));
                    let mv = MoveRectOp {
                        src_x: drag.src_x,
                        src_y: drag.src_y,
                        width: drag.width,
                        height: drag.height,
                        dst_x: drag.dst_x,
                        dst_y: drag.dst_y,
                    };
                    move_rects.push(mv);
                    self.dirty_indices_scratch.clear();
                    let allow_crop = self.history_cache_enabled;
                    for gy in 0..self.grid_rows {
                        for gx in 0..self.grid_cols {
                            let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                            if let Some((ew, eh)) = tile_diff_extent_after_move_rect(
                                &self.ref_rgba,
                                &frame_bytes[..expected_len],
                                stride,
                                &mv,
                                x0,
                                y0,
                                tw,
                                th,
                                allow_crop,
                            ) {
                                self.dirty_indices_scratch.push((gx, gy));
                                self.move_tile_extents_scratch.push((gx, gy, ew, eh));
                            }
                        }
                    }
                } else {
                    self.last_drag_delta = None;
                }
            }
        }

        self.refill_tokens(now_ms);
        let started = Instant::now();
        let mut wire_buf = std::mem::take(&mut self.wire_buf);
        let move_hdr_end = write_ext_batch_header(
            &mut wire_buf,
            source_id,
            frame_seq,
            width as u16,
            height as u16,
            &move_rects,
        );
        let mut patch_count = 0usize;
        let mut batch_bytes = 0usize;
        self.v2_stage_seen_hashes.clear();
        self.v2_stage_slot_overrides.clear();

        for ci in 0..self.dirty_indices_scratch.len() {
            let (gx, gy) = self.dirty_indices_scratch[ci];
            let (x0, y0, tw, th) = self.tile_rect(gx, gy);
            let (ew, eh) = if !move_rects.is_empty() {
                self.move_tile_extents_scratch
                    .get(ci)
                    .map(|&(_, _, ew, eh)| (ew, eh))
                    .unwrap_or((tw, th))
            } else {
                (tw, th)
            };
            let base_off = y0 * stride + x0 * 4;
            let item_start = wire_buf.len();
            let view = TileView {
                data: &frame_bytes[base_off..],
                width: ew,
                height: eh,
                stride,
                format,
            };
            let item_cost = match encode_tile_item_into(
                &mut self.encoder,
                &mut wire_buf,
                gx as u8,
                gy as u8,
                &view,
            ) {
                Ok(cost) => cost,
                Err(reason) => {
                    wire_buf.clear();
                    if wire_buf.capacity() > MAX_IDLE_V1_STAGING_WIRE_BYTES {
                        wire_buf.shrink_to(256 * 1024);
                    }
                    self.wire_buf = wire_buf;
                    return Err(reason);
                }
            };
            let (v2_entry_opt, in_batch_dedup, is_v2_ref_hit) = if self.batch_v2_enabled {
                let tile_payload = &wire_buf[item_start + 4..];
                let (hslot, hentry) = make_host_history_entry(tile_payload);
                let in_batch_dedup = self
                    .v2_stage_seen_hashes
                    .contains(&(hentry.h1, hentry.h2, hentry.len));
                let in_hist_cache = !in_batch_dedup
                    && self.history_cache_enabled
                    && self
                        .v2_stage_slot_overrides
                        .iter()
                        .rev()
                        .find(|&&(s, _)| s == hslot)
                        .map(|&(_, e)| e)
                        .or_else(|| self.host_history.get(usize::from(hslot)).copied())
                        .is_some_and(|e| {
                            e.valid && e.h1 == hentry.h1 && e.h2 == hentry.h2 && e.len == hentry.len
                        });
                (Some((hslot, hentry)), in_batch_dedup, in_batch_dedup || in_hist_cache)
            } else {
                (None, false, false)
            };
            let effective_cost = if is_v2_ref_hit { 4usize } else { item_cost };
            if patch_count > 0
                && move_rects.is_empty()
                && (batch_bytes + effective_cost > MAX_PURE_LITE_BATCH_BYTES
                    || patch_count >= MAX_TILE_PATCH_ITEMS)
            {
                wire_buf.truncate(item_start);
                self.states[gy * self.grid_cols + gx] = HostTileState::LossyDirty {
                    last_change_ms: now_ms,
                    video_seq: frame_seq,
                };
                continue;
            }
            if let Some((hslot, hentry)) = v2_entry_opt {
                if !in_batch_dedup && self.v2_stage_seen_hashes.len() < MAX_V2_DEDUP_SLOTS {
                    self.v2_stage_seen_hashes
                        .push((hentry.h1, hentry.h2, hentry.len));
                }
                if !is_v2_ref_hit && self.history_cache_enabled {
                    self.v2_stage_slot_overrides.push((hslot, hentry));
                }
            }
            batch_bytes += effective_cost;
            self.token_bytes = (self.token_bytes - effective_cost as f64).max(0.0);
            for y in 0..th {
                let row_off = base_off + y * stride;
                self.ref_rgba[row_off..row_off + tw * 4]
                    .copy_from_slice(&frame_bytes[row_off..row_off + tw * 4]);
            }
            self.states[gy * self.grid_cols + gx] = HostTileState::SharpClean;
            patch_count += 1;
        }
        if !move_rects.is_empty() {
            self.ref_rgba.copy_from_slice(&frame_bytes[..expected_len]);
        }
        finalize_ext_batch_header(&mut wire_buf, move_hdr_end, patch_count);
        let out = if self.batch_v2_enabled {
            let use_hist = self.history_cache_enabled;
            self.v2_commit_scratch.clear();
            let (pkt, used_v2) = pack_v1_ext_buf_as_v2(
                &wire_buf,
                move_hdr_end,
                patch_count,
                use_hist,
                if use_hist {
                    Some(self.host_history.as_slice())
                } else {
                    None
                },
                &mut self.v2_commit_scratch,
                &mut self.v2_items_scratch,
                &mut self.v2_dedup_hashes,
                &mut self.v2_body_scratch,
                &mut self.v2_lz4_scratch,
            );
            if used_v2 && use_hist {
                for &(slot, entry) in &self.v2_commit_scratch {
                    self.host_history[usize::from(slot)] = entry;
                }
            }
            pkt
        } else {
            wire_buf.clone()
        };
        let emitted_bytes = out.len().saturating_sub(8);
        if self.batch_v2_enabled {
            if batch_bytes > emitted_bytes {
                let saved = (batch_bytes - emitted_bytes) as f64;
                let max_burst = Self::compute_max_token_burst(self.max_patch_kbps);
                self.token_bytes = (self.token_bytes + saved).min(max_burst);
            } else if emitted_bytes > batch_bytes {
                let extra = (emitted_bytes - batch_bytes) as f64;
                self.token_bytes = (self.token_bytes - extra).max(0.0);
            }
        }
        wire_buf.clear();
        if wire_buf.capacity() > MAX_IDLE_V1_STAGING_WIRE_BYTES {
            wire_buf.shrink_to(256 * 1024);
        }
        self.wire_buf = wire_buf;
        if self.record_tiles_elapsed(started.elapsed().as_micros(), patch_count) {
            return Err(HybridGfxFallbackReason::CpuOverload);
        }
        self.diag_pure_lite_batches = self.diag_pure_lite_batches.saturating_add(1);
        self.diag_tiles_encoded = self.diag_tiles_encoded.saturating_add(patch_count as u64);
        self.diag_patch_bytes_emitted = self
            .diag_patch_bytes_emitted
            .saturating_add(emitted_bytes as u64);
        self.diag_move_rects_emitted = self
            .diag_move_rects_emitted
            .saturating_add(move_rects.len() as u64);
        Ok(Some(out))
    }

    /// Attempts lossless pre-video bypass (typing micro-update, 2D rigid window drag, or vertical
    /// scroll) before submitting a captured frame to the hardware video encoder (`docs/34` §12.1).
    ///
    /// Commits cross-frame history cache entries strictly only when a `Bypassed` packet is emitted.
    #[allow(clippy::too_many_arguments)]
    pub fn try_pre_video_lossless_bypass(
        &mut self,
        source_id: u16,
        width: u32,
        height: u32,
        format: PixelFormat,
        frame_bytes: &[u8],
        frame_seq: u32,
        now_ms: u64,
        max_bypass_bytes: usize,
    ) -> PreVideoBypassOutcome {
        self.try_pre_video_lossless_bypass_with_hint(
            source_id,
            width,
            height,
            format,
            frame_bytes,
            frame_seq,
            now_ms,
            max_bypass_bytes,
            None,
        )
    }

    /// Same as [`Self::try_pre_video_lossless_bypass`], optionally accepting a GPU/DWM compositor
    /// `MoveRect` translation hint (`gpu_move_hint`, e.g. from Windows DXGI `GetFrameMoveRects`).
    #[allow(clippy::too_many_arguments)]
    pub fn try_pre_video_lossless_bypass_with_hint(
        &mut self,
        source_id: u16,
        width: u32,
        height: u32,
        format: PixelFormat,
        frame_bytes: &[u8],
        frame_seq: u32,
        now_ms: u64,
        max_bypass_bytes: usize,
        gpu_move_hint: Option<(i32, i32)>,
    ) -> PreVideoBypassOutcome {
        let Some(expected_len) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return PreVideoBypassOutcome::NeedFullVideo;
        };
        if width == 0
            || height == 0
            || width > u16::MAX as u32
            || height > u16::MAX as u32
            || frame_bytes.len() < expected_len
            || !self.has_ref_frame(width, height)
            || self.grid_cols > 255
            || self.grid_rows > 255
        {
            return PreVideoBypassOutcome::NeedFullVideo;
        }
        let stride = (width as usize) * 4;
        let total_tiles = self.states.len();
        let row_bytes_mask = self.grid_cols.div_ceil(8);
        let mask_len = row_bytes_mask * self.grid_rows;
        self.dirty_indices_scratch.clear();
        self.dirty_mask_scratch.clear();
        self.dirty_mask_scratch.resize(mask_len, 0);
        let mut min_gx = self.grid_cols;
        let mut max_gx = 0usize;
        let mut min_gy = self.grid_rows;
        let mut max_gy = 0usize;
        for gy in 0..self.grid_rows {
            for gx in 0..self.grid_cols {
                let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                let base_off = y0 * stride + x0 * 4;
                let pv = TileView {
                    data: &self.ref_rgba[base_off..],
                    width: tw,
                    height: th,
                    stride,
                    format,
                };
                let cv = TileView {
                    data: &frame_bytes[base_off..],
                    width: tw,
                    height: th,
                    stride,
                    format,
                };
                if has_tile_changed(&pv, &cv, SampleMode::Exact) {
                    self.dirty_indices_scratch.push((gx, gy));
                    self.dirty_mask_scratch[gy * row_bytes_mask + (gx >> 3)] |= 1u8 << (gx & 7);
                    min_gx = min_gx.min(gx);
                    max_gx = max_gx.max(gx);
                    min_gy = min_gy.min(gy);
                    max_gy = max_gy.max(gy);
                }
            }
        }
        if self.dirty_indices_scratch.is_empty() {
            return PreVideoBypassOutcome::Unchanged;
        }

        let dirty_count = self.dirty_indices_scratch.len();
        let is_micro = dirty_count.saturating_mul(100) <= total_tiles.saturating_mul(MICRO_BYPASS_MAX_DIRTY_PCT);
        if is_micro {
            self.last_drag_delta = None;
            let started = Instant::now();
            let mut wire_buf = std::mem::take(&mut self.wire_buf);
            let move_hdr_end = write_ext_batch_header(
                &mut wire_buf,
                source_id,
                frame_seq,
                width as u16,
                height as u16,
                &[],
            );
            let mut encoded_count = 0usize;
            for ci in 0..dirty_count {
                let (gx, gy) = self.dirty_indices_scratch[ci];
                let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                let base_off = y0 * stride + x0 * 4;
                let view = TileView {
                    data: &frame_bytes[base_off..],
                    width: tw,
                    height: th,
                    stride,
                    format,
                };
                if encode_tile_item_into(&mut self.encoder, &mut wire_buf, gx as u8, gy as u8, &view)
                    .is_err()
                {
                    self.wire_buf = wire_buf;
                    return PreVideoBypassOutcome::NeedFullVideo;
                }
                encoded_count += 1;
            }
            finalize_ext_batch_header(&mut wire_buf, move_hdr_end, encoded_count);
            self.v2_commit_scratch.clear();
            let use_hist = self.history_cache_enabled;
            let (ext_packet, used_v2) = if self.batch_v2_enabled {
                pack_v1_ext_buf_as_v2(
                    &wire_buf,
                    move_hdr_end,
                    encoded_count,
                    use_hist,
                    if use_hist {
                        Some(self.host_history.as_slice())
                    } else {
                        None
                    },
                    &mut self.v2_commit_scratch,
                    &mut self.v2_items_scratch,
                    &mut self.v2_dedup_hashes,
                    &mut self.v2_body_scratch,
                    &mut self.v2_lz4_scratch,
                )
            } else {
                (wire_buf.clone(), false)
            };
            self.wire_buf = wire_buf;
            if ext_packet.len() <= max_bypass_bytes.max(16 * 1024)
                && !self.record_tiles_elapsed(started.elapsed().as_micros(), encoded_count)
            {
                if used_v2 && use_hist {
                    for &(slot, entry) in &self.v2_commit_scratch {
                        self.host_history[usize::from(slot)] = entry;
                    }
                }
                for ci in 0..dirty_count {
                    let (gx, gy) = self.dirty_indices_scratch[ci];
                    let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                    let base_off = y0 * stride + x0 * 4;
                    for y in 0..th {
                        let row_off = base_off + y * stride;
                        self.ref_rgba[row_off..row_off + tw * 4]
                            .copy_from_slice(&frame_bytes[row_off..row_off + tw * 4]);
                    }
                    self.states[gy * self.grid_cols + gx] = HostTileState::SharpClean;
                }
                self.diag_micro_bypass_batches = self.diag_micro_bypass_batches.saturating_add(1);
                self.diag_tiles_encoded = self.diag_tiles_encoded.saturating_add(encoded_count as u64);
                self.diag_patch_bytes_emitted = self
                    .diag_patch_bytes_emitted
                    .saturating_add(ext_packet.len().saturating_sub(8) as u64);
                return PreVideoBypassOutcome::Bypassed {
                    ext_packet,
                    is_drag_or_scroll: false,
                };
            }
            return PreVideoBypassOutcome::NeedFullVideo;
        }

        if dirty_count < 4 {
            return PreVideoBypassOutcome::NeedFullVideo;
        }

        let prev_view_full = TileView {
            data: &self.ref_rgba,
            width: width as usize,
            height: height as usize,
            stride,
            format,
        };
        let curr_view_full = TileView {
            data: &frame_bytes[..expected_len],
            width: width as usize,
            height: height as usize,
            stride,
            format,
        };

        let mut move_match: Option<(MoveRectOp, i32, i32)> = None;
        let primary_hint = gpu_move_hint.or(self.last_drag_delta);
        let drag_opt = detect_2d_rect_move(
            &prev_view_full,
            &curr_view_full,
            &self.dirty_mask_scratch,
            self.grid_cols,
            self.grid_rows,
            primary_hint,
            &mut self.scroll_scratch,
        )
        .or_else(|| {
            if gpu_move_hint.is_some()
                && self.last_drag_delta.is_some()
                && self.last_drag_delta != gpu_move_hint
            {
                detect_2d_rect_move(
                    &prev_view_full,
                    &curr_view_full,
                    &self.dirty_mask_scratch,
                    self.grid_cols,
                    self.grid_rows,
                    self.last_drag_delta,
                    &mut self.scroll_scratch,
                )
            } else {
                None
            }
        });
        if let Some(drag) = drag_opt {
            move_match = Some((
                MoveRectOp {
                    src_x: drag.src_x,
                    src_y: drag.src_y,
                    width: drag.width,
                    height: drag.height,
                    dst_x: drag.dst_x,
                    dst_y: drag.dst_y,
                },
                drag.dx,
                drag.dy,
            ));
        } else {
            let band_x0 = min_gx.saturating_mul(DEFAULT_TILE_DIM);
            let band_x1 = max_gx
                .saturating_add(1)
                .saturating_mul(DEFAULT_TILE_DIM)
                .min(width as usize);
            let band_w = band_x1.saturating_sub(band_x0);
            let band_y0 = min_gy.saturating_mul(DEFAULT_TILE_DIM);
            let band_y1 = max_gy
                .saturating_add(1)
                .saturating_mul(DEFAULT_TILE_DIM)
                .min(height as usize);
            let band_h = band_y1.saturating_sub(band_y0);
            let y_byte_off = band_y0 * stride;
            if band_w >= 128
                && band_h >= 128
                && let Some(scroll) = detect_vertical_scroll_in_band(
                    &TileView {
                        data: &self.ref_rgba[y_byte_off..],
                        width: width as usize,
                        height: band_h,
                        stride,
                        format,
                    },
                    &TileView {
                        data: &frame_bytes[y_byte_off..expected_len],
                        width: width as usize,
                        height: band_h,
                        stride,
                        format,
                    },
                    band_x0,
                    band_w,
                    (band_h / 2).min(512),
                    &mut self.scroll_scratch,
                )
            {
                move_match = Some((
                    MoveRectOp {
                        src_x: band_x0 as u16,
                        src_y: (band_y0 as u16).saturating_add(scroll.src_y),
                        width: band_w as u16,
                        height: scroll.height,
                        dst_x: band_x0 as u16,
                        dst_y: (band_y0 as u16).saturating_add(scroll.dst_y),
                    },
                    0,
                    scroll.dy,
                ));
            }
        }

        let Some((mv, dx, dy)) = move_match else {
            self.last_drag_delta = None;
            return PreVideoBypassOutcome::NeedFullVideo;
        };
        self.last_drag_delta = Some((dx, dy));

        let d_x0 = mv.dst_x as usize;
        let d_y0 = mv.dst_y as usize;
        let d_x1 = d_x0 + mv.width as usize;
        let d_y1 = d_y0 + mv.height as usize;
        let dst_gx0 = d_x0 / DEFAULT_TILE_DIM;
        let dst_gy0 = d_y0 / DEFAULT_TILE_DIM;
        let dst_gx1 = (d_x1.saturating_sub(1) / DEFAULT_TILE_DIM).min(self.grid_cols - 1);
        let dst_gy1 = (d_y1.saturating_sub(1) / DEFAULT_TILE_DIM).min(self.grid_rows - 1);

        let allow_crop = self.history_cache_enabled;
        self.move_tile_extents_scratch.clear();
        for gy in 0..self.grid_rows {
            let in_dst_row = gy >= dst_gy0 && gy <= dst_gy1;
            let mask_row = gy * row_bytes_mask;
            for gx in 0..self.grid_cols {
                let is_dirty =
                    (self.dirty_mask_scratch[mask_row + (gx >> 3)] & (1u8 << (gx & 7))) != 0;
                if !(is_dirty || (in_dst_row && gx >= dst_gx0 && gx <= dst_gx1)) {
                    continue;
                }
                let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                if let Some((ew, eh)) = tile_diff_extent_after_move_rect(
                    &self.ref_rgba,
                    &frame_bytes[..expected_len],
                    stride,
                    &mv,
                    x0,
                    y0,
                    tw,
                    th,
                    allow_crop,
                ) {
                    self.move_tile_extents_scratch.push((gx, gy, ew, eh));
                }
            }
        }

        let started = Instant::now();
        let mut wire_buf = std::mem::take(&mut self.wire_buf);
        let move_hdr_end = write_ext_batch_header(
            &mut wire_buf,
            source_id,
            frame_seq,
            width as u16,
            height as u16,
            &[mv],
        );
        let mut encoded_count = 0usize;
        let mut enc_ok = true;
        for ci in 0..self.move_tile_extents_scratch.len() {
            let (gx, gy, ew, eh) = self.move_tile_extents_scratch[ci];
            let (x0, y0, _, _) = self.tile_rect(gx, gy);
            let base_off = y0 * stride + x0 * 4;
            let view = TileView {
                data: &frame_bytes[base_off..],
                width: ew,
                height: eh,
                stride,
                format,
            };
            if encode_tile_item_into(&mut self.encoder, &mut wire_buf, gx as u8, gy as u8, &view)
                .is_err()
            {
                enc_ok = false;
                break;
            }
            encoded_count += 1;
        }
        if enc_ok {
            finalize_ext_batch_header(&mut wire_buf, move_hdr_end, encoded_count);
            self.v2_commit_scratch.clear();
            let use_hist = self.history_cache_enabled;
            let (ext_packet, used_v2) = if self.batch_v2_enabled {
                pack_v1_ext_buf_as_v2(
                    &wire_buf,
                    move_hdr_end,
                    encoded_count,
                    use_hist,
                    if use_hist {
                        Some(self.host_history.as_slice())
                    } else {
                        None
                    },
                    &mut self.v2_commit_scratch,
                    &mut self.v2_items_scratch,
                    &mut self.v2_dedup_hashes,
                    &mut self.v2_body_scratch,
                    &mut self.v2_lz4_scratch,
                )
            } else {
                (wire_buf.clone(), false)
            };
            let elapsed_us = started.elapsed().as_micros();
            if ext_packet.len() <= max_bypass_bytes && !self.record_tiles_elapsed(elapsed_us, encoded_count) {
                self.wire_buf = wire_buf;
                if used_v2 && use_hist {
                    for &(slot, entry) in &self.v2_commit_scratch {
                        self.host_history[usize::from(slot)] = entry;
                    }
                }
                for gy in 0..self.grid_rows {
                    let in_dst_row = gy >= dst_gy0 && gy <= dst_gy1;
                    let mask_row = gy * row_bytes_mask;
                    for gx in 0..self.grid_cols {
                        let is_dirty = (self.dirty_mask_scratch[mask_row + (gx >> 3)]
                            & (1u8 << (gx & 7)))
                            != 0;
                        if !(is_dirty || (in_dst_row && gx >= dst_gx0 && gx <= dst_gx1)) {
                            continue;
                        }
                        let (x0, y0, tw, th) = self.tile_rect(gx, gy);
                        let base_off = y0 * stride + x0 * 4;
                        let copy_bytes = tw * 4;
                        for y in 0..th {
                            let row_off = base_off + y * stride;
                            self.ref_rgba[row_off..row_off + copy_bytes]
                                .copy_from_slice(&frame_bytes[row_off..row_off + copy_bytes]);
                        }
                    }
                }
                let was_all_sharp = !self.has_pending_dirty_tiles();
                if !was_all_sharp {
                    for gy in dst_gy0..=dst_gy1 {
                        for gx in dst_gx0..=dst_gx1 {
                            self.states[gy * self.grid_cols + gx] = HostTileState::LossyDirty {
                                last_change_ms: now_ms,
                                video_seq: frame_seq,
                            };
                        }
                    }
                }
                for &(gx, gy, ew, eh) in &self.move_tile_extents_scratch {
                    let (_, _, tw, th) = self.tile_rect(gx, gy);
                    if was_all_sharp || (ew == tw && eh == th) {
                        self.states[gy * self.grid_cols + gx] = HostTileState::SharpClean;
                    }
                }
                self.diag_micro_bypass_batches = self.diag_micro_bypass_batches.saturating_add(1);
                self.diag_tiles_encoded = self.diag_tiles_encoded.saturating_add(encoded_count as u64);
                self.diag_patch_bytes_emitted = self
                    .diag_patch_bytes_emitted
                    .saturating_add(ext_packet.len().saturating_sub(8) as u64);
                self.diag_move_rects_emitted = self.diag_move_rects_emitted.saturating_add(1);
                return PreVideoBypassOutcome::Bypassed {
                    ext_packet,
                    is_drag_or_scroll: true,
                };
            }
        }

        // Fallback cleanly to full video when incremental delta exceeds single-frame budget.
        self.wire_buf = wire_buf;
        PreVideoBypassOutcome::NeedFullVideo
    }

    /// Encodes a custom hardware cursor RGBA bitmap (`<= 128x128`) reusing `self.encoder`
    /// without allocating a transient `~210 KB` `TileEncoder` workspace.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_cursor_bitmap(
        &mut self,
        source_id: u16,
        shape_hash: u64,
        hot_x: u16,
        hot_y: u16,
        width: u16,
        height: u16,
        format: PixelFormat,
        pixels: &[u8],
    ) -> Result<GfxCursorBitmapPacket, kuku_gfx::EncodeError> {
        encode_cursor_bitmap_with_encoder(
            &mut self.encoder,
            source_id,
            shape_hash,
            hot_x,
            hot_y,
            width,
            height,
            format,
            pixels,
        )
    }
}

/// Exact post-`MoveRectOp` comparison returning the minimal differing top-left sub-tile extent
/// `(max_rx + 1, max_ry + 1)` (or `(tw, th)` when `allow_subtile_crop == false`). Eliminates
/// redundant leading-edge split tiles and strips already-moved window UI/slack from trailing tiles.
#[allow(clippy::too_many_arguments)]
fn tile_diff_extent_after_move_rect(
    prev_rgba: &[u8],
    curr_rgba: &[u8],
    stride: usize,
    mv: &MoveRectOp,
    x0: usize,
    y0: usize,
    tw: usize,
    th: usize,
    allow_subtile_crop: bool,
) -> Option<(usize, usize)> {
    let d_x0 = mv.dst_x as usize;
    let d_y0 = mv.dst_y as usize;
    let d_x1 = d_x0 + mv.width as usize;
    let d_y1 = d_y0 + mv.height as usize;
    let s_x0 = mv.src_x as usize;
    let s_y0 = mv.src_y as usize;
    let x1 = x0 + tw;

    let mut any_diff = false;
    let mut max_rx = 0usize;
    let mut max_ry = 0usize;

    let scan_seg_max_rx = |p_slice: &[u8], c_slice: &[u8], rx_base: usize| -> Option<usize> {
        if p_slice == c_slice {
            return None;
        }
        let px_len = p_slice.len() / 4;
        for i in (0..px_len).rev() {
            let off = i * 4;
            if p_slice[off..off + 4] != c_slice[off..off + 4] {
                return Some(rx_base + i);
            }
        }
        None
    };

    for ry in 0..th {
        let y = y0 + ry;
        let row_off = y * stride;
        let mut row_diff_rx: Option<usize> = None;

        if y < d_y0 || y >= d_y1 || x1 <= d_x0 || x0 >= d_x1 {
            let p_seg = &prev_rgba[row_off + x0 * 4..row_off + x1 * 4];
            let c_seg = &curr_rgba[row_off + x0 * 4..row_off + x1 * 4];
            row_diff_rx = scan_seg_max_rx(p_seg, c_seg, 0);
        } else {
            if x1 > d_x1 {
                let start = d_x1.max(x0);
                let p_seg = &prev_rgba[row_off + start * 4..row_off + x1 * 4];
                let c_seg = &curr_rgba[row_off + start * 4..row_off + x1 * 4];
                row_diff_rx = scan_seg_max_rx(p_seg, c_seg, start - x0);
            }
            if row_diff_rx.is_none() {
                let ix0 = x0.max(d_x0);
                let ix1 = x1.min(d_x1);
                if ix0 < ix1 {
                    let sx0 = s_x0 + (ix0 - d_x0);
                    let sy = s_y0 + (y - d_y0);
                    let p_off = sy * stride + sx0 * 4;
                    let c_off = row_off + ix0 * 4;
                    let len = (ix1 - ix0) * 4;
                    row_diff_rx = scan_seg_max_rx(
                        &prev_rgba[p_off..p_off + len],
                        &curr_rgba[c_off..c_off + len],
                        ix0 - x0,
                    );
                }
            }
            if row_diff_rx.is_none() && x0 < d_x0 {
                let end = d_x0.min(x1);
                let p_seg = &prev_rgba[row_off + x0 * 4..row_off + end * 4];
                let c_seg = &curr_rgba[row_off + x0 * 4..row_off + end * 4];
                row_diff_rx = scan_seg_max_rx(p_seg, c_seg, 0);
            }
        }

        if let Some(rx) = row_diff_rx {
            if !allow_subtile_crop {
                return Some((tw, th));
            }
            any_diff = true;
            max_rx = max_rx.max(rx);
            max_ry = ry;
        }
    }

    if any_diff {
        Some((max_rx + 1, max_ry + 1))
    } else {
        None
    }
}

#[inline]
fn write_ext_batch_header(
    buf: &mut Vec<u8>,
    source_id: u16,
    ref_frame_seq: u32,
    canvas_w: u16,
    canvas_h: u16,
    move_rects: &[MoveRectOp],
) -> usize {
    buf.clear();
    // 8-byte OP_EXT_ENVELOPE header placeholder (payload_len patched on finalize).
    buf.push(OP_EXT_ENVELOPE);
    buf.push(0);
    buf.extend_from_slice(&EXT_ID_GFX_TILE_PATCH_BATCH_V1.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    // 12-byte TilePatchBatch fixed header + move_rects + 2-byte patch_count placeholder.
    buf.extend_from_slice(&source_id.to_le_bytes());
    buf.extend_from_slice(&ref_frame_seq.to_le_bytes());
    buf.extend_from_slice(&canvas_w.to_le_bytes());
    buf.extend_from_slice(&canvas_h.to_le_bytes());
    buf.extend_from_slice(&(move_rects.len() as u16).to_le_bytes());
    for mv in move_rects {
        buf.extend_from_slice(&mv.src_x.to_le_bytes());
        buf.extend_from_slice(&mv.src_y.to_le_bytes());
        buf.extend_from_slice(&mv.width.to_le_bytes());
        buf.extend_from_slice(&mv.height.to_le_bytes());
        buf.extend_from_slice(&mv.dst_x.to_le_bytes());
        buf.extend_from_slice(&mv.dst_y.to_le_bytes());
    }
    let patch_count_pos = buf.len();
    buf.extend_from_slice(&0u16.to_le_bytes());
    patch_count_pos
}

#[inline]
fn finalize_ext_batch_header(buf: &mut [u8], patch_count_pos: usize, patch_count: usize) {
    let payload_len = (buf.len() - 8) as u32;
    buf[4..8].copy_from_slice(&payload_len.to_le_bytes());
    buf[patch_count_pos..patch_count_pos + 2].copy_from_slice(&(patch_count as u16).to_le_bytes());
}

const MAX_V2_DEDUP_SLOTS: usize = 1024;
const MAX_V2_DEDUP_RUN_LEN: usize = 32;
const MIN_V2_BATCH_LZ4_SAVINGS: usize = 16;

#[inline]
fn fnv1a_64_seed(bytes: &[u8], seed: u64) -> u64 {
    let mut h = seed;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[inline]
fn fnv1a_64(bytes: &[u8]) -> u64 {
    fnv1a_64_seed(bytes, 0xcbf2_9ce4_8422_2325)
}

#[inline]
fn make_host_history_entry(payload: &[u8]) -> (u16, HostHistoryEntry) {
    let h1 = fnv1a_64(payload);
    let h2 = fnv1a_64_seed(payload, 0x9E37_79B9_7F4A_7C15);
    let slot = (h1 & ((TILE_PATCH_HISTORY_CACHE_SLOTS - 1) as u64)) as u16;
    (
        slot,
        HostHistoryEntry {
            h1,
            h2,
            len: payload.len().min(u32::MAX as usize) as u32,
            valid: true,
        },
    )
}

/// Repacks a finalized `OP_EXT_ENVELOPE` v1 (`0x0102`) buffer into a `TilePatchBatch v2` (`0x0104`)
/// packet with row-major horizontal identical-tile run deduplication, optional cross-frame
/// 1024-slot `HistoryCacheRef` (`0x7800..=0x7BFF`), and optional outer LZ4 raw block compression.
///
/// Returns `(packet_bytes, used_v2)`. When `history_enabled` is `true` and `used_v2` is `true`,
/// `commits_out` contains all `(slot, entry)` literal writes that the caller should commit to
/// `host_history` **only once** the packet is confirmed sent on the wire.
#[allow(clippy::too_many_arguments)]
fn pack_v1_ext_buf_as_v2(
    v1_buf: &[u8],
    patch_count_pos: usize,
    patch_count: usize,
    history_enabled: bool,
    confirmed_history: Option<&[HostHistoryEntry]>,
    commits_out: &mut Vec<(u16, HostHistoryEntry)>,
    items_scratch: &mut Vec<(u8, u8, usize, usize)>,
    dedup_hashes: &mut Vec<(u64, u64, u16, usize, usize)>,
    body_scratch: &mut Vec<u8>,
    lz4_scratch: &mut Vec<u8>,
) -> (Vec<u8>, bool) {
    commits_out.clear();
    // v1 fixed header inside OP_EXT_ENVELOPE: `[8..18]` = source_id(2)+ref_seq(4)+w(2)+h(2),
    // `[18..patch_count_pos]` = move_count(2) + move_rects(12 * N), `[patch_count_pos..+2]` = patch_count.
    if v1_buf.len() < 20 || patch_count_pos < 20 || patch_count_pos + 2 > v1_buf.len() {
        return (v1_buf.to_vec(), false);
    }
    items_scratch.clear();
    items_scratch.reserve(patch_count);
    let mut pos = patch_count_pos + 2;
    for _ in 0..patch_count {
        if pos + 4 > v1_buf.len() {
            return (v1_buf.to_vec(), false);
        }
        let gx = v1_buf[pos];
        let gy = v1_buf[pos + 1];
        let item_len = u16::from_le_bytes([v1_buf[pos + 2], v1_buf[pos + 3]]) as usize;
        pos += 4;
        if pos + item_len > v1_buf.len() {
            return (v1_buf.to_vec(), false);
        }
        items_scratch.push((gx, gy, pos, item_len));
        pos += item_len;
    }

    // Sort selected tiles into row-major `(gy, gx)` order so identical horizontal neighbors merge.
    items_scratch.sort_unstable_by_key(|&(gx, gy, _, _)| (gy, gx));

    body_scratch.clear();
    dedup_hashes.clear();
    // Copy `move_count` + `move_rects` verbatim from v1 `[18..patch_count_pos]`.
    body_scratch.extend_from_slice(&v1_buf[18..patch_count_pos]);
    let op_count_pos = body_scratch.len();
    body_scratch.extend_from_slice(&0u16.to_le_bytes());

    let use_hist = history_enabled && confirmed_history.is_some();
    let max_direct_len = if use_hist {
        TILE_PATCH_V2_MAX_DIRECT_LITERAL_LEN as usize
    } else {
        (TILE_PATCH_V2_OP_ESCAPE_LEN - 1) as usize
    };

    let mut op_count = 0usize;
    let mut next_slot = 0usize;
    let mut i = 0usize;
    while i < items_scratch.len() {
        let (gx, gy, pay_off, pay_len) = items_scratch[i];
        let payload = &v1_buf[pay_off..pay_off + pay_len];
        let h1 = fnv1a_64(payload);
        let h2 = fnv1a_64_seed(payload, 0x9E37_79B9_7F4A_7C15);

        let found_slot = dedup_hashes
            .iter()
            .find(|&&(eh1, eh2, _, off, len)| {
                eh1 == h1
                    && eh2 == h2
                    && len == pay_len
                    && (off == usize::MAX || &body_scratch[off..off + len] == payload)
            })
            .map(|&(_, _, slot, _, _)| slot);

        if let Some(ref_slot) = found_slot {
            let mut run_len = 1usize;
            while i + run_len < items_scratch.len() && run_len < MAX_V2_DEDUP_RUN_LEN {
                let (ngx, ngy, npay_off, npay_len) = items_scratch[i + run_len];
                if ngy != gy
                    || usize::from(ngx) != usize::from(gx) + run_len
                    || npay_len != pay_len
                    || &v1_buf[npay_off..npay_off + npay_len] != payload
                {
                    break;
                }
                run_len += 1;
            }
            let tag = TILE_PATCH_V2_OP_DEDUP_RUN_TAG
                | (((run_len - 1) as u16) << 10)
                | (ref_slot & 0x03FF);
            body_scratch.push(gx);
            body_scratch.push(gy);
            body_scratch.extend_from_slice(&tag.to_le_bytes());
            op_count += 1;
            i += run_len;
        } else if use_hist
            && let Some(hist_table) = confirmed_history
            && let hist_slot = (h1 & ((TILE_PATCH_HISTORY_CACHE_SLOTS - 1) as u64)) as u16
            && let Some(active_entry) = commits_out
                .iter()
                .rev()
                .find(|&&(s, _)| s == hist_slot)
                .map(|&(_, e)| e)
                .or_else(|| hist_table.get(usize::from(hist_slot)).copied())
            && active_entry.valid
            && active_entry.h1 == h1
            && active_entry.h2 == h2
            && active_entry.len as usize == pay_len
        {
            // Cross-frame cache hit: emit 4-byte `HistoryCacheRef` (`0x7800..=0x7BFF`) and push
            // into intra-batch `dedup_hashes` so subsequent identical row tiles still fold into `0x8000` runs.
            let tag = TILE_PATCH_V2_OP_HISTORY_REF_BASE | (hist_slot & 0x03FF);
            body_scratch.push(gx);
            body_scratch.push(gy);
            body_scratch.extend_from_slice(&tag.to_le_bytes());
            if next_slot < MAX_V2_DEDUP_SLOTS {
                dedup_hashes.push((h1, h2, next_slot as u16, usize::MAX, pay_len));
                next_slot += 1;
            }
            op_count += 1;
            i += 1;
        } else {
            body_scratch.push(gx);
            body_scratch.push(gy);
            if pay_len <= max_direct_len {
                body_scratch.extend_from_slice(&(pay_len as u16).to_le_bytes());
            } else {
                body_scratch.extend_from_slice(&TILE_PATCH_V2_OP_ESCAPE_LEN.to_le_bytes());
                body_scratch.extend_from_slice(&(pay_len as u16).to_le_bytes());
            }
            let body_pay_off = body_scratch.len();
            body_scratch.extend_from_slice(payload);
            if next_slot < MAX_V2_DEDUP_SLOTS {
                dedup_hashes.push((h1, h2, next_slot as u16, body_pay_off, pay_len));
                next_slot += 1;
            }
            if use_hist {
                let (hist_slot, entry) = make_host_history_entry(payload);
                commits_out.push((hist_slot, entry));
            }
            op_count += 1;
            i += 1;
        }
    }
    body_scratch[op_count_pos..op_count_pos + 2].copy_from_slice(&(op_count as u16).to_le_bytes());

    let uncomp_len = body_scratch.len();
    let max_lz4 = lz4_max_compressed_size(uncomp_len);
    if lz4_scratch.len() < max_lz4 {
        lz4_scratch.resize(max_lz4, 0);
    }
    let (lz4_flag, body_slice): (u8, &[u8]) =
        match lz4_compress_block_into(body_scratch, &mut lz4_scratch[..max_lz4]) {
            Some(comp_len) if comp_len + MIN_V2_BATCH_LZ4_SAVINGS <= uncomp_len => {
                (TILE_PATCH_BATCH_V2_FLAG_LZ4, &lz4_scratch[..comp_len])
            }
            _ => (0, body_scratch.as_slice()),
        };
    let batch_flags = lz4_flag | if use_hist { TILE_PATCH_BATCH_V2_FLAG_HISTORY_CACHE } else { 0 };

    let payload_len = TILE_PATCH_V2_HEADER_LEN + body_slice.len();
    if payload_len > MAX_EXT_ENVELOPE_PAYLOAD {
        commits_out.clear();
        return (v1_buf.to_vec(), false);
    }
    let mut out = Vec::with_capacity(8 + payload_len);
    out.push(OP_EXT_ENVELOPE);
    out.push(0);
    out.extend_from_slice(&EXT_ID_GFX_TILE_PATCH_BATCH_V2.to_le_bytes());
    out.extend_from_slice(&(payload_len as u32).to_le_bytes());
    // 16-byte v2 header: source_id(2) + ref_frame_seq(4) + canvas_w(2) + canvas_h(2) + flags(1) + reserved(1) + uncomp_len(4)
    out.extend_from_slice(&v1_buf[8..18]);
    out.push(batch_flags);
    out.push(0);
    out.extend_from_slice(&(uncomp_len as u32).to_le_bytes());
    out.extend_from_slice(body_slice);
    (out, true)
}

/// Encodes a [`TilePatchBatch`] as an `OP_EXT_ENVELOPE` packet using v2 (`0x0104`) when
/// `use_v2` is `true` or v1 (`0x0102`) otherwise.
pub fn encode_tile_patch_batch_ext(batch: &TilePatchBatch, use_v2: bool) -> Result<Vec<u8>, KrpError> {
    let v1_pkt = batch.encode_ext_packet()?;
    if !use_v2 {
        return Ok(v1_pkt);
    }
    let patch_count_pos = 18 + 2 + batch.move_rects.len() * 12;
    let mut commits_out = Vec::new();
    let mut items_scratch = Vec::new();
    let mut dedup_hashes = Vec::new();
    let mut body_scratch = Vec::new();
    let mut lz4_scratch = Vec::new();
    Ok(pack_v1_ext_buf_as_v2(
        &v1_pkt,
        patch_count_pos,
        batch.patches.len(),
        false,
        None,
        &mut commits_out,
        &mut items_scratch,
        &mut dedup_hashes,
        &mut body_scratch,
        &mut lz4_scratch,
    )
    .0)
}

/// Decodes either a v1 (`0x0102`) or v2 (`0x0104`) `TilePatchBatch` payload inside
/// `OP_EXT_ENVELOPE` into a standard [`TilePatchBatch`].
pub fn decode_tile_patch_ext_payload(ext_id: u16, payload: &[u8]) -> Result<TilePatchBatch, KrpError> {
    decode_tile_patch_ext_payload_with_cache(ext_id, payload, None)
}

/// Decodes a v1 (`0x0102`) or v2 (`0x0104`) `TilePatchBatch` payload using an optional
/// synchronized cross-frame [`KukuTileHistoryCache`] when `TILE_PATCH_BATCH_V2_FLAG_HISTORY_CACHE` is set.
pub fn decode_tile_patch_ext_payload_with_cache(
    ext_id: u16,
    payload: &[u8],
    mut history_cache: Option<&mut KukuTileHistoryCache>,
) -> Result<TilePatchBatch, KrpError> {
    if ext_id == EXT_ID_GFX_TILE_PATCH_BATCH_V1 {
        return TilePatchBatch::decode_payload(payload);
    }
    if ext_id != EXT_ID_GFX_TILE_PATCH_BATCH_V2 {
        return Err(KrpError::InvalidWirePacket("unsupported tile patch ext_id".into()));
    }
    if payload.len() < TILE_PATCH_V2_HEADER_LEN {
        return Err(KrpError::InvalidWirePacket("truncated tile patch v2 header".into()));
    }
    let source_id = u16::from_le_bytes([payload[0], payload[1]]);
    let ref_frame_seq = u32::from_le_bytes([payload[2], payload[3], payload[4], payload[5]]);
    let canvas_w = u16::from_le_bytes([payload[6], payload[7]]);
    let canvas_h = u16::from_le_bytes([payload[8], payload[9]]);
    let batch_flags = payload[10];
    let _reserved = payload[11];
    let uncomp_len = u32::from_le_bytes([payload[12], payload[13], payload[14], payload[15]]) as usize;
    let allowed_flags = TILE_PATCH_BATCH_V2_FLAG_LZ4 | TILE_PATCH_BATCH_V2_FLAG_HISTORY_CACHE;
    if (batch_flags & !allowed_flags) != 0 {
        return Err(KrpError::InvalidWirePacket("unsupported tile patch v2 batch_flags".into()));
    }
    let use_history = (batch_flags & TILE_PATCH_BATCH_V2_FLAG_HISTORY_CACHE) != 0;
    if use_history && history_cache.is_none() {
        return Err(KrpError::InvalidWirePacket(
            "tile patch v2 history cache required for flag 0x02".into(),
        ));
    }
    if uncomp_len > MAX_EXT_ENVELOPE_PAYLOAD {
        return Err(KrpError::InvalidWirePacket("tile patch v2 uncompressed body too large".into()));
    }
    let body_storage: Vec<u8>;
    let body: &[u8] = if (batch_flags & TILE_PATCH_BATCH_V2_FLAG_LZ4) != 0 {
        let mut decomp = vec![0u8; uncomp_len];
        let written = lz4_decompress_block_into(&payload[TILE_PATCH_V2_HEADER_LEN..], &mut decomp)
            .map_err(|_| KrpError::InvalidWirePacket("tile patch v2 lz4 decompress failed".into()))?;
        if written != uncomp_len {
            return Err(KrpError::InvalidWirePacket("tile patch v2 lz4 length mismatch".into()));
        }
        body_storage = decomp;
        &body_storage
    } else {
        let raw = &payload[TILE_PATCH_V2_HEADER_LEN..];
        if raw.len() != uncomp_len {
            return Err(KrpError::InvalidWirePacket("tile patch v2 body length mismatch".into()));
        }
        raw
    };
    if body.len() < 4 {
        return Err(KrpError::InvalidWirePacket("truncated tile patch v2 body".into()));
    }
    let move_count = u16::from_le_bytes([body[0], body[1]]) as usize;
    if move_count > MAX_TILE_MOVE_RECTS {
        return Err(KrpError::InvalidWirePacket("tile patch v2 move_count exceeds limit".into()));
    }
    let mut pos = 2usize;
    let moves_bytes = move_count
        .checked_mul(12)
        .ok_or_else(|| KrpError::InvalidWirePacket("tile patch v2 move_rects overflow".into()))?;
    if body.len() < pos + moves_bytes + 2 {
        return Err(KrpError::InvalidWirePacket("truncated tile patch v2 move_rects".into()));
    }
    let mut move_rects = Vec::with_capacity(move_count);
    for _ in 0..move_count {
        move_rects.push(MoveRectOp {
            src_x: u16::from_le_bytes([body[pos], body[pos + 1]]),
            src_y: u16::from_le_bytes([body[pos + 2], body[pos + 3]]),
            width: u16::from_le_bytes([body[pos + 4], body[pos + 5]]),
            height: u16::from_le_bytes([body[pos + 6], body[pos + 7]]),
            dst_x: u16::from_le_bytes([body[pos + 8], body[pos + 9]]),
            dst_y: u16::from_le_bytes([body[pos + 10], body[pos + 11]]),
        });
        pos += 12;
    }
    let op_count = u16::from_le_bytes([body[pos], body[pos + 1]]) as usize;
    pos += 2;
    if op_count > MAX_TILE_PATCH_ITEMS {
        return Err(KrpError::InvalidWirePacket("tile patch v2 op_count exceeds limit".into()));
    }
    let mut literals: Vec<usize> = Vec::new();
    let mut patches: Vec<TilePatchItem> = Vec::with_capacity(op_count);
    for _ in 0..op_count {
        if body.len() < pos + 4 {
            return Err(KrpError::InvalidWirePacket("truncated tile patch v2 op".into()));
        }
        let gx = body[pos];
        let gy = body[pos + 1];
        let tag = u16::from_le_bytes([body[pos + 2], body[pos + 3]]);
        pos += 4;
        if (tag & TILE_PATCH_V2_OP_DEDUP_RUN_TAG) != 0 {
            let ref_slot = (tag & 0x03FF) as usize;
            let run_len = (((tag >> 10) & 0x1F) as usize) + 1;
            let &patch_idx = literals
                .get(ref_slot)
                .ok_or_else(|| KrpError::InvalidWirePacket("tile patch v2 bad ref_slot".into()))?;
            if usize::from(gx) + run_len > 256 || patches.len() + run_len > MAX_TILE_PATCH_ITEMS {
                return Err(KrpError::InvalidWirePacket("tile patch v2 run overflow".into()));
            }
            let cloned_payload = patches[patch_idx].payload.clone();
            for step in 0..run_len {
                patches.push(TilePatchItem {
                    grid_x: gx + step as u8,
                    grid_y: gy,
                    payload: cloned_payload.clone(),
                });
            }
        } else if (TILE_PATCH_V2_OP_HISTORY_REF_BASE..=TILE_PATCH_V2_OP_HISTORY_REF_END)
            .contains(&tag)
        {
            if !use_history {
                return Err(KrpError::InvalidWirePacket(
                    "tile patch v2 history ref op without flag 0x02".into(),
                ));
            }
            let hist_slot = tag & 0x03FF;
            let cached = history_cache
                .as_deref()
                .and_then(|c| c.get(hist_slot))
                .ok_or_else(|| {
                    KrpError::InvalidWirePacket("tile patch v2 history cache miss".into())
                })?
                .to_vec();
            if patches.len() >= MAX_TILE_PATCH_ITEMS {
                return Err(KrpError::InvalidWirePacket("tile patch v2 patch overflow".into()));
            }
            if literals.len() < MAX_V2_DEDUP_SLOTS {
                literals.push(patches.len());
            }
            patches.push(TilePatchItem {
                grid_x: gx,
                grid_y: gy,
                payload: cached,
            });
        } else {
            let item_len = if tag == TILE_PATCH_V2_OP_ESCAPE_LEN {
                if body.len() < pos + 2 {
                    return Err(KrpError::InvalidWirePacket("truncated tile patch v2 escape len".into()));
                }
                let l = u16::from_le_bytes([body[pos], body[pos + 1]]) as usize;
                pos += 2;
                l
            } else {
                tag as usize
            };
            if body.len() < pos + item_len || patches.len() >= MAX_TILE_PATCH_ITEMS {
                return Err(KrpError::InvalidWirePacket("truncated tile patch v2 literal payload".into()));
            }
            let lit_off = pos;
            pos += item_len;
            let lit_slice = &body[lit_off..lit_off + item_len];
            if use_history
                && let Some(cache) = history_cache.as_deref_mut()
            {
                cache.insert(lit_slice);
            }
            if literals.len() < MAX_V2_DEDUP_SLOTS {
                literals.push(patches.len());
            }
            patches.push(TilePatchItem {
                grid_x: gx,
                grid_y: gy,
                payload: lit_slice.to_vec(),
            });
        }
    }
    if pos != body.len() {
        return Err(KrpError::InvalidWirePacket("trailing bytes in tile patch v2 body".into()));
    }
    Ok(TilePatchBatch {
        source_id,
        ref_frame_seq,
        canvas_w,
        canvas_h,
        move_rects,
        patches,
    })
}

#[inline]
fn encode_tile_item_into(
    encoder: &mut TileEncoder,
    buf: &mut Vec<u8>,
    grid_x: u8,
    grid_y: u8,
    view: &TileView<'_>,
) -> Result<usize, HybridGfxFallbackReason> {
    let item_start = buf.len();
    buf.push(grid_x);
    buf.push(grid_y);
    buf.extend_from_slice(&0u16.to_le_bytes());
    let encoded_len = encoder
        .encode(view, buf)
        .map_err(|_| HybridGfxFallbackReason::DecodeError)?;
    if encoded_len > u16::MAX as usize {
        buf.truncate(item_start);
        return Err(HybridGfxFallbackReason::Unsupported);
    }
    buf[item_start + 2..item_start + 4].copy_from_slice(&(encoded_len as u16).to_le_bytes());
    Ok(encoded_len + 4)
}

#[allow(clippy::too_many_arguments)]
fn encode_cursor_bitmap_with_encoder(
    enc: &mut TileEncoder,
    source_id: u16,
    shape_hash: u64,
    hot_x: u16,
    hot_y: u16,
    width: u16,
    height: u16,
    format: PixelFormat,
    pixels: &[u8],
) -> Result<GfxCursorBitmapPacket, kuku_gfx::EncodeError> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || w > MAX_TILE_DIM || h > MAX_TILE_DIM {
        return Err(kuku_gfx::EncodeError::InvalidDimensions {
            width: w,
            height: h,
        });
    }
    let stride = w * 4;
    let needed = stride * h;
    if pixels.len() < needed {
        return Err(kuku_gfx::EncodeError::SourceBufferTooSmall);
    }
    let mut tile_payload = Vec::with_capacity(1024);
    enc.encode(
        &TileView {
            data: &pixels[..needed],
            width: w,
            height: h,
            stride,
            format,
        },
        &mut tile_payload,
    )?;
    Ok(GfxCursorBitmapPacket {
        source_id,
        shape_hash,
        hot_x,
        hot_y,
        width,
        height,
        tile_payload,
    })
}

/// Encodes a custom hardware cursor RGBA bitmap (`<= 128x128`) as a lossless `GfxCursorBitmapPacket`.
#[allow(clippy::too_many_arguments)]
pub fn encode_cursor_bitmap_packet(
    source_id: u16,
    shape_hash: u64,
    hot_x: u16,
    hot_y: u16,
    width: u16,
    height: u16,
    format: PixelFormat,
    pixels: &[u8],
) -> Result<GfxCursorBitmapPacket, kuku_gfx::EncodeError> {
    thread_local! {
        static CURSOR_TILE_ENC: std::cell::RefCell<TileEncoder> =
            std::cell::RefCell::new(TileEncoder::new());
    }
    CURSOR_TILE_ENC.with(|cell| {
        let mut enc = cell.borrow_mut();
        encode_cursor_bitmap_with_encoder(
            &mut enc,
            source_id,
            shape_hash,
            hot_x,
            hot_y,
            width,
            height,
            format,
            pixels,
        )
    })
}

#[inline(always)]
fn expand_rgba_u64(px: &[u8]) -> u64 {
    u64::from(px[0])
        | (u64::from(px[1]) << 16)
        | (u64::from(px[2]) << 32)
        | (u64::from(px[3]) << 48)
}

/// Deterministic fixed-point scaler for RGBA8 buffers used when a host's raw capture dimensions
/// differ from the encoded video stream dimensions (e.g., 4K -> 1080p).
///
/// Uses a zero-multiplier SWAR `2×2` box-filter fast path for exact `2×` Retina downscaling and
/// pixel-center-aligned 16.16 fixed-point bilinear filtering for arbitrary ratios.
pub fn scale_rgba_bilinear_into(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    out: &mut Vec<u8>,
) -> bool {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return false;
    }
    let Some(src_len) = (src_w as usize)
        .checked_mul(src_h as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return false;
    };
    let Some(dst_len) = (dst_w as usize)
        .checked_mul(dst_h as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return false;
    };
    if src.len() < src_len {
        return false;
    }
    out.clear();
    out.resize(dst_len, 0);
    if src_w == dst_w && src_h == dst_h {
        out.copy_from_slice(&src[..src_len]);
        return true;
    }

    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let src_stride = sw * 4;
    let dst_stride = dw * 4;

    // Exact 2x Retina box-filter fast path (SWAR 4-channel u64 average).
    if src_w == dst_w.saturating_mul(2) && src_h == dst_h.saturating_mul(2) {
        for dy in 0..dh {
            let row0 = (dy * 2) * src_stride;
            let row1 = row0 + src_stride;
            let dst_row = dy * dst_stride;
            for dx in 0..dw {
                let sx = dx * 8;
                let p00 = &src[row0 + sx..row0 + sx + 4];
                let p10 = &src[row0 + sx + 4..row0 + sx + 8];
                let p01 = &src[row1 + sx..row1 + sx + 4];
                let p11 = &src[row1 + sx + 4..row1 + sx + 8];
                let sum = expand_rgba_u64(p00)
                    + expand_rgba_u64(p10)
                    + expand_rgba_u64(p01)
                    + expand_rgba_u64(p11)
                    + 0x0002_0002_0002_0002;
                let avg = (sum >> 2) & 0x00FF_00FF_00FF_00FF;
                let d = dst_row + dx * 4;
                out[d] = avg as u8;
                out[d + 1] = (avg >> 16) as u8;
                out[d + 2] = (avg >> 32) as u8;
                out[d + 3] = (avg >> 48) as u8;
            }
        }
        return true;
    }

    let max_sx = ((sw - 1) as i64) << 16;
    let max_sy = ((sh - 1) as i64) << 16;

    for dy in 0..dh {
        let sy_fp = ((((dy as i64) * 2 + 1) * (sh as i64)) << 15) / (dh as i64) - 32_768;
        let sy_clamped = sy_fp.clamp(0, max_sy) as u64;
        let y0 = (sy_clamped >> 16) as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let fy = (sy_clamped & 0xFFFF) as u32;
        let iy = 65_536 - fy;
        let row0 = y0 * src_stride;
        let row1 = y1 * src_stride;
        let dst_row = dy * dst_stride;

        for dx in 0..dw {
            let sx_fp = ((((dx as i64) * 2 + 1) * (sw as i64)) << 15) / (dw as i64) - 32_768;
            let sx_clamped = sx_fp.clamp(0, max_sx) as u64;
            let x0 = (sx_clamped >> 16) as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let fx = (sx_clamped & 0xFFFF) as u32;
            let ix = 65_536 - fx;

            let p00 = row0 + x0 * 4;
            let p10 = row0 + x1 * 4;
            let p01 = row1 + x0 * 4;
            let p11 = row1 + x1 * 4;
            let d = dst_row + dx * 4;

            for c in 0..4 {
                let top = u64::from(src[p00 + c]) * u64::from(ix)
                    + u64::from(src[p10 + c]) * u64::from(fx);
                let bot = u64::from(src[p01 + c]) * u64::from(ix)
                    + u64::from(src[p11 + c]) * u64::from(fx);
                let val = (top * u64::from(iy) + bot * u64::from(fy) + (1u64 << 31)) >> 32;
                out[d + c] = val.min(255) as u8;
            }
        }
    }
    true
}

/// Client-side per-tile sequence watermark guarding against cross-channel stale patches (`docs/34` §4.1).
#[derive(Debug, Default)]
pub struct HybridTileWatermarkTracker {
    canvas_w: u16,
    canvas_h: u16,
    grid_cols: usize,
    grid_rows: usize,
    watermarks: Vec<u32>,
    sharp_mask: Vec<bool>,
    sharp_count: usize,
}

impl HybridTileWatermarkTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.canvas_w = 0;
        self.canvas_h = 0;
        self.grid_cols = 0;
        self.grid_rows = 0;
        self.watermarks.clear();
        self.sharp_mask.clear();
        self.sharp_count = 0;
    }

    pub fn ensure_canvas(&mut self, width: u16, height: u16) {
        if self.canvas_w != width || self.canvas_h != height {
            self.canvas_w = width;
            self.canvas_h = height;
            self.grid_cols = (width as usize).div_ceil(DEFAULT_TILE_DIM);
            self.grid_rows = (height as usize).div_ceil(DEFAULT_TILE_DIM);
            let total = self.grid_cols * self.grid_rows;
            self.watermarks.clear();
            self.watermarks.resize(total, 0);
            self.sharp_mask.clear();
            self.sharp_mask.resize(total, false);
            self.sharp_count = 0;
        }
    }

    /// Returns `true` if a masked video frame at `video_seq` should overwrite tile `(grid_x, grid_y)`.
    ///
    /// Implements the **Equal-Sequence Commutativity Invariant**: when an earlier-arriving lossless
    /// patch with `ref_frame_seq >= video_seq` has already marked the tile `SharpClean`, its
    /// companion lossy video frame MUST NOT overwrite those sharp pixels.
    #[inline]
    pub fn should_apply_video_tile(&self, grid_x: usize, grid_y: usize, video_seq: u32) -> bool {
        if grid_x >= self.grid_cols || grid_y >= self.grid_rows {
            return false;
        }
        let idx = grid_y * self.grid_cols + grid_x;
        !(self.sharp_mask[idx] && (self.watermarks[idx].wrapping_sub(video_seq) as i32) >= 0)
    }

    pub fn on_video_frame(
        &mut self,
        width: u16,
        height: u16,
        seq: u32,
        is_keyframe: bool,
        grid_cols_opt: Option<u8>,
        dirty_bitmap_opt: Option<&[u8]>,
    ) {
        self.ensure_canvas(width, height);
        if is_keyframe || dirty_bitmap_opt.is_none() {
            self.watermarks.fill(seq);
            self.sharp_mask.fill(false);
            self.sharp_count = 0;
            return;
        }
        let bitmap = dirty_bitmap_opt.unwrap_or(&[]);
        let cols = grid_cols_opt
            .map(|c| c as usize)
            .filter(|&c| c > 0)
            .unwrap_or(self.grid_cols);
        let row_bytes = cols.div_ceil(8);
        for gy in 0..self.grid_rows {
            for gx in 0..self.grid_cols.min(cols) {
                let byte_idx = gy * row_bytes + (gx >> 3);
                if let Some(&b) = bitmap.get(byte_idx)
                    && ((b >> (gx & 7)) & 1) != 0
                {
                    let idx = gy * self.grid_cols + gx;
                    if self.sharp_mask[idx] && (self.watermarks[idx].wrapping_sub(seq) as i32) >= 0
                    {
                        continue;
                    }
                    self.watermarks[idx] = seq;
                    if self.sharp_mask[idx] {
                        self.sharp_mask[idx] = false;
                        self.sharp_count = self.sharp_count.saturating_sub(1);
                    }
                }
            }
        }
    }

    /// Returns `true` iff a tile patch at `(grid_x, grid_y)` with `ref_frame_seq` for `(canvas_w, canvas_h)`
    /// is at least as fresh as the latest video/tile update at that grid coordinate (wrap-safe).
    pub fn should_apply_tile(
        &mut self,
        canvas_w: u16,
        canvas_h: u16,
        grid_x: u8,
        grid_y: u8,
        ref_frame_seq: u32,
    ) -> bool {
        if self.canvas_w != canvas_w || self.canvas_h != canvas_h {
            return false;
        }
        let gx = grid_x as usize;
        let gy = grid_y as usize;
        if gx >= self.grid_cols || gy >= self.grid_rows {
            return false;
        }
        let idx = gy * self.grid_cols + gx;
        let wm = self.watermarks[idx];
        if (ref_frame_seq.wrapping_sub(wm) as i32) < 0 {
            return false;
        }
        self.watermarks[idx] = ref_frame_seq;
        if !self.sharp_mask[idx] {
            self.sharp_mask[idx] = true;
            self.sharp_count += 1;
        }
        true
    }

    /// Returns `true` iff a `MoveRectOp` destination rectangle at `ref_frame_seq` is at least
    /// as fresh as every tile watermark it overwrites, advancing those watermarks on accept.
    #[allow(clippy::too_many_arguments)]
    pub fn should_apply_move_rect(
        &mut self,
        canvas_w: u16,
        canvas_h: u16,
        dst_x: u16,
        dst_y: u16,
        width: u16,
        height: u16,
        ref_frame_seq: u32,
    ) -> bool {
        if self.canvas_w != canvas_w || self.canvas_h != canvas_h || width == 0 || height == 0 {
            return false;
        }
        let x0 = usize::from(dst_x);
        let y0 = usize::from(dst_y);
        let x1 = x0.saturating_add(usize::from(width)).min(usize::from(canvas_w));
        let y1 = y0.saturating_add(usize::from(height)).min(usize::from(canvas_h));
        if x1 <= x0 || y1 <= y0 || self.grid_cols == 0 || self.grid_rows == 0 {
            return false;
        }
        let gx0 = x0 / DEFAULT_TILE_DIM;
        let gy0 = y0 / DEFAULT_TILE_DIM;
        let gx1 = ((x1 - 1) / DEFAULT_TILE_DIM).min(self.grid_cols - 1);
        let gy1 = ((y1 - 1) / DEFAULT_TILE_DIM).min(self.grid_rows - 1);
        for gy in gy0..=gy1 {
            for gx in gx0..=gx1 {
                let wm = self.watermarks[gy * self.grid_cols + gx];
                let diff = ref_frame_seq.wrapping_sub(wm) as i32;
                if diff < 0 || (wm != 0 && diff == 0) {
                    return false;
                }
            }
        }
        for gy in gy0..=gy1 {
            for gx in gx0..=gx1 {
                self.watermarks[gy * self.grid_cols + gx] = ref_frame_seq;
            }
        }
        true
    }

    pub fn sharp_coverage_pct(&self) -> f32 {
        let total = self.sharp_mask.len();
        if total == 0 {
            return 0.0;
        }
        ((self.sharp_count as f32) * 100.0) / (total as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static HOST_POLICY_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[test]
    fn typing_micro_bypass_vs_motion_mask_and_idle_convergence() {
        // 640x320 => 10x5 = 50 tiles (8% = 4 tiles)
        let w = 640u32;
        let h = 320u32;
        let mut frame = vec![30u8; (w * h * 4) as usize];
        for px in frame.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }

        let mut sched = HybridGfxHostScheduler::new(150, 12_000);
        // First frame initializes grid and emits full-screen motion mask.
        let init = sched.classify_and_step_rgba(0, w, h, PixelFormat::Rgba8, &frame, 1, 100);
        assert!(matches!(
            init,
            HybridHostStepOutcome::MotionVideoMask {
                dirty_tiles: 50,
                grid_cols: 10,
                ..
            }
        ));

        // Before 150ms idle delay, no convergence patches are emitted.
        assert!(
            sched
                .poll_idle_convergence(0, w, h, PixelFormat::Rgba8, &frame, 1, 200)
                .unwrap()
                .is_none()
        );

        // At 150ms+ idle, all 50 solid tiles converge cleanly to SharpClean.
        let conv = sched
            .poll_idle_convergence(0, w, h, PixelFormat::Rgba8, &frame, 1, 260)
            .unwrap()
            .expect("expected idle convergence batch");
        assert_eq!(conv.patches.len(), 50);
        assert_eq!(sched.sharp_coverage_pct(), 100.0);

        // Mutate 2 tiles (4% <= 8%) -> MicroTileBypass!
        frame[0] = 250;
        frame[(2 * 64) * 4] = 240;
        let micro = sched.classify_and_step_rgba(0, w, h, PixelFormat::Rgba8, &frame, 2, 300);
        match micro {
            HybridHostStepOutcome::MicroTileBypass(batch) => {
                assert_eq!(batch.patches.len(), 2);
                assert_eq!(batch.ref_frame_seq, 2);
            }
            other => panic!("expected MicroTileBypass, got {other:?}"),
        }

        // Mutate 10 tiles (20% > 8%) -> MotionVideoMask!
        for gx in 0..10 {
            let off = (gx * 64) * 4;
            frame[off + 1] = 200;
        }
        let motion = sched.classify_and_step_rgba(0, w, h, PixelFormat::Rgba8, &frame, 3, 320);
        assert!(matches!(
            motion,
            HybridHostStepOutcome::MotionVideoMask {
                dirty_tiles: 10,
                ..
            }
        ));
        assert!(sched.sharp_coverage_pct() < 100.0);
    }

    #[test]
    fn watermark_rejects_stale_cross_channel_patches_and_mismatched_dims() {
        let mut wm = HybridTileWatermarkTracker::new();
        // Bitmap marking only tile (1, 0) dirty at seq 102.
        let mask = [0b0000_0010u8, 0, 0, 0];
        wm.on_video_frame(1920, 1080, 100, true, None, None);
        wm.on_video_frame(1920, 1080, 102, false, Some(30), Some(&mask));

        assert!(!wm.should_apply_tile(1920, 1080, 1, 0, 100));
        assert!(wm.should_apply_tile(1920, 1080, 1, 0, 102));
        assert!(wm.should_apply_tile(1920, 1080, 2, 0, 101));
        assert!(!wm.should_apply_tile(1280, 720, 0, 0, 999));

        // Canvas resize resets watermarks cleanly.
        wm.on_video_frame(1280, 720, 1, true, None, None);
        assert!(wm.should_apply_tile(1280, 720, 0, 0, 1));
    }

    #[test]
    fn privacy_blackout_clears_buffers_and_cpu_overload_trips_breaker() {
        let mut sched = HybridGfxHostScheduler::new(150, 12_000);
        let frame = vec![42u8; 64 * 64 * 4];
        let _ = sched.classify_and_step_rgba(0, 64, 64, PixelFormat::Rgba8, &frame, 1, 0);
        assert!(!sched.ref_rgba_is_empty());
        sched.on_privacy_blackout();
        assert!(sched.ref_rgba_is_empty());

        for i in 0..CPU_OVERLOAD_STRIKE_LIMIT - 1 {
            assert!(
                !sched.record_encode_duration_for_test(6_000),
                "must not trip at strike {}",
                i + 1
            );
        }
        assert!(sched.record_encode_duration_for_test(6_000));
    }

    #[test]
    fn note_motion_video_frame_marks_dirty_without_readback_and_converges_after_idle() {
        let w = 1920u32;
        let h = 1080u32;
        let mut sched = HybridGfxHostScheduler::new(150, 12_000);
        let prefix = sched
            .note_motion_video_frame(w, h, 42, 1_000)
            .expect("valid 1080p prefix");
        assert_eq!(prefix.grid_cols, 30);
        assert_eq!(prefix.dirty_tile_bitmap.len(), 4 * 17);
        assert!(sched.has_pending_dirty_tiles());
        assert!(sched.ref_rgba_is_empty(), "motion path must skip RGBA readback");

        // Last byte of each row (cols 24..29 => 6 bits) must mask trailing 2 bits to 0.
        for gy in 0..17 {
            assert_eq!(prefix.dirty_tile_bitmap[gy * 4 + 3], 0b0011_1111);
        }

        // After 150ms idle, convergence emits lossless tile batches with zero prior ref_rgba.
        let mut frame = vec![24u8; (w * h * 4) as usize];
        for px in frame.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let batch = sched
            .poll_idle_convergence(0, w, h, PixelFormat::Rgba8, &frame, 42, 1_160)
            .unwrap()
            .expect("expected idle convergence batch");
        assert!(!batch.patches.is_empty());
        assert_eq!(sched.sharp_coverage_pct(), 100.0);
        assert!(!sched.has_pending_dirty_tiles());
    }

    #[tokio::test]
    async fn krp_loopback_20_cycle_hot_toggle_cursor_dedup_and_blackout_fallback() {
        let _policy_guard = HOST_POLICY_TEST_LOCK.lock().await;
        use std::path::{Path, PathBuf};
        use std::sync::{Arc, Mutex};
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::time::Duration;
        use kuku_proto::{
            HybridGfxPipelineMode, KrpInputPacket, KrpRpcMessage, RemoteAppEntry, RemoteNodeKind,
            RemoteTargetSummary, TargetCapabilities, VideoFrameCodec,
        };
        use tokio::sync::watch;
        use crate::server::{RemoteHostBackend, spawn_krp_host_server};

        struct GfxLoopbackHost {
            host_id: String,
            staging: PathBuf,
            seq: AtomicU32,
            rgba: Mutex<Arc<Vec<u8>>>,
            cursor: Mutex<Option<GfxCursorBitmapPacket>>,
            blackout: std::sync::atomic::AtomicBool,
        }

        impl RemoteHostBackend for GfxLoopbackHost {
            fn host_identity(&self) -> (String, String, String) {
                (self.host_id.clone(), "GfxHost".into(), "macos".into())
            }
            fn requires_pin(&self) -> bool {
                true
            }
            fn verify_pin(&self, pin: Option<&str>) -> bool {
                pin == Some("135790")
            }
            fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
                Some(crate::e2ee::verify_exact_pin_channel_binding(
                    tid, proof, "135790",
                ))
            }
            fn staging_dir(&self) -> PathBuf {
                self.staging.clone()
            }
            fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                let mut caps = TargetCapabilities::for_desktop_host(
                    RemoteNodeKind::MacOsDesktop,
                    1,
                    60,
                );
                caps.media.supports_hybrid_gfx_v1 = true;
                caps.media.supports_pure_tile_lite = true;
                vec![RemoteTargetSummary {
                    id: "primary".into(),
                    name: "Primary".into(),
                    status: "online".into(),
                    resolution: (320, 240),
                    refresh_rate: 60,
                    android_api: None,
                    capabilities: caps,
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
                Ok("c".into())
            }
            fn list_apps(&self, _: &str) -> Result<Vec<RemoteAppEntry>, String> {
                Ok(vec![])
            }
            fn launch_app(&self, _: &str, _: &str, _: bool, _: Option<&str>) -> Result<String, String> {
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
                Some(self.seq.load(Ordering::Acquire))
            }
            fn latest_rgba_frame(&self, _: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                let s = self.seq.load(Ordering::Acquire);
                let frame = self.rgba.lock().ok()?.clone();
                Some((320, 240, s, 0, frame))
            }
            fn latest_cursor_bitmap(&self, _: &str) -> Option<GfxCursorBitmapPacket> {
                self.cursor.lock().ok()?.clone()
            }
            fn set_blackout_keepawake(&self, _: &str, enabled: bool) -> Result<(), String> {
                self.blackout.store(enabled, Ordering::Release);
                Ok(())
            }
            fn dispatch_input(&self, _: &str, _: KrpInputPacket) -> Result<(), String> {
                Ok(())
            }
        }

        set_host_allows_hybrid_gfx(true);
        let stage_dir = std::env::temp_dir().join(format!(
            "kuku_gfx_e2e_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = std::fs::create_dir_all(&stage_dir);

        let mut base = vec![24u8; 320 * 240 * 4];
        for px in base.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let cursor_rgba = vec![255u8; 4 * 4 * 4];
        let cursor_pkt =
            encode_cursor_bitmap_packet(0, 0xABCD_1234, 1, 1, 4, 4, PixelFormat::Rgba8, &cursor_rgba)
                .unwrap();

        let host = Arc::new(GfxLoopbackHost {
            host_id: format!("host-gfx-{}", uuid::Uuid::new_v4().simple()),
            staging: stage_dir.clone(),
            seq: AtomicU32::new(1),
            rgba: Mutex::new(Arc::new(base.clone())),
            cursor: Mutex::new(Some(cursor_pkt)),
            blackout: std::sync::atomic::AtomicBool::new(false),
        });
        let (shut_tx, shut_rx) = watch::channel(false);
        let port = spawn_krp_host_server(
            "127.0.0.1:0",
            Arc::clone(&host) as Arc<dyn RemoteHostBackend>,
            shut_rx,
        )
        .unwrap();

        let client = crate::KrpRemoteClient::connect(
            &format!("127.0.0.1:{port}"),
            "GfxCtrl",
            "macos",
            Some("135790".into()),
            None,
        )
        .await
        .unwrap();
        let mut ctrl_rx = client.subscribe_control_events();

        client
            .subscribe_stream_with_codecs(
                "primary",
                60,
                vec![VideoFrameCodec::H264AnnexB, VideoFrameCodec::RawRgba],
            )
            .await
            .unwrap();

        // 20 consecutive hot-toggle cycles (`HybridGfxV1` / `PureTileLite` <-> `ClassicVideo`).
        for i in 0..20u32 {
            let allow_pure = i % 2 == 1;
            let (mode, reason) = client
                .set_hybrid_gfx_mode("primary", None, true, false, Some(12_000), allow_pure)
                .await
                .unwrap();
            if allow_pure {
                assert_eq!(mode, HybridGfxPipelineMode::PureTileLite);
            } else {
                assert_eq!(mode, HybridGfxPipelineMode::HybridGfxV1);
            }
            assert_eq!(reason, None);

            let (off_mode, off_reason) = client
                .set_hybrid_gfx_mode("primary", None, false, true, Some(12_000), false)
                .await
                .unwrap();
            assert_eq!(off_mode, HybridGfxPipelineMode::ClassicVideo);
            assert_eq!(off_reason, Some(HybridGfxFallbackReason::UserOff));
        }

        // Drain packets accumulated during the 20 hot-toggle cycles so dedup is measured
        // strictly within the active `PureTileLite` activation window.
        tokio::time::sleep(Duration::from_millis(40)).await;
        let (mut last_tseq, _) = client.frames.drain_tile_packets(0);

        // Keep `PureTileLite` active and verify live tile patch (`0x0102`) + cursor (`0x0103`) dedup.
        let (mode, _) = client
            .set_hybrid_gfx_mode("primary", None, true, false, Some(12_000), true)
            .await
            .unwrap();
        assert_eq!(mode, HybridGfxPipelineMode::PureTileLite);

        // Mutate 1 tile (1/20 = 5% <= 8%) to trigger `MicroTileBypass` / delta tile patch.
        let mut mutated = base.clone();
        mutated[0] = 220;
        mutated[1] = 180;
        *host.rgba.lock().unwrap() = Arc::new(mutated);
        host.seq.store(2, Ordering::Release);

        let mut saw_tile = false;
        let mut cursor_count = 0usize;
        let mut history_cache = KukuTileHistoryCache::new();
        for _ in 0..16 {
            tokio::time::sleep(Duration::from_millis(30)).await;
            let (next_seq, pkts) = client.frames.drain_tile_packets(last_tseq);
            last_tseq = next_seq;
            for p in pkts {
                if p.len() >= 8 {
                    let ext_id = u16::from_le_bytes([p[4], p[5]]);
                    if ext_id == kuku_proto::EXT_ID_GFX_TILE_PATCH_BATCH_V2
                        && decode_tile_patch_ext_payload_with_cache(
                            ext_id,
                            &p[8..],
                            Some(&mut history_cache),
                        )
                        .is_ok()
                    {
                        saw_tile = true;
                    } else if ext_id == kuku_proto::EXT_ID_GFX_CURSOR_BITMAP_V1 {
                        cursor_count += 1;
                    }
                }
            }
            if saw_tile && cursor_count >= 1 {
                break;
            }
        }
        assert!(saw_tile, "expected live EXT_ID_GFX_TILE_PATCH_BATCH_V2 over loopback");
        assert_eq!(cursor_count, 1, "same shape_hash cursor bitmap must be deduplicated");

        // Trigger Privacy Blackout and verify proactive `PrivacyBlackout` fallback event.
        client.set_blackout_keepawake("primary", true).await.unwrap();
        let ack = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                match ctrl_rx.recv().await {
                    Ok(KrpRpcMessage::HybridGfxModeAck {
                        active_pipeline,
                        fallback_reason,
                        ..
                    }) => return (active_pipeline, fallback_reason),
                    Ok(_) => continue,
                    Err(e) => panic!("ctrl_rx error: {e}"),
                }
            }
        })
        .await
        .expect("timed out waiting for PrivacyBlackout HybridGfxModeAck");
        assert_eq!(ack.0, HybridGfxPipelineMode::ClassicVideo);
        assert_eq!(ack.1, Some(HybridGfxFallbackReason::PrivacyBlackout));
        assert!(client.is_connected(), "session must remain open across fallback");

        let _ = shut_tx.send(true);
        let _ = std::fs::remove_dir_all(&stage_dir);
    }

    #[test]
    fn scale_rgba_bilinear_into_converges_4k_to_1080p_shape() {
        // Exact 2x Retina box-filter path (4x4 -> 2x2)
        let mut src_4x4 = vec![0u8; 4 * 4 * 4];
        for y in 0..4 {
            for x in 0..4 {
                let off = (y * 4 + x) * 4;
                let (r, g, b) = match (x < 2, y < 2) {
                    (true, true) => (10, 20, 30),
                    (false, true) => (200, 100, 50),
                    (true, false) => (40, 80, 120),
                    (false, false) => (250, 200, 150),
                };
                src_4x4[off..off + 4].copy_from_slice(&[r, g, b, 255]);
            }
        }
        // Perturb top-left 2x2 block slightly to verify true 4-pixel box averaging:
        // R = (10+14+10+14)/4 = 12, G = 20, B = 30
        src_4x4[4] = 14;
        src_4x4[4 * 4 + 4] = 14;
        let mut out = Vec::new();
        assert!(scale_rgba_bilinear_into(&src_4x4, 4, 4, 2, 2, &mut out));
        assert_eq!(out.len(), 2 * 2 * 4);
        assert_eq!(&out[0..4], &[12, 20, 30, 255]);
        assert_eq!(&out[4..8], &[200, 100, 50, 255]);
        assert_eq!(&out[8..12], &[40, 80, 120, 255]);
        assert_eq!(&out[12..16], &[250, 200, 150, 255]);

        // General non-2x ratio with pixel-center alignment (6x3 -> 2x2)
        let mut src_6x3 = vec![0u8; 6 * 3 * 4];
        for y in 0..3 {
            for x in 0..6 {
                let off = (y * 6 + x) * 4;
                if x < 3 {
                    src_6x3[off..off + 4].copy_from_slice(&[255, 0, 0, 255]);
                } else {
                    src_6x3[off..off + 4].copy_from_slice(&[0, 255, 0, 255]);
                }
            }
        }
        assert!(scale_rgba_bilinear_into(&src_6x3, 6, 3, 2, 2, &mut out));
        assert_eq!(out.len(), 2 * 2 * 4);
        assert_eq!(&out[0..4], &[255, 0, 0, 255]);
        assert_eq!(&out[4..8], &[0, 255, 0, 255]);
        assert_eq!(&out[8..12], &[255, 0, 0, 255]);
        assert_eq!(&out[12..16], &[0, 255, 0, 255]);

        assert!(!scale_rgba_bilinear_into(&src_4x4, 4, 4, 0, 2, &mut out));
    }

    #[test]
    fn post_motion_idle_convergence_warms_ref_rgba_for_instant_first_keystroke_micro_bypass() {
        let w = 640u32;
        let h = 320u32;
        let mut frame = vec![32u8; (w * h * 4) as usize];
        for px in frame.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let mut sched = HybridGfxHostScheduler::new(150, 50_000);
        // Simulate hardware-encoded motion frame (no ref_rgba populated yet).
        assert!(sched.note_motion_video_frame(w, h, 10, 1_000).is_some());
        assert!(sched.ref_rgba_is_empty());

        // Idle convergence warms `ref_rgba` for every converged tile.
        let converged = sched
            .poll_idle_convergence(0, w, h, PixelFormat::Rgba8, &frame, 10, 1_200)
            .unwrap()
            .expect("expected idle convergence batch");
        assert!(!converged.patches.is_empty());
        assert_eq!(sched.sharp_coverage_pct(), 100.0);
        assert!(!sched.ref_rgba_is_empty());

        // Mutating a single tile (1/50 = 2% <= 8%) on the very first keystroke MUST bypass lossy video.
        frame[0] = 255;
        frame[1] = 200;
        let out = sched.classify_and_step_rgba(0, w, h, PixelFormat::Rgba8, &frame, 11, 1_240);
        match out {
            HybridHostStepOutcome::MicroTileBypass(batch) => {
                assert_eq!(batch.patches.len(), 1);
                assert_eq!((batch.patches[0].grid_x, batch.patches[0].grid_y), (0, 0));
            }
            other => panic!("expected instant MicroTileBypass after idle warmup, got {other:?}"),
        }
    }

    #[test]
    fn foveated_cursor_first_idle_convergence_prioritizes_cursor_neighborhood() {
        // 640x320 => 10x5 = 50 tiles. Use high-entropy noise tiles so each batch holds only a subset.
        let w = 640u32;
        let h = 320u32;
        let mut frame = vec![0u8; (w * h * 4) as usize];
        let mut rng: u64 = 0x9E37_79B9_7F4A_7C15;
        for px in frame.as_chunks_mut::<4>().0 {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            px[0] = rng as u8;
            px[1] = (rng >> 8) as u8;
            px[2] = (rng >> 16) as u8;
            px[3] = 255;
        }
        let mut sched = HybridGfxHostScheduler::new(150, 2_000);
        assert!(sched.note_motion_video_frame(w, h, 1, 100).is_some());
        // Place cursor in bottom-right tile (grid_x = 9, grid_y = 4).
        sched.set_focus_norm(62_000, 62_000);

        let batch = sched
            .poll_idle_convergence(0, w, h, PixelFormat::Rgba8, &frame, 1, 300)
            .unwrap()
            .expect("expected first foveated batch");
        assert!(
            batch.patches.len() < 50,
            "batch should be truncated under MAX_IDLE_BATCH_BYTES so ordering is observable"
        );
        assert_eq!(
            (batch.patches[0].grid_x, batch.patches[0].grid_y),
            (9, 4),
            "tile directly under cursor must converge first"
        );
    }

    #[test]
    fn stashed_idle_boundary_tile_reuses_encoded_payload_and_cursor_encoder_reuses_workspace() {
        let w = 256u32;
        let h = 64u32; // 4 noise tiles (~16KB each) -> strictly > MAX_IDLE_BATCH_BYTES (48KB)
        let mut frame = vec![0u8; (w * h * 4) as usize];
        let mut rng: u64 = 0xD1B5_4A32_D192_ED03;
        for px in frame.as_chunks_mut::<4>().0 {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            px[0] = rng as u8;
            px[1] = (rng >> 8) as u8;
            px[2] = (rng >> 16) as u8;
            px[3] = 255;
        }
        let mut sched = HybridGfxHostScheduler::new(150, 80_000);
        assert!(sched.note_motion_video_frame(w, h, 7, 100).is_some());
        sched.set_focus_norm(0, 0);

        let b1 = sched
            .poll_idle_convergence(0, w, h, PixelFormat::Rgba8, &frame, 7, 300)
            .unwrap()
            .expect("expected first idle batch");
        assert!(b1.patches.len() < 4);
        assert!(
            sched.stashed_idle_tile.is_some(),
            "boundary tile must be stashed for the next batch"
        );
        let (_, stashed_gx, stashed_gy, stashed_payload) =
            sched.stashed_idle_tile.clone().unwrap();

        let b2 = sched
            .poll_idle_convergence(0, w, h, PixelFormat::Rgba8, &frame, 7, 450)
            .unwrap()
            .expect("expected second idle batch");
        assert_eq!(b2.patches[0].grid_x, stashed_gx as u8);
        assert_eq!(b2.patches[0].grid_y, stashed_gy as u8);
        assert_eq!(b2.patches[0].payload, stashed_payload);

        // Reuse scheduler's internal encoder for cursor bitmap encoding without allocating a new TileEncoder.
        let cursor_rgba = vec![200u8; 8 * 8 * 4];
        let pkt = sched
            .encode_cursor_bitmap(0, 0x1234, 2, 3, 8, 8, PixelFormat::Rgba8, &cursor_rgba)
            .unwrap();
        assert_eq!(pkt.shape_hash, 0x1234);
        assert_eq!((pkt.width, pkt.height), (8, 8));
        assert!(!pkt.tile_payload.is_empty());
    }

    #[tokio::test]
    async fn krp_loopback_default_off_has_zero_hybrid_side_effects() {
        let _policy_guard = HOST_POLICY_TEST_LOCK.lock().await;
        use std::path::PathBuf;
        use std::sync::atomic::AtomicUsize;
        use std::sync::Arc;
        use std::time::Duration;
        use tokio::sync::watch;

        use crate::server::{RemoteHostBackend, spawn_krp_host_server};
        use kuku_proto::{
            KrpInputPacket, RemoteAppEntry, RemoteNodeKind, RemoteTargetSummary,
            TargetCapabilities, VideoFrameCodec,
        };

        struct SpyOffHost {
            host_id: String,
            staging: PathBuf,
            rgba: Arc<Vec<u8>>,
            lazy_peek_calls: AtomicUsize,
            cursor_calls: AtomicUsize,
        }

        impl RemoteHostBackend for SpyOffHost {
            fn host_identity(&self) -> (String, String, String) {
                (self.host_id.clone(), "SpyOff".into(), "macos".into())
            }
            fn requires_pin(&self) -> bool {
                true
            }
            fn verify_pin(&self, pin: Option<&str>) -> bool {
                pin == Some("135790")
            }
            fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
                Some(crate::e2ee::verify_exact_pin_channel_binding(
                    tid, proof, "135790",
                ))
            }
            fn staging_dir(&self) -> PathBuf {
                self.staging.clone()
            }
            fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                let mut caps = TargetCapabilities::for_desktop_host(
                    RemoteNodeKind::MacOsDesktop,
                    1,
                    60,
                );
                caps.media.supports_hybrid_gfx_v1 = true;
                caps.media.supports_pure_tile_lite = true;
                caps.media.codecs = vec![VideoFrameCodec::H264AnnexB, VideoFrameCodec::RawRgba];
                vec![RemoteTargetSummary {
                    id: "primary".into(),
                    name: "Primary".into(),
                    status: "online".into(),
                    resolution: (128, 64),
                    refresh_rate: 60,
                    android_api: None,
                    capabilities: caps,
                    battery_percent: None,
                }]
            }
            fn start_target(&self, _: &str) -> Result<(), String> { Ok(()) }
            fn stop_target(&self, _: &str) -> Result<(), String> { Ok(()) }
            fn clone_target(&self, _: &str, _: Option<&str>) -> Result<String, String> { Ok("c".into()) }
            fn list_apps(&self, _: &str) -> Result<Vec<RemoteAppEntry>, String> { Ok(vec![]) }
            fn launch_app(&self, _: &str, _: &str, _: bool, _: Option<&str>) -> Result<String, String> { Ok("ok".into()) }
            fn install_staged_package(&self, _: &str, _: &std::path::Path, _: bool) -> Result<(Option<String>, String), String> { Ok((None, "ok".into())) }
            fn latest_frame_seq(&self, _: &str) -> Option<u32> { Some(1) }
            fn latest_rgba_frame(&self, _: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                Some((128, 64, 1, 0, Arc::clone(&self.rgba)))
            }
            fn lazy_idle_rgba_frame(&self, _: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                self.lazy_peek_calls.fetch_add(1, Ordering::Relaxed);
                Some((128, 64, 1, 0, Arc::clone(&self.rgba)))
            }
            fn latest_cursor_bitmap(&self, _: &str) -> Option<GfxCursorBitmapPacket> {
                self.cursor_calls.fetch_add(1, Ordering::Relaxed);
                None
            }
            fn dispatch_input(&self, _: &str, _: KrpInputPacket) -> Result<(), String> { Ok(()) }
        }

        set_host_allows_hybrid_gfx(true);
        let stage_dir = std::env::temp_dir().join(format!(
            "kuku_gfx_off_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = std::fs::create_dir_all(&stage_dir);
        let host = Arc::new(SpyOffHost {
            host_id: format!("host-off-{}", uuid::Uuid::new_v4().simple()),
            staging: stage_dir.clone(),
            rgba: Arc::new(vec![42u8; 128 * 64 * 4]),
            lazy_peek_calls: AtomicUsize::new(0),
            cursor_calls: AtomicUsize::new(0),
        });
        let (shut_tx, shut_rx) = watch::channel(false);
        let port = spawn_krp_host_server(
            "127.0.0.1:0",
            Arc::clone(&host) as Arc<dyn RemoteHostBackend>,
            shut_rx,
        )
        .unwrap();
        let client = crate::KrpRemoteClient::connect(
            &format!("127.0.0.1:{port}"),
            "OffCtrl",
            "macos",
            Some("135790".into()),
            None,
        )
        .await
        .unwrap();
        client
            .subscribe_stream_with_codecs(
                "primary",
                60,
                vec![VideoFrameCodec::H264AnnexB, VideoFrameCodec::RawRgba],
            )
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(260)).await;
        assert_eq!(host.lazy_peek_calls.load(Ordering::Relaxed), 0);
        assert_eq!(host.cursor_calls.load(Ordering::Relaxed), 0);
        let (_, tile_pkts) = client.frames.drain_tile_packets(0);
        assert!(tile_pkts.is_empty(), "OFF session must emit zero tile packets");
        let _ = shut_tx.send(true);
        let _ = std::fs::remove_dir_all(&stage_dir);
    }

    #[tokio::test]
    async fn krp_loopback_hot_enable_wakes_static_desktop_scales_and_respects_host_policy_off() {
        let _policy_guard = HOST_POLICY_TEST_LOCK.lock().await;
        use std::path::{Path, PathBuf};
        use std::sync::atomic::AtomicUsize;
        use std::sync::Arc;
        use std::time::Duration;
        use tokio::sync::watch;

        use crate::server::{RemoteHostBackend, spawn_krp_host_server};
        use kuku_proto::{
            HybridGfxPipelineMode, KrpInputPacket, RemoteAppEntry, RemoteNodeKind,
            RemoteTargetSummary, TargetCapabilities, VideoFrameCodec,
        };

        struct PolicyHost {
            host_id: String,
            staging: PathBuf,
            rgba_stream: Arc<Vec<u8>>,
            rgba_hi_res: Arc<Vec<u8>>,
            idr_requests: AtomicUsize,
            target_seq: std::sync::atomic::AtomicU32,
            lazy_peek_calls: AtomicUsize,
        }

        impl RemoteHostBackend for PolicyHost {
            fn host_identity(&self) -> (String, String, String) {
                (self.host_id.clone(), "PolicyHost".into(), "macos".into())
            }
            fn requires_pin(&self) -> bool {
                true
            }
            fn verify_pin(&self, pin: Option<&str>) -> bool {
                pin == Some("135790")
            }
            fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
                Some(crate::e2ee::verify_exact_pin_channel_binding(
                    tid, proof, "135790",
                ))
            }
            fn staging_dir(&self) -> PathBuf {
                self.staging.clone()
            }
            fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                let mut caps = TargetCapabilities::for_desktop_host(
                    RemoteNodeKind::MacOsDesktop,
                    1,
                    60,
                );
                caps.media.supports_hybrid_gfx_v1 = true;
                caps.media.supports_pure_tile_lite = true;
                caps.media.codecs = vec![VideoFrameCodec::H264AnnexB, VideoFrameCodec::RawRgba];
                vec![RemoteTargetSummary {
                    id: "primary".into(),
                    name: "Primary".into(),
                    status: "online".into(),
                    resolution: (128, 64),
                    refresh_rate: 60,
                    android_api: None,
                    capabilities: caps,
                    battery_percent: None,
                }]
            }
            fn start_target(&self, _: &str) -> Result<(), String> { Ok(()) }
            fn stop_target(&self, _: &str) -> Result<(), String> { Ok(()) }
            fn clone_target(&self, _: &str, _: Option<&str>) -> Result<String, String> { Ok("c".into()) }
            fn list_apps(&self, _: &str) -> Result<Vec<RemoteAppEntry>, String> { Ok(vec![]) }
            fn launch_app(&self, _: &str, _: &str, _: bool, _: Option<&str>) -> Result<String, String> { Ok("ok".into()) }
            fn install_staged_package(&self, _: &str, _: &Path, _: bool) -> Result<(Option<String>, String), String> { Ok((None, "ok".into())) }
            fn latest_frame_seq(&self, _: &str) -> Option<u32> { Some(1) }
            fn latest_rgba_frame(&self, _: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                Some((128, 64, 1, 0, Arc::clone(&self.rgba_stream)))
            }
            fn has_native_h264_ring(&self, _: &str) -> bool {
                true
            }
            fn latest_h264_frame(
                &self,
                _: &str,
                after_seq: u32,
            ) -> Option<(u32, u32, u32, u16, bool, Arc<Vec<u8>>)> {
                let tgt = self.target_seq.load(Ordering::Acquire);
                if tgt > after_seq {
                    Some((128, 64, tgt, 0, true, Arc::new(vec![0, 0, 0, 1, 0x65, 0x88])))
                } else {
                    None
                }
            }
            fn lazy_idle_rgba_frame(&self, _: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                self.lazy_peek_calls.fetch_add(1, Ordering::Relaxed);
                // Return 2x resolution so server exercises `scale_rgba_bilinear_into` (256x128 -> 128x64).
                Some((256, 128, 1, 0, Arc::clone(&self.rgba_hi_res)))
            }
            fn request_h264_keyframe(&self, _: &str) {
                self.idr_requests.fetch_add(1, Ordering::Relaxed);
                self.target_seq.fetch_add(1, Ordering::AcqRel);
            }
            fn dispatch_input(&self, _: &str, _: KrpInputPacket) -> Result<(), String> { Ok(()) }
        }

        set_host_allows_hybrid_gfx(true);
        let stage_dir = std::env::temp_dir().join(format!(
            "kuku_gfx_policy_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = std::fs::create_dir_all(&stage_dir);
        let mut stream_rgba = vec![90u8; 128 * 64 * 4];
        for px in stream_rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let mut hi_res_rgba = vec![20u8; 256 * 128 * 4];
        for (i, px) in hi_res_rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[0] = ((i % 256) as u8).saturating_add(10);
            px[1] = 180;
            px[2] = 60;
            px[3] = 255;
        }
        let host = Arc::new(PolicyHost {
            host_id: format!("host-pol-{}", uuid::Uuid::new_v4().simple()),
            staging: stage_dir.clone(),
            rgba_stream: Arc::new(stream_rgba),
            rgba_hi_res: Arc::new(hi_res_rgba),
            idr_requests: AtomicUsize::new(0),
            target_seq: std::sync::atomic::AtomicU32::new(1),
            lazy_peek_calls: AtomicUsize::new(0),
        });
        let (shut_tx, shut_rx) = watch::channel(false);
        let port = spawn_krp_host_server(
            "127.0.0.1:0",
            Arc::clone(&host) as Arc<dyn RemoteHostBackend>,
            shut_rx,
        )
        .unwrap();
        let client = crate::KrpRemoteClient::connect(
            &format!("127.0.0.1:{port}"),
            "PolCtrl",
            "macos",
            Some("135790".into()),
            None,
        )
        .await
        .unwrap();
        client
            .subscribe_stream_with_codecs(
                "primary",
                60,
                vec![VideoFrameCodec::H264AnnexB, VideoFrameCodec::RawRgba],
            )
            .await
            .unwrap();

        // Even with request_idr=false, enabling HybridGfxV1 forces a static-desktop IDR wake.
        let (mode, reason) = client
            .set_hybrid_gfx_mode("primary", None, true, false, Some(8_000), false)
            .await
            .unwrap();
        assert_eq!(mode, HybridGfxPipelineMode::HybridGfxV1);
        assert_eq!(reason, None);
        assert!(
            host.idr_requests.load(Ordering::Relaxed) >= 1,
            "hot-enable must wake static desktop via IDR"
        );

        // Wait for idle convergence on the scaled 256x128 -> 128x64 lazy peek frame.
        let mut last_tseq = 0u32;
        let mut scaled_batch_dims: Option<(u16, u16)> = None;
        let mut history_cache = KukuTileHistoryCache::new();
        for _ in 0..35 {
            tokio::time::sleep(Duration::from_millis(35)).await;
            let (next_seq, pkts) = client.frames.drain_tile_packets(last_tseq);
            last_tseq = next_seq;
            for p in pkts {
                if p.len() >= 8 {
                    let ext_id = u16::from_le_bytes([p[4], p[5]]);
                    if (ext_id == kuku_proto::EXT_ID_GFX_TILE_PATCH_BATCH_V1
                        || ext_id == kuku_proto::EXT_ID_GFX_TILE_PATCH_BATCH_V2)
                        && let Ok(batch) = decode_tile_patch_ext_payload_with_cache(
                            ext_id,
                            &p[8..],
                            Some(&mut history_cache),
                        )
                    {
                        scaled_batch_dims = Some((batch.canvas_w, batch.canvas_h));
                        break;
                    }
                }
            }
            if scaled_batch_dims.is_some() {
                break;
            }
        }
        assert!(
            host.lazy_peek_calls.load(Ordering::Relaxed) >= 1,
            "idle convergence must call lazy_idle_rgba_frame"
        );
        assert_eq!(
            scaled_batch_dims,
            Some((128, 64)),
            "scaled 256x128 lazy frame must converge to 128x64 TilePatchBatch"
        );

        // Host policy OFF must force ClassicVideo + HostPolicyDisabled.
        set_host_allows_hybrid_gfx(false);
        let (mode_off, reason_off) = client
            .set_hybrid_gfx_mode("primary", None, true, false, Some(8_000), true)
            .await
            .unwrap();
        assert_eq!(mode_off, HybridGfxPipelineMode::ClassicVideo);
        assert_eq!(reason_off, Some(HybridGfxFallbackReason::HostPolicyDisabled));
        set_host_allows_hybrid_gfx(true);

        let _ = shut_tx.send(true);
        let _ = std::fs::remove_dir_all(&stage_dir);
    }

    #[test]
    fn qhd_2560x1440_complex_desktop_idle_convergence_slices_cleanly_without_cpu_overload() {
        let w = 2560u32;
        let h = 1440u32;
        let mut frame = vec![0u8; (w * h * 4) as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let off = (y * w as usize + x) * 4;
                frame[off] = ((x * 7 + y * 3) & 0xFF) as u8;
                frame[off + 1] = (((x * 5) ^ (y * 11)) & 0xFF) as u8;
                frame[off + 2] = ((x + y * 13) & 0xFF) as u8;
                frame[off + 3] = 255;
            }
        }
        let mut sched = HybridGfxHostScheduler::new(150, 80_000);
        assert!(sched.note_motion_video_frame(w, h, 1, 100).is_some());

        let mut total_patches = 0usize;
        let mut ticks = 0usize;
        while sched.has_pending_dirty_tiles() && ticks < 400 {
            let now_ms = 300 + (ticks as u64) * 35;
            let batch = sched
                .poll_idle_convergence(0, w, h, PixelFormat::Rgba8, &frame, 1, now_ms)
                .expect("QHD idle convergence must never trip CpuOverload")
                .expect("expected progress batch while dirty tiles remain");
            assert!(
                batch.patches.len() <= MAX_IDLE_WORK_UNITS_PER_PASS / 8 || batch.patches.len() <= 920
            );
            total_patches += batch.patches.len();
            ticks += 1;
        }
        assert_eq!(total_patches, 40 * 23);
        assert_eq!(sched.sharp_coverage_pct(), 100.0);
        assert!(!sched.has_pending_dirty_tiles());
    }

    #[test]
    fn history_cache_hits_converge_qhd_screen_in_single_compact_v2_batch() {
        let w = 2560u32;
        let h = 1440u32; // 40x23 = 920 tiles
        let stride = (w * 4) as usize;

        let splitmix64 = |mut z: u64| -> u64 {
            z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };

        // Pick the first deterministic salt whose 32 full (64x64) + 32 edge (64x32) encoded
        // non-linear tiles occupy 64 distinct slots in the 1024-slot direct-mapped history cache.
        let mut tile_enc_probe = kuku_gfx::TileEncoder::new();
        let mut tile_bytes_probe = Vec::new();
        let mut tile_rgba_probe = vec![0u8; 64 * 64 * 4];
        let fill_tile = |tile_id: u64, salt: u64, th: usize, dst: &mut [u8], dst_stride: usize| {
            let seed = splitmix64(
                tile_id
                    .wrapping_mul(0x517C_C1B7_2722_0A95)
                    .wrapping_add(salt)
                    ^ 0xA5A5_5A5A,
            );
            for ry in 0..th {
                for rx in 0..64usize {
                    let off = ry * dst_stride + rx * 4;
                    let hpx = splitmix64(seed ^ ((rx as u64) << 8) ^ (ry as u64));
                    let r = (((seed & 0xFF) as usize + rx * 3 + ry) ^ ((hpx & 0x0F) as usize)) & 0xFF;
                    let g = ((((seed >> 8) & 0xFF) as usize + rx + ry * 3) ^ (((hpx >> 8) & 0x0F) as usize)) & 0xFF;
                    let b = ((((seed >> 16) & 0xFF) as usize + (rx ^ ry) * 2) ^ (((hpx >> 16) & 0x0F) as usize)) & 0xFF;
                    dst[off] = r as u8;
                    dst[off + 1] = g as u8;
                    dst[off + 2] = b as u8;
                    dst[off + 3] = 255;
                }
            }
        };
        let mut slot_salt = 0u64;
        loop {
            let mut used = [false; TILE_PATCH_HISTORY_CACHE_SLOTS];
            let mut collide = false;
            'probe: for tid in 0..32u64 {
                for th in [64usize, 32usize] {
                    fill_tile(tid, slot_salt, th, &mut tile_rgba_probe, 64 * 4);
                    tile_bytes_probe.clear();
                    let view = TileView {
                        data: &tile_rgba_probe[..64 * th * 4],
                        width: 64,
                        height: th,
                        stride: 64 * 4,
                        format: PixelFormat::Rgba8,
                    };
                    tile_enc_probe.encode(&view, &mut tile_bytes_probe).unwrap();
                    let slot = tile_payload_history_slot(&tile_bytes_probe) as usize;
                    if used[slot] {
                        collide = true;
                        break 'probe;
                    }
                    used[slot] = true;
                }
            }
            if !collide {
                break;
            }
            slot_salt += 1;
            assert!(slot_salt < 256, "failed to find collision-free QHD test salt");
        }

        let mut frame = vec![0u8; stride * (h as usize)];
        for gy in 0..(h as usize).div_ceil(64) {
            for gx in 0..(w as usize).div_ceil(64) {
                let tile_id = ((gy * 7 + gx) % 32) as u64;
                let th = 64usize.min(h as usize - gy * 64);
                let off = (gy * 64) * stride + (gx * 64) * 4;
                fill_tile(tile_id, slot_salt, th, &mut frame[off..], stride);
            }
        }

        let mut sched = HybridGfxHostScheduler::new(100, 48_000);
        sched.set_batch_v2_enabled(true);
        sched.set_history_cache_enabled(true);
        let mut client_cache = KukuTileHistoryCache::new();
        let mut client_canvas = vec![0u8; stride * (h as usize)];
        let mut tile_dec = kuku_gfx::TileDecoder::new();

        assert!(sched.note_motion_video_frame(w, h, 1, 100).is_some());

        // Warm both host_history and client_cache by converging all 920 tiles once.
        let mut t = 300u64;
        let mut warmup_iters = 0usize;
        while sched.has_pending_dirty_tiles() && warmup_iters < 200 {
            if let Some(pkt) = sched
                .poll_idle_convergence_packed(0, w, h, PixelFormat::Rgba8, &frame, 1, t)
                .unwrap()
            {
                let ep = sched.last_staged_idle_epoch().unwrap_or(0);
                sched.reconcile_staged_idle_batch(ep);
                let ext_id = u16::from_le_bytes([pkt[2], pkt[3]]);
                let batch = decode_tile_patch_ext_payload_with_cache(
                    ext_id,
                    &pkt[8..],
                    Some(&mut client_cache),
                )
                .expect("warmup decode ok");
                for item in &batch.patches {
                    let x0 = usize::from(item.grid_x) * 64;
                    let y0 = usize::from(item.grid_y) * 64;
                    let off = y0 * stride + x0 * 4;
                    let mut dst = kuku_gfx::TileMut {
                        data: &mut client_canvas[off..],
                        stride,
                        format: PixelFormat::Rgba8,
                    };
                    tile_dec.decode(&item.payload, &mut dst).expect("tile decode ok");
                }
            }
            t += 35;
            warmup_iters += 1;
        }
        assert_eq!(sched.sharp_coverage_pct(), 100.0);
        assert_eq!(client_canvas, frame);

        // Motion resets all 920 tiles to LossyDirty; re-converging identical tiles must hit
        // 4-byte HistoryCacheRef entries and finish all 920 tiles in a single < 4 KiB V2 batch!
        client_canvas.fill(0);
        assert!(sched.note_motion_video_frame(w, h, 2, t).is_some());
        t += 200;
        let pkt = sched
            .poll_idle_convergence_packed(0, w, h, PixelFormat::Rgba8, &frame, 2, t)
            .unwrap()
            .expect("expected single compact history-cache convergence batch");
        let ep = sched.last_staged_idle_epoch().unwrap_or(0);
        sched.reconcile_staged_idle_batch(ep);
        assert_eq!(sched.sharp_coverage_pct(), 100.0);
        assert!(
            !sched.has_pending_dirty_tiles(),
            "expected all 920 cached QHD tiles to converge in 1 batch"
        );
        assert!(
            pkt.len() < 4_096,
            "expected compact V2 history-cache wire size < 4 KiB, got {}",
            pkt.len()
        );
        assert!(
            sched.wire_buf.capacity() <= MAX_IDLE_V1_STAGING_WIRE_BYTES,
            "expected staging wire_buf shrunk <= {}, got {}",
            MAX_IDLE_V1_STAGING_WIRE_BYTES,
            sched.wire_buf.capacity()
        );
        let ext_id = u16::from_le_bytes([pkt[2], pkt[3]]);
        assert_eq!(ext_id, EXT_ID_GFX_TILE_PATCH_BATCH_V2);
        let batch = decode_tile_patch_ext_payload_with_cache(
            ext_id,
            &pkt[8..],
            Some(&mut client_cache),
        )
        .expect("single-batch history-cache decode ok");
        assert_eq!(batch.patches.len(), 40 * 23);
        for item in &batch.patches {
            let x0 = usize::from(item.grid_x) * 64;
            let y0 = usize::from(item.grid_y) * 64;
            let off = y0 * stride + x0 * 4;
            let mut dst = kuku_gfx::TileMut {
                data: &mut client_canvas[off..],
                stride,
                format: PixelFormat::Rgba8,
            };
            tile_dec.decode(&item.payload, &mut dst).expect("tile decode ok");
        }
        assert_eq!(client_canvas, frame);

        // Even under adversarial affine modular slot collisions (`0x1b3^512 == 1 mod 1024`),
        // intra-batch DedupRun accounting must still converge all 920 QHD tiles in 1 batch.
        {
            let mut affine = vec![0u8; stride * (h as usize)];
            for y in 0..h as usize {
                for x in 0..w as usize {
                    let off = y * stride + x * 4;
                    affine[off] = ((x * 7 + y * 3) & 0xFF) as u8;
                    affine[off + 1] = (((x * 5) ^ (y * 11)) & 0xFF) as u8;
                    affine[off + 2] = ((x + y * 13) & 0xFF) as u8;
                    affine[off + 3] = 255;
                }
            }
            let mut asched = HybridGfxHostScheduler::new(100, 48_000);
            asched.set_batch_v2_enabled(true);
            asched.set_history_cache_enabled(true);
            assert!(asched.note_motion_video_frame(w, h, 1, 100).is_some());
            let mut at = 300u64;
            let mut awarm = 0usize;
            while asched.has_pending_dirty_tiles() && awarm < 200 {
                if asched
                    .poll_idle_convergence_packed(0, w, h, PixelFormat::Rgba8, &affine, 1, at)
                    .unwrap()
                    .is_some()
                {
                    let aep = asched.last_staged_idle_epoch().unwrap_or(0);
                    asched.reconcile_staged_idle_batch(aep);
                }
                at += 35;
                awarm += 1;
            }
            assert_eq!(asched.sharp_coverage_pct(), 100.0);
            assert!(asched.note_motion_video_frame(w, h, 2, at).is_some());
            at += 200;
            let _apkt = asched
                .poll_idle_convergence_packed(0, w, h, PixelFormat::Rgba8, &affine, 2, at)
                .unwrap()
                .expect("expected single affine dedup convergence batch");
            let aep = asched.last_staged_idle_epoch().unwrap_or(0);
            asched.reconcile_staged_idle_batch(aep);
            assert_eq!(asched.sharp_coverage_pct(), 100.0);
            assert!(
                asched.wire_buf.capacity() <= MAX_IDLE_V1_STAGING_WIRE_BYTES,
                "expected affine staging wire_buf shrunk <= {}, got {}",
                MAX_IDLE_V1_STAGING_WIRE_BYTES,
                asched.wire_buf.capacity()
            );
        }
    }

    #[test]
    fn exact_video_mask_preserves_sharp_tiles_while_typing_and_aborts_on_window_drag() {
        // 640x320 => 10x5 = 50 tiles (12% = 6 tiles)
        let w = 640u32;
        let h = 320u32;
        let mut frame = vec![30u8; (w * h * 4) as usize];
        for px in frame.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let mut sched = HybridGfxHostScheduler::new(150, 80_000);
        assert!(sched.note_motion_video_frame(w, h, 1, 100).is_some());
        let _ = sched
            .poll_idle_convergence(0, w, h, PixelFormat::Rgba8, &frame, 1, 300)
            .unwrap()
            .expect("initial convergence");
        assert_eq!(sched.sharp_coverage_pct(), 100.0);

        // Mutate a row (`y = 1`) that RotatingQuarter could skip on some phases, in only 2 tiles (4% <= 12%).
        frame[((640) + 10) * 4] = 250;
        frame[((640) + 2 * 64 + 10) * 4] = 240;
        let partial = sched
            .build_exact_video_mask_if_small(w, h, PixelFormat::Rgba8, &frame, 2, 340, 12)
            .expect("small typing change must produce exact partial video mask");
        assert_eq!(partial.grid_cols, 10);
        assert_eq!(partial.dirty_tile_bitmap[0], 0b0000_0101);
        assert!(sched.has_any_sharp_clean_tiles());
        assert_eq!(sched.sharp_coverage_pct(), 96.0);

        // Mutate 10 tiles (20% > 12%) -> must abort cleanly to None so caller sends full motion mask.
        for gx in 0..10 {
            let off = (640 + gx * 64 + 3) * 4;
            frame[off + 1] = 220;
        }
        assert!(
            sched
                .build_exact_video_mask_if_small(w, h, PixelFormat::Rgba8, &frame, 3, 380, 12)
                .is_none(),
            "large window drag must short-circuit to full motion mask"
        );
    }

    #[test]
    fn diag_snapshot_and_static_refinement_mask_preserve_sharp_tiles() {
        let w = 256u32;
        let h = 128u32; // 4x2 = 8 tiles
        let mut frame = vec![32u8; (w * h * 4) as usize];
        for px in frame.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let mut sched = HybridGfxHostScheduler::new(85, 80_000);
        assert!(sched.note_motion_video_frame(w, h, 1, 100).is_some());
        assert!(sched.take_first_full_converge_milestone().is_none());

        let _ = sched
            .poll_idle_convergence(0, w, h, PixelFormat::Rgba8, &frame, 1, 200)
            .unwrap()
            .expect("initial convergence batch");
        assert!(sched.take_first_full_converge_milestone().is_some());
        assert!(sched.take_first_full_converge_milestone().is_none());

        // Dirty 1 tile (0, 0) via exact partial video mask.
        frame[0] = 250;
        assert!(
            sched
                .build_exact_video_mask_if_small(w, h, PixelFormat::Rgba8, &frame, 2, 240, 25)
                .is_some()
        );

        // Static QP refinement mask for same cap_seq must keep SharpClean tiles at 0 and dirty tile (0,0) at 1.
        let refine_mask = sched
            .build_non_sharp_only_video_mask(w, h, 3)
            .expect("static refinement mask");
        assert_eq!(refine_mask.dirty_tile_bitmap, vec![0b0000_0001, 0b0000_0000]);
        assert_eq!(sched.sharp_coverage_pct(), 87.5);

        let snap = sched.take_periodic_diag_snapshot();
        assert_eq!(snap.full_motion_frames, 1);
        assert_eq!(snap.exact_partial_frames, 1);
        assert_eq!(snap.static_refine_frames, 1);
        assert_eq!(snap.idle_batches, 1);
        assert_eq!(snap.tiles_encoded, 8);
        assert!(snap.patch_bytes_emitted > 0);
        assert!(snap.reached_full_converge_once);

        // Window counters must reset after take_periodic_diag_snapshot.
        let next = sched.peek_diag_stats();
        assert_eq!(next.full_motion_frames, 0);
        assert_eq!(next.exact_partial_frames, 0);
        assert_eq!(next.static_refine_frames, 0);
        assert_eq!(next.idle_batches, 0);
        assert_eq!(next.tiles_encoded, 0);
        assert!(next.reached_full_converge_once);
    }

    #[test]
    fn packed_idle_matches_wire_batch_and_hot_tiles_are_deferred() {
        let w = 256u32;
        let h = 128u32; // 4x2 = 8 tiles
        let mut frame = vec![24u8; (w * h * 4) as usize];
        for px in frame.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let mut sched = HybridGfxHostScheduler::new(100, 80_000);
        // Simulate 4 back-to-back motion frames marking all tiles dirty, raising churn_ema to 120 (hot).
        for seq in 1..=4 {
            assert!(sched.note_motion_video_frame(w, h, seq, seq as u64 * 16).is_some());
        }
        // At +150ms (above 100ms base delay, below 450ms hot delay), hot tiles must be deferred.
        assert!(
            sched
                .poll_idle_convergence_packed(0, w, h, PixelFormat::Rgba8, &frame, 4, 64 + 150)
                .unwrap()
                .is_none(),
            "hot tiles must defer convergence beyond base idle delay"
        );
        // At +460ms, packed idle batch emits all 8 tiles with exact OP_EXT_ENVELOPE parity.
        let ext = sched
            .poll_idle_convergence_packed(0, w, h, PixelFormat::Rgba8, &frame, 4, 64 + 460)
            .unwrap()
            .expect("hot tiles converge after extended delay");
        assert_eq!(ext[0], OP_EXT_ENVELOPE);
        assert_eq!(u16::from_le_bytes([ext[2], ext[3]]), EXT_ID_GFX_TILE_PATCH_BATCH_V1);
        let decoded = TilePatchBatch::decode_payload(&ext[8..]).expect("decode packed batch");
        assert_eq!(decoded.patches.len(), 8);
        assert_eq!(decoded.canvas_w, w as u16);
        assert_eq!(decoded.canvas_h, h as u16);
        assert_eq!(decoded.encode_ext_packet().unwrap(), ext);
    }

    #[test]
    fn blinking_caret_2hz_never_triggers_hot_tile_pinning() {
        let w = 256u32;
        let h = 128u32; // 4x2 = 8 tiles
        let mut frame = vec![24u8; (w * h * 4) as usize];
        for px in frame.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let mut sched = HybridGfxHostScheduler::new(150, 80_000);
        let row_bytes = (w as usize).div_ceil(64).div_ceil(8);
        let mut one_tile_mask = vec![0u8; row_bytes * (h as usize).div_ceil(64)];
        one_tile_mask[0] = 0b0000_0001; // Only tile (0,0) blinks

        // Initial keyframe seeds the grid.
        assert!(sched.note_motion_video_frame(w, h, 1, 0).is_some());
        // Simulate 10 consecutive 500ms (2 Hz) caret blinks on tile (0,0).
        for step in 1u32..=10 {
            let t = u64::from(step) * 500;
            let (prefix, is_full) =
                sched.note_native_dirty_video_frame(w, h, 1 + step, t, false, 4, &one_tile_mask);
            assert!(prefix.is_some());
            assert!(!is_full);
            assert!(
                sched.churn_ema[0] < HOT_TILE_CHURN_THRESHOLD,
                "2 Hz caret blink must not heat tile (0,0) past HOT_TILE_CHURN_THRESHOLD at step {step}: churn={}",
                sched.churn_ema[0]
            );
        }
        // At +160ms after last blink (well below 450..900ms hot cooldown), tile (0,0) MUST converge!
        let ext = sched
            .poll_idle_convergence_packed(0, w, h, PixelFormat::Rgba8, &frame, 11, 5_000 + 160)
            .unwrap()
            .expect("2 Hz caret tile must converge within base idle_delay_ms");
        let decoded = TilePatchBatch::decode_payload(&ext[8..]).expect("decode caret batch");
        assert!(
            decoded.patches.iter().any(|p| p.grid_x == 0 && p.grid_y == 0),
            "caret tile (0,0) must be included in idle convergence batch"
        );
    }

    #[test]
    fn instant_micro_sharpen_and_equal_seq_commutativity() {
        let w = 256u32;
        let h = 128u32;
        let mut frame = vec![16u8; (w * h * 4) as usize];
        for px in frame.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let mut sched = HybridGfxHostScheduler::new(150, 80_000);
        assert!(sched.note_motion_video_frame(w, h, 1, 100).is_some());
        let _ = sched
            .poll_idle_convergence_packed(0, w, h, PixelFormat::Rgba8, &frame, 1, 300)
            .unwrap()
            .unwrap();
        // Change 1 tile (typing simulation) -> emits instant companion micro-patch with ref_seq=2.
        frame[0] = 240;
        let (prefix, micro_opt) = sched
            .build_exact_video_mask_and_micro_patch(0, w, h, PixelFormat::Rgba8, &frame, 2, 340, 12)
            .expect("partial mask + micro-patch");
        let micro_ext = micro_opt.expect("companion micro-patch emitted for 1 dirty tile");
        assert_eq!(prefix.dirty_tile_bitmap[0] & 1, 1, "video bit stays 1 for arrival-order safety");
        let batch = TilePatchBatch::decode_payload(&micro_ext[8..]).expect("decode micro patch");
        assert_eq!(batch.ref_frame_seq, 2);
        assert_eq!(batch.patches.len(), 1);

        // Client watermark tracker: patch(seq=2) arrives BEFORE video(seq=2) -> video(seq=2) must NOT overwrite!
        let mut wm = HybridTileWatermarkTracker::new();
        wm.on_video_frame(w as u16, h as u16, 1, true, None, None);
        assert!(wm.should_apply_tile(w as u16, h as u16, 0, 0, 2));
        assert!(!wm.should_apply_video_tile(0, 0, 2));
        wm.on_video_frame(w as u16, h as u16, 2, false, Some(4), Some(&prefix.dirty_tile_bitmap));
        assert!(wm.sharp_coverage_pct() > 0.0, "equal-seq video frame must preserve sharp tile");
        // Strictly newer video frame(seq=3) MUST overwrite.
        assert!(wm.should_apply_video_tile(0, 0, 3));
        wm.on_video_frame(w as u16, h as u16, 3, false, Some(4), Some(&prefix.dirty_tile_bitmap));
        assert_eq!(wm.sharp_coverage_pct(), 0.0);
    }

    #[test]
    fn test_native_dirty_video_frame_preserves_sharp_clean_and_unions_lossy() {
        let w = 256u32;
        let h = 128u32;
        let frame = vec![24u8; (w * h * 4) as usize];
        let mut sched = HybridGfxHostScheduler::new(150, 80_000);
        // Converge all 8 tiles (4x2) to SharpClean on seq=1.
        let (kf_prefix, kf_reset) =
            sched.note_native_dirty_video_frame(w, h, 1, 100, true, 4, &[0u8; 2]);
        assert!(kf_reset);
        assert!(kf_prefix.is_some());
        let _ = sched
            .poll_idle_convergence_packed(0, w, h, PixelFormat::Rgba8, &frame, 1, 300)
            .unwrap()
            .unwrap();
        assert!(!sched.has_pending_dirty_tiles());

        // Frame seq=2 dirties ONLY tile (1, 0) via native compositor dirty bitmap.
        let (p2, r2) = sched.note_native_dirty_video_frame(w, h, 2, 400, false, 4, &[0b0010, 0]);
        assert!(!r2);
        let p2 = p2.expect("partial native dirty mask");
        assert_eq!(p2.dirty_tile_bitmap, vec![0b0010, 0]);
        assert_eq!(sched.peek_diag_stats().pending_dirty_tiles, 1);

        // Frame seq=3 dirties ONLY tile (2, 1) while tile (1, 0) is still LossyDirty.
        // Output mask must UNION (1,0) + (2,1), keep SharpClean tiles 0, and preserve (1,0)'s t=400!
        let (p3, r3) =
            sched.note_native_dirty_video_frame(w, h, 3, 500, false, 4, &[0, 0b0100]);
        assert!(!r3);
        let p3 = p3.expect("unioned native dirty mask");
        assert_eq!(p3.dirty_tile_bitmap, vec![0b0010, 0b0100]);
        assert_eq!(sched.peek_diag_stats().pending_dirty_tiles, 2);

        // At t=560 (160ms after t=400, only 60ms after t=500), tile (1,0) converges immediately
        // while tile (2,1) stays dirty!
        let ext = sched
            .poll_idle_convergence_packed(0, w, h, PixelFormat::Rgba8, &frame, 3, 560)
            .unwrap()
            .expect("tile (1,0) should converge without timer reset");
        let batch = TilePatchBatch::decode_payload(&ext[8..]).unwrap();
        assert_eq!(batch.patches.len(), 1);
        assert_eq!((batch.patches[0].grid_x, batch.patches[0].grid_y), (1, 0));

        // Mismatched mask length or keyframe triggers full-frame reset.
        let (_, bad_reset) =
            sched.note_native_dirty_video_frame(w, h, 4, 600, false, 4, &[0b0001]);
        assert!(bad_reset);
        assert_eq!(sched.peek_diag_stats().pending_dirty_tiles, 8);
    }

    #[test]
    fn test_tile_patch_batch_v2_dedup_run_and_lz4_roundtrip() {
        let mut solid_bg = vec![0x1Eu8; 64 * 64 * 4];
        for px in solid_bg.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let mut enc = TileEncoder::new();
        let mut solid_payload = Vec::new();
        enc.encode(
            &TileView {
                data: &solid_bg,
                width: 64,
                height: 64,
                stride: 64 * 4,
                format: PixelFormat::Rgba8,
            },
            &mut solid_payload,
        )
        .unwrap();

        // Build a synthetic 20-color syntax-highlighted code tile sharing one palette across 40 tiles.
        let mut palette = [[0u8; 4]; 20];
        for (i, c) in palette.iter_mut().enumerate() {
            *c = [(i * 11 + 20) as u8, (i * 7 + 40) as u8, (i * 13 + 80) as u8, 255];
        }
        let mut patches = Vec::new();
        // 200 identical solid background tiles (10 rows x 20 cols)
        for gy in 0..10u8 {
            for gx in 0..20u8 {
                patches.push(TilePatchItem {
                    grid_x: gx,
                    grid_y: gy,
                    payload: solid_payload.clone(),
                });
            }
        }
        // 40 distinct code tiles sharing the exact same 20-color RGB palette
        for idx in 0..40u8 {
            let mut tile_px = vec![0u8; 64 * 64 * 4];
            for (p, chunk) in tile_px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let ci = ((p / 7) + usize::from(idx) * 3 + (p & 3)) % 20;
                chunk.copy_from_slice(&palette[ci]);
            }
            let mut pay = Vec::new();
            enc.encode(
                &TileView {
                    data: &tile_px,
                    width: 64,
                    height: 64,
                    stride: 64 * 4,
                    format: PixelFormat::Rgba8,
                },
                &mut pay,
            )
            .unwrap();
            patches.push(TilePatchItem {
                grid_x: idx % 20,
                grid_y: 10 + idx / 20,
                payload: pay,
            });
        }
        let batch = TilePatchBatch {
            source_id: 0,
            ref_frame_seq: 42,
            canvas_w: 1920,
            canvas_h: 1080,
            move_rects: vec![MoveRectOp {
                src_x: 0,
                src_y: 64,
                width: 1920,
                height: 640,
                dst_x: 0,
                dst_y: 0,
            }],
            patches,
        };
        let v1_ext = encode_tile_patch_batch_ext(&batch, false).expect("encode v1");
        let v2_ext = encode_tile_patch_batch_ext(&batch, true).expect("encode v2");
        assert_eq!(u16::from_le_bytes([v2_ext[2], v2_ext[3]]), EXT_ID_GFX_TILE_PATCH_BATCH_V2);
        assert!(
            v2_ext.len() * 2 < v1_ext.len(),
            "expected v2 ({} B) to be < 50% of v1 ({} B)",
            v2_ext.len(),
            v1_ext.len()
        );
        let decoded = decode_tile_patch_ext_payload(EXT_ID_GFX_TILE_PATCH_BATCH_V2, &v2_ext[8..])
            .expect("decode v2");
        assert_eq!(decoded.source_id, batch.source_id);
        assert_eq!(decoded.ref_frame_seq, batch.ref_frame_seq);
        assert_eq!(decoded.canvas_w, batch.canvas_w);
        assert_eq!(decoded.canvas_h, batch.canvas_h);
        assert_eq!(decoded.move_rects, batch.move_rects);
        assert_eq!(decoded.patches.len(), batch.patches.len());
        let mut orig_sorted = batch.patches.clone();
        let mut dec_sorted = decoded.patches.clone();
        orig_sorted.sort_by_key(|p| (p.grid_y, p.grid_x));
        dec_sorted.sort_by_key(|p| (p.grid_y, p.grid_x));
        assert_eq!(dec_sorted, orig_sorted);

        // Malformed v2 rejections: bad ref_slot, bad flags, corrupt LZ4.
        let mut bad_ref = vec![0u8; TILE_PATCH_V2_HEADER_LEN + 8];
        bad_ref[12..16].copy_from_slice(&8u32.to_le_bytes()); // uncomp_len = 8
        bad_ref[18..20].copy_from_slice(&1u16.to_le_bytes()); // op_count = 1
        bad_ref[22..24].copy_from_slice(&TILE_PATCH_V2_OP_DEDUP_RUN_TAG.to_le_bytes()); // ref_slot = 0 with 0 literals
        assert!(decode_tile_patch_ext_payload(EXT_ID_GFX_TILE_PATCH_BATCH_V2, &bad_ref).is_err());

        let mut bad_flags = v2_ext[8..].to_vec();
        bad_flags[10] = 0xFE;
        assert!(decode_tile_patch_ext_payload(EXT_ID_GFX_TILE_PATCH_BATCH_V2, &bad_flags).is_err());
    }

    fn apply_batch_to_rgba(
        canvas: &mut [u8],
        w: usize,
        h: usize,
        batch: &TilePatchBatch,
        decoder: &mut kuku_gfx::TileDecoder,
    ) {
        let stride = w * 4;
        for mv in &batch.move_rects {
            let sx = mv.src_x as usize;
            let sy = mv.src_y as usize;
            let dx = mv.dst_x as usize;
            let dy = mv.dst_y as usize;
            let rw = mv.width as usize;
            let rh = mv.height as usize;
            let mut tmp = vec![0u8; rw * rh * 4];
            for y in 0..rh {
                let s_off = (sy + y) * stride + sx * 4;
                tmp[y * rw * 4..(y + 1) * rw * 4]
                    .copy_from_slice(&canvas[s_off..s_off + rw * 4]);
            }
            for y in 0..rh {
                let d_off = (dy + y) * stride + dx * 4;
                canvas[d_off..d_off + rw * 4]
                    .copy_from_slice(&tmp[y * rw * 4..(y + 1) * rw * 4]);
            }
        }
        for item in &batch.patches {
            let x0 = (item.grid_x as usize) * DEFAULT_TILE_DIM;
            let y0 = (item.grid_y as usize) * DEFAULT_TILE_DIM;
            let off = y0 * stride + x0 * 4;
            let mut target = kuku_gfx::TileMut {
                data: &mut canvas[off..],
                stride,
                format: PixelFormat::Rgba8,
            };
            decoder.decode(&item.payload, &mut target).expect("decode tile");
        }
        let _ = h;
    }

    fn make_complex_drag_frame(
        w: usize,
        h: usize,
        win_x: usize,
        win_y: usize,
        win_w: usize,
        win_h: usize,
    ) -> Vec<u8> {
        let stride = w * 4;
        let mut buf = vec![0u8; stride * h];
        // >1,000-color smooth photographic blue/cyan gradient wallpaper (Windows 11 style) with desktop icon blocks.
        for y in 0..h {
            for x in 0..w {
                let off = y * stride + x * 4;
                buf[off] = (18 + (x * 96) / w + (y * 32) / h) as u8;
                buf[off + 1] = (48 + (y * 140) / h + (x * 24) / w) as u8;
                buf[off + 2] = (135 + ((x + y) * 100) / (w + h)) as u8;
                buf[off + 3] = 255;
            }
        }
        // Structured desktop icons on the left margin (2 columns x 4 rows, colored badges + label bars).
        for r in 0..4usize {
            for c in 0..2usize {
                let ix = 16 + c * 72;
                let iy = 24 + r * 88;
                let br = (60 + r * 40) as u8;
                let bg = (110 + c * 60) as u8;
                let bb = (215 - r * 20) as u8;
                for y in iy..(iy + 36).min(h) {
                    let ly = y - iy;
                    for x in ix..(ix + 36).min(w) {
                        let lx = x - ix;
                        let off = y * stride + x * 4;
                        let is_glyph = (8..28).contains(&lx) && (12..24).contains(&ly) && (ly % 5 < 3);
                        buf[off] = if is_glyph { 248 } else { br };
                        buf[off + 1] = if is_glyph { 250 } else { bg };
                        buf[off + 2] = if is_glyph { 255 } else { bb };
                        buf[off + 3] = 255;
                    }
                }
            }
        }
        // Rigid Clash-Verge-style UI window: border, titlebar, left sidebar, and clean content cards.
        let x1 = (win_x + win_w).min(w);
        let y1 = (win_y + win_h).min(h);
        for y in win_y..y1 {
            let ly = y - win_y;
            for x in win_x..x1 {
                let lx = x - win_x;
                let off = y * stride + x * 4;
                if lx < 2 || ly < 2 || lx + 2 >= win_w || ly + 2 >= win_h {
                    buf[off] = 36;
                    buf[off + 1] = 44;
                    buf[off + 2] = 58;
                } else if ly < 36 {
                    let is_t = (lx % 18 < 9) && (12..24).contains(&ly);
                    buf[off] = if is_t { 26 } else { 232 };
                    buf[off + 1] = if is_t { 30 } else { 236 };
                    buf[off + 2] = if is_t { 40 } else { 244 };
                } else if lx < 110 {
                    // Clash-Verge-style left sidebar with horizontal menu-label bars.
                    let is_item = (ly % 32) < 10 && (18..92).contains(&lx) && (lx % 14 < 10);
                    buf[off] = if is_item { 50 } else { 242 };
                    buf[off + 1] = if is_item { 90 } else { 244 };
                    buf[off + 2] = if is_item { 210 } else { 248 };
                } else {
                    let card = (lx % 96) > 8 && (ly % 64) > 8;
                    let glyph = card && (ly % 16 < 3) && (lx % 24 < 16);
                    if glyph {
                        buf[off] = 28;
                        buf[off + 1] = 32;
                        buf[off + 2] = 42;
                    } else if card {
                        buf[off] = 252;
                        buf[off + 1] = 252;
                        buf[off + 2] = 254;
                    } else {
                        buf[off] = 236;
                        buf[off + 1] = 239;
                        buf[off + 2] = 245;
                    }
                }
                buf[off + 3] = 255;
            }
        }
        buf
    }

    #[test]
    fn test_window_drag_over_complex_wallpaper_stays_under_relay_budget() {
        // Cross-language FNV-1a 10-bit parity vectors matching TS `fnv1a64Slot10`.
        assert_eq!(tile_payload_history_slot(b""), 805);
        assert_eq!(tile_payload_history_slot(b"kuku-tile-v1"), 266);
        assert_eq!(tile_payload_history_slot(&[0x01, 0x1e, 0x1e, 0x1e]), 146);

        let w = 1280u32;
        let h = 720u32;
        let win_w = 512usize;
        let win_h = 384usize;
        let mut wx = 220i32;
        let mut wy = 160i32;

        let mut sched = HybridGfxHostScheduler::new(150, 2_000);
        sched.set_batch_v2_enabled(true);
        sched.set_history_cache_enabled(true);

        let init_frame = make_complex_drag_frame(w as usize, h as usize, wx as usize, wy as usize, win_w, win_h);
        // Assert pure wallpaper gradient contains >1,000 distinct RGB colors.
        let mut unique_wallpaper_colors = std::collections::HashSet::new();
        for y in 0..h as usize {
            for x in (w as usize - 240)..w as usize {
                let off = (y * w as usize + x) * 4;
                unique_wallpaper_colors.insert((init_frame[off], init_frame[off + 1], init_frame[off + 2]));
            }
        }
        assert!(
            unique_wallpaper_colors.len() > 1_000,
            "expected >1,000 distinct wallpaper RGB colors, got {}",
            unique_wallpaper_colors.len()
        );
        sched.seed_ref_rgba_from_video(w, h, &init_frame, 1, 100);

        // Regression-test clean `NeedFullVideo` fallback when per-frame budget is tight (64 B).
        {
            let mut probe = HybridGfxHostScheduler::new(150, 2_000);
            probe.set_batch_v2_enabled(true);
            probe.set_history_cache_enabled(true);
            probe.seed_ref_rgba_from_video(w, h, &init_frame, 1, 100);
            probe.states.fill(HostTileState::SharpClean);
            let step0_frame = make_complex_drag_frame(w as usize, h as usize, (wx + 13) as usize, (wy + 9) as usize, win_w, win_h);
            match probe.try_pre_video_lossless_bypass(0, w, h, PixelFormat::Rgba8, &step0_frame, 2, 500, 64) {
                PreVideoBypassOutcome::NeedFullVideo => {}
                other => panic!("expected NeedFullVideo under 64 B cap, got {other:?}"),
            }
        }

        // Pre-populate client canvas & cache cleanly via a PureTileLite-style seed of the wallpaper tiles
        // during the initial outbound sweep, then drag back over the exact same path to hit 0x7800!
        let mut client_canvas = init_frame.clone();
        let mut client_cache = KukuTileHistoryCache::new();
        let mut tile_dec = kuku_gfx::TileDecoder::new();
        let mut wm = HybridTileWatermarkTracker::new();
        wm.on_video_frame(w as u16, h as u16, 1, true, None, None);

        // Verify preempted idle batch staging reverts BOTH history cache AND SharpClean tile states.
        let idle_pkt = sched
            .poll_idle_convergence_packed(0, w, h, PixelFormat::Rgba8, &init_frame, 1, 400)
            .expect("idle poll ok")
            .expect("idle batch emitted");
        assert!(sched.last_staged_idle_epoch().is_some());
        // Simulate PreemptibleTilePatchSlot drop before writer popped it:
        sched.reconcile_staged_idle_batch(0);
        assert!(sched.last_staged_idle_epoch().is_none());
        assert!(sched.has_pending_dirty_tiles());
        let _ = idle_pkt;

        // Verify committed idle batch advances and clears staged epoch cleanly.
        let idle_pkt2 = sched
            .poll_idle_convergence_packed(0, w, h, PixelFormat::Rgba8, &init_frame, 1, 420)
            .expect("idle poll2 ok")
            .expect("idle batch2 emitted");
        let taken_epoch = sched.last_staged_idle_epoch().expect("staged epoch2");
        sched.reconcile_staged_idle_batch(taken_epoch);
        assert!(sched.last_staged_idle_epoch().is_none());
        let _ = idle_pkt2;

        // First mark scheduler all-sharp matching seeded canvas so pure drag bypass keeps all tiles sharp.
        sched.states.fill(HostTileState::SharpClean);

        // 3-leg 24-frame odd diagonal drag: out (+13, +9) x8, back (-13, -9) x8, out again (+13, +9) x8
        // so leg 3 re-uncovers the previously cached top-left wallpaper tiles and hits `0x7800` HistoryCacheRef!
        let mut total_bytes = 0usize;
        let mut leg1_bytes = 0usize;
        let mut leg3_bytes = 0usize;
        let mut bypassed_frames = 0usize;
        for step in 0..24u32 {
            let (dx, dy) = if !(8..16).contains(&step) {
                (13i32, 9i32)
            } else {
                (-13i32, -9i32)
            };
            wx += dx;
            wy += dy;
            let frame = make_complex_drag_frame(w as usize, h as usize, wx as usize, wy as usize, win_w, win_h);
            let seq = step + 2;
            let now_ms = 500 + u64::from(step) * 42;
            match sched.try_pre_video_lossless_bypass(
                0,
                w,
                h,
                PixelFormat::Rgba8,
                &frame,
                seq,
                now_ms,
                25_000,
            ) {
                PreVideoBypassOutcome::Bypassed {
                    ext_packet,
                    is_drag_or_scroll,
                } => {
                    assert!(is_drag_or_scroll, "step {step} should match 2D drag");
                    bypassed_frames += 1;
                    total_bytes += ext_packet.len();
                    if step < 8 {
                        leg1_bytes += ext_packet.len();
                    } else if step >= 16 {
                        leg3_bytes += ext_packet.len();
                    }
                    let ext_id = u16::from_le_bytes([ext_packet[2], ext_packet[3]]);
                    assert_eq!(ext_id, EXT_ID_GFX_TILE_PATCH_BATCH_V2);
                    assert_ne!(ext_packet[8 + 10] & TILE_PATCH_BATCH_V2_FLAG_HISTORY_CACHE, 0);
                    let batch = decode_tile_patch_ext_payload_with_cache(
                        ext_id,
                        &ext_packet[8..],
                        Some(&mut client_cache),
                    )
                    .expect("client decode with synchronized history cache must succeed");
                    assert!(!batch.move_rects.is_empty());
                    for mv in &batch.move_rects {
                        assert!(wm.should_apply_move_rect(
                            batch.canvas_w,
                            batch.canvas_h,
                            mv.dst_x,
                            mv.dst_y,
                            mv.width,
                            mv.height,
                            batch.ref_frame_seq,
                        ));
                    }
                    // Stale AND duplicate same-seq MoveRect must be rejected by watermark tracker!
                    let mv0 = batch.move_rects[0];
                    assert!(!wm.should_apply_move_rect(
                        batch.canvas_w,
                        batch.canvas_h,
                        mv0.dst_x,
                        mv0.dst_y,
                        mv0.width,
                        mv0.height,
                        batch.ref_frame_seq - 1,
                    ));
                    assert!(!wm.should_apply_move_rect(
                        batch.canvas_w,
                        batch.canvas_h,
                        mv0.dst_x,
                        mv0.dst_y,
                        mv0.width,
                        mv0.height,
                        batch.ref_frame_seq,
                    ));
                    apply_batch_to_rgba(&mut client_canvas, w as usize, h as usize, &batch, &mut tile_dec);
                    assert_eq!(client_canvas, frame, "canvas mismatch after drag step {step}");
                }
                other => panic!("expected Bypassed at drag step {step}, got {other:?}"),
            }
        }
        assert_eq!(bypassed_frames, 24);
        assert!(
            leg3_bytes * 2 < leg1_bytes,
            "repeat-path drag must cut wire bytes by >50% via HistoryCacheRef: leg1={leg1_bytes}, leg3={leg3_bytes}"
        );
        // 24 frames at 24 FPS = 1.0 second of continuous dragging over a >1,000-color gradient wallpaper!
        assert!(
            total_bytes < 256 * 1024,
            "24-frame gradient drag exceeded 256 KB/s relay budget: total_bytes={total_bytes} (leg1={leg1_bytes}, leg3={leg3_bytes})"
        );

        // Sub-check: exact same 512x384 Clash-Verge-style window dragged over a flat dark desktop wallpaper.
        let make_flat_drag_frame = |fx: usize, fy: usize| -> Vec<u8> {
            let stride = w as usize * 4;
            let mut buf = vec![0u8; stride * h as usize];
            for px in buf.as_chunks_mut::<4>().0 {
                *px = [24, 28, 36, 255];
            }
            for row in 0..win_h {
                let src_off = (160 + row) * stride + 220 * 4;
                let dst_off = (fy + row) * stride + fx * 4;
                buf[dst_off..dst_off + win_w * 4]
                    .copy_from_slice(&init_frame[src_off..src_off + win_w * 4]);
            }
            buf
        };
        let mut fwx = 220i32;
        let mut fwy = 160i32;
        let flat_init = make_flat_drag_frame(fwx as usize, fwy as usize);
        let mut flat_sched = HybridGfxHostScheduler::new(150, 2_000);
        flat_sched.set_batch_v2_enabled(true);
        flat_sched.set_history_cache_enabled(true);
        flat_sched.seed_ref_rgba_from_video(w, h, &flat_init, 1, 100);
        flat_sched.states.fill(HostTileState::SharpClean);
        let mut flat_canvas = flat_init;
        let mut flat_cache = KukuTileHistoryCache::new();
        let mut flat_total_bytes = 0usize;
        for step in 0..24u32 {
            let (dx, dy) = if !(8..16).contains(&step) {
                (13i32, 9i32)
            } else {
                (-13i32, -9i32)
            };
            fwx += dx;
            fwy += dy;
            let frame = make_flat_drag_frame(fwx as usize, fwy as usize);
            match flat_sched.try_pre_video_lossless_bypass(
                0,
                w,
                h,
                PixelFormat::Rgba8,
                &frame,
                step + 2,
                500 + u64::from(step) * 42,
                25_000,
            ) {
                PreVideoBypassOutcome::Bypassed {
                    ext_packet,
                    is_drag_or_scroll,
                } => {
                    assert!(is_drag_or_scroll, "flat step {step} should match 2D drag");
                    flat_total_bytes += ext_packet.len();
                    let ext_id = u16::from_le_bytes([ext_packet[2], ext_packet[3]]);
                    let batch = decode_tile_patch_ext_payload_with_cache(
                        ext_id,
                        &ext_packet[8..],
                        Some(&mut flat_cache),
                    )
                    .expect("flat drag decode must succeed");
                    apply_batch_to_rgba(&mut flat_canvas, w as usize, h as usize, &batch, &mut tile_dec);
                    assert_eq!(flat_canvas, frame, "flat canvas mismatch after drag step {step}");
                }
                other => panic!("expected Bypassed at flat drag step {step}, got {other:?}"),
            }
        }
        assert!(
            flat_total_bytes < 32 * 1024,
            "24-frame flat/office desktop drag exceeded 32 KB/s budget: flat_total_bytes={flat_total_bytes}"
        );
    }

    #[test]
    fn test_has_convergeable_dirty_tiles_allows_partial_motion_convergence() {
        let mut sched = HybridGfxHostScheduler::new(150, 12_000);
        let (w, h) = (256u32, 128u32); // 4x2 grid
        let frame = vec![0x20u8; (w * h * 4) as usize];

        // Full-motion frame resets all tiles to t=100.
        let _ = sched.note_motion_video_frame(w, h, 1, 100);
        assert!(!sched.has_convergeable_dirty_tiles(100));
        assert!(!sched.has_convergeable_dirty_tiles(249));
        assert!(sched.has_convergeable_dirty_tiles(250));

        // Even while tile (0,0) keeps updating every 16ms via native partial dirty masks,
        // untouched tiles still retain t=100 so convergence fires at t=250!
        for i in 1u32..=10 {
            let t = 100 + u64::from(i) * 16;
            let _ = sched.note_native_dirty_video_frame(w, h, i + 1, t, false, 4, &[0b0001, 0]);
            if t < 250 {
                assert!(!sched.has_convergeable_dirty_tiles(t), "too early at t={t}");
            } else {
                assert!(sched.has_convergeable_dirty_tiles(t), "should converge at t={t}");
            }
        }
        // Converging the aged tiles leaves only the actively updating hot tile (0,0) dirty.
        let ext = sched
            .poll_idle_convergence_packed(0, w, h, PixelFormat::Rgba8, &frame, 11, 260)
            .unwrap()
            .expect("aged tiles should converge despite ongoing partial motion");
        assert!(!ext.is_empty());
        assert!(!sched.has_convergeable_dirty_tiles(260));
        assert!(sched.has_pending_dirty_tiles());

        // Hot tile (0,0) updated at t=260 with churn >= HOT_TILE_CHURN_THRESHOLD must wait for
        // hot_delay (150 * 4 = 600ms -> t=860), not ordinary idle_delay_ms (150ms -> t=410).
        assert!(!sched.has_convergeable_dirty_tiles(410));
        assert!(!sched.has_convergeable_dirty_tiles(859));
        assert!(sched.has_convergeable_dirty_tiles(860));

        // When token bucket is below 16 bytes at the same timestamp, avoid triggering RGBA readback.
        sched.last_refill_ms = 860;
        sched.token_bytes = 0.0;
        assert!(!sched.has_convergeable_dirty_tiles(860));
    }

    #[test]
    fn static_tiles_converge_under_continuous_high_fps_partial_animation_from_zero_sharp() {
        // 640x320 => 10x5 = 50 tiles (starts at 0% SharpClean after full-motion IDR)
        let (w, h) = (640u32, 320u32);
        let stride = (w as usize) * 4;
        let mut frame = vec![0x24u8; stride * (h as usize)];
        for px in frame.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let mut sched = HybridGfxHostScheduler::new(75, 12_000);
        assert!(sched.note_motion_video_frame(w, h, 1, 100).is_some());
        sched.refresh_ref_rgba_only(w, h, &frame);
        assert_eq!(sched.sharp_coverage_pct(), 0.0);

        // Animate 4 tiles (gx = 0..4, gy = 0) every 20ms (50 FPS, faster than idle_delay_ms = 75ms).
        for step in 1u32..=6 {
            let t = 100 + u64::from(step) * 20;
            for gx in 0..4 {
                frame[(gx * 64 + 8) * 4] = (step * 37) as u8;
            }
            let (prefix, micro) = sched
                .build_exact_video_mask_with_tolerance(
                    0,
                    w,
                    h,
                    PixelFormat::Rgba8,
                    &frame,
                    1 + step,
                    t,
                    55,
                    false,
                )
                .expect("partial mask must succeed even when 0% tiles are SharpClean");
            assert!(micro.is_none(), "non-exact frame skew must not emit micro patch");
            assert_eq!(prefix.grid_cols, 10);
            if t < 175 {
                assert!(!sched.has_convergeable_dirty_tiles(t));
            } else {
                assert!(
                    sched.has_convergeable_dirty_tiles(t),
                    "static tiles must age past idle_delay_ms at t={t} despite 50 FPS partial animation"
                );
            }
        }

        // At t=220, 46 static tiles are aged while the 4 animated tiles accumulated churn heat.
        let ext = sched
            .poll_idle_convergence_packed(0, w, h, PixelFormat::Rgba8, &frame, 7, 220)
            .unwrap()
            .expect("aged static tiles should converge to SharpClean");
        assert!(!ext.is_empty());
        assert!(
            sched.sharp_coverage_pct() >= 90.0,
            "expected >= 90% sharp coverage, got {}",
            sched.sharp_coverage_pct()
        );
        for gx in 0..4 {
            assert!(matches!(
                sched.states[gx],
                HostTileState::LossyDirty { .. }
            ));
            assert!(sched.churn_ema[gx] >= 120);
        }
        assert_eq!(sched.peek_diag_stats().full_motion_frames, 1);
        assert_eq!(sched.peek_diag_stats().exact_partial_frames, 6);
    }

    #[test]
    fn full_motion_ref_rgba_refresh_recovers_partial_mask_after_large_window_switch() {
        let (w, h) = (640u32, 320u32); // 10x5 = 50 tiles
        let stride = (w as usize) * 4;
        let mut frame = vec![0x10u8; stride * (h as usize)];
        for px in frame.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let mut sched = HybridGfxHostScheduler::new(75, 12_000);
        assert!(sched.note_motion_video_frame(w, h, 1, 100).is_some());
        sched.refresh_ref_rgba_only(w, h, &frame);

        // Simulate a large window switch (> 55% of screen changes).
        for gy in 0..4 {
            for gx in 0..10 {
                let off = (gy * 64 + 10) * stride + (gx * 64 + 10) * 4;
                frame[off] = 0xE0;
            }
        }
        assert!(
            sched
                .build_exact_video_mask_with_tolerance(
                    0,
                    w,
                    h,
                    PixelFormat::Rgba8,
                    &frame,
                    2,
                    120,
                    55,
                    false,
                )
                .is_none()
        );
        // Caller falls back to note_motion_video_frame + refresh_ref_rgba_only.
        assert!(sched.note_motion_video_frame(w, h, 2, 120).is_some());
        sched.refresh_ref_rgba_only(w, h, &frame);

        // Next frame changes only 2 tiles -> partial mask succeeds immediately instead of looping!
        frame[4] = 0x77;
        frame[(64 + 4) * 4] = 0x88;
        let _ = sched
            .build_exact_video_mask_with_tolerance(
                0,
                w,
                h,
                PixelFormat::Rgba8,
                &frame,
                3,
                140,
                55,
                false,
            )
            .expect("refresh_ref_rgba_only must prevent permanent >55% diff loop");
        assert_eq!(sched.peek_diag_stats().exact_partial_frames, 1);
    }

    #[test]
    fn resubscribe_and_request_idr_clear_host_history_preventing_client_cache_desync() {
        let (w, h) = (256u32, 128u32);
        let stride = (w as usize) * 4;
        let make_frame = |salt: u64| -> Vec<u8> {
            let mut buf = vec![0u8; stride * (h as usize)];
            for y in 0..h as usize {
                for x in 0..w as usize {
                    let mut z = ((x as u64) << 16)
                        ^ (y as u64)
                        ^ salt.wrapping_mul(0x9E37_79B9_7F4A_7C15);
                    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                    let idx = ((z ^ (z >> 31)) & 0x07) as u8;
                    let o = y * stride + x * 4;
                    buf[o] = idx.wrapping_mul(31).wrapping_add(17);
                    buf[o + 1] = (idx ^ 0x05).wrapping_mul(29).wrapping_add(43);
                    buf[o + 2] = idx.wrapping_mul(19).wrapping_add(89);
                    buf[o + 3] = 255;
                }
            }
            buf
        };
        let frame_a = make_frame(11);
        let mut frame_b = vec![200u8; stride * (h as usize)];
        for px in frame_b.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }

        let mut sched = HybridGfxHostScheduler::new(0, 48_000);
        sched.set_batch_v2_enabled(true);
        sched.set_history_cache_enabled(true);

        let encode_and_commit_all =
            |s: &mut HybridGfxHostScheduler, frame: &[u8], seq: u32, t: u64| -> Vec<Vec<u8>> {
                let _ = s.note_motion_video_frame(w, h, seq, t);
                let mut pkts = Vec::new();
                for step in 0..8u64 {
                    if let Some(pkt) = s
                        .poll_idle_convergence_packed(
                            0,
                            w,
                            h,
                            PixelFormat::Rgba8,
                            frame,
                            seq,
                            t + 1_000 + step * 100,
                        )
                        .expect("idle encode ok")
                    {
                        let ep = s.last_staged_idle_epoch().unwrap_or(0);
                        s.reconcile_staged_idle_batch(ep);
                        pkts.push(pkt);
                    } else {
                        break;
                    }
                }
                assert!(!pkts.is_empty(), "expected at least one tile patch packet");
                pkts
            };

        // Warm host history and converge to 100% SharpClean.
        let _ = encode_and_commit_all(&mut sched, &frame_a, 1, 1_000);
        let _ = encode_and_commit_all(&mut sched, &frame_b, 2, 3_000);
        assert!(
            sched
                .states
                .iter()
                .all(|st| matches!(st, HostTileState::SharpClean)),
            "all tiles should converge to SharpClean before resubscribe"
        );

        // Confirm warm host history emits HistoryCacheRef that fails against an empty client cache.
        let pkts_warm = encode_and_commit_all(&mut sched, &frame_a, 3, 5_000);
        let mut stale_empty_cache = KukuTileHistoryCache::new();
        let warm_decode_failed = pkts_warm.iter().any(|pkt| {
            let ext_warm = u16::from_le_bytes([pkt[2], pkt[3]]);
            decode_tile_patch_ext_payload_with_cache(
                ext_warm,
                &pkt[8..],
                Some(&mut stale_empty_cache),
            )
            .is_err()
        });
        assert!(
            warm_decode_failed,
            "warm host history must emit a HistoryCacheRef requiring client cache hit"
        );

        // Simulate same-target resubscribe / request_idr=true: reset_for_activation(0, 0)
        // must both drop SharpClean states AND clear host_history while preserving flags.
        sched.reset_for_activation(0, 0);
        assert!(sched.states.is_empty());
        assert!(sched.history_cache_enabled);

        // Re-encode frame_a for a brand-new client with an empty KukuTileHistoryCache.
        let pkts_fresh = encode_and_commit_all(&mut sched, &frame_a, 4, 7_000);
        let mut empty_client_cache = KukuTileHistoryCache::new();
        let mut total_decoded_tiles = 0usize;
        for pkt in &pkts_fresh {
            let ext_id = u16::from_le_bytes([pkt[2], pkt[3]]);
            let batch = decode_tile_patch_ext_payload_with_cache(
                ext_id,
                &pkt[8..],
                Some(&mut empty_client_cache),
            )
            .expect("fresh empty client cache must decode 100% after reset_for_activation(0, 0)");
            total_decoded_tiles += batch.patches.len();
        }
        assert_eq!(total_decoded_tiles, (w as usize / 64) * (h as usize / 64));
        assert!(
            sched
                .states
                .iter()
                .all(|st| matches!(st, HostTileState::SharpClean)),
            "all tiles must re-converge to 100% SharpClean for the new client"
        );
    }
}
