//! Peer-controlled text in messages: escaped, so that it cannot write a
//! line break, a terminal escape or a reordering mark into a log, and bounded,
//! so that a multi-megabyte value does not become a multi-megabyte message.
use std::fmt::{self, Display, Write};

/// The bytes of a [`Bounded`] value that a message shows, escapes included.
const LIMIT: usize = 512;

/// `T`'s `Display` output with control characters, line and paragraph
/// separators and bidirectional formatting characters as `\u{..}`
/// escapes, cut before the first character that would take the shown text
/// past 512 bytes, with a note of how many bytes of the text it left out.
/// Formatting never holds more than the shown part, however large `T` is.
///
/// ```
/// use qapi_core::Bounded;
///
/// assert_eq!(Bounded("a\nb\u{1b}[31m").to_string(), r"a\u{a}b\u{1b}[31m");
/// assert_eq!(
///     Bounded("a\u{2028}b\u{61c}\u{202e}c").to_string(),
///     r"a\u{2028}b\u{61c}\u{202e}c",
/// );
/// let long = "x".repeat(1000);
/// assert_eq!(
///     Bounded(&long).to_string(),
///     format!("{}… (488 more bytes)", "x".repeat(512)),
/// );
/// // Escapes count: 102 of five bytes fit in 512.
/// let controls = "\u{1}".repeat(1000);
/// assert_eq!(
///     Bounded(&controls).to_string(),
///     format!("{}… (898 more bytes)", r"\u{1}".repeat(102)),
/// );
/// ```
#[doc(hidden)]
pub struct Bounded<T>(pub T);

impl<T: Display> Display for Bounded<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = Limit { out: f, kept: 0, dropped: 0 };
        write!(out, "{}", self.0)?;
        let dropped = out.dropped;
        if dropped > 0 {
            write!(f, "… ({dropped} more bytes)")?;
        }
        Ok(())
    }
}

struct Limit<'a, 'b> {
    out: &'a mut fmt::Formatter<'b>,
    kept: usize,
    dropped: usize,
}

impl Write for Limit<'_, '_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for c in text.chars() {
            let escaped = c.is_control() || moves_text(c);
            let shown =
                if escaped { c.escape_unicode().len() } else { c.len_utf8() };
            if self.dropped > 0 || self.kept + shown > LIMIT {
                self.dropped += c.len_utf8();
                continue;
            }
            if escaped {
                write!(self.out, "{}", c.escape_unicode())?;
            } else {
                self.out.write_char(c)?;
            }
            self.kept += shown;
        }
        Ok(())
    }
}

/// The characters that break or reorder the text displayed around them:
/// the line and paragraph separators and the bidirectional formatting
/// characters.
fn moves_text(c: char) -> bool {
    matches!(
        c,
        '\u{61c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
    )
}
