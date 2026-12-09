//! The minBLEP step and ramp residuals: `tables.bin` holds the step then
//! the ramp as little-endian `f64`. `tables_match_their_design` holds the
//! file to [`super::MinBlep::design`];
//! `STAVE_BLESS=1 cargo test -p stave-dsp --test it minblep_tables::` rewrites it.

pub(super) const DELAY: usize = 3;
pub(super) const LEN: usize = 65;

const BYTES: &[u8] = include_bytes!("tables.bin");
/// Points per table.
const N: usize = BYTES.len() / 16;

const fn table(first: usize) -> [f64; N] {
    let mut out = [0.0; N];
    let mut i = 0;
    while i < N {
        let at = (first + i) * 8;
        let mut word = [0u8; 8];
        let mut b = 0;
        while b < 8 {
            word[b] = BYTES[at + b];
            b += 1;
        }
        out[i] = f64::from_le_bytes(word);
        i += 1;
    }
    out
}

pub(super) static STEP: [f64; N] = table(0);
pub(super) static RAMP: [f64; N] = table(N);
