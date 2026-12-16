//! Device identity. The hosts name devices by string; [`DeviceId`] is a
//! number, so this hands each uid a number that holds for the life of
//! the process. It also remembers what each device last said about
//! itself and which devices this process has streams on: ALSA cannot
//! describe (or even list) a hardware device while it is in use.

use super::shared::Shared;
use crate::device_info::{DeviceId, DeviceInfo};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

struct Known {
    uid: String,
    /// The last successful description.
    info: Option<DeviceInfo>,
}

#[derive(Default)]
struct Registry {
    /// `DeviceId(n)` is `known[n - 1]`.
    known: Vec<Known>,
    /// Streams opened on each device (dead ones are pruned on use).
    streams: Vec<(DeviceId, Weak<Shared>)>,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    known: Vec::new(),
    streams: Vec::new(),
});

fn registry() -> MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The id of the device with this uid (a new one the first time).
pub(crate) fn id_of(uid: &str) -> DeviceId {
    let mut r = registry();
    let at = r
        .known
        .iter()
        .position(|k| k.uid == uid)
        .unwrap_or_else(|| {
            r.known.push(Known {
                uid: uid.to_owned(),
                info: None,
            });
            r.known.len() - 1
        });
    DeviceId(at as u32 + 1)
}

fn slot(r: &mut Registry, id: DeviceId) -> Option<&mut Known> {
    r.known.get_mut((id.0 as usize).checked_sub(1)?)
}

pub(crate) fn uid_of(id: DeviceId) -> Option<String> {
    slot(&mut registry(), id).map(|k| k.uid.clone())
}

pub(crate) fn remember(info: &DeviceInfo) {
    if let Some(k) = slot(&mut registry(), info.id) {
        k.info = Some(info.clone());
    }
}

pub(crate) fn recall(id: DeviceId) -> Option<DeviceInfo> {
    slot(&mut registry(), id).and_then(|k| k.info.clone())
}

/// A stream now runs on `id`.
pub(crate) fn opened(id: DeviceId, stream: &Arc<Shared>) {
    let mut r = registry();
    r.streams.retain(|(_, s)| s.strong_count() > 0);
    r.streams.push((id, Arc::downgrade(stream)));
}

/// The devices this process has a stream on that has not lost them.
pub(crate) fn streaming() -> Vec<DeviceId> {
    let r = registry();
    r.streams
        .iter()
        .filter(|(_, s)| s.upgrade().is_some_and(|s| !s.is_lost()))
        .map(|(id, _)| *id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_stable_and_distinct() {
        let a = id_of("registry-test a");
        let b = id_of("registry-test b");
        assert_ne!(a, b);
        assert_eq!(id_of("registry-test a"), a);
        assert_eq!(uid_of(b).as_deref(), Some("registry-test b"));
        assert_eq!(uid_of(DeviceId(0)), None);
        assert_eq!(uid_of(DeviceId(u32::MAX)), None);
    }

    #[test]
    fn a_device_is_streaming_until_its_stream_ends_or_loses_it() {
        let id = id_of("registry-test streaming");
        let stream = Arc::new(Shared::default());
        opened(id, &stream);
        assert!(streaming().contains(&id));
        stream.stream_error(id, false, &cpal::StreamError::DeviceNotAvailable);
        assert!(!streaming().contains(&id));
        let again = Arc::new(Shared::default());
        opened(id, &again);
        assert!(streaming().contains(&id));
        drop(again);
        assert!(!streaming().contains(&id));
    }
}
