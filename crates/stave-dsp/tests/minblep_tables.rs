//! Regenerates `src/primitives/osc/blep/tables.bin`, the minBLEP tables,
//! from their design:
//!
//! ```sh
//! STAVE_BLESS=1 cargo test -p stave-dsp --test it minblep_tables::
//! ```
//!
//! Without `STAVE_BLESS` it does nothing; the library's own
//! `tables_match_their_design` holds the committed tables to the design.

#[test]
#[cfg_attr(miri, ignore = "writes a file")]
fn regenerate_when_blessing() {
    if std::env::var_os("STAVE_BLESS").is_none() {
        return;
    }
    let (step, ramp, delay, len) = stave_dsp::primitives::osc::__minblep_design();
    // DELAY and LEN in blep/tables.rs are written by hand.
    assert_eq!(
        (delay, len),
        (3, 65),
        "update DELAY and LEN in blep/tables.rs"
    );
    let bytes: Vec<u8> = step
        .iter()
        .chain(&ramp)
        .flat_map(|x| x.to_le_bytes())
        .collect();
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/primitives/osc/blep/tables.bin"
    );
    std::fs::write(path, bytes).expect("write blep/tables.bin");
}
