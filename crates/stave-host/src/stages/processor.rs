//! A catalog stage's real-time half.
//!
//! Stages have no event input: a parameter change is applied at a
//! sub-block boundary. The block is cut at the [`SUB_BLOCK`]-frame grid
//! line at or before each change's frame, the param is written and every
//! channel's stage reconfigured there, and processing resumes. So a
//! change lands at most `SUB_BLOCK - 1` frames early, and one block is
//! cut at most `max_block / SUB_BLOCK` times, whatever the automation
//! density. Configuring is allocation-free (`tests/stage_no_alloc.rs`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use stave_core::params::Params;
use stave_dsp::Stage;

use crate::adapt::StageInstance;
use crate::instance::{Instance, Layout, Tail};
use crate::realtime::{Block, Processor, Reported};

use super::instance::Shared;
use super::BoxedStage;

/// The grid parameter changes snap to, in frames.
pub const SUB_BLOCK: u32 = 32;

/// What the processor flags for the controller to report.
#[derive(Default)]
pub(super) struct StageNotices {
    pub latency_changed: AtomicBool,
    pub tail_changed: AtomicBool,
}

/// A split catalog stage's audio half (one stage per channel).
pub struct StageProcessor {
    shared: Arc<Shared>,
    /// The controller's edit count already applied (writes through a
    /// [`CatalogHandle`](super::CatalogHandle) from any thread).
    applied_edits: u64,
    inner: StageInstance<BoxedStage>,
    reported: Arc<Reported>,
    notices: Arc<StageNotices>,
}

impl StageProcessor {
    pub(super) fn new(
        shared: Arc<Shared>,
        applied_edits: u64,
        inner: StageInstance<BoxedStage>,
        reported: Arc<Reported>,
        notices: Arc<StageNotices>,
    ) -> Self {
        Self {
            shared,
            applied_edits,
            inner,
            reported,
            notices,
        }
    }

    /// Re-read the params into every stage; publish a latency or tail
    /// the new settings changed.
    fn configure(&mut self) {
        for stage in self.inner.stages_mut() {
            stage.configure(&self.shared.params);
        }
        if self.reported.set_latency(self.inner.latency()) {
            self.notices.latency_changed.store(true, Ordering::Release);
        }
        if self.reported.set_tail(self.inner.tail()) {
            self.notices.tail_changed.store(true, Ordering::Release);
        }
    }

    /// Frames `start..end` of every channel.
    fn run(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], start: usize, end: usize) {
        let stages = self.inner.stages_mut();
        for (c, (stage, output)) in stages.iter_mut().zip(outputs.iter_mut()).enumerate() {
            let out = &mut output[start..end];
            match inputs.get(c) {
                Some(input) => out.copy_from_slice(&input[start..end]),
                None => out.fill(0.0),
            }
            stage.process(out);
        }
    }
}

impl Processor for StageProcessor {
    fn layout(&self) -> Layout {
        self.inner.layout()
    }

    fn latency(&self) -> u32 {
        self.reported.latency()
    }

    fn tail(&self) -> Tail {
        self.reported.tail()
    }

    fn reset(&mut self) {
        for stage in self.inner.stages_mut() {
            stage.reset();
        }
    }

    fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], cx: &Block<'_>) {
        let layout = self.inner.layout();
        let n = crate::realtime::block_length(
            inputs,
            outputs,
            layout.inputs,
            layout.outputs,
            layout.max_block,
        );
        let edits = self.shared.edits.load(Ordering::Acquire);
        if edits != self.applied_edits {
            self.applied_edits = edits;
            self.configure();
        }
        let snap =
            |frame: u32| (frame.min(n.saturating_sub(1) as u32) / SUB_BLOCK * SUB_BLOCK) as usize;
        let mut changes = cx.params.iter().peekable();
        let mut start = 0;
        loop {
            let mut changed = false;
            while let Some(c) = changes.next_if(|c| n == 0 || snap(c.frame) <= start) {
                if let Some(p) = self.shared.params.by_index(c.index as usize) {
                    p.set_normalized(c.value);
                    changed = true;
                }
            }
            if changed {
                self.configure();
            }
            if start >= n {
                break;
            }
            let end = changes.peek().map_or(n, |c| snap(c.frame)).min(n);
            self.run(inputs, outputs, start, end);
            start = end;
        }
    }
}
