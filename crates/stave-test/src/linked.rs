//! A plugin linked into the test binary, opened through its real VST3
//! and CLAP wrappers as stave-host's real-time processors: a test drives
//! the ABI a DAW drives, with notes, and expression at its frames (CLAP
//! as MIDI events, VST3 through the controller's `IMidiMapping`).
//!
//! ```ignore
//! for mut f in stave_test::linked_formats!(stave_chime_vst3) {
//!     let out = f.run(48_000, &notes, &expression);
//! }
//! ```

use std::num::NonZeroUsize;

use stave_core::Event;
use stave_host::config::{HostConfig, SampleRate};
use stave_host::realtime::{Block, Controller, Expression, Processor};

/// The rate and block the formats are opened at.
pub const RATE: f64 = 48_000.0;
pub const BLOCK: usize = 128;

/// The host configuration [`linked_formats!`](crate::linked_formats) opens with.
pub fn config() -> HostConfig {
    HostConfig {
        sample_rate: SampleRate::new(RATE).expect("a positive rate"),
        max_block: NonZeroUsize::new(BLOCK).expect("a nonzero block"),
        ..HostConfig::default()
    }
}

/// One format's opened plugin.
pub struct Linked {
    pub format: &'static str,
    pub processor: Box<dyn Processor>,
    /// The main-thread half, kept alive beside the processor.
    pub controller: Controller,
}

impl Linked {
    /// Run `frames` frames of silence in, in [`BLOCK`]-frame blocks, with
    /// `notes` and `expression` at their frames from the run's start
    /// (each sorted by frame); returns every output channel.
    pub fn run(
        &mut self,
        frames: usize,
        notes: &[Event],
        expression: &[Expression],
    ) -> Vec<Vec<f32>> {
        let layout = self.processor.layout();
        let inputs = vec![vec![0.0f32; BLOCK]; layout.inputs];
        let mut out = vec![vec![0.0f32; frames]; layout.outputs];
        let mut block = vec![vec![0.0f32; BLOCK]; layout.outputs];
        let mut start = 0;
        while start < frames {
            let n = BLOCK.min(frames - start);
            let due = |f: usize| f >= start && f < start + n;
            let notes: Vec<Event> = notes
                .iter()
                .filter(|e| due(e.frame))
                .map(|e| Event {
                    frame: e.frame - start,
                    ..*e
                })
                .collect();
            let expression: Vec<Expression> = expression
                .iter()
                .filter(|x| due(x.frame as usize))
                .map(|x| Expression {
                    frame: x.frame - start as u32,
                    ..*x
                })
                .collect();
            let ins: Vec<&[f32]> = inputs.iter().map(|c| &c[..n]).collect();
            let mut outs: Vec<&mut [f32]> = block.iter_mut().map(|c| &mut c[..n]).collect();
            self.processor.process(
                &ins,
                &mut outs,
                &Block::new(&notes, &[]).with_expression(&expression),
            );
            for (o, b) in out.iter_mut().zip(&block) {
                o[start..start + n].copy_from_slice(&b[..n]);
            }
            start += n;
        }
        out
    }
}

/// The plugin crate `$krate` (linked into the test) opened as VST3 and
/// as CLAP, through its own entry points: a `Vec` of
/// [`Linked`].
#[macro_export]
macro_rules! linked_formats {
    ($krate:path) => {{
        use $krate as plugin;
        let (vst3, vst3_controller) = $crate::__host::plugin::LoadedPlugin::from_entry_points(
            $crate::__host::entry_points!(plugin),
            $crate::linked::config(),
        )
        .expect("the plugin loads as VST3")
        .split();
        // SAFETY: stave-clap's `clap_entry` is a `clap_plugin_entry`
        // (stave-clap-sys asserts its layout against the C header).
        let entry = unsafe {
            &*(::core::ptr::addr_of!(plugin::clap_entry)
                as *const $crate::__host::clap::EntryDescriptor)
        };
        let (clap, clap_controller) =
            $crate::__host::clap::ClapInstance::from_entry(entry, $crate::linked::config())
                .expect("the plugin opens as CLAP")
                .split();
        ::std::vec![
            $crate::linked::Linked {
                format: "VST3",
                processor: ::std::boxed::Box::new(vst3),
                controller: vst3_controller
            },
            $crate::linked::Linked {
                format: "CLAP",
                processor: ::std::boxed::Box::new(clap),
                controller: clap_controller
            },
        ]
    }};
}
