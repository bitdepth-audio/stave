//! One line of a reply's prose, as it should be said: the markdown's
//! marks gone (emphasis, inline code ticks, link targets, bare URLs), the
//! words kept. Lines that are not prose at all (code, tables, rules) never
//! get here: sentences.rs drops them whole.

/// Inline code longer than this is code, not a word: left out, not read.
const SAYABLE_CODE: usize = 24;

/// A line's leading markdown (heading, quote, list or task marker), cut.
pub fn line_start(line: &str) -> &str {
    let mut s = line.trim_start();
    loop {
        let before = s;
        s = s
            .trim_start_matches('#')
            .trim_start_matches('>')
            .trim_start();
        for marker in ["- [ ] ", "- [x] ", "- ", "* ", "+ ", "• "] {
            s = s.strip_prefix(marker).unwrap_or(s);
        }
        // "1. " or "1) "
        let digits = s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if digits > 0 {
            let rest = &s[digits..];
            if let Some(r) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
                s = r;
            }
        }
        if s == before {
            return s;
        }
    }
}

/// `text` (prose, possibly part of a line) with its inline markdown
/// removed and its spaces collapsed; `None` when nothing is left to say.
pub fn speakable(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '`' {
            // Inline code: its words if short, else left out.
            let body = &rest[1..];
            if let Some(end) = body.find('`') {
                let code = &body[..end];
                if code.chars().count() <= SAYABLE_CODE {
                    out.push_str(code);
                }
                rest = &body[end + 1..];
                continue;
            }
            rest = body;
            continue;
        }
        if c == '!' && rest[1..].starts_with('[') {
            // An image: nothing to say.
            if let Some((_, after)) = link(&rest[1..]) {
                rest = after;
                continue;
            }
        }
        if c == '[' {
            if let Some((label, after)) = link(rest) {
                out.push_str(label);
                rest = after;
                continue;
            }
        }
        if rest.starts_with("http://") || rest.starts_with("https://") {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            rest = &rest[end..];
            continue;
        }
        match c {
            '*' | '_' | '~' | '\\' | '<' | '>' | '|' => out.push(' '),
            _ => out.push(c),
        }
        rest = &rest[c.len_utf8()..];
    }
    let said = out.split_whitespace().collect::<Vec<_>>().join(" ");
    said.chars().any(char::is_alphanumeric).then_some(said)
}

/// `[label](target)` at the start of `s`: the label and what follows.
fn link(s: &str) -> Option<(&str, &str)> {
    let close = s.find("](")?;
    let label = &s[1..close];
    if label.contains('\n') {
        return None;
    }
    let after = &s[close + 2..];
    let end = after.find(')')?;
    Some((label, &after[end + 1..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_go_and_words_stay() {
        assert_eq!(
            speakable("**Muted** the _drums_ on `track 2`.").as_deref(),
            Some("Muted the drums on track 2.")
        );
        assert_eq!(
            speakable("See [the manual](https://bitdepth.audio/docs) or https://x.y/z now.")
                .as_deref(),
            Some("See the manual or now.")
        );
        assert_eq!(
            speakable("Ran `curl -s http://127.0.0.1:7350/api/state | jq .tracks` for you.")
                .as_deref(),
            Some("Ran for you."),
            "long inline code is code, not words"
        );
        assert_eq!(speakable("![meter](m.png)"), None, "an image says nothing");
        assert_eq!(speakable(" ** — ** "), None, "no words, nothing to say");
        assert_eq!(speakable("~~old~~ new").as_deref(), Some("old new"));
    }

    #[test]
    fn leading_markers_are_cut() {
        assert_eq!(line_start("## Your tracks"), "Your tracks");
        assert_eq!(line_start("  - Drums at -6 dB"), "Drums at -6 dB");
        assert_eq!(line_start("12. Bass"), "Bass");
        assert_eq!(line_start("> - [x] done"), "done");
        assert_eq!(line_start("3 tracks are armed"), "3 tracks are armed");
        assert_eq!(line_start("-6 dB"), "-6 dB", "a minus sign is not a bullet");
    }
}
