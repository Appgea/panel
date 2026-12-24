//! Whether a prompt holds text somebody typed and has not sent.

use std::iter::Peekable;
use std::str::Chars;

/// Follows the keys typed into one terminal. It counts characters and errs towards "unsent": a
/// delete it does not understand leaves the count up.
#[derive(Default)]
pub struct Draft {
    unsent: usize,
    after_backslash: bool,
}

impl Draft {
    pub fn is_unsent(&self) -> bool {
        self.unsent > 0
    }

    pub fn typed(&mut self, data: &str) {
        if self.unsent == 0 && data.len() == 1 && data.as_bytes()[0].is_ascii_digit() {
            return; // picks a line in an agent's menu; a real message brings more keys
        }
        let mut chars = data.chars().peekable();
        let mut pasting = false;
        while let Some(c) = chars.next() {
            let continues_line = std::mem::replace(&mut self.after_backslash, c == '\\');
            match c {
                '\x1b' => match skip_escape(&mut chars).as_str() {
                    "[200~" => pasting = true,
                    "[201~" => pasting = false,
                    _ => {}
                },
                '\r' if !pasting && !continues_line => self.unsent = 0,
                '\x03' | '\x15' => self.unsent = 0, // Ctrl-C, Ctrl-U
                '\x7f' => self.unsent = self.unsent.saturating_sub(1),
                '\x16' => self.unsent += 1, // Ctrl-V pastes an image
                c if !c.is_control() => self.unsent += 1,
                _ => {}
            }
        }
    }
}

/// Take one escape sequence off the input and return it. Arrow keys use these, and so do the
/// terminal's own replies about the cursor, the focus, the mouse and its colours.
fn skip_escape(chars: &mut Peekable<Chars>) -> String {
    let mut sequence = String::new();
    let Some(kind) = chars.next() else { return sequence };
    sequence.push(kind);
    match kind {
        '[' => {
            for c in chars.by_ref() {
                sequence.push(c);
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
            if sequence == "[M" {
                chars.by_ref().take(3).for_each(drop); // an old style mouse report: button, x, y
            }
        }
        ']' | 'P' | '_' | '^' => {
            while let Some(c) = chars.next() {
                if c == '\x07' {
                    break;
                }
                if c == '\x1b' && chars.next_if_eq(&'\\').is_some() {
                    break;
                }
            }
        }
        'O' => sequence.extend(chars.next()),
        _ => {}
    }
    sequence
}

#[cfg(test)]
mod tests {
    use super::Draft;

    fn unsent_after(keys: &[&str]) -> bool {
        let mut draft = Draft::default();
        keys.iter().for_each(|data| draft.typed(data));
        draft.is_unsent()
    }

    #[test]
    fn text_is_unsent_until_it_is_sent_cleared_or_deleted() {
        assert!(unsent_after(&["h", "i"]));
        assert!(!unsent_after(&["h", "i", "\r"]));
        assert!(!unsent_after(&["hello\r"]));
        assert!(!unsent_after(&["hello", "\x03"]));
        assert!(!unsent_after(&["h", "i", "\x7f", "\x7f"]));
        assert!(unsent_after(&["h", "i", "\x7f"]));
        assert!(unsent_after(&["\x16"]));
    }

    #[test]
    fn a_new_line_inside_a_message_does_not_send_it() {
        assert!(unsent_after(&["hello", "\x1b\r"]));
        assert!(unsent_after(&["hello", "\\", "\r"]));
        assert!(unsent_after(&["\x1b[200~two\rlines\x1b[201~"]));
        assert!(!unsent_after(&["\x1b[200~two\rlines\x1b[201~", "\r"]));
    }

    #[test]
    fn menu_keys_and_the_terminals_own_replies_are_not_text() {
        for data in ["\x1b[12;40R", "\x1b[I", "\x1b[<35;10;4M", "\x1b[M !!", "\x1b]11;rgb:0000/0000/0000\x1b\\",
            "\x1b]11;rgb:0000/0000/0000\x07", "\x1bOA", "\x1b[A", "\x1b", "1"] {
            assert!(!unsent_after(&[data]), "{data:?}");
        }
    }
}
