//! **Args** — `--flag value` pairs after a command's positional words.

use std::collections::BTreeMap;

/// Flags as given; each read removes it, so leftovers are reported.
pub struct Args {
    flags: BTreeMap<String, String>,
}

impl Args {
    /// Parse `--name value` pairs.
    pub fn parse(words: &[String]) -> Result<Self, String> {
        let mut flags = BTreeMap::new();
        let mut it = words.iter();
        while let Some(w) = it.next() {
            let name = w
                .strip_prefix("--")
                .ok_or_else(|| format!("unexpected argument {w:?} (flags are --name value)"))?;
            let value = it.next().ok_or_else(|| format!("--{name} needs a value"))?;
            if flags.insert(name.to_string(), value.clone()).is_some() {
                return Err(format!("--{name} given twice"));
            }
        }
        Ok(Self { flags })
    }

    /// A required flag's value.
    pub fn required(&mut self, name: &str) -> Result<String, String> {
        self.flags
            .remove(name)
            .ok_or_else(|| format!("--{name} is required"))
    }

    /// An optional flag parsed as `T`.
    pub fn optional<T: std::str::FromStr>(&mut self, name: &str) -> Result<Option<T>, String> {
        self.flags
            .remove(name)
            .map(|v| {
                v.parse()
                    .map_err(|_| format!("--{name}: cannot read {v:?}"))
            })
            .transpose()
    }

    /// Fail on any flag no one read.
    pub fn finish(self) -> Result<(), String> {
        match self.flags.keys().next() {
            Some(name) => Err(format!("unknown flag --{name}")),
            None => Ok(()),
        }
    }
}
