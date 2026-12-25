//! Pure-Rust Headless VT/ANSI Screen State Machine (`VtScreenBuffer`, `docs/11` §6.5.2).
//!
//! Solves TUI alternate-screen reconnection garbling (`claude`, `codex`, `htop`, `vim`, `tmux`):
//! - Consumes arbitrary unaligned raw byte chunks (preserving partial 2..4 byte UTF-8 codepoints
//!   and partial CSI/OSC escape sequences across chunk boundaries).
//! - Maintains Primary Screen + `3,000`-line Scrollback Ring + Alternate Screen (`?1049h` / `?47h`),
//!   24-bit TrueColor / 256-color / 16-color SGR attributes, CJK/Emoji wide cells, cursor visibility,
//!   bracketed paste mode (`?2004h`), OSC `0/2` window title, OSC `7` CWD, OSC `52` clipboard, and
//!   `BEL (\x07)` approval alerts.
//! - Serializes a 100% self-contained ANSI reconstruction stream (`serialize_ansi_snapshot`) for
//!   zero-garble re-attachment across devices, plus clean plain-text viewport dumps (`render_plain_text`)
//!   for AI MCP `kuku_terminal_read(mode = "screen_snapshot")`.

use std::collections::VecDeque;

pub const DEFAULT_SCROLLBACK_LIMIT: usize = 3_000;
const MAX_OSC_BUF_LEN: usize = 262_144; // 256 KiB cap for OSC 52 clipboard payloads
const MAX_CSI_PARAMS: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VtColor {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VtStyle {
    pub fg: VtColor,
    pub bg: VtColor,
    pub flags: u8,
}

const STYLE_BOLD: u8 = 0x01;
const STYLE_DIM: u8 = 0x02;
const STYLE_ITALIC: u8 = 0x04;
const STYLE_UNDERLINE: u8 = 0x08;
const STYLE_INVERSE: u8 = 0x10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VtCell {
    pub ch: char,
    pub style: VtStyle,
    /// `0` = continuation trailing cell of a wide CJK/Emoji glyph, `1` = single width, `2` = wide lead cell.
    pub width: u8,
}

impl Default for VtCell {
    fn default() -> Self {
        Self {
            ch: ' ',
            style: VtStyle::default(),
            width: 1,
        }
    }
}

impl VtCell {
    fn blank_with_bg(style: VtStyle) -> Self {
        Self {
            ch: ' ',
            style: VtStyle {
                fg: VtColor::Default,
                bg: style.bg,
                flags: 0,
            },
            width: 1,
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct VtFeedEvents {
    pub bell_triggered: bool,
    pub osc_title: Option<String>,
    pub osc_cwd: Option<String>,
    pub osc_clipboard_b64: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParserState {
    Ground,
    Escape,
    EscapeIntermediate(u8),
    CsiEntry,
    OscString,
    OscEsc,
}

#[derive(Debug, Clone, Copy, Default)]
struct SavedCursor {
    row: u16,
    col: u16,
    style: VtStyle,
}

pub struct VtScreenBuffer {
    cols: u16,
    rows: u16,
    primary_grid: Vec<Vec<VtCell>>,
    alt_grid: Vec<Vec<VtCell>>,
    scrollback: VecDeque<Vec<VtCell>>,
    scrollback_limit: usize,
    in_alt_screen: bool,
    cursor_row: u16,
    cursor_col: u16,
    pending_wrap: bool,
    current_style: VtStyle,
    scroll_top: u16,
    scroll_bottom: u16,
    saved_primary: SavedCursor,
    saved_alt: SavedCursor,
    pub cursor_visible: bool,
    pub bracketed_paste: bool,
    pub app_cursor_keys: bool,
    pub osc_title: String,
    pub osc_cwd: String,
    // Streaming UTF-8 & escape parser state
    utf8_buf: [u8; 4],
    utf8_len: u8,
    utf8_needed: u8,
    state: ParserState,
    csi_private: u8,
    csi_buf: Vec<u8>,
    osc_buf: Vec<u8>,
}

impl VtScreenBuffer {
    pub fn new(cols: u16, rows: u16) -> Self {
        let c = cols.clamp(10, 500);
        let r = rows.clamp(4, 240);
        let make_grid = |w: u16, h: u16| vec![vec![VtCell::default(); w as usize]; h as usize];
        Self {
            cols: c,
            rows: r,
            primary_grid: make_grid(c, r),
            alt_grid: make_grid(c, r),
            scrollback: VecDeque::with_capacity(256),
            scrollback_limit: DEFAULT_SCROLLBACK_LIMIT,
            in_alt_screen: false,
            cursor_row: 0,
            cursor_col: 0,
            pending_wrap: false,
            current_style: VtStyle::default(),
            scroll_top: 0,
            scroll_bottom: r - 1,
            saved_primary: SavedCursor::default(),
            saved_alt: SavedCursor::default(),
            cursor_visible: true,
            bracketed_paste: false,
            app_cursor_keys: false,
            osc_title: String::new(),
            osc_cwd: String::new(),
            utf8_buf: [0; 4],
            utf8_len: 0,
            utf8_needed: 0,
            state: ParserState::Ground,
            csi_private: 0,
            csi_buf: Vec::with_capacity(32),
            osc_buf: Vec::new(),
        }
    }

    pub fn dimensions(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    pub fn is_alt_screen(&self) -> bool {
        self.in_alt_screen
    }

    /// Lowers the retained scrollback cap (e.g. `500` lines for exited tombstones) and frees excess memory.
    pub fn cap_scrollback(&mut self, max_lines: usize) {
        self.scrollback_limit = max_lines;
        if self.scrollback.len() > max_lines {
            let drop_n = self.scrollback.len() - max_lines;
            self.scrollback.drain(..drop_n);
        }
        self.scrollback.shrink_to_fit();
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let new_c = cols.clamp(10, 500);
        let new_r = rows.clamp(4, 240);
        if new_c == self.cols && new_r == self.rows {
            return;
        }
        Self::resize_grid(&mut self.primary_grid, new_c, new_r);
        Self::resize_grid(&mut self.alt_grid, new_c, new_r);
        self.cols = new_c;
        self.rows = new_r;
        self.scroll_top = 0;
        self.scroll_bottom = new_r - 1;
        self.cursor_row = self.cursor_row.min(new_r - 1);
        self.cursor_col = self.cursor_col.min(new_c - 1);
        self.pending_wrap = false;
    }

    fn resize_grid(grid: &mut Vec<Vec<VtCell>>, new_c: u16, new_r: u16) {
        for row in grid.iter_mut() {
            row.resize(new_c as usize, VtCell::default());
        }
        grid.resize_with(new_r as usize, || vec![VtCell::default(); new_c as usize]);
    }

    fn active_grid_mut(&mut self) -> &mut Vec<Vec<VtCell>> {
        if self.in_alt_screen {
            &mut self.alt_grid
        } else {
            &mut self.primary_grid
        }
    }

    fn active_grid(&self) -> &Vec<Vec<VtCell>> {
        if self.in_alt_screen {
            &self.alt_grid
        } else {
            &self.primary_grid
        }
    }

    /// Feeds raw PTY output bytes into the state machine and returns side-channel events (`BEL`, OSC).
    pub fn feed(&mut self, bytes: &[u8]) -> VtFeedEvents {
        let mut events = VtFeedEvents::default();
        for &b in bytes {
            if self.state != ParserState::Ground {
                self.step_escape(b, &mut events);
                continue;
            }
            if self.utf8_needed > 0 {
                if (b & 0xC0) == 0x80 {
                    self.utf8_buf[self.utf8_len as usize] = b;
                    self.utf8_len += 1;
                    if self.utf8_len == self.utf8_needed {
                        let slice = &self.utf8_buf[..self.utf8_len as usize];
                        let ch = std::str::from_utf8(slice)
                            .ok()
                            .and_then(|s| s.chars().next())
                            .unwrap_or('\u{FFFD}');
                        self.utf8_len = 0;
                        self.utf8_needed = 0;
                        self.put_char(ch);
                    }
                    continue;
                } else {
                    // Malformed continuation -> emit replacement and re-process `b`
                    self.utf8_len = 0;
                    self.utf8_needed = 0;
                    self.put_char('\u{FFFD}');
                }
            }

            match b {
                0x1B => {
                    self.state = ParserState::Escape;
                }
                0x07 => {
                    events.bell_triggered = true;
                }
                0x08 => {
                    // BS
                    self.pending_wrap = false;
                    self.cursor_col = self.cursor_col.saturating_sub(1);
                }
                0x09 => {
                    // HT (8-column tab stops)
                    self.pending_wrap = false;
                    let next_tab = ((self.cursor_col / 8) + 1) * 8;
                    self.cursor_col = next_tab.min(self.cols - 1);
                }
                0x0A..=0x0C => {
                    // LF / VT / FF
                    self.pending_wrap = false;
                    self.line_feed();
                }
                0x0D => {
                    // CR
                    self.pending_wrap = false;
                    self.cursor_col = 0;
                }
                0x00..=0x1F | 0x7F => {}
                0x20..=0x7E => {
                    self.put_char(b as char);
                }
                0xC2..=0xDF => {
                    self.utf8_buf[0] = b;
                    self.utf8_len = 1;
                    self.utf8_needed = 2;
                }
                0xE0..=0xEF => {
                    self.utf8_buf[0] = b;
                    self.utf8_len = 1;
                    self.utf8_needed = 3;
                }
                0xF0..=0xF4 => {
                    self.utf8_buf[0] = b;
                    self.utf8_len = 1;
                    self.utf8_needed = 4;
                }
                _ => {
                    self.put_char('\u{FFFD}');
                }
            }
        }
        events
    }

    fn step_escape(&mut self, b: u8, events: &mut VtFeedEvents) {
        match self.state {
            ParserState::Ground => {}
            ParserState::Escape => match b {
                b'[' => {
                    self.csi_private = 0;
                    self.csi_buf.clear();
                    self.state = ParserState::CsiEntry;
                }
                b']' => {
                    self.osc_buf.clear();
                    self.state = ParserState::OscString;
                }
                b'(' | b')' | b'*' | b'+' | b'#' => {
                    self.state = ParserState::EscapeIntermediate(b);
                }
                b'7' => {
                    self.save_cursor();
                    self.state = ParserState::Ground;
                }
                b'8' => {
                    self.restore_cursor();
                    self.state = ParserState::Ground;
                }
                b'M' => {
                    // RI (Reverse Index)
                    self.pending_wrap = false;
                    if self.cursor_row == self.scroll_top {
                        self.scroll_down_region(1);
                    } else {
                        self.cursor_row = self.cursor_row.saturating_sub(1);
                    }
                    self.state = ParserState::Ground;
                }
                b'D' => {
                    self.pending_wrap = false;
                    self.line_feed();
                    self.state = ParserState::Ground;
                }
                b'E' => {
                    self.pending_wrap = false;
                    self.cursor_col = 0;
                    self.line_feed();
                    self.state = ParserState::Ground;
                }
                b'c' => {
                    // RIS full reset
                    let (c, r) = (self.cols, self.rows);
                    *self = Self::new(c, r);
                }
                _ => {
                    self.state = ParserState::Ground;
                }
            },
            ParserState::EscapeIntermediate(_) => {
                self.state = ParserState::Ground;
            }
            ParserState::CsiEntry => {
                if b == 0x1B {
                    self.state = ParserState::Escape;
                    return;
                }
                if self.csi_buf.is_empty() && matches!(b, b'?' | b'>' | b'=' | b'<') {
                    self.csi_private = b;
                    return;
                }
                if (0x20..=0x3F).contains(&b) {
                    if self.csi_buf.len() < 128 {
                        self.csi_buf.push(b);
                    }
                    return;
                }
                if (0x40..=0x7E).contains(&b) {
                    self.dispatch_csi(b);
                }
                self.state = ParserState::Ground;
            }
            ParserState::OscString => match b {
                0x07 => {
                    self.finish_osc(events);
                    self.state = ParserState::Ground;
                }
                0x1B => {
                    self.state = ParserState::OscEsc;
                }
                _ => {
                    if self.osc_buf.len() < MAX_OSC_BUF_LEN {
                        self.osc_buf.push(b);
                    }
                }
            },
            ParserState::OscEsc => {
                if b == b'\\' {
                    self.finish_osc(events);
                    self.state = ParserState::Ground;
                } else {
                    self.osc_buf.clear();
                    self.state = ParserState::Escape;
                    self.step_escape(b, events);
                }
            }
        }
    }

    fn finish_osc(&mut self, events: &mut VtFeedEvents) {
        let Ok(raw) = std::str::from_utf8(&self.osc_buf) else {
            self.osc_buf.clear();
            return;
        };
        if let Some((code, rest)) = raw.split_once(';') {
            match code.trim() {
                "0" | "2" => {
                    let clean: String = rest.chars().filter(|c| !c.is_control()).take(160).collect();
                    self.osc_title = clean.clone();
                    events.osc_title = Some(clean);
                }
                "7" => {
                    let path = if let Some(after_scheme) = rest.strip_prefix("file://") {
                        after_scheme
                            .find('/')
                            .map(|idx| &after_scheme[idx..])
                            .unwrap_or(rest)
                    } else {
                        rest
                    };
                    let clean: String = path.chars().filter(|c| !c.is_control()).take(512).collect();
                    if !clean.is_empty() {
                        self.osc_cwd = clean.clone();
                        events.osc_cwd = Some(clean);
                    }
                }
                "52" => {
                    if let Some((_sel, b64)) = rest.split_once(';') {
                        let trimmed = b64.trim();
                        if !trimmed.is_empty() && trimmed != "?" && trimmed.len() <= MAX_OSC_BUF_LEN {
                            events.osc_clipboard_b64 = Some(trimmed.to_owned());
                        }
                    }
                }
                _ => {}
            }
        }
        self.osc_buf.clear();
    }

    fn parse_csi_params(&self) -> Vec<u16> {
        if self.csi_buf.is_empty() {
            return Vec::new();
        }
        let s = String::from_utf8_lossy(&self.csi_buf);
        let mut out = Vec::with_capacity(8);
        for part in s.split([';', ':']).take(MAX_CSI_PARAMS) {
            let trimmed = part.trim_matches(|c: char| !c.is_ascii_digit());
            let val = if trimmed.is_empty() {
                0
            } else {
                trimmed.parse::<u32>().unwrap_or(0).min(65535) as u16
            };
            out.push(val);
        }
        out
    }

    fn dispatch_csi(&mut self, final_byte: u8) {
        let params = self.parse_csi_params();
        let p0 = |def: u16| params.first().copied().filter(|&v| v > 0).unwrap_or(def);
        let p0_zero = || params.first().copied().unwrap_or(0);

        if self.csi_private == b'?' {
            let set = final_byte == b'h';
            if set || final_byte == b'l' {
                for &mode in &params {
                    match mode {
                        25 => self.cursor_visible = set,
                        1 => self.app_cursor_keys = set,
                        2004 => self.bracketed_paste = set,
                        47 | 1047 | 1049 => {
                            if set && !self.in_alt_screen {
                                if mode == 1049 {
                                    self.save_cursor();
                                }
                                self.in_alt_screen = true;
                                for row in &mut self.alt_grid {
                                    row.fill(VtCell::default());
                                }
                                self.cursor_row = 0;
                                self.cursor_col = 0;
                                self.pending_wrap = false;
                            } else if !set && self.in_alt_screen {
                                self.in_alt_screen = false;
                                self.pending_wrap = false;
                                if mode == 1049 {
                                    self.restore_cursor();
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            return;
        }
        if self.csi_private != 0 {
            return;
        }

        match final_byte {
            b'A' => {
                self.pending_wrap = false;
                let n = p0(1);
                let floor = if self.cursor_row >= self.scroll_top {
                    self.scroll_top
                } else {
                    0
                };
                self.cursor_row = self.cursor_row.saturating_sub(n).max(floor);
            }
            b'B' => {
                self.pending_wrap = false;
                let n = p0(1);
                let ceil = if self.cursor_row <= self.scroll_bottom {
                    self.scroll_bottom
                } else {
                    self.rows - 1
                };
                self.cursor_row = (self.cursor_row + n).min(ceil);
            }
            b'C' => {
                self.pending_wrap = false;
                self.cursor_col = (self.cursor_col + p0(1)).min(self.cols - 1);
            }
            b'D' => {
                self.pending_wrap = false;
                self.cursor_col = self.cursor_col.saturating_sub(p0(1));
            }
            b'E' => {
                self.pending_wrap = false;
                self.cursor_col = 0;
                self.cursor_row = (self.cursor_row + p0(1)).min(self.rows - 1);
            }
            b'F' => {
                self.pending_wrap = false;
                self.cursor_col = 0;
                self.cursor_row = self.cursor_row.saturating_sub(p0(1));
            }
            b'G' | b'`' => {
                self.pending_wrap = false;
                self.cursor_col = p0(1).saturating_sub(1).min(self.cols - 1);
            }
            b'd' => {
                self.pending_wrap = false;
                self.cursor_row = p0(1).saturating_sub(1).min(self.rows - 1);
            }
            b'H' | b'f' => {
                self.pending_wrap = false;
                let r = p0(1).saturating_sub(1).min(self.rows - 1);
                let c = params
                    .get(1)
                    .copied()
                    .filter(|&v| v > 0)
                    .unwrap_or(1)
                    .saturating_sub(1)
                    .min(self.cols - 1);
                self.cursor_row = r;
                self.cursor_col = c;
            }
            b'J' => {
                self.pending_wrap = false;
                let blank = VtCell::blank_with_bg(self.current_style);
                let r = self.cursor_row as usize;
                let c = self.cursor_col as usize;
                let rows = self.rows as usize;
                let cols = self.cols as usize;
                let mode = p0_zero();
                let grid = self.active_grid_mut();
                match mode {
                    0 => {
                        grid[r][c..cols].fill(blank);
                        for row in grid.iter_mut().take(rows).skip(r + 1) {
                            row.fill(blank);
                        }
                    }
                    1 => {
                        for row in grid.iter_mut().take(r) {
                            row.fill(blank);
                        }
                        let end = c.min(cols - 1);
                        grid[r][..=end].fill(blank);
                    }
                    2 | 3 => {
                        for row in grid.iter_mut() {
                            row.fill(blank);
                        }
                        if mode == 3 && !self.in_alt_screen {
                            self.scrollback.clear();
                        }
                    }
                    _ => {}
                }
            }
            b'K' => {
                self.pending_wrap = false;
                let blank = VtCell::blank_with_bg(self.current_style);
                let r = self.cursor_row as usize;
                let c = self.cursor_col as usize;
                let cols = self.cols as usize;
                let mode = p0_zero();
                let row = &mut self.active_grid_mut()[r];
                match mode {
                    0 => {
                        for cell in row.iter_mut().take(cols).skip(c) {
                            *cell = blank;
                        }
                    }
                    1 => {
                        for cell in row.iter_mut().take((c + 1).min(cols)) {
                            *cell = blank;
                        }
                    }
                    2 => row.fill(blank),
                    _ => {}
                }
            }
            b'X' => {
                let blank = VtCell::blank_with_bg(self.current_style);
                let n = p0(1) as usize;
                let r = self.cursor_row as usize;
                let c = self.cursor_col as usize;
                let end = (c + n).min(self.cols as usize);
                let row = &mut self.active_grid_mut()[r];
                for cell in row.iter_mut().take(end).skip(c) {
                    *cell = blank;
                }
            }
            b'L' => {
                if self.cursor_row >= self.scroll_top && self.cursor_row <= self.scroll_bottom {
                    let n = p0(1);
                    let blank = VtCell::blank_with_bg(self.current_style);
                    let top = self.cursor_row as usize;
                    let bot = self.scroll_bottom as usize;
                    let cols = self.cols as usize;
                    let grid = self.active_grid_mut();
                    for _ in 0..n {
                        if bot >= top {
                            grid.remove(bot);
                            grid.insert(top, vec![blank; cols]);
                        }
                    }
                }
            }
            b'M' => {
                if self.cursor_row >= self.scroll_top && self.cursor_row <= self.scroll_bottom {
                    let n = p0(1);
                    let blank = VtCell::blank_with_bg(self.current_style);
                    let top = self.cursor_row as usize;
                    let bot = self.scroll_bottom as usize;
                    let cols = self.cols as usize;
                    let grid = self.active_grid_mut();
                    for _ in 0..n {
                        if bot >= top {
                            grid.remove(top);
                            grid.insert(bot, vec![blank; cols]);
                        }
                    }
                }
            }
            b'@' => {
                let n = p0(1) as usize;
                let blank = VtCell::blank_with_bg(self.current_style);
                let r = self.cursor_row as usize;
                let c = self.cursor_col as usize;
                let cols = self.cols as usize;
                let row = &mut self.active_grid_mut()[r];
                for _ in 0..n.min(cols - c) {
                    row.pop();
                    row.insert(c, blank);
                }
            }
            b'P' => {
                let n = p0(1) as usize;
                let blank = VtCell::blank_with_bg(self.current_style);
                let r = self.cursor_row as usize;
                let c = self.cursor_col as usize;
                let cols = self.cols as usize;
                let row = &mut self.active_grid_mut()[r];
                for _ in 0..n.min(cols - c) {
                    row.remove(c);
                    row.push(blank);
                }
            }
            b'S' => self.scroll_up_region(p0(1), false),
            b'T' => self.scroll_down_region(p0(1)),
            b'r' => {
                let top = p0(1).saturating_sub(1).min(self.rows - 1);
                let bot = params
                    .get(1)
                    .copied()
                    .filter(|&v| v > 0)
                    .unwrap_or(self.rows)
                    .saturating_sub(1)
                    .min(self.rows - 1);
                if top < bot {
                    self.scroll_top = top;
                    self.scroll_bottom = bot;
                } else {
                    self.scroll_top = 0;
                    self.scroll_bottom = self.rows - 1;
                }
                self.cursor_row = 0;
                self.cursor_col = 0;
                self.pending_wrap = false;
            }
            b's' => self.save_cursor(),
            b'u' => self.restore_cursor(),
            b'm' => self.apply_sgr(&params),
            _ => {}
        }
    }

    fn apply_sgr(&mut self, params: &[u16]) {
        if params.is_empty() {
            self.current_style = VtStyle::default();
            return;
        }
        let mut i = 0;
        while i < params.len() {
            match params[i] {
                0 => self.current_style = VtStyle::default(),
                1 => self.current_style.flags |= STYLE_BOLD,
                2 => self.current_style.flags |= STYLE_DIM,
                3 => self.current_style.flags |= STYLE_ITALIC,
                4 => self.current_style.flags |= STYLE_UNDERLINE,
                7 => self.current_style.flags |= STYLE_INVERSE,
                22 => self.current_style.flags &= !(STYLE_BOLD | STYLE_DIM),
                23 => self.current_style.flags &= !STYLE_ITALIC,
                24 => self.current_style.flags &= !STYLE_UNDERLINE,
                27 => self.current_style.flags &= !STYLE_INVERSE,
                c @ 30..=37 => self.current_style.fg = VtColor::Indexed((c - 30) as u8),
                39 => self.current_style.fg = VtColor::Default,
                c @ 40..=47 => self.current_style.bg = VtColor::Indexed((c - 40) as u8),
                49 => self.current_style.bg = VtColor::Default,
                c @ 90..=97 => self.current_style.fg = VtColor::Indexed((c - 90 + 8) as u8),
                c @ 100..=107 => self.current_style.bg = VtColor::Indexed((c - 100 + 8) as u8),
                38 | 48 => {
                    let is_fg = params[i] == 38;
                    if i + 2 < params.len() && params[i + 1] == 5 {
                        let color = VtColor::Indexed(params[i + 2].min(255) as u8);
                        if is_fg {
                            self.current_style.fg = color;
                        } else {
                            self.current_style.bg = color;
                        }
                        i += 3;
                        continue;
                    } else if i + 4 < params.len() && params[i + 1] == 2 {
                        let color = VtColor::Rgb(
                            params[i + 2].min(255) as u8,
                            params[i + 3].min(255) as u8,
                            params[i + 4].min(255) as u8,
                        );
                        if is_fg {
                            self.current_style.fg = color;
                        } else {
                            self.current_style.bg = color;
                        }
                        i += 5;
                        continue;
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn save_cursor(&mut self) {
        let saved = SavedCursor {
            row: self.cursor_row,
            col: self.cursor_col,
            style: self.current_style,
        };
        if self.in_alt_screen {
            self.saved_alt = saved;
        } else {
            self.saved_primary = saved;
        }
    }

    fn restore_cursor(&mut self) {
        let saved = if self.in_alt_screen {
            self.saved_alt
        } else {
            self.saved_primary
        };
        self.cursor_row = saved.row.min(self.rows - 1);
        self.cursor_col = saved.col.min(self.cols - 1);
        self.current_style = saved.style;
        self.pending_wrap = false;
    }

    fn line_feed(&mut self) {
        if self.cursor_row == self.scroll_bottom {
            self.scroll_up_region(1, true);
        } else if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        }
    }

    fn scroll_up_region(&mut self, lines: u16, record_scrollback: bool) {
        let top = self.scroll_top as usize;
        let bot = self.scroll_bottom as usize;
        let cols = self.cols as usize;
        let blank = VtCell::blank_with_bg(self.current_style);
        for _ in 0..lines {
            if top > bot {
                break;
            }
            if !self.in_alt_screen && top == 0 && record_scrollback {
                let evicted = self.primary_grid.remove(0);
                if self.scrollback.len() >= self.scrollback_limit {
                    self.scrollback.pop_front();
                }
                self.scrollback.push_back(evicted);
                self.primary_grid.insert(bot, vec![blank; cols]);
            } else {
                let grid = self.active_grid_mut();
                grid.remove(top);
                grid.insert(bot, vec![blank; cols]);
            }
        }
    }

    fn scroll_down_region(&mut self, lines: u16) {
        let top = self.scroll_top as usize;
        let bot = self.scroll_bottom as usize;
        let cols = self.cols as usize;
        let blank = VtCell::blank_with_bg(self.current_style);
        let grid = self.active_grid_mut();
        for _ in 0..lines {
            if top > bot {
                break;
            }
            grid.remove(bot);
            grid.insert(top, vec![blank; cols]);
        }
    }

    fn put_char(&mut self, ch: char) {
        let width = char_cell_width(ch);
        if width == 0 {
            return;
        }
        if self.pending_wrap || (width == 2 && self.cursor_col + 1 >= self.cols) {
            if self.pending_wrap {
                self.pending_wrap = false;
            } else {
                let r = self.cursor_row as usize;
                let c = self.cursor_col as usize;
                self.active_grid_mut()[r][c] = VtCell::default();
            }
            self.cursor_col = 0;
            self.line_feed();
        }

        let r = self.cursor_row as usize;
        let c = self.cursor_col as usize;
        let style = self.current_style;
        let cols = self.cols as usize;
        let grid = self.active_grid_mut();

        // Clear broken wide glyph halves if overwriting middle of an existing wide character
        if grid[r][c].width == 0 && c > 0 {
            grid[r][c - 1] = VtCell::default();
        }
        if grid[r][c].width == 2 && c + 1 < cols {
            grid[r][c + 1] = VtCell::default();
        }

        grid[r][c] = VtCell { ch, style, width };
        if width == 2 && c + 1 < cols {
            if grid[r][c + 1].width == 2 && c + 2 < cols {
                grid[r][c + 2] = VtCell::default();
            }
            grid[r][c + 1] = VtCell {
                ch: ' ',
                style,
                width: 0,
            };
            if c + 2 >= cols {
                self.cursor_col = (cols - 1) as u16;
                self.pending_wrap = true;
            } else {
                self.cursor_col += 2;
            }
        } else if c + 1 >= cols {
            self.pending_wrap = true;
        } else {
            self.cursor_col += 1;
        }
    }

    /// Serializes a self-contained ANSI reconstruction stream restoring scrollback, terminal modes,
    /// 24-bit / 256-color screen cells, and exact cursor position (`docs/11` §6.5.2 `vt_snapshot`).
    pub fn serialize_ansi_snapshot(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity((self.cols as usize) * (self.rows as usize) * 3 + 512);
        out.extend_from_slice(b"\x1b[0m\x1b[?25l");

        if !self.in_alt_screen && !self.scrollback.is_empty() {
            out.extend_from_slice(b"\x1b[2J\x1b[H");
            let mut prev_style = VtStyle::default();
            let take_from = self.scrollback.len().saturating_sub(400);
            for line in self.scrollback.iter().skip(take_from) {
                Self::emit_row_ansi(line, &mut prev_style, &mut out, true);
                out.extend_from_slice(b"\r\n");
            }
            out.extend_from_slice(b"\x1b[0m");
            for _ in 0..self.rows.saturating_sub(1) {
                out.extend_from_slice(b"\n");
            }
        }

        if self.in_alt_screen {
            out.extend_from_slice(b"\x1b[?1049h");
        } else {
            out.extend_from_slice(b"\x1b[?1049l");
        }
        out.extend_from_slice(if self.bracketed_paste {
            b"\x1b[?2004h"
        } else {
            b"\x1b[?2004l"
        });
        out.extend_from_slice(if self.app_cursor_keys {
            b"\x1b[?1h"
        } else {
            b"\x1b[?1l"
        });
        if !self.osc_title.is_empty() {
            out.extend_from_slice(b"\x1b]0;");
            out.extend_from_slice(self.osc_title.as_bytes());
            out.push(0x07);
        }

        let grid = self.active_grid();
        for (r_idx, row) in grid.iter().enumerate() {
            out.extend_from_slice(format!("\x1b[{};1H\x1b[0m\x1b[2K", r_idx + 1).as_bytes());
            let mut prev_style = VtStyle::default();
            Self::emit_row_ansi(row, &mut prev_style, &mut out, true);
        }

        out.extend_from_slice(b"\x1b[0m");
        emit_style_diff(&VtStyle::default(), &self.current_style, &mut out);
        out.extend_from_slice(
            format!(
                "\x1b[{};{}H",
                self.cursor_row.saturating_add(1),
                self.cursor_col.saturating_add(1)
            )
            .as_bytes(),
        );
        if self.cursor_visible {
            out.extend_from_slice(b"\x1b[?25h");
        }
        out
    }

    fn emit_row_ansi(row: &[VtCell], prev_style: &mut VtStyle, out: &mut Vec<u8>, trim_blank: bool) {
        let end = if trim_blank {
            row.iter()
                .rposition(|c| c.ch != ' ' || c.style != VtStyle::default())
                .map(|idx| idx + 1)
                .unwrap_or(0)
        } else {
            row.len()
        };
        let mut char_buf = [0u8; 4];
        for cell in row.iter().take(end) {
            if cell.width == 0 {
                continue;
            }
            if cell.style != *prev_style {
                emit_style_diff(prev_style, &cell.style, out);
                *prev_style = cell.style;
            }
            let encoded = cell.ch.encode_utf8(&mut char_buf);
            out.extend_from_slice(encoded.as_bytes());
        }
    }

    /// Renders a clean plain-text view of the screen (plus optional recent scrollback lines)
    /// for AI MCP `kuku_terminal_read(mode = "screen_snapshot")`.
    pub fn render_plain_text(&self, include_scrollback_lines: usize) -> String {
        let mut lines = Vec::new();
        if !self.in_alt_screen && include_scrollback_lines > 0 {
            let skip = self.scrollback.len().saturating_sub(include_scrollback_lines);
            for row in self.scrollback.iter().skip(skip) {
                lines.push(Self::row_to_plain_line(row));
            }
        }
        for row in self.active_grid() {
            lines.push(Self::row_to_plain_line(row));
        }
        while lines.last().is_some_and(|l| l.is_empty()) && lines.len() > 1 {
            lines.pop();
        }
        lines.join("\n")
    }

    fn row_to_plain_line(row: &[VtCell]) -> String {
        let mut s = String::with_capacity(row.len());
        for cell in row {
            if cell.width == 0 {
                continue;
            }
            s.push(cell.ch);
        }
        s.trim_end_matches(' ').to_owned()
    }
}

fn push_sgr_param(buf: &mut Vec<u8>, first: &mut bool, param: &str) {
    if *first {
        *first = false;
    } else {
        buf.push(b';');
    }
    buf.extend_from_slice(param.as_bytes());
}

fn push_sgr_color(buf: &mut Vec<u8>, first: &mut bool, is_fg: bool, color: VtColor) {
    use std::io::Write;
    let base = if is_fg { 30 } else { 40 };
    let hi_base = if is_fg { 90 } else { 100 };
    let ext = if is_fg { 38 } else { 48 };
    if *first {
        *first = false;
    } else {
        buf.push(b';');
    }
    match color {
        VtColor::Default => {
            let _ = write!(buf, "{}", if is_fg { 39 } else { 49 });
        }
        VtColor::Indexed(idx @ 0..=7) => {
            let _ = write!(buf, "{}", base + idx);
        }
        VtColor::Indexed(idx @ 8..=15) => {
            let _ = write!(buf, "{}", hi_base + idx - 8);
        }
        VtColor::Indexed(idx) => {
            let _ = write!(buf, "{ext};5;{idx}");
        }
        VtColor::Rgb(r, g, b) => {
            let _ = write!(buf, "{ext};2;{r};{g};{b}");
        }
    }
}

fn emit_style_diff(prev: &VtStyle, next: &VtStyle, out: &mut Vec<u8>) {
    if prev == next {
        return;
    }
    if *next == VtStyle::default() {
        out.extend_from_slice(b"\x1b[0m");
        return;
    }

    // Build delta SGR against `prev` (only changed attributes/colors).
    let mut delta = Vec::with_capacity(32);
    delta.extend_from_slice(b"\x1b[");
    let mut first = true;

    let turned_off = prev.flags & !next.flags;
    let turned_on = next.flags & !prev.flags;
    if (turned_off & (STYLE_BOLD | STYLE_DIM)) != 0 {
        push_sgr_param(&mut delta, &mut first, "22");
        if (next.flags & STYLE_BOLD) != 0 {
            push_sgr_param(&mut delta, &mut first, "1");
        }
        if (next.flags & STYLE_DIM) != 0 {
            push_sgr_param(&mut delta, &mut first, "2");
        }
    } else {
        if (turned_on & STYLE_BOLD) != 0 {
            push_sgr_param(&mut delta, &mut first, "1");
        }
        if (turned_on & STYLE_DIM) != 0 {
            push_sgr_param(&mut delta, &mut first, "2");
        }
    }
    if (turned_off & STYLE_ITALIC) != 0 {
        push_sgr_param(&mut delta, &mut first, "23");
    } else if (turned_on & STYLE_ITALIC) != 0 {
        push_sgr_param(&mut delta, &mut first, "3");
    }
    if (turned_off & STYLE_UNDERLINE) != 0 {
        push_sgr_param(&mut delta, &mut first, "24");
    } else if (turned_on & STYLE_UNDERLINE) != 0 {
        push_sgr_param(&mut delta, &mut first, "4");
    }
    if (turned_off & STYLE_INVERSE) != 0 {
        push_sgr_param(&mut delta, &mut first, "27");
    } else if (turned_on & STYLE_INVERSE) != 0 {
        push_sgr_param(&mut delta, &mut first, "7");
    }
    if prev.fg != next.fg {
        push_sgr_color(&mut delta, &mut first, true, next.fg);
    }
    if prev.bg != next.bg {
        push_sgr_color(&mut delta, &mut first, false, next.bg);
    }
    delta.push(b'm');

    // Build full reset `\x1b[0;...m` only if `prev` wasn't default, and pick the shorter wire form.
    if *prev == VtStyle::default() {
        out.extend_from_slice(&delta);
        return;
    }

    let mut full = Vec::with_capacity(32);
    full.extend_from_slice(b"\x1b[0");
    let mut ff = false;
    if (next.flags & STYLE_BOLD) != 0 {
        push_sgr_param(&mut full, &mut ff, "1");
    }
    if (next.flags & STYLE_DIM) != 0 {
        push_sgr_param(&mut full, &mut ff, "2");
    }
    if (next.flags & STYLE_ITALIC) != 0 {
        push_sgr_param(&mut full, &mut ff, "3");
    }
    if (next.flags & STYLE_UNDERLINE) != 0 {
        push_sgr_param(&mut full, &mut ff, "4");
    }
    if (next.flags & STYLE_INVERSE) != 0 {
        push_sgr_param(&mut full, &mut ff, "7");
    }
    if next.fg != VtColor::Default {
        push_sgr_color(&mut full, &mut ff, true, next.fg);
    }
    if next.bg != VtColor::Default {
        push_sgr_color(&mut full, &mut ff, false, next.bg);
    }
    full.push(b'm');

    if delta.len() <= full.len() {
        out.extend_from_slice(&delta);
    } else {
        out.extend_from_slice(&full);
    }
}

/// Fast East-Asian Wide / Fullwidth & Emoji cell width classifier (`0`, `1`, or `2`).
pub fn char_cell_width(ch: char) -> u8 {
    let cp = ch as u32;
    if cp < 0x20 || (0x7F..0xA0).contains(&cp) {
        return 0;
    }
    // Combining marks & zero-width joiners/selectors
    if (0x0300..=0x036F).contains(&cp)
        || (0x200B..=0x200F).contains(&cp)
        || (0xFE00..=0xFE0F).contains(&cp)
    {
        return 0;
    }
    if (0x1100..=0x115F).contains(&cp)
        || (0x2E80..=0x303E).contains(&cp)
        || (0x3040..=0x33BF).contains(&cp)
        || (0x3400..=0x4DBF).contains(&cp)
        || (0x4E00..=0xA4CF).contains(&cp)
        || (0xAC00..=0xD7A3).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
        || (0xFE10..=0xFE6F).contains(&cp)
        || (0xFF01..=0xFF60).contains(&cp)
        || (0xFFE0..=0xFFE6).contains(&cp)
        || (0x1F300..=0x1FAFF).contains(&cp)
        || (0x20000..=0x2FFFD).contains(&cp)
    {
        return 2;
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_split_utf8_cjk_alt_screen_truecolor_and_reconstructs_snapshot() {
        let mut vt = VtScreenBuffer::new(40, 10);
        // Feed split 3-byte UTF-8 Chinese characters ("远程终端") byte-by-byte
        let text = "Primary line 1\r\n远程终端 OK";
        for &b in text.as_bytes() {
            vt.feed(&[b]);
        }
        assert!(vt.render_plain_text(0).contains("远程终端 OK"));

        // Enter alternate screen (?1049h), enable bracketed paste (?2004h), set OSC title + TrueColor box
        let ev = vt.feed(
            "\x1b]0;Claude Code - ~/kukuvm\x07\x1b[?1049h\x1b[?2004h\x1b[2;4H\x1b[1;38;2;59;130;246m╭─ Claude TUI ─╮\x07"
                .as_bytes(),
        );
        assert!(ev.bell_triggered);
        assert_eq!(ev.osc_title.as_deref(), Some("Claude Code - ~/kukuvm"));
        assert!(vt.is_alt_screen());
        assert!(vt.bracketed_paste);

        // Reconstruct into a brand-new blank client terminal (simulating cross-device phone attach!)
        let snapshot = vt.serialize_ansi_snapshot();
        let mut client_vt = VtScreenBuffer::new(40, 10);
        client_vt.feed(&snapshot);

        assert!(client_vt.is_alt_screen());
        assert!(client_vt.bracketed_paste);
        assert_eq!(client_vt.osc_title, "Claude Code - ~/kukuvm");
        assert_eq!(client_vt.render_plain_text(0), vt.render_plain_text(0));
        assert!(client_vt.render_plain_text(0).contains("╭─ Claude TUI ─╮"));

        // Leave alternate screen -> primary screen content must still be intact!
        vt.feed(b"\x1b[?1049l");
        assert!(!vt.is_alt_screen());
        assert!(vt.render_plain_text(0).contains("远程终端 OK"));
    }

    #[test]
    fn delta_sgr_emits_minimal_codes_and_preserves_roundtrip_styles() {
        let fg_rgb = VtColor::Rgb(200, 120, 40);
        let bg_rgb = VtColor::Rgb(16, 24, 32);
        let s1 = VtStyle {
            fg: fg_rgb,
            bg: bg_rgb,
            flags: STYLE_BOLD | STYLE_ITALIC,
        };
        let s2 = VtStyle {
            fg: fg_rgb,
            bg: bg_rgb,
            flags: STYLE_BOLD | STYLE_UNDERLINE,
        };
        let mut diff = Vec::new();
        emit_style_diff(&s1, &s2, &mut diff);
        let diff_str = String::from_utf8(diff).unwrap();
        assert_eq!(diff_str, "\x1b[23;4m", "delta-SGR must not emit full reset or unchanged RGB colors");

        // Clearing bold while keeping dim must emit 22;2 so dim survives.
        let s3 = VtStyle {
            fg: fg_rgb,
            bg: bg_rgb,
            flags: STYLE_BOLD | STYLE_DIM,
        };
        let s4 = VtStyle {
            fg: fg_rgb,
            bg: bg_rgb,
            flags: STYLE_DIM,
        };
        let mut diff_bd = Vec::new();
        emit_style_diff(&s3, &s4, &mut diff_bd);
        assert_eq!(String::from_utf8(diff_bd).unwrap(), "\x1b[22;2m");

        // Full round-trip visual cell parity across style transitions.
        let mut vt = VtScreenBuffer::new(30, 6);
        vt.feed(
            b"\x1b[1;3;38;2;200;120;40;48;2;16;24;32mAB\x1b[23;4mCD\x1b[22;2mEF\x1b[39mGH\x1b[0mIJ",
        );
        let snap = vt.serialize_ansi_snapshot();
        let mut rt = VtScreenBuffer::new(30, 6);
        rt.feed(&snap);
        assert_eq!(rt.active_grid()[0], vt.active_grid()[0]);
    }
}
