//! Printing that cannot stop the program.
//!
//! `eprintln!` and `println!` panic when the write fails: a closed pipe, a full disk behind a
//! redirect, an invalid handle. A host outlives whoever was reading its output, so what it prints
//! while starting and running goes through here, and a line that cannot be written is dropped.
//!
//! Only a *failed* write is ignored: a full pipe that nobody reads still blocks the caller, exactly
//! as the standard macros do. On Apple, a host whose `main` is not Rust also gets `SIGPIPE` for a
//! closed pipe, as the Rust runtime ignores that signal only when it owns `main`; nothing is
//! promised there.
//!
//! # Example
//!
//! ```
//! use ludion_core::console;
//!
//! console::error_line("the save could not be written");
//! console::output_line(format_args!("ticks: {}", 60));
//! ```

use std::fmt::{Display, Write as _};
use std::io::Write;

/// Writes `message` and a newline to stderr, ignoring any failure.
pub fn error_line(message: impl Display) {
    write_line(&mut std::io::stderr(), &message);
}

/// Writes `message` and a newline to stdout and flushes it, ignoring any failure.
pub fn output_line(message: impl Display) {
    write_line(&mut std::io::stdout(), &message);
}

/// One `write_all` for the whole line, so lines from two threads do not interleave on unbuffered
/// stderr.
fn write_line(out: &mut dyn Write, message: &dyn Display) {
    let mut line = String::new();
    // A `Display` that fails leaves what it wrote; `format!` would panic instead.
    let _ = write!(line, "{message}");
    line.push('\n');
    let _ = out.write_all(line.as_bytes());
    let _ = out.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Recorder {
        writes: Vec<Vec<u8>>,
    }

    impl Write for Recorder {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.writes.push(buf.to_vec());
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    struct Closed;

    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
    }

    struct Failing;

    impl Display for Failing {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("half")?;
            Err(std::fmt::Error)
        }
    }

    #[test]
    fn a_line_is_one_write_with_its_newline() {
        let mut out = Recorder::default();
        write_line(&mut out, &format_args!("frame {}: {}", 7, "saved"));
        assert_eq!(out.writes, [b"frame 7: saved\n".to_vec()]);
    }

    #[test]
    fn a_failing_writer_returns_normally() {
        write_line(&mut Closed, &"nobody reads this");
    }

    #[test]
    fn a_failing_display_does_not_panic() {
        let mut out = Recorder::default();
        write_line(&mut out, &Failing);
        assert_eq!(out.writes, [b"half\n".to_vec()]);
    }
}
