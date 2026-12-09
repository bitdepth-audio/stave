//! Counting `kAudioDeviceProcessorOverload` notifications: the HAL posts
//! one each time the IO cycle misses its deadline.

use super::ffi::hal::*;
use super::listener::PropertyListener;
use crate::device_info::DeviceId;
use crate::error::Result;
use crate::stream_state::StreamState;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// Count `device`'s overloads into `shared.overloads` while the returned
/// listener lives.
pub(crate) fn listen_overloads(
    device: DeviceId,
    shared: Arc<StreamState>,
) -> Result<PropertyListener> {
    PropertyListener::add(
        device.0,
        kAudioDeviceProcessorOverload,
        move |_, addrs| {
            for a in addrs {
                if a.mSelector == kAudioDeviceProcessorOverload {
                    shared.overloads.fetch_add(1, Ordering::Relaxed);
                }
            }
        },
        "AudioObjectAddPropertyListener(kAudioDeviceProcessorOverload)",
    )
}
