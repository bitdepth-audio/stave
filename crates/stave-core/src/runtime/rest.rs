//! [`Rest`]: an effect stops running once its input is silent and its
//! output has died away, and wakes on the first sound.
//!
//! A host keeps calling `process` on every instance whether or not
//! anything is playing through it, so a track between clips costs as
//! much as a track playing — twenty instances of an amp model idle at
//! the CPU of twenty playing. The wrappers ask [`Rest`] before each
//! block; while it rests the plugin is not run, the block is silence
//! and the output is flagged silent (VST3 `silenceFlags`, CLAP constant
//! output), as the SDKs intend.
//!
//! When it may rest, all of:
//! - the plugin has inputs (an effect: an instrument never rests), and
//!   every main and aux input sample of the block is below
//!   [`SILENT`] (−120 dBFS);
//! - no events and no parameter changes arrived in the block, and no
//!   parameter moved since the last block by any other path (a face, a
//!   preset, a state load, an Audio Unit's `SetParameter`: see
//!   [`Rest::params_moved`]) — a resting plugin never misses a glide;
//! - its [`Tail`] is not [`Tail::Infinite`];
//! - the input has been silent for the tail plus the reported latency
//!   plus [`HOLD_SECONDS`], **and** the output has stayed under
//!   [`QUIET_DB`] for the last [`HOLD_SECONDS`] — so a delay line's
//!   pending echo (inside its declared tail) or a decay still ringing
//!   (audible on the output) keeps it awake whatever it declared.
//!
//! The first block that breaks any of those runs the plugin, with the
//! state it rested in (silence in, silence out: nothing it held was
//! audible).

use stave_dsp::Tail;

use crate::params::Params;

/// An input sample at or under this magnitude is silence (−120 dBFS:
/// digital silence and dither-free fades, not an interface's noise
/// floor).
pub const SILENT: f32 = 1e-6;
/// An output under this level (dBFS, as [`peaks`](super::peaks)
/// reports) counts as died away.
pub const QUIET_DB: f64 = -100.0;
/// How long input silence and a quiet output must last, past the
/// declared tail and latency, before the plugin rests.
pub const HOLD_SECONDS: f32 = 0.5;

/// Whether an effect may skip its blocks (see the module docs).
#[derive(Debug, Default)]
pub struct Rest {
    /// Frames of silent input in a row (saturating).
    silent: u64,
    /// Frames of quiet output in a row, while the input was silent.
    quiet: u64,
    hold: u64,
    resting: bool,
    /// The param table's [`fingerprint`] when last checked.
    params: u64,
}

impl Rest {
    pub const fn new() -> Self {
        Self {
            silent: 0,
            quiet: 0,
            hold: 0,
            resting: false,
            params: 0,
        }
    }

    /// Non-realtime: the hold for `sample_rate`, and awake.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.hold = (HOLD_SECONDS * sample_rate.max(1.0)) as u64;
        self.wake();
    }

    /// Awake, counting from nothing.
    pub fn wake(&mut self) {
        self.silent = 0;
        self.quiet = 0;
        self.resting = false;
    }

    pub fn is_resting(&self) -> bool {
        self.resting
    }

    /// Whether any param moved since the last call, by whatever path it
    /// was written (`fingerprint` = [`fingerprint`] of the table now): a
    /// stir for [`skip`](Self::skip). Writes outside the block (a face, a
    /// preset, a state load, an Audio Unit's `SetParameter`) arrive with
    /// no change list; without this a resting plugin would sleep through
    /// them and glide only once sound returned.
    pub fn params_moved(&mut self, fingerprint: u64) -> bool {
        core::mem::replace(&mut self.params, fingerprint) != fingerprint
    }

    /// Before the plugin runs: true when this block may be skipped.
    /// `silent` = the block's inputs are silent (and there are inputs);
    /// `stirred` = events or parameter changes arrived.
    pub fn skip(&mut self, silent: bool, stirred: bool, tail: Tail) -> bool {
        if !silent || stirred || tail == Tail::Infinite {
            self.wake();
            return false;
        }
        self.resting
    }

    /// After a block the plugin ran: count it (`output_db` = its output
    /// peak, dBFS) and decide whether the next silent block rests.
    pub fn ran(&mut self, silent: bool, frames: usize, output_db: f64, tail: Tail, latency: u32) {
        if !silent {
            self.wake();
            return;
        }
        let frames = frames as u64;
        self.silent = self.silent.saturating_add(frames);
        self.quiet = if output_db <= QUIET_DB {
            self.quiet.saturating_add(frames)
        } else {
            0
        };
        let tail = match tail {
            Tail::None => 0,
            Tail::Samples(n) => u64::from(n),
            Tail::Infinite => return,
        };
        self.resting =
            self.silent >= tail + u64::from(latency) + self.hold && self.quiet >= self.hold;
    }
}

/// Every param's value folded into one word (FNV-1a over the values'
/// bits): equal while nothing moved, different after any write. One
/// relaxed load a param, no allocation.
pub fn fingerprint(params: &dyn Params) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for p in (0..params.count()).filter_map(|i| params.by_index(i)) {
        h = (h ^ p.value().to_bits()).wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Whether the block's inputs are silence: the main input has a channel
/// and every non-null channel of it and of every aux list is at or under
/// [`SILENT`] for `frames` (false with no main channel: an instrument).
///
/// # Safety
/// Each non-null pointer is valid for `frames` reads.
pub unsafe fn inputs_silent(main: &[*mut f32], aux: &[&[*mut f32]], frames: usize) -> bool {
    let silent = |list: &[*mut f32]| {
        list.iter().filter(|p| !p.is_null()).all(|&p| {
            // SAFETY: this function's contract.
            let s = unsafe { core::slice::from_raw_parts(p, frames) };
            s.iter().all(|v| v.abs() <= SILENT)
        })
    };
    main.iter().any(|p| !p.is_null()) && silent(main) && aux.iter().all(|list| silent(list))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f32 = 48_000.0;
    const BLOCK: usize = 480;

    /// Silent blocks until it rests (or `limit` blocks): how many ran.
    fn blocks_to_rest(
        rest: &mut Rest,
        tail: Tail,
        latency: u32,
        output_db: f64,
        limit: usize,
    ) -> Option<usize> {
        for n in 0..limit {
            if rest.skip(true, false, tail) {
                return Some(n);
            }
            rest.ran(true, BLOCK, output_db, tail, latency);
        }
        None
    }

    #[test]
    fn rests_after_the_tail_latency_and_hold_of_quiet_silence() {
        let mut rest = Rest::new();
        rest.prepare(RATE);
        let hold = (HOLD_SECONDS * RATE) as usize;
        let tail = 24_000;
        let ran = blocks_to_rest(&mut rest, Tail::Samples(tail as u32), 128, -140.0, 1000).unwrap();
        assert_eq!(
            ran,
            (tail + 128 + hold).div_ceil(BLOCK),
            "rests exactly when tail + latency + hold have passed"
        );
        assert!(rest.is_resting());
    }

    #[test]
    fn an_audible_output_keeps_it_awake_whatever_the_tail_says() {
        let mut rest = Rest::new();
        rest.prepare(RATE);
        assert_eq!(
            blocks_to_rest(&mut rest, Tail::None, 0, -60.0, 1000),
            None,
            "ringing at −60 dBFS never rests"
        );
    }

    #[test]
    fn sound_events_and_param_changes_wake_it() {
        for (silent, stirred) in [(false, false), (true, true)] {
            let mut rest = Rest::new();
            rest.prepare(RATE);
            assert!(blocks_to_rest(&mut rest, Tail::None, 0, -140.0, 1000).is_some());
            assert!(!rest.skip(silent, stirred, Tail::None), "the block runs");
            assert!(!rest.is_resting(), "and it counts from nothing again");
        }
    }

    #[test]
    fn an_infinite_tail_never_rests_and_wakes_a_resting_plugin() {
        let mut rest = Rest::new();
        rest.prepare(RATE);
        assert_eq!(
            blocks_to_rest(&mut rest, Tail::Infinite, 0, -140.0, 1000),
            None
        );
        assert!(blocks_to_rest(&mut rest, Tail::None, 0, -140.0, 1000).is_some());
        assert!(
            !rest.skip(true, false, Tail::Infinite),
            "a tail turned infinite (a feedback knob) wakes it"
        );
    }

    #[test]
    fn a_param_moved_by_any_path_stirs_it() {
        use crate::params::{AnyParam, FloatParam, ParamId, Range};
        struct One(FloatParam);
        impl Params for One {
            fn count(&self) -> usize {
                1
            }
            fn by_index(&self, i: usize) -> Option<&dyn AnyParam> {
                (i == 0).then_some(&self.0 as &dyn AnyParam)
            }
        }
        let table = One(FloatParam::new(ParamId(1), "x", Range::linear(0.0, 1.0)));
        let mut rest = Rest::new();
        rest.prepare(RATE);
        rest.params_moved(fingerprint(&table));
        assert!(!rest.params_moved(fingerprint(&table)), "nothing moved");
        table.0.set_value(0.7);
        assert!(
            rest.params_moved(fingerprint(&table)),
            "a write outside the block is a stir"
        );
        assert!(!rest.params_moved(fingerprint(&table)), "once");
    }

    #[test]
    fn silence_is_under_minus_120_dbfs_on_every_list() {
        let mut a = [0.0f32, 1e-7, -1e-6];
        let mut b = [0.0f32; 3];
        let mut loud = [0.0f32, 0.0, 2e-6];
        let (pa, pb, pl) = (a.as_mut_ptr(), b.as_mut_ptr(), loud.as_mut_ptr());
        // SAFETY: each pointer is valid for 3 reads.
        unsafe {
            assert!(inputs_silent(
                &[pa, pb],
                &[&[core::ptr::null_mut()], &[]],
                3
            ));
            assert!(
                !inputs_silent(&[pa], &[&[pl]], 3),
                "a loud aux input is not silence"
            );
            assert!(!inputs_silent(&[pl], &[], 3), "nor a loud main input");
            assert!(
                !inputs_silent(&[], &[&[pa]], 3),
                "no main input is not silence (instruments never rest)"
            );
        }
    }
}
