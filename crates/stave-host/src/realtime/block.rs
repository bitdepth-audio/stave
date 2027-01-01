//! Everything one [`Processor::process`](super::Processor::process) call
//! carries besides its audio.

use stave_core::{Event, HarmonyContext};

use super::{Expression, ParamChange, TaskPool, TransportInfo};

/// One block's context. Built by the engine on the audio thread from
/// borrowed slices: no allocation.
///
/// - `events`: notes, frames relative to the block start, sorted.
/// - `params`: parameter changes, sorted by frame
///   ([`ParamChange`]).
/// - `expression`: control changes, pitch bend and channel pressure,
///   sorted by frame ([`Expression`]).
/// - `pool`: the engine's workers, lent for this call only (CLAP
///   `thread-pool`); `None` makes a plugin's request fail, and the
///   plugin then works alone.
/// - `transport`: the song position at the block start, if the engine
///   has one.
#[derive(Copy, Clone, Default)]
pub struct Block<'a> {
    pub events: &'a [Event],
    pub params: &'a [ParamChange],
    pub expression: &'a [Expression],
    pub pool: Option<&'a dyn TaskPool>,
    pub transport: Option<&'a TransportInfo>,
    /// Song key and chord at this block's first frame, when present.
    pub harmony: Option<HarmonyContext>,
}

impl<'a> Block<'a> {
    /// A block with notes and param changes, no pool, no transport.
    pub fn new(events: &'a [Event], params: &'a [ParamChange]) -> Self {
        Self {
            events,
            params,
            expression: &[],
            pool: None,
            transport: None,
            harmony: None,
        }
    }

    /// The same block with channel expression at its frames.
    pub fn with_expression(self, expression: &'a [Expression]) -> Self {
        Self { expression, ..self }
    }

    /// The same block with the engine's workers lent to it.
    pub fn with_pool(self, pool: &'a dyn TaskPool) -> Self {
        Self {
            pool: Some(pool),
            ..self
        }
    }

    /// The same block at a song position.
    pub fn with_transport(self, transport: &'a TransportInfo) -> Self {
        Self {
            transport: Some(transport),
            ..self
        }
    }

    /// The same block with the host's fixed-size harmony context.
    pub fn with_harmony(self, harmony: Option<HarmonyContext>) -> Self {
        Self { harmony, ..self }
    }
}

impl std::fmt::Debug for Block<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Block")
            .field("events", &self.events)
            .field("params", &self.params)
            .field("expression", &self.expression)
            .field("pool", &self.pool.is_some())
            .field("transport", &self.transport)
            .field("harmony", &self.harmony)
            .finish()
    }
}
