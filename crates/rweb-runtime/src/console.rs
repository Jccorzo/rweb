//! A tab's console: what page code prints, kept for the embedder's devtools and bounded in
//! bytes.
//!
//! Every engine the runtime makes is sandboxed, so page code has no output of its own: hot-ui
//! refuses `println!`, `print!`, `eprintln!`, `eprint!` and `dbg!` in a sandboxed engine unless
//! the embedder gives it a sink. The runtime gives each page's engine one that appends to its
//! tab's [`Console`]: the text never reaches the host process's stdout or stderr. The console
//! holds at most [`crate::RuntimeLimits::max_console_bytes`]; the oldest lines go first, and a
//! line longer than the whole bound is cut. A page that prints without end costs its fuel and
//! never more memory than the bound.

use std::collections::VecDeque;

use hot_ui::OutputStream;

use crate::bridge::PageId;

/// Bytes a line costs beyond its text, so that empty lines are bounded too.
pub const LINE_OVERHEAD: usize = 32;

/// Which macro printed a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    /// `println!`, `print!`.
    Stdout,
    /// `eprintln!`, `eprint!`, `dbg!`.
    Stderr,
}

impl From<OutputStream> for Stream {
    fn from(s: OutputStream) -> Self {
        match s {
            OutputStream::Stdout => Self::Stdout,
            _ => Self::Stderr,
        }
    }
}

/// One print.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleLine {
    /// The stream.
    pub stream: Stream,
    /// The page whose code printed it, when a page was running.
    pub page: Option<PageId>,
    /// The text, as printed (a `println!` ends in `\n`); cut to fit the bound.
    pub text: String,
}

impl ConsoleLine {
    fn cost(&self) -> usize {
        self.text.len() + LINE_OVERHEAD
    }
}

/// A tab's console. See the module documentation.
#[derive(Clone, Debug)]
pub struct Console {
    lines: VecDeque<ConsoleLine>,
    bytes: usize,
    limit: usize,
    dropped: u64,
}

impl Console {
    /// An empty console that holds at most `limit` bytes.
    pub fn new(limit: usize) -> Self {
        Self {
            lines: VecDeque::new(),
            bytes: 0,
            limit,
            dropped: 0,
        }
    }

    /// Appends a line, dropping the oldest ones to stay within the bound. A text longer than
    /// the bound is cut at a character boundary and marked with `…`.
    pub fn push(&mut self, stream: Stream, page: Option<PageId>, text: &str) {
        let room = self.limit.saturating_sub(LINE_OVERHEAD);
        if room == 0 {
            self.dropped += 1;
            return;
        }
        let text = if text.len() <= room {
            text.to_owned()
        } else {
            let mut end = room.saturating_sub('…'.len_utf8());
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            format!("{}…", &text[..end])
        };
        let line = ConsoleLine { stream, page, text };
        while self.bytes + line.cost() > self.limit {
            let Some(old) = self.lines.pop_front() else {
                break;
            };
            self.bytes -= old.cost();
            self.dropped += 1;
        }
        self.bytes += line.cost();
        self.lines.push_back(line);
    }

    /// The lines held, oldest first.
    pub fn lines(&self) -> impl Iterator<Item = &ConsoleLine> {
        self.lines.iter()
    }

    /// The bytes held, overhead included (at most the bound).
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// How many lines were dropped to stay within the bound.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Empties the console (the dropped count stays).
    pub fn clear(&mut self) {
        self.lines.clear();
        self.bytes = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_oldest_lines_go_and_a_long_line_is_cut() {
        let mut c = Console::new(LINE_OVERHEAD * 3 + 10);
        for i in 0..5 {
            c.push(Stream::Stdout, None, &format!("{i}\n"));
        }
        let texts: Vec<&str> = c.lines().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["2\n", "3\n", "4\n"]);
        assert_eq!(c.dropped(), 2);
        assert!(c.bytes() <= LINE_OVERHEAD * 3 + 10);

        c.push(Stream::Stderr, Some(PageId(1)), &"é".repeat(1000));
        let last: Vec<&ConsoleLine> = c.lines().collect();
        assert_eq!(last.len(), 1);
        assert!(last[0].text.ends_with('…'));
        assert!(c.bytes() <= LINE_OVERHEAD * 3 + 10);
        assert_eq!(c.dropped(), 5);
    }
}
