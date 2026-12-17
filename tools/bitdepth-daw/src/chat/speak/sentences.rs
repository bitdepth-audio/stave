//! A reply's text, as it streams in, cut into sentences to say one at a
//! time: each is handed out as soon as its end has arrived, so speech can
//! start while the model is still writing. Code blocks, tables and rules
//! are dropped whole; the prose's markdown is cleaned (clean.rs).

use super::clean::{line_start, speakable};

/// What the line being read is, once its start has arrived.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Line {
    /// At the start of a line, not yet seen enough to tell.
    Start,
    Prose,
    /// Code, a table row, a rule: dropped through its end.
    Skip,
}

#[derive(Debug)]
pub struct Sentences {
    /// Arrived and not yet handed out (from the current position on).
    pending: String,
    line: Line,
    /// Inside a fenced code block.
    fence: bool,
}

impl Default for Sentences {
    fn default() -> Self {
        Sentences {
            pending: String::new(),
            line: Line::Start,
            fence: false,
        }
    }
}

impl Sentences {
    /// Take in more of the reply; the sentences it completed, to say.
    pub fn push(&mut self, text: &str) -> Vec<String> {
        self.pending.push_str(text);
        let mut out = Vec::new();
        while self.step(&mut out, false) {}
        out
    }

    /// The reply (or this part of it) ended: whatever is left, as one
    /// last sentence. Ready for more afterwards, from a fresh line.
    pub fn finish(&mut self) -> Option<String> {
        let mut out = Vec::new();
        while self.step(&mut out, true) {}
        let last = (self.line == Line::Prose)
            .then(|| speakable(&self.pending))
            .flatten();
        out.extend(last);
        self.pending.clear();
        self.line = Line::Start;
        self.fence = false;
        (!out.is_empty()).then(|| out.join(" "))
    }

    /// Hand out one piece if it is complete; false when more must arrive.
    /// `end`: nothing more is coming, so a line's start need not wait.
    fn step(&mut self, out: &mut Vec<String>, end: bool) -> bool {
        match self.line {
            Line::Start => self.classify(end),
            Line::Skip => match self.pending.find('\n') {
                Some(i) => {
                    self.pending.drain(..=i);
                    self.line = Line::Start;
                    true
                }
                None => {
                    self.pending.clear();
                    false
                }
            },
            Line::Prose => {
                let Some((cut, newline)) = boundary(&self.pending) else {
                    return false;
                };
                let piece: String = self.pending.drain(..cut).collect();
                out.extend(speakable(&piece));
                if newline {
                    self.line = Line::Start;
                }
                true
            }
        }
    }

    /// Decide what the line now starting is, once its first word is in.
    fn classify(&mut self, end: bool) -> bool {
        let first_line = self.pending.split('\n').next().unwrap_or("");
        let complete = self.pending.contains('\n');
        let head = first_line.trim_start();
        if !complete && !end && !head.contains(char::is_whitespace) {
            return false;
        }
        if head.is_empty() {
            if !complete {
                return false;
            }
            self.pending.drain(..=first_line.len());
            return true;
        }
        if head.starts_with("```") || head.starts_with("~~~") {
            self.fence = !self.fence;
            self.line = Line::Skip;
        } else if self.fence || head.starts_with('|') || rule(head) {
            self.line = Line::Skip;
        } else {
            let marker = first_line.len() - line_start(first_line).len();
            self.pending.drain(..marker);
            self.line = Line::Prose;
        }
        true
    }
}

/// Where the first sentence in `s` ends (just past it), and whether it
/// ends at the line's end: a `.`, `!` or `?` (and any closing quote or
/// bracket) followed by a space, or a newline.
fn boundary(s: &str) -> Option<(usize, bool)> {
    let b = s.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if c == b'\n' {
            return Some((i + 1, true));
        }
        if matches!(c, b'.' | b'!' | b'?') {
            let mut j = i + 1;
            while j < b.len() && matches!(b[j], b'"' | b'\'' | b')' | b']' | b'*' | b'_') {
                j += 1;
            }
            if j < b.len() && b[j] == b' ' {
                return Some((j + 1, false));
            }
        }
    }
    None
}

/// A horizontal rule or a table's divider: `---`, `***`, `|:--|--:|`.
fn rule(head: &str) -> bool {
    let t = head.trim();
    t.len() >= 3
        && t.chars()
            .all(|c| matches!(c, '-' | '=' | '*' | '_' | ':' | '|' | ' '))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything `chunks` streams in to say, in order.
    fn said(chunks: &[&str]) -> Vec<String> {
        let mut s = Sentences::default();
        let mut out: Vec<String> = chunks.iter().flat_map(|c| s.push(c)).collect();
        out.extend(s.finish());
        out
    }

    #[test]
    fn sentences_come_out_as_soon_as_they_end() {
        let mut s = Sentences::default();
        assert!(s.push("Muted the dr").is_empty());
        assert!(
            s.push("ums.").is_empty(),
            "the end needs the space after it"
        );
        assert_eq!(s.push(" Tempo is 96"), vec!["Muted the drums."]);
        assert_eq!(s.push(" BPM! Anything else?"), vec!["Tempo is 96 BPM!"]);
        assert_eq!(s.finish().as_deref(), Some("Anything else?"));
        assert_eq!(s.finish(), None, "finished: nothing left");
    }

    #[test]
    fn numbers_and_closing_marks_do_not_split_wrongly() {
        assert_eq!(
            said(&["Set the bass to -6.5 dB (from 1.0). \"Done.\" Next"]),
            vec!["Set the bass to -6.5 dB (from 1.0).", "\"Done.\"", "Next"]
        );
    }

    #[test]
    fn code_tables_and_rules_are_never_said() {
        let reply = "Here is the state:\n\n```json\n{\"tracks\": [1. 2]}\nMore code. Still code.\n```\n| Track | dB |\n|---|---|\n| Drums | -6 |\n\n---\nAll done.";
        assert_eq!(said(&[reply]), vec!["Here is the state:", "All done."]);
        // The same, a few characters at a time.
        let chunks: Vec<String> = reply
            .chars()
            .collect::<Vec<_>>()
            .chunks(3)
            .map(|c| c.iter().collect())
            .collect();
        let chunks: Vec<&str> = chunks.iter().map(String::as_str).collect();
        assert_eq!(said(&chunks), vec!["Here is the state:", "All done."]);
    }

    #[test]
    fn list_items_and_headings_read_as_lines() {
        assert_eq!(
            said(&[
                "## Tracks\n1. **Drums** at -6 dB\n2. Bass",
                " muted\n- [x] saved"
            ]),
            vec!["Tracks", "Drums at -6 dB", "Bass muted", "saved"]
        );
    }

    #[test]
    fn a_part_that_ends_mid_line_is_said_and_the_next_starts_fresh() {
        let mut s = Sentences::default();
        assert!(s.push("Let me check the tracks").is_empty());
        assert_eq!(s.finish().as_deref(), Some("Let me check the tracks"));
        assert_eq!(s.push("- Drums are muted. "), vec!["Drums are muted."]);
        assert_eq!(s.finish(), None);
        assert!(s.push("```").is_empty());
        assert_eq!(s.finish(), None, "an unclosed fence says nothing");
        assert_eq!(said(&["Ok"]), vec!["Ok"], "a one-word reply");
    }
}
