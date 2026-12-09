//! A running render stream on one device, with a capture stream bridged
//! into its callback for duplex.

use super::bridge::bridge;
use super::devices::{default_config, failed, listing, ranges, Endpoint};
use super::host_time::host_time_now;
use super::negotiate::{self, Request};
use super::realtime;
use super::registry;
use super::render::Render;
use super::shared::Shared;
use crate::config::StreamConfig;
use crate::device_event::DeviceEvent;
use crate::device_info::{DeviceId, DeviceInfo};
use crate::error::{Error, Result};
use crate::io_context::IoContext;
use crate::latency::{DirectionLatency, Latencies};
use crate::no_workgroup::Workgroup;
use crate::planar::Planar;
use cpal::traits::{DeviceTrait, StreamTrait};
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long `open` waits for the streams' first blocks. A sound server
/// behind ALSA has taken over a second to start a stream.
const FIRST_BLOCK_TIMEOUT: Duration = Duration::from_secs(10);

/// An open, started device. If a device it depends on dies the stream
/// stops calling the callback, reports [`DeviceEvent::DeviceLost`] (see
/// [`Stream::poll_event`]) and closes the host's streams, whose threads
/// end. On drop it stops; no callback runs once the drop returns.
pub struct Stream {
    output: DeviceId,
    bridged: bool,
    sample_rate: f64,
    buffer_frames: u32,
    input_channels: usize,
    output_channels: usize,
    /// Measured from the first blocks, before `open` returned.
    latency: Latencies,
    shared: Arc<Shared>,
    /// The thread that holds the host's streams (`Shared::hold`).
    owner: Option<JoinHandle<()>>,
}

/// What `open` learns on the owner thread.
struct Opened {
    sample_rate: f64,
    input_channels: usize,
    output_channels: usize,
}

/// How one direction of `e` runs at `rate` (the device's own if `None`)
/// with blocks of `frames`.
fn request(e: &Endpoint, input: bool, rate: Option<f64>, frames: u32) -> Result<Request> {
    let default = default_config(&e.device, input).ok_or(Error::NoChannels {
        device: e.id,
        input,
    })?;
    let ranges = ranges(&e.device, input);
    negotiate::request(e.id, input, &default, &ranges, rate, frames)
}

fn check_buffer(info: &DeviceInfo, frames: u32) -> Result<()> {
    if info.buffer_frames.contains(frames) {
        return Ok(());
    }
    Err(Error::BufferSizeOutOfRange {
        device: info.id,
        requested: frames,
        min: info.buffer_frames.min,
        max: info.buffer_frames.max,
    })
}

/// Build and start the host's streams. They are not `Send` on every
/// host, so this runs on the thread that then keeps them.
fn start<F>(
    config: StreamConfig,
    callback: F,
    shared: &Arc<Shared>,
) -> Result<(Vec<cpal::Stream>, Opened)>
where
    F: FnMut(&mut IoContext) + Send + 'static,
{
    let frames = config.buffer_frames;
    // Kept until the streams are registered: see `Listing`.
    let used: Vec<DeviceId> = std::iter::once(config.output).chain(config.input).collect();
    let listing = listing()?.only(&used);
    let out = listing.find(config.output)?;
    let described = super::devices::describe(out).ok_or(Error::DeviceNotFound(out.id))?;
    check_buffer(&described, frames)?;
    let render = request(out, false, config.sample_rate, frames)?;
    let rate = f64::from(render.config.sample_rate.0);
    let block = frames as usize;
    let mut streams = Vec::new();

    let (reader, input_channels) = match config.input {
        None => (None, 0),
        Some(id) => {
            let inp = listing.find(id)?;
            let capture = request(inp, true, Some(rate), frames)?;
            let channels = usize::from(capture.config.channels);
            let (mut writer, reader) = bridge(channels, block, rate, shared);
            let (lost, device) = (shared.clone(), inp.id);
            let on_error = move |e: cpal::StreamError| lost.stream_error(device, true, &e);
            let (d, c) = (&inp.device, &capture.config);
            let built = match capture.format {
                cpal::SampleFormat::F32 => {
                    d.build_input_stream(c, move |b: &[f32], i| writer.run(b, i), on_error, None)
                }
                cpal::SampleFormat::I32 => {
                    d.build_input_stream(c, move |b: &[i32], i| writer.run(b, i), on_error, None)
                }
                _ => d.build_input_stream(c, move |b: &[i16], i| writer.run(b, i), on_error, None),
            };
            streams.push(built.map_err(|e| failed("build_input_stream", e))?);
            registry::opened(inp.id, shared);
            (Some(reader), channels)
        }
    };

    let output_channels = usize::from(render.config.channels);
    let mut state = Render {
        callback,
        shared: shared.clone(),
        input: Planar::new(input_channels, block),
        output: Planar::new(output_channels, block),
        block,
        reader,
        rate,
        position: 0,
        raised: false,
    };
    let (lost, device) = (shared.clone(), out.id);
    let on_error = move |e: cpal::StreamError| lost.stream_error(device, false, &e);
    let (d, c) = (&out.device, &render.config);
    let built = match render.format {
        cpal::SampleFormat::F32 => {
            d.build_output_stream(c, move |b: &mut [f32], i| state.run(b, i), on_error, None)
        }
        cpal::SampleFormat::I32 => {
            d.build_output_stream(c, move |b: &mut [i32], i| state.run(b, i), on_error, None)
        }
        _ => d.build_output_stream(c, move |b: &mut [i16], i| state.run(b, i), on_error, None),
    };
    streams.push(built.map_err(|e| failed("build_output_stream", e))?);
    registry::opened(out.id, shared);
    for s in &streams {
        s.play().map_err(|e| failed("play", e))?;
    }
    let opened = Opened {
        sample_rate: rate,
        input_channels,
        output_channels,
    };
    Ok((streams, opened))
}

/// The stream's latency once every direction it has (input too, if
/// `duplex`) has delivered its first block. The bridge holds one capture
/// block as its cushion, so that is the input's safety offset.
fn measured(shared: &Shared, duplex: bool, sample_rate: f64) -> Option<Latencies> {
    let (block, delay) = shared.output.first_block()?;
    let input = match duplex {
        true => {
            let (block, delay) = shared.input.first_block()?;
            Some(negotiate::direction_latency(block, delay, block))
        }
        false => None,
    };
    Some(Latencies {
        sample_rate,
        input,
        output: negotiate::direction_latency(block, delay, 0),
    })
}

impl Stream {
    /// Opens and starts the device(s); `callback` runs on the host's
    /// render thread, with blocks of 1 to `config.buffer_frames` frames.
    pub fn open<F>(config: StreamConfig, callback: F) -> Result<Self>
    where
        F: FnMut(&mut IoContext) + Send + 'static,
    {
        // The callbacks read the host clock; its first reading may ask
        // the system for the counter's frequency, so it happens here.
        host_time_now();
        let shared = Arc::new(Shared::default());
        let (report, opened) = mpsc::channel();
        let state = shared.clone();
        let owner = std::thread::Builder::new()
            .name("bitdepth-audio-stream".into())
            .spawn(move || {
                state.own();
                match start(config, callback, &state) {
                    Ok((streams, facts)) => {
                        let _ = report.send(Ok(facts));
                        state.hold(streams);
                    }
                    Err(e) => {
                        let _ = report.send(Err(e));
                    }
                }
            })
            .map_err(|e| failed("spawn the stream's thread", e))?;
        let facts = match opened.recv() {
            Ok(Ok(facts)) => facts,
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(failed("open", "the stream's thread died")),
        };
        let mut stream = Stream {
            output: config.output,
            bridged: config.input.is_some_and(|i| i != config.output),
            sample_rate: facts.sample_rate,
            buffer_frames: config.buffer_frames,
            input_channels: facts.input_channels,
            output_channels: facts.output_channels,
            latency: Latencies {
                sample_rate: facts.sample_rate,
                input: None,
                output: DirectionLatency::default(),
            },
            shared,
            owner: Some(owner),
        };
        stream.latency = stream.await_first_blocks()?;
        Ok(stream)
    }

    /// Wait until each direction has delivered a block: the latency, as
    /// it stays for the life of the stream. [`Error::NotRunning`] if the
    /// stream dies first or a direction delivers nothing within
    /// `FIRST_BLOCK_TIMEOUT`.
    fn await_first_blocks(&self) -> Result<Latencies> {
        let duplex = self.input_channels > 0;
        let deadline = Instant::now() + FIRST_BLOCK_TIMEOUT;
        loop {
            if let Some(latency) = measured(&self.shared, duplex, self.sample_rate) {
                return Ok(latency);
            }
            if !self.is_alive() || Instant::now() >= deadline {
                return Err(Error::NotRunning);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The device the callback's clock is: the output.
    pub fn device(&self) -> DeviceId {
        self.output
    }

    /// Whether input and output are different devices: two clocks joined
    /// by the bridge, with no drift correction.
    pub fn is_aggregate(&self) -> bool {
        self.bridged
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    /// The most frames the callback sees at once. The device's own block
    /// is in [`Stream::latency`].
    pub fn buffer_frames(&self) -> u32 {
        self.buffer_frames
    }

    pub fn input_channels(&self) -> usize {
        self.input_channels
    }

    pub fn output_channels(&self) -> usize {
        self.output_channels
    }

    /// Latency per direction, measured as the stream opened and the
    /// same for its whole life: what each part holds is in the `host`
    /// module's docs.
    pub fn latency(&self) -> Latencies {
        self.latency
    }

    /// Callback invocations completed.
    pub fn cycles(&self) -> u64 {
        self.shared.cycles.load(Ordering::Acquire)
    }

    /// Dropouts since open: device blocks the callback took longer than
    /// their own duration to fill, bridge underruns and overruns, and
    /// stream errors. Not the host's own xruns: WASAPI reports none, and
    /// cpal 0.15 recovers from an ALSA xrun without reporting it.
    pub fn overloads(&self) -> u64 {
        self.shared.overloads.load(Ordering::Relaxed)
    }

    /// Always 0: a device block larger than the scratch is rendered in
    /// pieces, so nothing ever counts one.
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

    /// The oldest unpolled event about this stream's devices
    /// ([`DeviceEvent::DeviceLost`]). Never blocks.
    pub fn poll_event(&self) -> Option<DeviceEvent> {
        self.shared.events.pop()
    }

    /// The hosts have no workgroups.
    pub fn workgroup(&self) -> Result<Workgroup> {
        Err(Error::Unsupported)
    }

    pub fn max_parallel_threads(&self) -> Result<usize> {
        Err(Error::Unsupported)
    }

    /// A worker-thread start hook: the thread asks for the host's
    /// realtime priority, and [`current_worker_status`] on it then says
    /// what it got.
    ///
    /// [`current_worker_status`]: crate::current_worker_status
    pub fn worker_setup(&self) -> impl Fn(usize) + Send + Sync + 'static {
        realtime::raise
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.shared.stop();
        if let Some(owner) = self.owner.take() {
            // The host joins its stream threads as the streams drop.
            let _ = owner.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_crosses_threads() {
        fn crosses<T: Send + Sync>() {}
        crosses::<Stream>();
    }

    #[test]
    fn latency_is_measured_once_every_direction_has_delivered() {
        let shared = Shared::default();
        assert_eq!(measured(&shared, false, 48_000.0), None);
        shared.output.delivered(480, 1_056);
        // A duplex stream also waits for its input.
        assert_eq!(measured(&shared, true, 48_000.0), None);
        let output = measured(&shared, false, 48_000.0).expect("output delivered");
        assert_eq!((output.input, output.output.total_frames()), (None, 1_056));
        shared.input.delivered(441, 500);
        let duplex = measured(&shared, true, 48_000.0).expect("both delivered");
        assert_eq!(duplex.output, output.output);
        let input = duplex.input.expect("duplex");
        assert_eq!(
            (input.buffer, input.device, input.safety_offset),
            (441, 59, 441)
        );
        // Later, larger blocks do not move it.
        shared.output.delivered(4_096, 9_000);
        shared.input.delivered(4_096, 9_000);
        assert_eq!(measured(&shared, true, 48_000.0), Some(duplex));
    }

    #[test]
    fn an_unknown_device_is_not_found() {
        let config = StreamConfig {
            input: None,
            output: DeviceId(u32::MAX),
            sample_rate: None,
            buffer_frames: 256,
        };
        // A machine with no audio service fails to list devices at all.
        let error = Stream::open(config, |_| {}).err().expect("nothing to open");
        assert!(
            matches!(
                error,
                Error::DeviceNotFound(DeviceId(u32::MAX)) | Error::Host { .. }
            ),
            "{error}"
        );
    }
}
