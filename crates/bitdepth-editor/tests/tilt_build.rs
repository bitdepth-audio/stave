//! The Tilt library the plugin tests install is built in a target
//! directory of its own. Built in the one the tests were called from (a
//! CI step's, shared with the step that compiles the doctests against
//! it), cargo resolves Tilt alone, with other features, into the same
//! build directory while those doctests compile: the gate's stave-guide
//! doctests then found two builds of `stave` (`Tilt: stave::Plugin` not
//! satisfied).

mod support;

use std::path::Path;

#[test]
fn tilt_is_built_in_a_target_directory_of_its_own() {
    let library = support::tilt::library();
    let own = Path::new(env!("CARGO_TARGET_TMPDIR"));
    assert!(
        library.starts_with(own),
        "Tilt was built at {}, not under {}",
        library.display(),
        own.display()
    );
}
