//! What a host tool opens: a VST3 bundle, a CLAP plugin (a `.clap`
//! path), an Audio Unit (`au:<name>`, or a `.component` path — that
//! bundle, registered in-process — macOS) or a catalog stage
//! (`stage:<name>`), behind one type so every tool accepts all four;
//! and [`Opened::split`], which makes any of them a real-time
//! [`Processor`] plus a main-thread [`Controller`].

use std::path::{Path, PathBuf};

use crate::clap::{ClapError, ClapInstance};
use crate::config::HostConfig;
use crate::instance::Instance;
use crate::plugin::{HostError, LoadedPlugin};
use crate::realtime::{Controller, Processor};
use crate::stages::{self, CatalogInstance};

#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("could not open {}", path.display())]
    Plugin {
        path: PathBuf,
        #[source]
        source: HostError,
    },
    #[error("could not open the CLAP plugin {}", path.display())]
    Clap {
        path: PathBuf,
        #[source]
        source: ClapError,
    },
    #[error("could not enter the linked plugin")]
    Linked(#[source] HostError),
    #[error("could not open the Audio Unit '{query}'")]
    AudioUnit {
        query: String,
        #[source]
        source: AuOpenError,
    },
    #[error("no stage '{name}' (catalog: {})", catalog.join(", "))]
    UnknownModule {
        name: String,
        catalog: Vec<&'static str>,
    },
}

#[cfg(target_os = "macos")]
pub use crate::au::AuError as AuOpenError;

/// Audio Units are a macOS format.
#[cfg(not(target_os = "macos"))]
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error("Audio Units are hosted on macOS only")]
pub struct AuOpenError;

pub enum Opened {
    Plugin(Box<LoadedPlugin>),
    Clap(Box<ClapInstance>),
    #[cfg(target_os = "macos")]
    AudioUnit(Box<crate::au::AuInstance>),
    Stage(CatalogInstance),
}

impl Opened {
    pub fn open(path: &Path, config: HostConfig) -> Result<Self, OpenError> {
        #[cfg(target_os = "macos")]
        if path.extension().is_some_and(|e| e == "component")
            && path.join("Contents/Info.plist").is_file()
        {
            return open_au_bundle(path, config);
        }
        if path
            .extension()
            .is_some_and(|e| e == crate::clap::EXTENSION)
        {
            return ClapInstance::open(path, config)
                .map(|c| Self::Clap(Box::new(c)))
                .map_err(|source| OpenError::Clap {
                    path: path.to_path_buf(),
                    source,
                });
        }
        if let Some(query) = au_query(path) {
            return open_au(&query, config);
        }
        let Some(name) = stage_name(path) else {
            return LoadedPlugin::open(path, config)
                .map(|p| Self::Plugin(Box::new(p)))
                .map_err(|source| OpenError::Plugin {
                    path: path.to_path_buf(),
                    source,
                });
        };
        let stage = stages::find(name).ok_or_else(|| OpenError::UnknownModule {
            name: name.to_string(),
            catalog: stages::CATALOG
                .iter()
                .chain(stages::REFERENCES)
                .map(|m| m.name)
                .collect(),
        })?;
        Ok(Self::Stage(CatalogInstance::new(stage, &config)))
    }

    pub fn instance(&mut self) -> &mut dyn Instance {
        match self {
            Self::Plugin(p) => p.as_mut(),
            Self::Clap(c) => c.as_mut(),
            #[cfg(target_os = "macos")]
            Self::AudioUnit(a) => a.as_mut(),
            Self::Stage(m) => m,
        }
    }

    pub fn into_instance(self) -> Box<dyn Instance> {
        self.into_send()
    }

    /// The instance, to move to another thread (one at a time).
    pub fn into_send(self) -> Box<dyn Instance + Send> {
        match self {
            Self::Plugin(p) => p,
            Self::Clap(c) => c,
            #[cfg(target_os = "macos")]
            Self::AudioUnit(a) => a,
            Self::Stage(m) => Box::new(m),
        }
    }

    pub fn name(&self) -> String {
        match self {
            Self::Plugin(p) => p.info().class.name.clone(),
            Self::Clap(c) => c.info().name.clone(),
            #[cfg(target_os = "macos")]
            Self::AudioUnit(a) => format!("{}{}", crate::au::PREFIX, a.component().full_name()),
            Self::Stage(m) => format!("{}{}", stages::PREFIX, m.name()),
        }
    }

    /// The vendor a host files the plugin's presets under: the VST3
    /// class's (else its factory's), the CLAP descriptor's.
    pub fn vendor(&self) -> String {
        match self {
            Self::Plugin(p) => {
                let info = p.info();
                match (&info.class.vendor, &info.factory_vendor) {
                    (class, Some(factory)) if class.is_empty() => factory.clone(),
                    (class, _) => class.clone(),
                }
            }
            Self::Clap(c) => c.info().vendor.clone(),
            #[cfg(target_os = "macos")]
            Self::AudioUnit(_) => String::new(),
            Self::Stage(_) => String::new(),
        }
    }
}

impl Opened {
    /// The real-time half and the main-thread half, for an engine that
    /// runs the processor on its own threads (see [`crate::realtime`]).
    /// Call it on the main thread: the controller stays there.
    pub fn split(self) -> (Box<dyn Processor>, Controller) {
        fn boxed<P: Processor + 'static>(
            (p, c): (P, Controller),
        ) -> (Box<dyn Processor>, Controller) {
            (Box::new(p), c)
        }
        match self {
            Self::Plugin(p) => boxed(p.split()),
            Self::Clap(c) => boxed(c.split()),
            #[cfg(target_os = "macos")]
            Self::AudioUnit(a) => boxed(a.split()),
            Self::Stage(m) => boxed(m.split()),
        }
    }
}

/// The Audio Unit a path names (`au:<name>`, a `.component` bundle), or
/// `None` for anything else.
pub fn au_query(path: &Path) -> Option<String> {
    let s = path.to_str()?;
    if let Some(q) = s.strip_prefix("au:") {
        return Some(q.trim().to_string());
    }
    (path.extension()? == "component")
        .then(|| path.file_stem().map(|s| s.to_string_lossy().into_owned()))?
}

#[cfg(target_os = "macos")]
fn open_au(query: &str, config: HostConfig) -> Result<Opened, OpenError> {
    crate::au::AuInstance::open(query, config)
        .map(|a| Opened::AudioUnit(Box::new(a)))
        .map_err(|source| OpenError::AudioUnit {
            query: query.to_string(),
            source,
        })
}

/// A `.component` bundle on disk: that bundle, registered in-process.
#[cfg(target_os = "macos")]
fn open_au_bundle(path: &Path, config: HostConfig) -> Result<Opened, OpenError> {
    let query = path.display().to_string();
    crate::au::AuInstance::open_bundle(path, config)
        .map(|a| Opened::AudioUnit(Box::new(a)))
        .map_err(|source| OpenError::AudioUnit {
            query: query.to_string(),
            source,
        })
}

#[cfg(not(target_os = "macos"))]
fn open_au(query: &str, _config: HostConfig) -> Result<Opened, OpenError> {
    Err(OpenError::AudioUnit {
        query: query.to_string(),
        source: AuOpenError,
    })
}

/// `filter/peak` for `stage:filter/peak`; `None` for a bundle path.
pub fn stage_name(path: &Path) -> Option<&str> {
    path.to_str()?.strip_prefix(stages::PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_modules_by_name_and_lists_the_catalog_on_a_miss() {
        let config = HostConfig {
            max_block: std::num::NonZeroUsize::new(64).unwrap(),
            ..HostConfig::default()
        };
        let mut t = Opened::open(Path::new("stage:coupler"), config).unwrap();
        assert_eq!(t.name(), "stage:coupler");
        assert_eq!(t.instance().layout().outputs, 2);
        let Err(e) = Opened::open(Path::new("stage:nope"), config) else {
            panic!("opened a missing stage")
        };
        assert!(
            matches!(&e, OpenError::UnknownModule { catalog, .. } if catalog.contains(&"filter/peak"))
        );
    }

    #[test]
    fn clap_paths_open_through_the_clap_host() {
        let Err(e) = Opened::open(
            Path::new("/nonexistent/Missing.clap"),
            HostConfig::default(),
        ) else {
            panic!("opened a missing CLAP")
        };
        assert!(matches!(e, OpenError::Clap { .. }), "{e}");
    }

    #[test]
    fn a_split_stage_takes_changes_by_index() {
        use crate::realtime::{Block, ParamChange};
        let config = HostConfig {
            max_block: std::num::NonZeroUsize::new(64).unwrap(),
            ..HostConfig::default()
        };
        let (mut p, mut c) = Opened::open(Path::new("stage:filter/peak"), config)
            .unwrap()
            .split();
        assert_eq!(c.name(), "stage:filter/peak");
        let db = c.param_index("db").unwrap();
        let x = [0.1f32; 64];
        let (mut l, mut r) = ([0.0f32; 64], [0.0f32; 64]);
        let change = ParamChange::new(0, db, c.to_normalized(db, -12.0).unwrap());
        p.process(
            &[&x, &x],
            &mut [&mut l, &mut r],
            &Block::new(&[], &[change]),
        );
        assert!((c.value(db).unwrap() + 12.0).abs() < 1e-9);
    }
}
