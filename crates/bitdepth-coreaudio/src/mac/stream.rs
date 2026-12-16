//! A running IOProc on one device (or a private duplex aggregate).

use super::aggregate::{windows, Aggregate, Windows};
use super::devices::{buffer_range, device_info};
use super::ffi::hal::*;
use super::format::ensure_float32;
use super::host_time::host_time_now;
use super::io_proc::{drop_state, io_proc, IoState};
use super::latency_query::direction_latency;
use super::listener::{hal_notifications_on_own_thread, PropertyListener};
use super::negotiate::{ensure_buffer, ensure_rate, RateGuard};
use super::overload::listen_overloads;
use super::property::{check, get, global};
use super::stream_watch::watch;
use super::worker_setup::make_hook;
use super::workgroup::Workgroup;
use crate::config::StreamConfig;
use crate::device_event::DeviceEvent;
use crate::device_info::{DeviceId, DeviceInfo};
use crate::error::{Error, Result};
use crate::io_context::IoContext;
use crate::latency::Latencies;
use crate::planar::Planar;
use crate::stream_state::StreamState;
use std::ffi::c_void;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// How long `workgroup()` waits for the IO thread's first cycle.
const FIRST_CYCLE_TIMEOUT: Duration = Duration::from_secs(2);

/// An open, started device. Watches the devices it depends on: if one
/// dies the stream stops calling the callback, plays silence and reports
/// [`DeviceEvent::DeviceLost`] (see [`Stream::poll_event`]). On drop it
/// stops, destroys the IOProc and any aggregate, and puts every device
/// whose nominal rate it changed back at its original rate.
pub struct Stream {
    device: DeviceId,
    proc_id: AudioDeviceIOProcID,
    state: *mut c_void,
    drop_state: unsafe fn(*mut c_void),
    started: bool,
    shared: Arc<StreamState>,
    /// Overload counter and device watch; removed before teardown.
    listeners: Vec<PropertyListener>,
    aggregate: Option<Aggregate>,
    /// Rates this stream changed; restored after the aggregate is gone.
    rates: Vec<RateGuard>,
    sample_rate: f64,
    buffer_frames: u32,
    input_channels: usize,
    output_channels: usize,
    latency: Latencies,
    workgroup: OnceLock<Workgroup>,
}

// SAFETY: `state` (which holds the `F: Send` callback) is only touched by
// the IO thread while running and by `drop`; everything else is atomics
// or immutable after open.
unsafe impl Send for Stream {}
// SAFETY: `&self` methods read immutable fields, atomics and a OnceLock.
unsafe impl Sync for Stream {}

fn require(info: DeviceInfo, input: bool) -> Result<DeviceInfo> {
    let n = if input {
        info.input_channels
    } else {
        info.output_channels
    };
    if n == 0 {
        return Err(Error::NoChannels {
            device: info.id,
            input,
        });
    }
    Ok(info)
}

impl Stream {
    /// Opens and starts the device(s); `callback` runs on the IO thread.
    pub fn open<F>(config: StreamConfig, callback: F) -> Result<Self>
    where
        F: FnMut(&mut IoContext) + Send + 'static,
    {
        hal_notifications_on_own_thread();
        // The IOProc converts its timestamps; the first conversion asks
        // the kernel for the timebase, so it happens here.
        host_time_now();
        let out = require(device_info(config.output)?, false)?;
        let input = match config.input {
            None => None,
            Some(id) if id == out.id => Some(require(out.clone(), true)?),
            Some(id) => Some(require(device_info(id)?, true)?),
        };
        let rate = config.sample_rate.unwrap_or(out.nominal_sample_rate);
        // Dropped on any early return below, restoring the rates.
        let mut rates = Vec::new();
        rates.extend(ensure_rate(out.id, rate)?);
        let separate = input.as_ref().filter(|i| i.id != out.id);
        let (aggregate, win) = match separate {
            Some(i) => {
                rates.extend(ensure_rate(i.id, rate)?);
                (Some(Aggregate::create(&out, i)?), windows(&out))
            }
            None => (
                None,
                Windows {
                    input_first: 0,
                    output_first: 0,
                },
            ),
        };
        let device = aggregate.as_ref().map_or(out.id, |a| a.id);
        rates.extend(ensure_rate(device, rate)?);
        ensure_float32(device, false)?;
        if input.is_some() {
            ensure_float32(device, true)?;
        }
        let frames = config.buffer_frames;
        ensure_buffer(device, frames)?;
        let latency = Latencies {
            sample_rate: rate,
            input: match &input {
                Some(_) => Some(direction_latency(device, true, win.input_first, frames)?),
                None => None,
            },
            output: direction_latency(device, false, win.output_first, frames)?,
        };

        let input_channels = input.as_ref().map_or(0, |i| i.input_channels) as usize;
        let output_channels = out.output_channels as usize;
        let capacity = buffer_range(device)?.max.max(frames) as usize;
        let shared = Arc::new(StreamState::default());
        let state = Box::new(IoState {
            callback,
            shared: shared.clone(),
            input: Planar::new(input_channels, capacity),
            output: Planar::new(output_channels, capacity),
            input_first: win.input_first as usize,
            output_first: win.output_first as usize,
        });
        let mut stream = Stream {
            device,
            proc_id: None,
            state: Box::into_raw(state).cast(),
            drop_state: drop_state::<F>,
            started: false,
            shared: shared.clone(),
            listeners: Vec::new(),
            aggregate,
            rates,
            sample_rate: rate,
            buffer_frames: frames,
            input_channels,
            output_channels,
            latency,
            workgroup: OnceLock::new(),
        };
        // SAFETY: `state` is a live `IoState<F>` matching `io_proc::<F>`,
        // freed only in drop after the IOProc is destroyed.
        let status = unsafe {
            AudioDeviceCreateIOProcID(device.0, io_proc::<F>, stream.state, &mut stream.proc_id)
        };
        check(status, "AudioDeviceCreateIOProcID")?;
        stream
            .listeners
            .push(listen_overloads(device, shared.clone())?);
        let mut alive = vec![device, out.id];
        alive.extend(separate.map(|i| i.id));
        alive.dedup();
        let clock: Vec<DeviceId> = if device == out.id {
            vec![device]
        } else {
            vec![device, out.id]
        };
        stream
            .listeners
            .extend(watch(&alive, &clock, rate, &shared)?);
        // SAFETY: `proc_id` was just created on this device.
        let status = unsafe { AudioDeviceStart(device.0, stream.proc_id) };
        check(status, "AudioDeviceStart")?;
        stream.started = true;
        Ok(stream)
    }

    /// The device the IOProc runs on (the aggregate, for duplex).
    pub fn device(&self) -> DeviceId {
        self.device
    }

    pub fn is_aggregate(&self) -> bool {
        self.aggregate.is_some()
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    pub fn buffer_frames(&self) -> u32 {
        self.buffer_frames
    }

    pub fn input_channels(&self) -> usize {
        self.input_channels
    }

    pub fn output_channels(&self) -> usize {
        self.output_channels
    }

    /// Reported latency per direction (see [`Latencies`]).
    pub fn latency(&self) -> Latencies {
        self.latency
    }

    /// IO cycles completed.
    pub fn cycles(&self) -> u64 {
        self.shared.cycles.load(Ordering::Acquire)
    }

    /// `kAudioDeviceProcessorOverload` notifications since open.
    pub fn overloads(&self) -> u64 {
        self.shared.overloads.load(Ordering::Relaxed)
    }

    /// Cycles bigger than the preallocated scratch (played silent).
    pub fn oversize_cycles(&self) -> u64 {
        self.shared.oversize.load(Ordering::Relaxed)
    }

    /// The callback panicked; the stream now plays silence.
    pub fn panicked(&self) -> bool {
        self.shared.panicked.load(Ordering::Relaxed)
    }

    /// False once a device this stream depends on died; it then plays
    /// silence and never calls the callback again. Drop it and open
    /// another.
    pub fn is_alive(&self) -> bool {
        !self.shared.is_lost()
    }

    /// The oldest unpolled event about this stream's devices:
    /// [`DeviceEvent::DeviceLost`] or [`DeviceEvent::RateChanged`].
    /// Never blocks.
    pub fn poll_event(&self) -> Option<DeviceEvent> {
        self.shared.events.pop()
    }

    /// The IO thread's workgroup. Waits (up to 2 s) for the first IO
    /// cycle, since the property and joins are only valid once the IO
    /// thread runs.
    pub fn workgroup(&self) -> Result<Workgroup> {
        if let Some(w) = self.workgroup.get() {
            return Ok(w.clone());
        }
        let deadline = Instant::now() + FIRST_CYCLE_TIMEOUT;
        while self.cycles() == 0 {
            if Instant::now() > deadline {
                return Err(Error::NotRunning);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let raw: *mut c_void = get(
            self.device.0,
            global(kAudioDevicePropertyIOThreadOSWorkgroup),
            "kAudioDevicePropertyIOThreadOSWorkgroup",
        )?;
        // SAFETY: the property returns a +1 os_workgroup_t (caller releases).
        let wg = unsafe { Workgroup::from_retained(raw) }.ok_or(Error::NoWorkgroup)?;
        Ok(self.workgroup.get_or_init(|| wg).clone())
    }

    /// `os_workgroup_max_parallel_threads` for the IO workgroup.
    pub fn max_parallel_threads(&self) -> Result<usize> {
        Ok(self.workgroup()?.max_parallel_threads())
    }

    /// A worker-thread start hook: sets the realtime policy for this
    /// stream's period and joins the IO workgroup for the thread's life.
    /// Check the outcome with [`current_worker_status`](crate::current_worker_status).
    pub fn worker_setup(&self) -> impl Fn(usize) + Send + Sync + 'static {
        make_hook(self.workgroup(), self.buffer_frames, self.sample_rate)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: `proc_id` belongs to `device`. Stop and destroy return
        // only once the IOProc is no longer running, so the state (created
        // in `open` with the matching `drop_state`) is freed after. If
        // either fails (a dead device) the IO thread's state is unknown,
        // so the state is leaked instead of freed.
        unsafe {
            let mut clean = true;
            if self.started {
                clean &= AudioDeviceStop(self.device.0, self.proc_id) == 0;
            }
            self.listeners.clear();
            if self.proc_id.is_some() {
                clean &= AudioDeviceDestroyIOProcID(self.device.0, self.proc_id) == 0;
            }
            if clean {
                (self.drop_state)(self.state);
            }
        }
        self.aggregate.take();
        self.rates.clear();
    }
}
