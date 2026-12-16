//! The open-file dialog a face's `Gesture::Open` asks for. X11 has no
//! dialog of its own, so the desktop's is run as a program — zenity
//! (GNOME and most others), else kdialog (KDE) — on a helper thread, so
//! the host's loop keeps running while it is open; the file chosen comes
//! back to the view, which delivers it on its next pump. With neither
//! installed nothing opens, and the view says so on stderr.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;

use stave_face::OpenFile;

/// The patterns the request offers, both cases (X11 file systems match
/// case-sensitively): `["*.wav", "*.WAV"]`; `["*"]` for every file.
fn patterns(request: &OpenFile) -> Vec<String> {
    if request.extensions.is_empty() {
        return vec![String::from("*")];
    }
    request
        .extensions
        .iter()
        .flat_map(|e| [format!("*.{e}"), format!("*.{}", e.to_ascii_uppercase())])
        .collect()
}

/// The dialog programs to try, in order, with their arguments.
pub(crate) fn commands(request: &OpenFile) -> Vec<(&'static str, Vec<String>)> {
    let patterns = patterns(request).join(" ");
    vec![
        (
            "zenity",
            vec![
                String::from("--file-selection"),
                format!("--title={}", request.title),
                format!("--file-filter={} | {patterns}", request.title),
            ],
        ),
        (
            "kdialog",
            vec![
                String::from("--title"),
                request.title.to_string(),
                String::from("--getopenfilename"),
                String::from("."),
                format!("{patterns}|{}", request.title),
            ],
        ),
    ]
}

/// The file a dialog program printed (its first line), if it chose one.
pub(crate) fn chosen(stdout: &[u8]) -> Option<PathBuf> {
    let text = String::from_utf8_lossy(stdout);
    let line = text.lines().next()?.trim_end_matches('\r');
    (!line.is_empty()).then(|| PathBuf::from(line))
}

/// A request and the file its dialog chose.
pub(crate) type Answer = (OpenFile, PathBuf);

/// Run the first dialog program installed for `request`, on a thread of
/// its own; the file chosen goes back on `answer`.
pub(crate) fn spawn(request: OpenFile, answer: Sender<Answer>) {
    let spawned = std::thread::Builder::new()
        .name(String::from("stave-open-file"))
        .spawn(move || {
            for (program, args) in commands(&request) {
                let output = Command::new(program)
                    .args(&args)
                    .stdin(Stdio::null())
                    .stderr(Stdio::null())
                    .output();
                // Not installed: try the next. Run: its answer is final
                // (a cancel exits non-zero and prints nothing).
                let Ok(output) = output else { continue };
                if output.status.success() {
                    if let Some(path) = chosen(&output.stdout) {
                        // The view is gone if this fails: nothing to load into.
                        let _ = answer.send((request, path));
                    }
                }
                return;
            }
            eprintln!(
                "stave: no file dialog (install zenity or kdialog) for \"{}\"",
                request.title
            );
        });
    if let Err(e) = spawned {
        eprintln!("stave: the file dialog's thread did not start: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zenity_then_kdialog_each_offer_both_cases() {
        let request = OpenFile::new("Load IR", &["wav", "aiff"], |_| {});
        let c = commands(&request);
        assert_eq!(c[0].0, "zenity");
        assert!(c[0].1.contains(&String::from(
            "--file-filter=Load IR | *.wav *.WAV *.aiff *.AIFF"
        )));
        assert_eq!(c[1].0, "kdialog");
        assert_eq!(c[1].1.last().unwrap(), "*.wav *.WAV *.aiff *.AIFF|Load IR");
    }

    #[test]
    fn the_first_printed_line_is_the_file_and_nothing_is_a_cancel() {
        assert_eq!(chosen(b"/a b/c.wav\n"), Some(PathBuf::from("/a b/c.wav")));
        assert_eq!(chosen(b""), None);
        assert_eq!(chosen(b"\n"), None);
    }
}
