//! Bounded, incremental plain-text filter for PTY/ConPTY logs.
//!
//! Unlike `vt100::Parser`, this filter keeps no fixed-width screen or
//! scrollback. It walks the byte stream with a small state machine, emits
//! clean UTF-8 text as lines complete, and retains only the active
//! uncommitted line plus bounded escape/UTF-8 carry state.
//!
//! # Line and cursor rules
//!
//! - `\n` (including after `\r`) commits the active line plus `\n`
//!   immediately, so `\r\n` produces a single `\n`.
//! - `\r` resets the active line cursor to column 0 so progress bars
//!   overwrite the line in place; bytes after the overwritten prefix remain
//!   (use `ESC [ K` / `ESC [ 2 K` to erase them).
//! - `\x08` erases the last character when the cursor is at the end of the
//!   line; mid-line it moves the cursor left by one character. This gives
//!   `ab\x08c` -> `ac`, `abc\x08\x08XY` -> `aXY`, and shell-style
//!   `ab\x08 \x08` -> `a`.
//! - `ESC [ K` / `ESC [ 0 K` truncates the active line at the cursor and
//!   `ESC [ 2 K` clears the whole active line and resets the cursor. Other
//!   CSI sequences (cursor moves, DSR queries, ConPTY private modes, ...)
//!   are stripped without changing the active line.
//! - A line larger than [`MAX_LINE_BYTES`] flushes its active content as
//!   committed text (no newline is invented) so memory stays strictly
//!   bounded even for output with no newlines.
//! - `\t` is preserved. Other C0 controls, DEL, and unhandled C1 controls
//!   are dropped.
//! - OSC, DCS, SOS, PM, and APC strings are discarded without buffering
//!   until BEL, ST (`ESC \`), or EOF, so window titles and hyperlink targets
//!   never leak into the output and memory remains O(1).
//! - UTF-8 is decoded incrementally across arbitrary chunk boundaries;
//!   invalid or truncated sequences become `U+FFFD`. C1 control codes are
//!   recognised only after decoding, so raw UTF-8 continuation bytes are
//!   never mistaken for controls.
//!
//! [`PlainTextFilter::finish`] flushes the remaining active line as-is
//! without adding a newline and resets the parser. [`PlainTextFilter::flush_live`]
//! commits the active line content the same way without resetting parser
//! state, for live `--follow` previews.

const REPLACEMENT: char = '\u{FFFD}';
const MAX_CSI_PARAMS: usize = 64;

/// Maximum UTF-8 bytes retained for one uncommitted line before its content
/// is flushed as committed text.
pub const MAX_LINE_BYTES: usize = 64 * 1024;

/// Incremental, bounded-memory ANSI/ConPTY plain-text filter.
#[derive(Default)]
pub struct PlainTextFilter {
    decoder: Utf8Decoder,
    parser: AnsiParser,
}

impl PlainTextFilter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears all internal buffers and parser state, discarding any active
    /// uncommitted line.
    pub fn reset(&mut self) {
        self.decoder.reset();
        self.parser.reset();
    }

    /// Processes an arbitrary byte chunk and returns newly committed clean
    /// text: complete lines ending in `\n`, plus any overflow flushed from a
    /// line that exceeded [`MAX_LINE_BYTES`].
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let Self { decoder, parser } = self;
        decoder.decode(chunk, |ch| parser.process_char(ch, &mut out));
        out
    }

    /// Flushes the remaining active line as-is without inventing a trailing
    /// newline, discards any incomplete escape/OSC state, and resets the
    /// filter. Incomplete trailing UTF-8 in ground state becomes `U+FFFD`.
    pub fn finish(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut pending = self.decoder.finish();
        if self.parser.state != ParseState::Ground {
            pending = None;
        }
        if let Some(ch) = pending {
            self.parser.process_char(ch, &mut out);
        }
        self.parser.state = ParseState::Ground;
        self.parser.csi.reset();
        self.parser.line.take_active(&mut out);
        out
    }

    /// Commits the current active line content without a trailing newline,
    /// leaving UTF-8 carry and escape parser state intact. Useful for live
    /// `--follow` previews; once flushed, earlier bytes can no longer be
    /// overwritten.
    pub fn flush_live(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        self.parser.line.take_active(&mut out);
        out
    }
}

/// Convenience wrapper that feeds `raw` and finishes the filter.
pub fn strip_plain(raw: &[u8]) -> Vec<u8> {
    let mut filter = PlainTextFilter::new();
    let mut out = filter.feed(raw);
    out.extend(filter.finish());
    out
}

/// Strips ANSI/control sequences and returns the last `lines` visible lines.
///
/// Empty visible lines (including lines that only contained ANSI/control
/// sequences) are skipped. `lines == 0` returns an empty vector, and a
/// trailing newline is preserved when the cleaned output ended with one,
/// matching `tail_lines` in `src/cli/inspect.rs` for non-blank lines.
pub fn plain_tail_lines(raw: &[u8], lines: usize) -> Vec<u8> {
    if lines == 0 {
        return Vec::new();
    }
    let clean = strip_plain(raw);
    let trailing_newline = clean.last() == Some(&b'\n');
    let visible: Vec<&[u8]> = clean
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
        .collect();
    if visible.is_empty() {
        return Vec::new();
    }
    let start = visible.len().saturating_sub(lines);
    let selected = visible.get(start..).unwrap_or(&[]);
    let mut out = Vec::new();
    for (index, line) in selected.iter().copied().enumerate() {
        if index > 0 {
            out.push(b'\n');
        }
        out.extend_from_slice(line);
    }
    if trailing_newline {
        out.push(b'\n');
    }
    out
}

#[derive(Default)]
struct Utf8Decoder {
    pending: Vec<u8>,
}

impl Utf8Decoder {
    fn reset(&mut self) {
        self.pending.clear();
    }

    fn decode(&mut self, input: &[u8], mut emit: impl FnMut(char)) {
        for &byte in input {
            let mut current = Some(byte);
            while let Some(byte) = current.take() {
                if self.pending.is_empty() {
                    if byte < 0x80 {
                        emit(char::from(byte));
                    } else if sequence_len(byte).is_some() {
                        self.pending.push(byte);
                    } else {
                        emit(REPLACEMENT);
                    }
                    continue;
                }
                let expected = self
                    .pending
                    .first()
                    .and_then(|lead| sequence_len(*lead))
                    .unwrap_or(1);
                if byte & 0xC0 == 0x80 && self.pending.len() < expected {
                    self.pending.push(byte);
                    if self.pending.len() == expected {
                        self.emit_pending(&mut emit);
                    }
                    continue;
                }
                self.pending.clear();
                emit(REPLACEMENT);
                current = Some(byte);
            }
        }
    }

    fn emit_pending(&mut self, emit: &mut impl FnMut(char)) {
        match std::str::from_utf8(&self.pending) {
            Ok(text) => {
                for ch in text.chars() {
                    emit(ch);
                }
            }
            Err(_) => emit(REPLACEMENT),
        }
        self.pending.clear();
    }

    fn finish(&mut self) -> Option<char> {
        if self.pending.is_empty() {
            None
        } else {
            self.pending.clear();
            Some(REPLACEMENT)
        }
    }
}

fn sequence_len(lead: u8) -> Option<usize> {
    match lead {
        0x00..=0x7F => Some(1),
        0xC2..=0xDF => Some(2),
        0xE0..=0xEF => Some(3),
        0xF0..=0xF4 => Some(4),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum ParseState {
    #[default]
    Ground,
    Escape,
    EscapeIntermediate,
    Csi,
    String,
    StringEscape,
}

#[derive(Default)]
struct CsiBuffer {
    params: Vec<char>,
    has_intermediate: bool,
    truncated: bool,
}

impl CsiBuffer {
    fn reset(&mut self) {
        self.params.clear();
        self.has_intermediate = false;
        self.truncated = false;
    }

    fn push_param(&mut self, ch: char) {
        if self.params.len() < MAX_CSI_PARAMS {
            self.params.push(ch);
        } else {
            self.truncated = true;
        }
    }

    fn mark_intermediate(&mut self) {
        self.has_intermediate = true;
    }

    fn erase_mode(&self) -> Option<usize> {
        if self.truncated || self.has_intermediate {
            return None;
        }
        if self.params.is_empty() {
            return Some(0);
        }
        let mut value: usize = 0;
        let mut digits = 0usize;
        for &param in &self.params {
            if let Some(digit) = param.to_digit(10) {
                value = value.saturating_mul(10).saturating_add(digit as usize);
                digits += 1;
            } else if param == ';' {
                break;
            } else {
                return None;
            }
        }
        if digits == 0 {
            None
        } else {
            Some(value)
        }
    }
}

#[derive(Default)]
struct LineBuffer {
    chars: Vec<char>,
    cursor: usize,
    bytes: usize,
}

impl LineBuffer {
    fn clear(&mut self) {
        self.chars.clear();
        self.cursor = 0;
        self.bytes = 0;
    }

    fn push_char(&mut self, ch: char, out: &mut Vec<u8>) {
        let char_bytes = ch.len_utf8();
        let replaced = match self.chars.get(self.cursor) {
            Some(slot) => slot.len_utf8(),
            None => 0,
        };
        let projected = self
            .bytes
            .saturating_sub(replaced)
            .saturating_add(char_bytes);
        if projected > MAX_LINE_BYTES && !self.chars.is_empty() {
            self.take_active(out);
        }
        if self.cursor < self.chars.len() {
            if let Some(slot) = self.chars.get_mut(self.cursor) {
                self.bytes = self
                    .bytes
                    .saturating_sub(slot.len_utf8())
                    .saturating_add(char_bytes);
                *slot = ch;
            }
            self.cursor = self.cursor.saturating_add(1);
        } else {
            self.chars.push(ch);
            self.bytes = self.bytes.saturating_add(char_bytes);
            self.cursor = self.chars.len();
        }
    }

    fn backspace(&mut self) {
        if self.chars.is_empty() {
            self.cursor = 0;
            return;
        }
        if self.cursor >= self.chars.len() {
            if let Some(removed) = self.chars.pop() {
                self.bytes = self.bytes.saturating_sub(removed.len_utf8());
            }
            self.cursor = self.chars.len();
        } else if self.cursor > 0 {
            self.cursor -= 1;
        }
    }

    fn carriage_return(&mut self) {
        self.cursor = 0;
    }

    fn erase_to_end(&mut self) {
        let cursor = self.cursor.min(self.chars.len());
        if let Some(tail) = self.chars.get(cursor..) {
            let removed: usize = tail.iter().map(|ch| ch.len_utf8()).sum();
            self.bytes = self.bytes.saturating_sub(removed);
        }
        self.chars.truncate(cursor);
        self.cursor = cursor;
    }

    fn erase_all(&mut self) {
        self.clear();
    }

    fn commit_line(&mut self, out: &mut Vec<u8>) {
        out.reserve(self.bytes.saturating_add(1));
        encode_chars(&self.chars, out);
        out.push(b'\n');
        self.clear();
    }

    fn take_active(&mut self, out: &mut Vec<u8>) {
        out.reserve(self.bytes);
        encode_chars(&self.chars, out);
        self.clear();
    }
}

fn encode_chars(chars: &[char], out: &mut Vec<u8>) {
    for &ch in chars {
        let mut buf = [0u8; 4];
        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
    }
}

#[derive(Default)]
struct AnsiParser {
    state: ParseState,
    csi: CsiBuffer,
    line: LineBuffer,
}

impl AnsiParser {
    fn reset(&mut self) {
        self.state = ParseState::Ground;
        self.csi.reset();
        self.line.clear();
    }

    fn process_char(&mut self, ch: char, out: &mut Vec<u8>) {
        let mut current = Some(ch);
        while let Some(ch) = current.take() {
            current = self.step(ch, out);
        }
    }

    fn step(&mut self, ch: char, out: &mut Vec<u8>) -> Option<char> {
        match self.state {
            ParseState::Ground => {
                self.handle_ground(ch, out);
                None
            }
            ParseState::Escape => self.handle_escape(ch),
            ParseState::EscapeIntermediate => self.handle_escape_intermediate(ch),
            ParseState::Csi => self.handle_csi(ch),
            ParseState::String => self.handle_string(ch),
            ParseState::StringEscape => self.handle_string_escape(ch),
        }
    }

    fn handle_ground(&mut self, ch: char, out: &mut Vec<u8>) {
        match ch {
            '\x1b' => self.state = ParseState::Escape,
            '\n' => self.line.commit_line(out),
            '\r' => self.line.carriage_return(),
            '\x08' => self.line.backspace(),
            '\t' => self.line.push_char('\t', out),
            '\u{009b}' => {
                self.csi.reset();
                self.state = ParseState::Csi;
            }
            '\u{0090}' | '\u{0098}' | '\u{009d}' | '\u{009e}' | '\u{009f}' => {
                self.state = ParseState::String;
            }
            ch if ch.is_ascii_control() || ('\u{0080}'..='\u{009f}').contains(&ch) => {}
            ch => self.line.push_char(ch, out),
        }
    }

    fn handle_escape(&mut self, ch: char) -> Option<char> {
        match ch {
            '[' => {
                self.csi.reset();
                self.state = ParseState::Csi;
                None
            }
            ']' => {
                self.state = ParseState::String;
                None
            }
            'P' | 'X' | '^' | '_' => {
                self.state = ParseState::String;
                None
            }
            ' '..='/' => {
                self.state = ParseState::EscapeIntermediate;
                None
            }
            '0'..='~' => {
                self.state = ParseState::Ground;
                None
            }
            '\x1b' => {
                self.state = ParseState::Escape;
                None
            }
            '\x18' | '\x1a' => {
                self.state = ParseState::Ground;
                None
            }
            _ => {
                self.state = ParseState::Ground;
                Some(ch)
            }
        }
    }

    fn handle_escape_intermediate(&mut self, ch: char) -> Option<char> {
        match ch {
            ' '..='/' => None,
            '0'..='~' => {
                self.state = ParseState::Ground;
                None
            }
            '\x1b' => {
                self.state = ParseState::Escape;
                None
            }
            '\x18' | '\x1a' => {
                self.state = ParseState::Ground;
                None
            }
            _ => {
                self.state = ParseState::Ground;
                Some(ch)
            }
        }
    }

    fn handle_csi(&mut self, ch: char) -> Option<char> {
        match ch {
            '0'..='?' => {
                self.csi.push_param(ch);
                None
            }
            ' '..='/' => {
                self.csi.mark_intermediate();
                None
            }
            '@'..='~' => {
                self.finish_csi(ch);
                self.state = ParseState::Ground;
                None
            }
            '\x1b' => {
                self.state = ParseState::Escape;
                None
            }
            '\x18' | '\x1a' => {
                self.state = ParseState::Ground;
                None
            }
            _ => {
                self.state = ParseState::Ground;
                Some(ch)
            }
        }
    }

    fn finish_csi(&mut self, final_byte: char) {
        if final_byte == 'K' {
            match self.csi.erase_mode() {
                Some(0) => self.line.erase_to_end(),
                Some(2) => self.line.erase_all(),
                _ => {}
            }
        }
        self.csi.reset();
    }

    fn handle_string(&mut self, ch: char) -> Option<char> {
        match ch {
            '\x07' | '\u{009c}' => {
                self.state = ParseState::Ground;
                None
            }
            '\x1b' => {
                self.state = ParseState::StringEscape;
                None
            }
            '\x18' | '\x1a' => {
                self.state = ParseState::Ground;
                None
            }
            _ => None,
        }
    }

    fn handle_string_escape(&mut self, ch: char) -> Option<char> {
        match ch {
            '\\' => {
                self.state = ParseState::Ground;
                None
            }
            '\x07' | '\u{009c}' => {
                self.state = ParseState::Ground;
                None
            }
            '\x1b' => {
                self.state = ParseState::StringEscape;
                None
            }
            '\x18' | '\x1a' => {
                self.state = ParseState::Ground;
                None
            }
            _ => {
                self.state = ParseState::Escape;
                Some(ch)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean_str(raw: &[u8]) -> String {
        String::from_utf8_lossy(&strip_plain(raw)).into_owned()
    }

    fn feed_all_chunks(raw: &[u8], chunk_size: usize) -> Vec<u8> {
        let mut filter = PlainTextFilter::new();
        let mut out = Vec::new();
        for chunk in raw.chunks(chunk_size) {
            out.extend(filter.feed(chunk));
        }
        out.extend(filter.finish());
        out
    }

    #[test]
    fn strips_sgr_colors_and_styles() {
        let raw = b"\x1b[31mred\x1b[0m \x1b[1;38;5;208m256\x1b[0m \x1b[38;2;255;0;0mtrue\x1b[0m\n";
        assert_eq!(clean_str(raw), "red 256 true\n");
    }

    #[test]
    fn strips_csi_cursor_queries_and_conpty_modes() {
        let raw = concat!(
            "\x1b[2J\x1b[H\x1b[1A\x1b[6n\x1b[5n",
            "\x1b[?9001h\x1b[?25l\x1b[?1049h\x1b[?1049l\x1b[?2004h",
            "hello\x1b[1C\n",
        );
        assert_eq!(clean_str(raw.as_bytes()), "hello\n");
    }

    #[test]
    fn handles_erase_line_sequences() {
        assert_eq!(clean_str(b"downloading...\r\x1b[Kdone\n"), "done\n");
        assert_eq!(clean_str(b"downloading...\r\x1b[0Kdone\n"), "done\n");
        assert_eq!(clean_str(b"abcdef\r\x1b[2Kxy\n"), "xy\n");
        assert_eq!(clean_str(b"abcdef\x1b[1K\n"), "abcdef\n");
        assert_eq!(clean_str(b"abcdef\rXY\x1b[K\n"), "XY\n");
        assert_eq!(clean_str(b"abcdef\rXY\x1b[2K\n"), "\n");
    }

    #[test]
    fn strips_osc_titles_and_hyperlinks() {
        assert_eq!(clean_str(b"\x1b]0;Window Title\x07hello\n"), "hello\n");
        assert_eq!(
            clean_str(b"\x1b]8;;https://example.com\x07link\x1b]8;;\x07\n"),
            "link\n"
        );
        assert_eq!(clean_str(b"\x1b]0;Title\x1b\\after\n"), "after\n");
        assert_eq!(
            clean_str(b"\x1b]2;split\x1b\\body\x1b]8;;\x07tail\n"),
            "bodytail\n"
        );
    }

    #[test]
    fn discards_dcs_sos_pm_and_apc_strings() {
        let raw = b"\x1bP1$r0m\x1b\\A\x1bXhidden\x1b\\B\x1b^pm\x1b\\C\x1b_apc\x07D\n";
        assert_eq!(clean_str(raw), "ABCD\n");
        let raw_bel_dcs = b"one\x1bPpayload\x07two\n";
        assert_eq!(clean_str(raw_bel_dcs), "onetwo\n");
    }

    #[test]
    fn strips_two_byte_escapes_and_charset_designations() {
        let raw = b"\x1b(Bascii\x1b)0 gfx\x1b*B\x1b+B\x1b=\x1b>\x1bM\x1b7\x1b8done\n";
        assert_eq!(clean_str(raw), "ascii gfxdone\n");
    }

    #[test]
    fn handles_crlf_and_carriage_return_progress() {
        assert_eq!(clean_str(b"hello\r\n"), "hello\n");
        assert_eq!(clean_str(b"hello\nworld\r\n"), "hello\nworld\n");
        assert_eq!(clean_str(b"10%\r20%\r100%\n"), "100%\n");
        assert_eq!(clean_str(b"hello\rhi\n"), "hillo\n");
        assert_eq!(clean_str(b"abc\r\n"), "abc\n");
    }

    #[test]
    fn handles_backspace_erase_and_overwrite() {
        assert_eq!(clean_str(b"ab\x08c\n"), "ac\n");
        assert_eq!(clean_str(b"abc\x08\x08XY\n"), "aXY\n");
        assert_eq!(clean_str(b"foo\x08\x08\x08bar\n"), "bar\n");
        assert_eq!(clean_str(b"ab\x08 \x08\n"), "a\n");
        assert_eq!(clean_str(b"a\x08\x08b\n"), "b\n");
        assert_eq!(clean_str(b"abc\rX\x08Y\n"), "Ybc\n");
        assert_eq!(clean_str("中\x08文\n".as_bytes()), "文\n");
        assert_eq!(clean_str(b"ab\x08"), "a");
    }

    #[test]
    fn preserves_tabs_and_drops_other_controls() {
        let raw = b"\tcol\x00\x01\x02\x03\x04\x05\x06\x0b\x0c\x0e\x0f\x10\x11\x12\x13\x14\x15\x16\x17\x1c\x1d\x1e\x1f\x7f\n";
        assert_eq!(clean_str(raw), "\tcol\n");
    }

    #[test]
    fn decodes_utf8_across_chunk_boundaries() {
        let raw = "你好🌍\x1b[31m世界\x1b[0m\r\n".as_bytes();
        let expected = "你好🌍世界\n".as_bytes();
        assert_eq!(strip_plain(raw).as_slice(), expected);
        for size in 1..=7 {
            assert_eq!(
                feed_all_chunks(raw, size).as_slice(),
                expected,
                "chunk size {size}"
            );
        }
    }

    #[test]
    fn replaces_invalid_and_truncated_utf8() {
        assert_eq!(
            clean_str(b"ok\xffbad\xe4\xb8end"),
            "ok\u{FFFD}bad\u{FFFD}end"
        );
        assert_eq!(clean_str(b"tail\xe4\xb8"), "tail\u{FFFD}");
        assert_eq!(clean_str(b"\xc0\xaf\n"), "\u{FFFD}\u{FFFD}\n");
        assert_eq!(clean_str(b"\xed\xa0\x80\n"), "\u{FFFD}\n");
        assert_eq!(clean_str(b"\xf4\x90\x80\x80\n"), "\u{FFFD}\n");
    }

    #[test]
    fn recognises_c1_only_after_utf8_decoding() {
        assert_eq!(clean_str("Û\n".as_bytes()), "Û\n");
        assert_eq!(clean_str("A\u{009b}31mB\n".as_bytes()), "AB\n");
        assert_eq!(clean_str("A\u{009d}0;title\u{009c}B\n".as_bytes()), "AB\n");
        assert_eq!(clean_str("A\u{0090}payload\u{009c}B\n".as_bytes()), "AB\n");
        assert_eq!(clean_str(b"\x9b31mA\n"), "\u{FFFD}31mA\n");

        let mut filter = PlainTextFilter::new();
        let mut out = filter.feed(b"A\xc2");
        out.extend(filter.feed(b"\x9b31mB"));
        out.extend(filter.feed(b"\n"));
        out.extend(filter.finish());
        assert_eq!(clean_str(&out), "AB\n");
    }

    #[test]
    fn discards_incomplete_sequences_at_eof() {
        assert_eq!(clean_str(b"hello\x1b"), "hello");
        assert_eq!(clean_str(b"hello\x1b[31"), "hello");
        assert_eq!(clean_str(b"hello\x1b]0;title"), "hello");
        assert_eq!(clean_str(b"hello\x1bPpayload"), "hello");
        assert_eq!(clean_str(b"\x1b]0;title\x1b"), "");
        assert_eq!(clean_str(b"hello\x1b("), "hello");
        assert_eq!(clean_str(b"hello\x1b#"), "hello");
        assert_eq!(clean_str(b"hello\x1b\xe4"), "hello");
    }

    #[test]
    fn chunked_feeding_matches_one_shot_for_complex_stream() {
        let raw = concat!(
            "\x1b[?25l\x1b]0;title\x07",
            "\x1b[1;38;5;208m进度\x1b[0m: 50%\r进度: 100%\x1b[K\n",
            "\x1b]8;;https://example.com\x1b\\链接\x1b]8;;\x1b\\\n",
            "abc\x08\x08XY\r\n",
            "\x1bP1$r0m\x1b\\tail",
        );
        let bytes = raw.as_bytes();
        let expected = strip_plain(bytes);
        for size in 1..=11 {
            assert_eq!(feed_all_chunks(bytes, size), expected, "chunk size {size}");
        }
    }

    #[test]
    fn malformed_unclosed_osc_stays_bounded_and_hidden() {
        let mut raw = b"\x1b]0;".to_vec();
        raw.extend(std::iter::repeat_n(b'x', 128 * 1024));
        let mut filter = PlainTextFilter::new();
        let mut out = Vec::new();
        for chunk in raw.chunks(1024) {
            out.extend(filter.feed(chunk));
        }
        assert!(out.is_empty());
        assert!(filter.finish().is_empty());

        let mut terminated = raw;
        terminated.extend_from_slice(b"\x07visible\n");
        assert_eq!(strip_plain(&terminated), b"visible\n");
    }

    #[test]
    fn oversized_line_prefix_is_flushed_and_memory_stays_bounded() {
        let long = "a".repeat(MAX_LINE_BYTES + 4096);
        let mut filter = PlainTextFilter::new();
        let mut out = Vec::new();
        for chunk in long.as_bytes().chunks(1024) {
            out.extend(filter.feed(chunk));
            assert!(filter.parser.line.bytes <= MAX_LINE_BYTES);
            assert!(filter.parser.line.chars.len() <= MAX_LINE_BYTES);
        }
        assert!(!out.is_empty(), "overflow should flush a committed prefix");
        out.extend(filter.finish());
        assert_eq!(out.as_slice(), long.as_bytes());
        assert_eq!(strip_plain(long.as_bytes()).as_slice(), long.as_bytes());

        let multi = "中".repeat(30_000);
        assert!(multi.len() > MAX_LINE_BYTES);
        assert_eq!(strip_plain(multi.as_bytes()).as_slice(), multi.as_bytes());

        let mut with_newline = long.into_bytes();
        with_newline.push(b'\n');
        assert_eq!(
            strip_plain(&with_newline).as_slice(),
            with_newline.as_slice()
        );
    }

    #[test]
    fn oversized_csi_params_are_bounded_and_stripped() {
        let mut raw = b"\x1b[".to_vec();
        raw.extend(std::iter::repeat_n(b'1', 128 * 1024));
        raw.extend_from_slice(b"mok\n");
        assert_eq!(strip_plain(&raw), b"ok\n");
    }

    #[test]
    fn finish_flushes_active_line_without_extra_newline() {
        let mut filter = PlainTextFilter::new();
        assert!(filter.feed(b"partial").is_empty());
        assert_eq!(filter.finish(), b"partial");
        assert!(filter.finish().is_empty());
        assert!(filter.feed(b"again").is_empty());
        assert_eq!(filter.finish(), b"again");

        assert!(strip_plain(b"").is_empty());
        assert_eq!(strip_plain(b"done\n"), b"done\n");

        let mut dangling = PlainTextFilter::new();
        assert!(dangling.feed(b"hello\x1b[31").is_empty());
        assert_eq!(dangling.finish(), b"hello");
    }

    #[test]
    fn reset_clears_partial_line_and_parser_state() {
        let mut filter = PlainTextFilter::new();
        assert!(filter.feed(b"old partial\x1b]0;title").is_empty());
        filter.reset();
        assert_eq!(filter.feed(b"new\n"), b"new\n");
        assert!(filter.finish().is_empty());

        let mut carry = PlainTextFilter::new();
        assert!(carry.feed(b"\xe4").is_empty());
        carry.reset();
        assert_eq!(carry.feed(b"ok\n"), b"ok\n");
        assert!(carry.finish().is_empty());
    }

    #[test]
    fn flush_live_commits_active_line_without_resetting_parser() {
        let mut filter = PlainTextFilter::new();
        assert!(filter.feed(b"hello").is_empty());
        assert_eq!(filter.flush_live(), b"hello");
        assert_eq!(filter.feed(b" world\n"), b" world\n");
        assert!(filter.finish().is_empty());

        let mut utf8 = PlainTextFilter::new();
        assert!(utf8.feed(b"\xe4\xb8").is_empty());
        assert!(utf8.flush_live().is_empty());
        assert_eq!(utf8.feed(b"\xad\n"), "中\n".as_bytes());
        assert!(utf8.finish().is_empty());
    }

    #[test]
    fn plain_tail_lines_matches_tail_semantics_and_skips_ansi_only_lines() {
        assert!(plain_tail_lines(b"a\nb\nc\n", 0).is_empty());
        assert_eq!(plain_tail_lines(b"a\nb\nc\n", 2), b"b\nc\n");
        assert_eq!(plain_tail_lines(b"a\nb\nc", 2), b"b\nc");
        assert_eq!(plain_tail_lines(b"a\nb\nc\n", 1), b"c\n");
        assert_eq!(plain_tail_lines(b"a\nb\n", 5), b"a\nb\n");
        assert_eq!(plain_tail_lines(b"single", 1), b"single");
        assert!(plain_tail_lines(b"", 3).is_empty());

        let ansi = b"\x1b[31ma\x1b[0m\n\x1b[32mb\x1b[0m\n\x1b[0m\n\x1b[0m";
        assert_eq!(plain_tail_lines(ansi, 2), b"a\nb\n");
        assert_eq!(plain_tail_lines(ansi, 1), b"b\n");
        assert_eq!(plain_tail_lines(ansi, 10), b"a\nb\n");

        let middle = b"a\n\x1b[31m\x1b[0m\nb\n";
        assert_eq!(plain_tail_lines(middle, 2), b"a\nb\n");

        let hyperlink = b"one\n\x1b]8;;https://example.com\x07link\x1b]8;;\x07\n\x1b[0m\n";
        assert_eq!(plain_tail_lines(hyperlink, 2), b"one\nlink\n");

        let progress = b"10%\r20%\r30%\n\x1b[32mfinal\x1b[0m\n";
        assert_eq!(plain_tail_lines(progress, 1), b"final\n");

        assert!(plain_tail_lines(b"\x1b[31m\x1b[0m\n\x1b[0m", 3).is_empty());
    }
}
