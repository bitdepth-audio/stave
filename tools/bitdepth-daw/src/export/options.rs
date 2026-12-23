//! What an export renders and writes: the range, the sources (the
//! mixdown and/or a dry stem per track), the format and normalization,
//! and the folder.

use std::path::PathBuf;

use super::wav::Format;

/// The stretch of song an export covers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Range {
    /// From the start to the last clip's end, plus the tail until silence (at most 10 s).
    Song,
    /// The loop region, exactly.
    Loop,
    /// Beats `a` to `b`, exactly (the arrangement's selection).
    Beats(f64, f64),
}

/// Gain applied to everything written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Normalize {
    Off,
    /// The mixdown's true peak to −1 dBTP (stems get the same gain, so they still sum to it).
    TruePeak,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub range: Range,
    /// Write the mixdown (Main).
    pub main: bool,
    /// Render Main before its master chain. Stems are always pre-master.
    pub master: bool,
    /// Write each track's post-fader output (sends' returns not included: they get their own stems).
    pub stems: bool,
    pub format: Format,
    pub normalize: Normalize,
    /// Where the files go (`None`: the project's `Exports` folder).
    pub folder: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            range: Range::Song,
            main: true,
            master: true,
            stems: false,
            format: Format::Pcm24,
            normalize: Normalize::Off,
            folder: None,
        }
    }
}

impl Options {
    /// From API query values: `range=song|loop|A:B` (beats), `main=on|off`,
    /// `stems=on|off`, `master=on|off`, `format=24|32f`, `normalize=none|-1`, `folder=PATH`.
    pub fn parse(get: &dyn Fn(&str) -> Option<String>) -> Result<Options, String> {
        let on = |k: &str, default: bool| match get(k).as_deref() {
            None => Ok(default),
            Some("on" | "true") => Ok(true),
            Some("off" | "false") => Ok(false),
            Some(v) => Err(format!("{k} must be on or off, not `{v}`")),
        };
        let range = match get("range").as_deref() {
            None | Some("song") => Range::Song,
            Some("loop") => Range::Loop,
            Some(v) => {
                let (a, b) = v
                    .split_once(':')
                    .and_then(|(a, b)| {
                        Some((
                            a.parse::<f64>().ok().filter(|x| x.is_finite())?,
                            b.parse::<f64>().ok().filter(|x| x.is_finite())?,
                        ))
                    })
                    .ok_or_else(|| format!("range must be song, loop or A:B (beats), not `{v}`"))?;
                Range::Beats(a, b)
            }
        };
        let format = match get("format").as_deref() {
            None | Some("24") => Format::Pcm24,
            Some("32f") => Format::Float32,
            Some(v) => return Err(format!("format must be 24 or 32f, not `{v}`")),
        };
        let normalize = match get("normalize").as_deref() {
            None | Some("none") => Normalize::Off,
            Some("-1") => Normalize::TruePeak,
            Some(v) => return Err(format!("normalize must be none or -1, not `{v}`")),
        };
        let o = Options {
            range,
            main: on("main", true)?,
            master: on("master", true)?,
            stems: on("stems", false)?,
            format,
            normalize,
            folder: get("folder").filter(|f| !f.is_empty()).map(PathBuf::from),
        };
        if !o.main && !o.stems {
            return Err("nothing to export: turn on main or stems".into());
        }
        Ok(o)
    }
}
