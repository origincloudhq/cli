//! A guest's serial output as a terminal may be given it: whatever a guest
//! prints is hostile input, so nothing of it moves the cursor, changes
//! colours, retitles the window or reorders what is shown.

use std::fmt::Write as _;

/// Writes a stream of bytes, given in pieces cut anywhere, as visible text.
///
/// Line breaks and tabs are kept, and the carriage returns before a line
/// break, which a serial console sends with every line, are dropped. Every
/// other control character, the characters that reorder or hide text, and
/// bytes that aren't UTF-8 are written as their escapes.
#[derive(Debug, Default)]
pub(super) struct Visible {
    /// The start of a character cut by the end of a piece.
    partial: Vec<u8>,
    /// The carriage returns seen last, which a line break would make part
    /// of it.
    returns: usize,
}

impl Visible {
    /// The text of `bytes`, but for what only the next piece can decide.
    pub(super) fn push(&mut self, bytes: &[u8]) -> String {
        let mut input = std::mem::take(&mut self.partial);
        input.extend_from_slice(bytes);
        let mut out = String::with_capacity(input.len());
        let mut chunks = input.utf8_chunks().peekable();
        while let Some(chunk) = chunks.next() {
            for c in chunk.valid().chars() {
                self.character(c, &mut out);
            }
            let invalid = chunk.invalid();
            if invalid.is_empty() {
                continue;
            }
            if chunks.peek().is_none() && cut_short(invalid) {
                self.partial = invalid.to_vec();
            } else {
                self.bytes(invalid, &mut out);
            }
        }
        out
    }

    /// What was held back, once nothing more follows it.
    pub(super) fn finish(&mut self) -> String {
        let mut out = String::new();
        let partial = std::mem::take(&mut self.partial);
        self.bytes(&partial, &mut out);
        self.held_returns(&mut out);
        out
    }

    fn character(&mut self, c: char, out: &mut String) {
        match c {
            '\r' => self.returns += 1,
            '\n' => {
                self.returns = 0;
                out.push('\n');
            }
            c => {
                self.held_returns(out);
                if c == '\t' || !hidden(c) {
                    out.push(c);
                } else if c.is_ascii() {
                    escape_byte(c as u8, out);
                } else {
                    out.extend(c.escape_unicode());
                }
            }
        }
    }

    fn bytes(&mut self, bytes: &[u8], out: &mut String) {
        if bytes.is_empty() {
            return;
        }
        self.held_returns(out);
        for byte in bytes {
            escape_byte(*byte, out);
        }
    }

    /// Writes the carriage returns no line break followed.
    fn held_returns(&mut self, out: &mut String) {
        for _ in 0..std::mem::take(&mut self.returns) {
            out.push_str("\\r");
        }
    }
}

fn escape_byte(byte: u8, out: &mut String) {
    let _ = write!(out, "\\x{byte:02x}");
}

/// Whether `invalid`, at the end of a piece, is the start of a character the
/// next piece may complete.
fn cut_short(invalid: &[u8]) -> bool {
    std::str::from_utf8(invalid).is_err_and(|e| e.error_len().is_none())
}

/// Whether `c` acts on a terminal, or on how the text around it shows,
/// instead of showing itself.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c,
            // Zero width, and the marks of a direction.
            '\u{200b}'..='\u{200f}'
            // Line and paragraph separators, and the bidirectional
            // embeddings and overrides.
            | '\u{2028}'..='\u{202e}'
            // Invisible operators, and the bidirectional isolates.
            | '\u{2060}'..='\u{206f}'
            | '\u{061c}'
            | '\u{feff}'
            // Tags.
            | '\u{e0000}'..='\u{e007f}'
            // Characters that show as nothing: the soft hyphen, the
            // grapheme joiner and the fillers.
            | '\u{00ad}'
            | '\u{034f}'
            | '\u{115f}'..='\u{1160}'
            | '\u{180e}'
            | '\u{3164}'
            | '\u{ffa0}'
            // Variation selectors.
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{e0100}'..='\u{e01ef}'
            // Annotation and object marks, and two noncharacters.
            | '\u{fff9}'..='\u{fffc}'
            | '\u{fffe}'..='\u{ffff}'
            // Format controls of shorthand, music and hieroglyphs.
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{13430}'..='\u{1343f}')
}

/// `text` from the API, safe inside a message on one line.
pub(super) fn one_line(text: &str) -> String {
    let mut visible = Visible::default();
    let mut line = visible.push(text.as_bytes());
    line.push_str(&visible.finish());
    line.replace('\n', " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(pieces: &[&[u8]]) -> String {
        let mut visible = Visible::default();
        let mut out: String = pieces.iter().map(|p| visible.push(p)).collect();
        out.push_str(&visible.finish());
        out
    }

    #[test]
    fn plain_lines_stay_as_they_are() {
        assert_eq!(
            all(&[b"[  0.0] Linux\r\n\tok\r\r\n"]),
            "[  0.0] Linux\n\tok\n"
        );
        assert_eq!(all(&["grün ✓\n".as_bytes()]), "grün ✓\n");
    }

    #[test]
    fn escape_sequences_and_controls_are_made_visible() {
        assert_eq!(
            all(&[b"\x1b]0;owned\x07\x1b[2J\x08\x00\x7f"]),
            "\\x1b]0;owned\\x07\\x1b[2J\\x08\\x00\\x7f"
        );
        // C1's CSI, as UTF-8 and as a lone byte, and a right-to-left
        // override.
        assert_eq!(all(&["\u{9b}31m".as_bytes()]), "\\u{9b}31m");
        assert_eq!(all(&[b"\x9b31m\xff"]), "\\x9b31m\\xff");
        assert_eq!(all(&["a\u{202e}b".as_bytes()]), "a\\u{202e}b");
    }

    #[test]
    fn characters_that_show_as_nothing_are_escaped() {
        for range in [
            0xad..=0xad,
            0x34f..=0x34f,
            0x115f..=0x1160,
            0x180e..=0x180e,
            0x3164..=0x3164,
            0xffa0..=0xffa0,
            0xfe00..=0xfe0f,
            0xe0100..=0xe01ef,
            0xfff9..=0xfffc,
            0xfffe..=0xffff,
            0x1bca0..=0x1bca3,
            0x1d173..=0x1d17a,
            0x13430..=0x1343f,
        ] {
            for c in range.filter_map(char::from_u32) {
                assert_eq!(
                    all(&[c.to_string().as_bytes()]),
                    c.escape_unicode().to_string(),
                    "U+{:04X}",
                    u32::from(c)
                );
            }
        }
        // The replacement character shows itself.
        assert_eq!(all(&["\u{fffd}".as_bytes()]), "\u{fffd}");
    }

    #[test]
    fn a_return_that_overwrites_a_line_is_shown() {
        assert_eq!(all(&[b"real\rfake\r"]), "real\\rfake\\r");
    }

    #[test]
    fn pieces_cut_anywhere_read_as_the_whole_does() {
        let whole = "ü€😀\r\n\x1b[m\r".as_bytes();
        for cut in 0..=whole.len() {
            let (a, b) = whole.split_at(cut);
            assert_eq!(all(&[a, b]), all(&[whole]), "cut at {cut}");
        }
        assert_eq!(all(&[&[0xe2], b"", &[0x82]]), "\\xe2\\x82");
    }
}
