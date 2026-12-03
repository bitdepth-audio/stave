//! Plugin safe mode: a plugin that takes the app down while loading is
//! not loaded again until the user says so.
//!
//! Before a plugin opens, its id is written to a breadcrumb file; once it
//! is open the breadcrumb goes. A breadcrumb found at launch means the
//! last launch died opening that plugin: it joins the blocklist (kept
//! beside the preferences), and its inserts stay unloaded, shown as
//! disabled, until it is allowed again.

use std::fs;
use std::path::PathBuf;

fn support() -> PathBuf {
    crate::projects::support()
}

fn breadcrumb() -> PathBuf {
    support().join("loading-plugin")
}

fn blocklist_path() -> PathBuf {
    support().join("blocked-plugins.json")
}

/// Plugins not to load.
#[derive(Default, Debug, Clone)]
pub struct Blocklist {
    pub plugins: Vec<String>,
    /// Blocked at this launch (the window says so once).
    pub just_blocked: Option<String>,
}

impl Blocklist {
    /// Read the blocklist, adding the plugin a crash left in the breadcrumb.
    pub fn load() -> Blocklist {
        let mut plugins: Vec<String> = fs::read(blocklist_path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let just_blocked = fs::read_to_string(breadcrumb())
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if let Some(p) = &just_blocked {
            if !plugins.contains(p) {
                plugins.push(p.clone());
            }
            let _ = fs::remove_file(breadcrumb());
        }
        let list = Blocklist {
            plugins,
            just_blocked,
        };
        list.save();
        list
    }

    fn save(&self) {
        // Best effort: an unwritable list only means a crash may repeat.
        let _ = fs::create_dir_all(support());
        if let Ok(b) = serde_json::to_vec_pretty(&self.plugins) {
            let _ = fs::write(blocklist_path(), b);
        }
    }

    pub fn blocked(&self, plugin: &str) -> bool {
        self.plugins.iter().any(|p| p == plugin)
    }

    /// Let `plugin` load again.
    pub fn allow(&mut self, plugin: &str) {
        self.plugins.retain(|p| p != plugin);
        self.save();
    }
}

/// Run `open` with `plugin`'s breadcrumb down, so a crash inside it is
/// remembered.
pub fn guarded<T>(plugin: &str, open: impl FnOnce() -> T) -> T {
    let _ = fs::create_dir_all(support());
    let _ = fs::write(breadcrumb(), plugin);
    let out = open();
    let _ = fs::remove_file(breadcrumb());
    out
}
