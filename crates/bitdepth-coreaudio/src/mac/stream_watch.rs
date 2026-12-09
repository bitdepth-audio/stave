//! A stream's own device listeners: is each device it depends on still
//! alive, and is the clock still at the stream's rate.

use super::devices::{device_alive, nominal_rate};
use super::ffi::hal::*;
use super::listener::PropertyListener;
use crate::device_event::DeviceEvent;
use crate::device_info::{same_rate, DeviceId};
use crate::error::Result;
use crate::stream_state::StreamState;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// Listen on every device in `alive` (the IOProc device and, for an
/// aggregate, its sub-devices) for death, and on every device in `clock`
/// for a nominal rate other than `rate`. A death marks the stream lost
/// (the IOProc plays silence from then on) and queues
/// [`DeviceEvent::DeviceLost`]; a rate move queues
/// [`DeviceEvent::RateChanged`].
pub(crate) fn watch(
    alive: &[DeviceId],
    clock: &[DeviceId],
    rate: f64,
    shared: &Arc<StreamState>,
) -> Result<Vec<PropertyListener>> {
    let mut listeners = Vec::with_capacity(alive.len() + clock.len());
    for &id in alive {
        let sh = shared.clone();
        listeners.push(PropertyListener::add(
            id.0,
            kAudioDevicePropertyDeviceIsAlive,
            move |_, _| {
                if !device_alive(id) {
                    sh.lost.store(true, Ordering::Release);
                    sh.events.push(DeviceEvent::DeviceLost(id));
                }
            },
            "AudioObjectAddPropertyListener(kAudioDevicePropertyDeviceIsAlive)",
        )?);
    }
    for &id in clock {
        let sh = shared.clone();
        listeners.push(PropertyListener::add(
            id.0,
            kAudioDevicePropertyNominalSampleRate,
            move |_, _| match nominal_rate(id) {
                Ok(now) if !same_rate(now, rate) => sh.events.push(DeviceEvent::RateChanged {
                    device: id,
                    rate: now,
                }),
                _ => {}
            },
            "AudioObjectAddPropertyListener(kAudioDevicePropertyNominalSampleRate)",
        )?);
    }
    Ok(listeners)
}
