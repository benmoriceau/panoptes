//! Minimal VT100/ANSI screen buffer model for end-to-end TUI tests.
//!
//! Tracks a fixed-size character grid, cursor position and visibility, and alternate-screen
//! transitions so tests can assert on what `panoptes` actually renders to a pseudo-terminal.

use ratatui::buffer::CellWidth;

/// Default terminal width used by TUI end-to-end tests.
pub const DEFAULT_COLS: usize = 160;
/// Default terminal height used by TUI end-to-end tests.
pub const DEFAULT_ROWS: usize = 48;

/// Trailing cell marker for a double-width character; omitted when rendering lines to text.
const WIDE_CONTINUATION: char = '\0';

/// Fixed-size VT100/ANSI terminal screen buffer.
#[derive(Debug, Clone)]
pub struct Screen {
    cols: usize,
    rows: usize,
    grid: Vec<Vec<char>>,
    row: usize,
    col: usize,
    alt_screen: bool,
    entered_alt_screen: bool,
    /// The normal screen and its cursor position, while the alternate screen is shown.
    normal: Option<(Vec<Vec<char>>, usize, usize)>,
    cursor_visible: bool,
    state: ParseState,
    utf8_buf: Vec<u8>,
}

#[derive(Debug, Clone)]
enum ParseState {
    Ground,
    Escape,
    Charset,
    Csi { params: String },
    Osc { saw_esc: bool },
    Dcs { saw_esc: bool },
}

impl Screen {
    /// Creates a blank screen of `cols` × `rows` cells.
    pub fn new(cols: usize, rows: usize) -> Self {
        Self {
            cols,
            rows,
            grid: vec![vec![' '; cols]; rows],
            row: 0,
            col: 0,
            alt_screen: false,
            entered_alt_screen: false,
            normal: None,
            cursor_visible: true,
            state: ParseState::Ground,
            utf8_buf: Vec::with_capacity(4),
        }
    }

    /// Whether the terminal is currently in the alternate screen buffer.
    pub fn in_alt_screen(&self) -> bool {
        self.alt_screen
    }

    /// Whether the alternate screen buffer was ever entered during this session.
    pub fn entered_alt_screen(&self) -> bool {
        self.entered_alt_screen
    }

    /// Whether the terminal currently shows its cursor.
    pub fn cursor_visible(&self) -> bool {
        self.cursor_visible
    }

    /// Feeds raw bytes from the PTY master into the terminal state machine.
    pub fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.feed_byte(byte);
        }
    }

    /// Renders the screen as newline-separated lines with trailing spaces trimmed.
    pub fn text(&self) -> String {
        self.grid
            .iter()
            .map(|row| {
                let line: String = row
                    .iter()
                    .copied()
                    .filter(|&c| c != WIDE_CONTINUATION)
                    .collect();
                line.trim_end().to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Whether the rendered screen currently contains `needle`.
    pub fn contains(&self, needle: &str) -> bool {
        self.text().contains(needle)
    }

    fn clear_all(&mut self) {
        for row in &mut self.grid {
            row.fill(' ');
        }
    }

    fn feed_byte(&mut self, byte: u8) {
        // If we are mid-way through a multi-byte UTF-8 sequence in Ground state, keep collecting.
        if matches!(self.state, ParseState::Ground) && !self.utf8_buf.is_empty() {
            if (byte & 0xC0) == 0x80 {
                self.utf8_buf.push(byte);
                if let Ok(s) = std::str::from_utf8(&self.utf8_buf) {
                    let ch = s.chars().next();
                    self.utf8_buf.clear();
                    if let Some(ch) = ch {
                        self.put_char(ch);
                    }
                } else if self.utf8_buf.len() >= 4 {
                    self.utf8_buf.clear();
                }
                return;
            }
            // Unexpected non-continuation byte: drop incomplete sequence and handle normally.
            self.utf8_buf.clear();
        }

        let state = std::mem::replace(&mut self.state, ParseState::Ground);
        match state {
            ParseState::Ground => self.handle_ground(byte),
            ParseState::Escape => self.handle_escape(byte),
            ParseState::Charset => {
                // Consume the single charset designator byte and return to Ground.
            }
            ParseState::Csi { mut params } => {
                if (0x20..=0x3F).contains(&byte) {
                    if params.len() < 64 {
                        params.push(byte as char);
                    }
                    self.state = ParseState::Csi { params };
                } else if (0x40..=0x7E).contains(&byte) {
                    self.dispatch_csi(&params, byte as char);
                } else if byte == 0x1B {
                    self.state = ParseState::Escape;
                }
            }
            ParseState::Osc { saw_esc } => {
                if byte == 0x07 || (saw_esc && byte == b'\\') {
                    // Terminated OSC.
                } else {
                    self.state = ParseState::Osc {
                        saw_esc: byte == 0x1B,
                    };
                }
            }
            ParseState::Dcs { saw_esc } => {
                if saw_esc && byte == b'\\' {
                    // Terminated DCS.
                } else {
                    self.state = ParseState::Dcs {
                        saw_esc: byte == 0x1B,
                    };
                }
            }
        }
    }

    fn handle_ground(&mut self, byte: u8) {
        match byte {
            0x1B => self.state = ParseState::Escape,
            b'\r' => self.col = 0,
            b'\n' => {
                if self.row + 1 < self.rows {
                    self.row += 1;
                }
            }
            0x08 => self.col = self.col.saturating_sub(1),
            b'\t' => {
                let next = ((self.col / 8) + 1) * 8;
                self.col = next.min(self.cols.saturating_sub(1));
            }
            0x00..=0x1F | 0x7F => {}
            0x20..=0x7E => self.put_char(byte as char),
            _ => {
                // Lead byte of a multi-byte UTF-8 sequence.
                self.utf8_buf.clear();
                self.utf8_buf.push(byte);
            }
        }
    }

    fn handle_escape(&mut self, byte: u8) {
        match byte {
            b'[' => {
                self.state = ParseState::Csi {
                    params: String::new(),
                };
            }
            b']' => self.state = ParseState::Osc { saw_esc: false },
            b'P' => self.state = ParseState::Dcs { saw_esc: false },
            b'(' | b')' | b'*' | b'+' => self.state = ParseState::Charset,
            _ => {}
        }
    }

    fn put_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        let width = usize::from(ch.encode_utf8(&mut [0; 4]).cell_width());
        if width == 0 {
            return;
        }
        if self.row >= self.rows || self.col >= self.cols {
            return;
        }
        // If overwriting the continuation half of an existing wide char, blank its lead cell.
        if self.grid[self.row][self.col] == WIDE_CONTINUATION && self.col > 0 {
            self.grid[self.row][self.col - 1] = ' ';
        }
        self.grid[self.row][self.col] = ch;
        if width == 2 && self.col + 1 < self.cols {
            self.grid[self.row][self.col + 1] = WIDE_CONTINUATION;
        }
        self.col = (self.col + width).min(self.cols);
    }

    fn dispatch_csi(&mut self, params: &str, final_byte: char) {
        if let Some(private) = params.strip_prefix('?') {
            match final_byte {
                'h' | 'l' => {
                    let enable = final_byte == 'h';
                    for code in private.split(';') {
                        if code == "25" {
                            self.cursor_visible = enable;
                        }
                        if matches!(code, "1049" | "1047" | "47") {
                            if enable {
                                if !self.alt_screen {
                                    self.normal = Some((self.grid.clone(), self.row, self.col));
                                }
                                self.alt_screen = true;
                                self.entered_alt_screen = true;
                                self.clear_all();
                                self.row = 0;
                                self.col = 0;
                            } else {
                                self.alt_screen = false;
                                if let Some((grid, row, col)) = self.normal.take() {
                                    self.grid = grid;
                                    self.row = row;
                                    self.col = col;
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
            return;
        }

        match final_byte {
            'H' | 'f' => {
                let mut parts = params.split(';');
                let r = parse_param(parts.next(), 1);
                let c = parse_param(parts.next(), 1);
                self.row = r.saturating_sub(1).min(self.rows.saturating_sub(1));
                self.col = c.saturating_sub(1).min(self.cols.saturating_sub(1));
            }
            'A' => {
                let n = parse_param(Some(params), 1);
                self.row = self.row.saturating_sub(n);
            }
            'B' => {
                let n = parse_param(Some(params), 1);
                self.row = (self.row + n).min(self.rows.saturating_sub(1));
            }
            'C' => {
                let n = parse_param(Some(params), 1);
                self.col = (self.col + n).min(self.cols.saturating_sub(1));
            }
            'D' => {
                let n = parse_param(Some(params), 1);
                self.col = self.col.saturating_sub(n);
            }
            'G' => {
                let c = parse_param(Some(params), 1);
                self.col = c.saturating_sub(1).min(self.cols.saturating_sub(1));
            }
            'd' => {
                let r = parse_param(Some(params), 1);
                self.row = r.saturating_sub(1).min(self.rows.saturating_sub(1));
            }
            'J' => {
                let mode = parse_param(Some(params), 0);
                match mode {
                    0 => {
                        for c in self.col..self.cols {
                            self.grid[self.row][c] = ' ';
                        }
                        for r in (self.row + 1)..self.rows {
                            self.grid[r].fill(' ');
                        }
                    }
                    1 => {
                        for r in 0..self.row {
                            self.grid[r].fill(' ');
                        }
                        for c in 0..=self.col.min(self.cols.saturating_sub(1)) {
                            self.grid[self.row][c] = ' ';
                        }
                    }
                    2 | 3 => self.clear_all(),
                    _ => {}
                }
            }
            'K' => {
                let mode = parse_param(Some(params), 0);
                match mode {
                    0 => {
                        for c in self.col..self.cols {
                            self.grid[self.row][c] = ' ';
                        }
                    }
                    1 => {
                        for c in 0..=self.col.min(self.cols.saturating_sub(1)) {
                            self.grid[self.row][c] = ' ';
                        }
                    }
                    2 => self.grid[self.row].fill(' '),
                    _ => {}
                }
            }
            'X' => {
                let n = parse_param(Some(params), 1);
                for c in self.col..(self.col + n).min(self.cols) {
                    self.grid[self.row][c] = ' ';
                }
            }
            _ => {}
        }
    }
}

fn parse_param(raw: Option<&str>, default: usize) -> usize {
    match raw.map(str::trim) {
        None | Some("") => default,
        Some(s) => s
            .parse::<usize>()
            .ok()
            .filter(|&v| v > 0)
            .unwrap_or(default),
    }
}
