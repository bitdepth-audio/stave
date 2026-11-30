//! A private aggregate joining a separate input device to the output, so
//! one IOProc serves both on one clock.
//!
//! Sub-device order is `[output, input]`, so the aggregate's channels are
//! the output device's first, then the input device's. The output is the
//! clock (main) device; drift compensation runs on the input only.

use super::cf::CfOwned;
use super::devices::channels;
use super::ffi::hal::*;
use super::property::check;
use crate::device_info::{DeviceId, DeviceInfo};
use crate::error::{Error, Result};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// A freshly created aggregate publishes its streams asynchronously.
const READY_TIMEOUT: Duration = Duration::from_secs(2);

/// Owns the aggregate; destroying it on drop.
pub(crate) struct Aggregate {
    pub(crate) id: DeviceId,
}

/// Where the requested devices' channels sit inside the aggregate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Windows {
    pub(crate) input_first: u32,
    pub(crate) output_first: u32,
}

/// `[output, input]` ordering puts the output device's own inputs (if
/// any) ahead of the input device's.
pub(crate) fn windows(output: &DeviceInfo) -> Windows {
    Windows {
        input_first: output.input_channels,
        output_first: 0,
    }
}

impl Aggregate {
    pub(crate) fn create(output: &DeviceInfo, input: &DeviceInfo) -> Result<Self> {
        static SERIAL: AtomicU32 = AtomicU32::new(0);
        let uid = format!(
            "com.bitdepth.coreaudio.aggregate.{}.{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        );
        let sub = |uid: &str, drift: i32| {
            CfOwned::dictionary(&[
                ("uid", CfOwned::string(uid)),
                ("drift", CfOwned::i32(drift)),
            ])
        };
        let desc = CfOwned::dictionary(&[
            ("uid", CfOwned::string(&uid)),
            ("name", CfOwned::string("Bitdepth Duplex")),
            ("private", CfOwned::i32(1)),
            ("stacked", CfOwned::i32(0)),
            ("master", CfOwned::string(&output.uid)),
            (
                "subdevices",
                CfOwned::array(&[sub(&output.uid, 0), sub(&input.uid, 1)]),
            ),
        ]);
        let mut id = 0;
        // SAFETY: `desc` is a live CFDictionary; `id` is a valid out-pointer.
        let status = unsafe { AudioHardwareCreateAggregateDevice(desc.as_ptr(), &mut id) };
        check(status, "AudioHardwareCreateAggregateDevice")?;
        let agg = Self { id: DeviceId(id) };
        agg.wait_ready(
            output.input_channels + input.input_channels,
            output.output_channels + input.output_channels,
        )?;
        Ok(agg)
    }

    fn wait_ready(&self, expected_in: u32, expected_out: u32) -> Result<()> {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let got_in = channels(self.id, true).unwrap_or(0);
            let got_out = channels(self.id, false).unwrap_or(0);
            if got_in == expected_in && got_out == expected_out {
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(Error::AggregateNotReady {
                    expected_in,
                    expected_out,
                    got_in,
                    got_out,
                });
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Aggregate {
    fn drop(&mut self) {
        // SAFETY: we created this aggregate and destroy it exactly once.
        unsafe { AudioHardwareDestroyAggregateDevice(self.id.0) };
    }
}
