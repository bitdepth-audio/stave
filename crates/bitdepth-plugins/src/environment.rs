//! Reading folders from the environment. The environment is a lookup,
//! so a test names its own; the plugin folders (`catalog/roots.rs`) and
//! Bloom's settings folders read through this.

use std::ffi::OsString;
use std::path::PathBuf;

/// The folder a set variable names (an empty one names none).
pub fn folder(var: &impl Fn(&str) -> Option<OsString>, name: &str) -> Option<PathBuf> {
    var(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_set_variable_names_a_folder_and_an_empty_one_names_none() {
        let var = |name: &str| match name {
            "HOME" => Some(OsString::from("/u/a")),
            "EMPTY" => Some(OsString::new()),
            _ => None,
        };
        assert_eq!(folder(&var, "HOME"), Some(PathBuf::from("/u/a")));
        assert_eq!(folder(&var, "EMPTY"), None);
        assert_eq!(folder(&var, "UNSET"), None);
    }
}
