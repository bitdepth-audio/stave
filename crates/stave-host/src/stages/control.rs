//! A catalog stage's main-thread half, and the split that makes both
//! halves.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use stave_core::params::{AnyParam, Params};

use crate::instance::{Instance, StateError};
use crate::realtime::{ControlPort, Controller, Notices, ParamInfo, Reported};

use super::instance::Shared;
use super::processor::{StageNotices, StageProcessor};
use super::{CatalogHandle, CatalogInstance, PREFIX};

/// The main-thread half of a split stage: its params read and converted
/// through stave-core's own tapers, state as a JSON map of param names
/// to values.
pub struct StagePort {
    shared: Arc<Shared>,
    notices: Arc<StageNotices>,
}

impl StagePort {
    fn param(&self, index: u32) -> Option<&dyn AnyParam> {
        self.shared.params.by_index(index as usize)
    }

    /// A handle that writes the running stage's params by name from any
    /// thread (applied at the next block start).
    pub fn handle(&self) -> CatalogHandle {
        CatalogHandle(Arc::clone(&self.shared))
    }
}

impl ControlPort for StagePort {
    fn value(&mut self, index: u32, info: &ParamInfo) -> f64 {
        self.param(index).map_or(info.default, |p| p.value())
    }

    fn to_normalized(&mut self, index: u32, info: &ParamInfo, plain: f64) -> f64 {
        self.param(index)
            .map_or_else(|| info.linear_normalized(plain), |p| p.normalize(plain))
    }

    fn to_plain(&mut self, index: u32, info: &ParamInfo, normalized: f64) -> f64 {
        self.param(index).map_or_else(
            || info.linear_plain(normalized),
            |p| p.denormalize(normalized),
        )
    }

    fn display(&mut self, index: u32, _: &ParamInfo, normalized: f64) -> Option<String> {
        let p = self.param(index)?;
        Some(p.format(p.denormalize(normalized)).to_string())
    }

    fn save_state(&mut self) -> Result<Vec<u8>, StateError> {
        let params = &self.shared.params;
        let values: BTreeMap<&str, f64> = (0..params.count())
            .filter_map(|i| params.by_index(i))
            .map(|p| (p.meta().name, p.value()))
            .collect();
        serde_json::to_vec(&values).map_err(|_| StateError::Unsupported)
    }

    /// Every named value is restored, then the stage reconfigures at its
    /// next block. Unknown names are ignored (a newer stage's state).
    fn load_state(&mut self, bytes: &[u8]) -> Result<(), StateError> {
        let values: BTreeMap<String, f64> = serde_json::from_slice(bytes)
            .map_err(|_| StateError::Unreadable { bytes: bytes.len() })?;
        for (name, value) in values {
            if let Some(p) = self.shared.params.by_name(&name) {
                p.restore(value);
            }
        }
        self.shared.edits.fetch_add(1, Ordering::Release);
        Ok(())
    }

    fn poll(&mut self) -> Notices {
        Notices {
            latency_changed: self.notices.latency_changed.swap(false, Ordering::AcqRel),
            tail_changed: self.notices.tail_changed.swap(false, Ordering::AcqRel),
            ..Notices::default()
        }
    }
}

impl CatalogInstance {
    /// The real-time half and the main-thread half of this stage.
    pub fn split(self) -> (StageProcessor, Controller) {
        let name = format!("{PREFIX}{}", self.name());
        let params = self.params().into_iter().map(ParamInfo::from).collect();
        let reported = Arc::new(Reported::new(self.latency(), self.tail()));
        let (shared, applied, inner) = self.into_parts();
        let notices = Arc::new(StageNotices::default());
        let port = StagePort {
            shared: Arc::clone(&shared),
            notices: Arc::clone(&notices),
        };
        let processor = StageProcessor::new(shared, applied, inner, reported, notices);
        (processor, Controller::new(name, params, Box::new(port)))
    }
}
