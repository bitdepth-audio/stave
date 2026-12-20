//! A host's state save and load, the same for every format: parameters
//! from the shared table, the plugin's extra state through the processor
//! claim.

use super::Erased;
use super::PluginCell;
use crate::diagnostics::{CallError, Diagnostics};
use crate::params::Params;
use crate::state::{self, StateStore};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// How long a state call waits for the audio thread to finish its block.
pub const STATE_CLAIM_WAIT: Duration = Duration::from_millis(50);

/// A corrupt length field must not become a multi-gigabyte read.
pub const MAX_STATE_BYTES: usize = 32 * 1024 * 1024;

/// The chunk to hand the host. A busy audio thread costs the plugin's
/// extra state (logged), not the save.
pub fn save<P: Erased>(
    plugin: &PluginCell<P>,
    table: &dyn Params,
    store: &Mutex<StateStore>,
    diagnostics: &Diagnostics,
) -> Vec<u8> {
    let extra = match plugin.claim_with_retry(STATE_CLAIM_WAIT) {
        Some(proc) => proc.plugin.save(),
        None => {
            diagnostics.report("save state", &CallError::ExtraStateSkipped);
            Vec::new()
        }
    };
    let store = store.lock().unwrap_or_else(PoisonError::into_inner);
    state::save(table, P::STATE_VERSION, &extra, &store)
}

/// Applies `bytes`, all or nothing: a decode error changes nothing, and
/// neither does a busy audio thread when the chunk carries the plugin's
/// extra state (the processor is claimed before any parameter moves, so
/// a refused load never leaves the parameters of one state with the extra
/// state of another).
pub fn load<P: Erased>(
    bytes: &[u8],
    plugin: &PluginCell<P>,
    table: &dyn Params,
    store: &Mutex<StateStore>,
) -> Result<(), CallError> {
    let parsed = state::parse(bytes)?;
    let claim = plugin.claim_with_retry(STATE_CLAIM_WAIT);
    if claim.is_none() && !parsed.extra.is_empty() {
        return Err(CallError::ProcessorBusy);
    }
    let (report, extra) = state::apply(
        parsed,
        table,
        &P::migrations(),
        &mut store.lock().unwrap_or_else(PoisonError::into_inner),
    );
    if let Some(mut proc) = claim {
        proc.plugin.load(&extra, report.plugin_version);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::info::{Info, Layout};
    use crate::params::{AnyParam, FloatParam, ParamId, Range, Smooth};
    use crate::process::Block;
    use crate::runtime::PluginCell;
    use stave_telemetry::Telemetry;

    struct Drive(FloatParam);
    impl Params for Drive {
        fn count(&self) -> usize {
            1
        }
        fn by_index(&self, i: usize) -> Option<&dyn AnyParam> {
            (i == 0).then_some(&self.0 as &dyn AnyParam)
        }
    }
    fn drive() -> Drive {
        Drive(
            FloatParam::new(ParamId(1), "drive", Range::linear(0.0, 10.0))
                .default(0.0)
                .smooth(Smooth::Off),
        )
    }

    struct Keeper;
    impl Erased for Keeper {
        const INFO: Info = Info {
            id: "test.keeper",
            name: "Keeper",
            vendor: "test",
            ..Info::EFFECT
        };
        const LAYOUTS: &'static [Layout] = &[Layout::STEREO];
        fn new(_: &Telemetry) -> Self {
            Keeper
        }
        fn process(&mut self, _: &mut Block<'_>) {}
    }

    /// A load the busy audio thread refuses changes nothing: the
    /// parameters of the new state never sit beside the old extra state.
    #[test]
    fn a_load_refused_by_a_busy_processor_leaves_every_parameter_alone() {
        let saved = drive();
        AnyParam::set_value(&saved.0, 7.0);
        let chunk = state::save(&saved, 1, b"extra", &StateStore::default());

        let cell = PluginCell::new(Keeper::new(&Telemetry::new()));
        let table = drive();
        let store = Mutex::new(StateStore::default());
        let busy = cell.claim().expect("the audio thread's claim");
        let refused = load(&chunk, &cell, &table, &store);
        assert!(
            matches!(refused, Err(CallError::ProcessorBusy)),
            "{refused:?}"
        );
        assert_eq!(
            AnyParam::value(&table.0),
            0.0,
            "a refused load moved a parameter"
        );
        drop(busy);

        load(&chunk, &cell, &table, &store).expect("the processor is free");
        assert_eq!(AnyParam::value(&table.0), 7.0);
    }
}
