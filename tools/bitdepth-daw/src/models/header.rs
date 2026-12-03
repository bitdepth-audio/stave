//! A model file's JSON members without its weights. A `.nam` document
//! (and a `.replica.json`, which is one) is a top-level object whose
//! `weights` array is nearly all of the file; the members that describe
//! the model sit before it (`version`, `metadata`, `architecture`,
//! `config`) and after it (`sample_rate`, a Replica model's `metadata`
//! and `replica` block). So the head is read up to the `weights` key and
//! the tail from the array's closing bracket on; the numbers in between
//! are never read.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::{Map, Value};

/// The first read of each end; it grows fourfold while a member runs past it.
const FIRST: usize = 64 * 1024;
/// The most read from each end before giving up on finding the members.
const MOST: usize = 4 * 1024 * 1024;

/// Every top-level member of the model file at `path` except `weights`.
pub fn read(path: &Path) -> Result<Map<String, Value>, String> {
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let len = f.metadata().map_err(|e| e.to_string())?.len() as usize;
    let mut want = FIRST.min(len);
    let (mut members, weights_at) = loop {
        let head = read_at(&mut f, 0, want)?;
        match head_members(&head, want == len) {
            Ok(found) => break found,
            Err(Need::More) if want < len && want < MOST => want = (want * 4).min(len).min(MOST),
            Err(Need::More) => return Err("the model's header is too long or cut short".into()),
            Err(Need::Bad(e)) => return Err(e),
        }
    };
    let Some(at) = weights_at else {
        return Ok(members);
    };
    let mut want = FIRST.min(len - at);
    loop {
        let start = len - want;
        let tail = read_at(&mut f, start, want)?;
        if let Some(after) = tail_members(&tail) {
            members.extend(after);
            return Ok(members);
        }
        if start == at || want >= MOST {
            // Nothing after the weights parses: the head is all there is to say.
            return Ok(members);
        }
        want = (want * 4).min(len - at).min(MOST);
    }
}

fn read_at(f: &mut File, start: usize, n: usize) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; n];
    f.seek(SeekFrom::Start(start as u64))
        .map_err(|e| e.to_string())?;
    f.read_exact(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf)
}

enum Need {
    /// The head ended inside a member.
    More,
    Bad(String),
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// One JSON value at `b[i..]` and where it ends. `whole`: `b` is the
/// whole file (a value reaching its end is complete, not cut short).
fn value_at(b: &[u8], i: usize, whole: bool) -> Result<(Value, usize), Need> {
    let mut it = serde_json::Deserializer::from_slice(&b[i..]).into_iter::<Value>();
    match it.next() {
        Some(Ok(v)) => {
            let end = i + it.byte_offset();
            // A number running to the buffer's end may go on past it.
            if end >= b.len() && !whole {
                return Err(Need::More);
            }
            Ok((v, end))
        }
        Some(Err(e)) if e.is_eof() => Err(Need::More),
        Some(Err(e)) => Err(Need::Bad(format!("not a model file ({e})"))),
        None => Err(Need::More),
    }
}

/// The members before `weights`, and where the weights' value starts
/// (`None`: the object has no weights).
fn head_members(b: &[u8], whole: bool) -> Result<(Map<String, Value>, Option<usize>), Need> {
    let mut i = skip_ws(b, 0);
    match b.get(i) {
        Some(b'{') => i += 1,
        Some(_) => return Err(Need::Bad("not a model file (no JSON object)".into())),
        None => return Err(Need::More),
    }
    let mut out = Map::new();
    loop {
        i = skip_ws(b, i);
        match b.get(i) {
            Some(b'}') => return Ok((out, None)),
            Some(b',') => {
                i += 1;
                continue;
            }
            Some(b'"') => {}
            Some(_) => return Err(Need::Bad("not a model file (bad JSON)".into())),
            None => return Err(Need::More),
        }
        let (key, end) = value_at(b, i, whole)?;
        let Value::String(key) = key else {
            return Err(Need::Bad("not a model file (bad JSON)".into()));
        };
        i = skip_ws(b, end);
        match b.get(i) {
            Some(b':') => i = skip_ws(b, i + 1),
            Some(_) => return Err(Need::Bad("not a model file (bad JSON)".into())),
            None => return Err(Need::More),
        }
        if key == "weights" {
            return Ok((out, Some(i)));
        }
        let (v, end) = value_at(b, i, whole)?;
        out.insert(key, v);
        i = end;
    }
}

/// The members after the weights array, from a tail of the file that
/// holds its closing bracket. Each `]` from the end back is tried: only
/// the weights' own is followed by `, "key": value …` to the object's
/// close and the end of the file (a bracket inside a later member leaves
/// that member's closing braces over).
fn tail_members(b: &[u8]) -> Option<Map<String, Value>> {
    let brackets: Vec<usize> = b
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, c)| **c == b']')
        .map(|(i, _)| i)
        .take(4096)
        .collect();
    brackets.into_iter().find_map(|at| rest_members(b, at + 1))
}

/// `(, "key": value)* }` and nothing but space after it, from `b[i..]`.
fn rest_members(b: &[u8], mut i: usize) -> Option<Map<String, Value>> {
    let mut out = Map::new();
    loop {
        i = skip_ws(b, i);
        match b.get(i)? {
            b'}' => return (skip_ws(b, i + 1) == b.len()).then_some(out),
            b',' => i = skip_ws(b, i + 1),
            _ => return None,
        }
        let (Value::String(key), end) = value_at(b, i, true).ok()? else {
            return None;
        };
        i = skip_ws(b, end);
        if b.get(i) != Some(&b':') {
            return None;
        }
        let (v, end) = value_at(b, i + 1, true).ok()?;
        out.insert(key, v);
        i = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(name: &str, text: &str) -> std::path::PathBuf {
        let dir = crate::projects::scratch(name);
        let p = dir.join("m.nam");
        std::fs::write(&p, text).unwrap();
        p
    }

    #[test]
    fn members_on_both_sides_of_the_weights_are_read() {
        let weights: Vec<String> = (0..200_000)
            .map(|i| format!("{:.6}", (i as f64 * 0.37).sin()))
            .collect();
        let text = format!(
            "{{\"version\": \"0.5.4\", \"metadata\": {{\"name\": \"A]mp\", \"dims\": [1, 2]}}, \"architecture\": \"LSTM\", \"config\": {{\"hidden_size\": 16}}, \"weights\": [{}], \"sample_rate\": 44100, \"replica\": {{\"size\": \"lstm16\", \"d\": [[1], [2]]}}}}\n",
            weights.join(", ")
        );
        assert!(
            text.len() > 4 * FIRST,
            "big enough that the weights are skipped"
        );
        let m = read(&write("header-both", &text)).unwrap();
        assert_eq!(m["architecture"], "LSTM");
        assert_eq!(m["metadata"]["name"], "A]mp");
        assert_eq!(m["sample_rate"], 44100);
        assert_eq!(m["replica"]["size"], "lstm16");
        assert!(!m.contains_key("weights"));
    }

    #[test]
    fn a_head_member_cut_by_the_first_read_is_read_whole() {
        let long = "x".repeat(FIRST + 10);
        let text = format!("{{\"metadata\": {{\"name\": \"{long}\"}}, \"weights\": [1, 2], \"sample_rate\": 48000}}");
        let m = read(&write("header-long", &text)).unwrap();
        assert_eq!(
            m["metadata"]["name"].as_str().map(str::len),
            Some(long.len())
        );
        assert_eq!(m["sample_rate"], 48000);
    }

    #[test]
    fn something_else_is_refused() {
        assert!(read(&write("header-bad", "RIFF....WAVE")).is_err());
        assert!(read(&write("header-cut", "{\"version\": \"0.5")).is_err());
    }
}
