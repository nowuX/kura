//! What reaches the terminal. Every line goes through here with its control
//! and bidirectional override characters escaped, so no text of a server can
//! ever act as a terminal escape sequence, whatever field it came in.

use std::{
    fmt::{self, Display, Write as _},
    io::{self, IsTerminal, Write as _},
};

use common::text::is_control_or_bidi;

/// Writes a line to stdout.
///
/// # Errors
///
/// When stdout cannot be written.
pub(crate) fn line(text: impl Display) -> io::Result<()> {
    writeln!(io::stdout().lock(), "{}", Escaped(&text.to_string()))
}

/// Writes a warning to stderr.
pub(crate) fn warning(text: impl Display) {
    to_stderr("warning", text);
}

/// Writes an error to stderr.
pub(crate) fn error(text: impl Display) {
    to_stderr("error", text);
}

fn to_stderr(label: &str, text: impl Display) {
    let text = text.to_string();
    // With stderr closed there is nowhere left to say it.
    let _ = writeln!(io::stderr().lock(), "{label}: {}", Escaped(&text));
}

/// A line at the bottom of the terminal that says how a command is going. It
/// stays away when stderr is anything else.
#[derive(Debug)]
pub(crate) struct Progress {
    in_terminal: bool,
    /// How many characters it takes now.
    width: usize,
}

impl Progress {
    pub(crate) fn new() -> Self {
        Self {
            in_terminal: io::stderr().is_terminal(),
            width: 0,
        }
    }

    /// Writes `text` in place of what it said.
    pub(crate) fn show(&mut self, text: &str) {
        if self.in_terminal {
            // Spaces cover what is left of a longer text: an escape sequence
            // would need a terminal that knows it.
            let _ = write!(io::stderr().lock(), "\r{text:<width$}", width = self.width);
            self.width = text.chars().count();
        }
    }

    /// Leaves the line empty for something else to be written.
    pub(crate) fn clear(&mut self) {
        if self.width > 0 {
            self.show("");
            let _ = write!(io::stderr().lock(), "\r");
        }
    }
}

/// Asks for a line in the terminal.
///
/// # Errors
///
/// Without a terminal, or when it ends before an answer.
pub(crate) fn ask(prompt: &str) -> io::Result<String> {
    if !io::stdin().is_terminal() {
        return Err(io::Error::other("there is no terminal to ask in"));
    }
    let mut stderr = io::stderr().lock();
    write!(stderr, "{prompt}: ")?;
    stderr.flush()?;
    let mut answer = String::new();
    if io::stdin().read_line(&mut answer)? == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(answer.trim_end_matches(['\r', '\n']).to_owned())
}

/// Asks for a secret in the terminal, which does not show what is typed.
///
/// # Errors
///
/// Without a terminal, or when it ends before an answer.
pub(crate) fn ask_secret(prompt: &str) -> io::Result<String> {
    rpassword::prompt_password(format!("{prompt}: "))
}

/// A text with its control and bidirectional override characters written as
/// `\x1b` or `\u202e`.
struct Escaped<'a>(&'a str);

impl Display for Escaped<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for c in self.0.chars() {
            let code = u32::from(c);
            if !is_control_or_bidi(c) {
                f.write_char(c)?;
            } else if code <= 0xff {
                write!(f, "\\x{code:02x}")?;
            } else {
                write!(f, "\\u{code:04x}")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_terminal_would_obey_is_escaped() {
        for (text, shown) in [
            ("Ana Ñandú 📷 a\\b", "Ana Ñandú 📷 a\\b"),
            // Copies to the clipboard (OSC 52), in both forms.
            ("\x1b]52;c;aGk=\x07", "\\x1b]52;c;aGk=\\x07"),
            ("\u{9d}52;c;aGk=\u{9c}", "\\x9d52;c;aGk=\\x9c"),
            ("a\r\nb\tc\x7f", "a\\x0d\\x0ab\\x09c\\x7f"),
            ("gpj.\u{202e}exe\u{2066}", "gpj.\\u202eexe\\u2066"),
        ] {
            assert_eq!(Escaped(text).to_string(), shown, "{text:?}");
        }
    }
}
