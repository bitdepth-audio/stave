//! Reloading a plugin in place, with the session playing: every insert of
//! the plugin saves its state into the session, its plugin closes, and the
//! next rebuild opens it again — from a development build's bundle — at
//! the same slot with the same uid, restoring that state. The graph keeps
//! the node and hands it the new processor, so the track never leaves the
//! engine; its automation lanes are published to the new plugin, and the
//! dock reopens its editor (the plugin's labels are new).
//!
//! Opening goes through safe mode as every open does: a build that
//! crashes Bloom while loading is blocked at the next launch.

use std::path::{Path, PathBuf};

use super::Studio;
use crate::develop::install;

impl Studio {
    /// Reload every insert of insert `uid`'s plugin from `from` (a built
    /// bundle), or from a fresh copy of the installed plugin. Main thread
    /// only. Returns how many inserts reloaded.
    pub(super) fn reload_plugin(
        &mut self,
        uid: u32,
        from: Option<PathBuf>,
    ) -> Result<usize, String> {
        let plugin = self
            .session
            .tracks
            .iter()
            .flat_map(|t| t.inserts.iter())
            .find(|i| i.uid == uid)
            .map(|i| i.plugin.clone())
            .ok_or("the insert is gone")?;
        let bundle = match from {
            Some(b) => b,
            None => {
                install::copy_for_loading(Path::new(&plugin), &install::support().join("Loaded"))?
            }
        };
        let host = self
            .plugins
            .get()
            .ok_or("plugins reload on the window's thread")?;
        // Each insert's state as it plays now: what the new build restores.
        let mut uids = Vec::new();
        for ti in 0..self.session.tracks.len() {
            for ii in 0..self.session.tracks[ti].inserts.len() {
                let current = &self.session.tracks[ti].inserts[ii];
                if current.plugin != plugin {
                    continue;
                }
                uids.push(current.uid);
                if let Some(p) = host.plugin_mut(current.uid) {
                    let mut captured = current.clone();
                    p.capture(&mut captured);
                    if captured != *current {
                        self.session.tracks[ti].inserts[ii] = captured;
                    }
                }
            }
        }
        host.load_from(&plugin, bundle.clone());
        for &u in &uids {
            host.unload(u);
        }
        self.builds.insert(plugin, bundle);
        self.rebuild();
        self.publish();
        self.notify();
        let host = self
            .plugins
            .get()
            .ok_or("plugins reload on the window's thread")?;
        let missing = uids.iter().filter(|u| !host.is_loaded(**u)).count();
        if missing > 0 {
            return Err(self
                .notices
                .error_in(super::notice::Domain::Plugin)
                .map_or_else(
                    || format!("{missing} of {} inserts did not open", uids.len()),
                    str::to_string,
                ));
        }
        Ok(uids.len())
    }
}
