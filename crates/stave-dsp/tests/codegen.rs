//! The compiler's own output, held to a reference it cannot optimise.
//!
//! rustc 1.96.0 miscompiled this loop on aarch64 at opt-level 2 and 3
//! (stave-dsp's tests build at 3, as releases do): a true-peak kernel
//! read over a doubled ring buffer into four interleaved partial sums
//! gave different sums than the same arithmetic done one term at a time.
//! 1.100.1 compiles it correctly. Should a toolchain change bring it
//! back, this fails.

use std::hint::black_box;

use stave_dsp::kernel::sinc;

const HISTORY: usize = 64;
const TAPS: usize = 32;

/// Seeded noise through a ring buffer (every sample written twice, so a
/// window never wraps), each frame read by `TAPS` taps into four partial
/// sums, the sums' bits hashed. `opaque` hides each sample read from the
/// optimiser, leaving the order of every operation unchanged.
fn read_frames(taps: &[f64; TAPS], opaque: bool) -> u64 {
    let mut history = [0.0f32; 2 * HISTORY];
    let mut frame = 0usize;
    let mut state = 5u32;
    let mut hash = 0u64;
    for _ in 0..64 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let x = 4.0 * ((state >> 8) as f32 / 8_388_608.0 - 1.0);
        frame = (frame + 1) % HISTORY;
        history[frame] = x;
        history[frame + HISTORY] = x;
        let mut parts = [0.0f32; 4];
        for (k, tap) in taps.iter().enumerate() {
            let at = frame + HISTORY - (TAPS - 1) + k;
            let sample = if opaque {
                black_box(history[at % HISTORY])
            } else {
                history[at % HISTORY]
            };
            parts[k % 4] += *tap as f32 * sample;
        }
        for part in parts {
            hash = hash
                .wrapping_mul(1_000_003)
                .wrapping_add(u64::from(part.to_bits()));
        }
    }
    hash
}

#[test]
fn partial_sums_over_a_ring_buffer_match_the_term_by_term_reference() {
    let mut taps = [0.0f64; TAPS];
    sinc::true_peak(&mut taps, 0.25);
    assert_eq!(
        read_frames(&taps, false),
        read_frames(&taps, true),
        "the optimised loop and the term-by-term reference disagree: a miscompile"
    );
}
