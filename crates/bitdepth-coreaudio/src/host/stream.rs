//! A running render stream on one device, with a capture stream bridged
//! into its callback for duplex.

use super::bridge::bridge;
use super::devices::{default_config, endpoint, failed, ranges, rates, Endpoint};
use super::realtime;
use super::registry;
use super::render::Render;
use super::shared::{Direction, Shared};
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

/// How long `open` waits for the streams' first blocks.
const FIRST_BLOCK_TIMEOUT: Duration = Duration::from_millis(500);

/// An open, started device. If a device it depends on dies the stream
/// stops calling the callback, plays silence and reports
/// [`DeviceEvent::DeviceLost`] (see [`Stream::poll_event`]). On drop it
/// stops; no callback runs once the drop returns.
pub struct Stream {
    output: DeviceId,
    bridged: bool,
    sample_rate: f64,
    buffer_frames: u32,
    input_channels: usize,
    output_channels: usize,
    shared: Arc<Shared>,
    /// Dropping this tells the owner thread to drop the host's streams.
    stop: Option<mpsc::Sender<()>>,
    owner: Option<JoinHandle<()>>,
}

/// What `open` learns on the owner thread.
struct Opened {
    sample_rate: f64,
    input_channels: usize,
    output_channels: usize,
}

/// One direction's stream as it will be asked for.
struct Request {
    config: cpal::StreamConfig,
    format: cpal::SampleFormat,
}

/// The sample formats the callbacks convert, best first.
const FORMATS: [cpal::SampleFormat; 3] = [
    cpal::SampleFormat::F32,
    cpal::SampleFormat::I32,
    cpal::SampleFormat::I16,
];

/// How one direction of `e` runs at `rate` (the device's own if `None`)
/// with blocks of `frames`.
fn request(e: &Endpoint, input: bool, rate: Option<f64>, frames: u32) -> Result<Request> {
    let no_channels = Error::NoChannels {
        device: e.id,
        input,
    };
    let default = default_config(&e.device, input).ok_or(no_channels)?;
    let channels = default.channels();
    let wanted = rate.map_or(default.sample_rate().0, |r| r.round() as u32);
    let at_rate: Vec<cpal::SampleFormat> = ranges(&e.device, input)
        .iter()
        .filter(|r| r.channels() == channels)
        .filter(|r| (r.min_sample_rate().0..=r.max_sample_rate().0).contains(&wanted))
        .map(|r| r.sample_format())
        .collect();
    if at_rate.is_empty() {
        return Err(Error::SampleRateUnsupported {
            device: e.id,
            requested: f64::from(wanted),
            available: rates(&e.device, input, channels),
        });
    }
    let format = FORMATS
        .into_iter()
        .find(|f| at_rate.contains(f))
        .ok_or_else(|| Error::UnsupportedFormat {
            device: e.id,
            input,
            found: format!("{at_rate:?}"),
        })?;
    Ok(Request {
        config: cpal::StreamConfig {
            channels,
            sample_rate: cpal::SampleRate(wanted),
            buffer_size: cpal::BufferSize::Fixed(frames),
        },
        format,
    })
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
    let out = endpoint(config.output)?;
    let described = super::devices::describe(&out).ok_or(Error::DeviceNotFound(out.id))?;
    check_buffer(&described, frames)?;
    let render = request(&out, false, config.sample_rate, frames)?;
    let rate = f64::from(render.config.sample_rate.0);
    let block = frames as usize;
    let mut streams = Vec::new();

    let (reader, input_channels) = match config.input {
        None => (None, 0),
        Some(id) => {
            let inp = if id == out.id {
                None
            } else {
                Some(endpoint(id)?)
            };
            let inp = inp.as_ref().unwrap_or(&out);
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
        opened: Instant::now(),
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

impl Stream {
    /// Opens and starts the device(s); `callback` runs on the host's
    /// render thread, with blocks of 1 to `config.buffer_frames` frames.
    pub fn open<F>(config: StreamConfig, callback: F) -> Result<Self>
    where
        F: FnMut(&mut IoContext) + Send + 'static,
    {
        let shared = Arc::new(Shared::default());
        let (stop, stopped) = mpsc::channel::<()>();
        let (report, opened) = mpsc::channel();
        let state = shared.clone();
        let owner = std::thread::Builder::new()
            .name("bitdepth-audio-stream".into())
            .spawn(move || match start(config, callback, &state) {
                Ok((streams, facts)) => {
                    let _ = report.send(Ok(facts));
                    // Until the `Stream` drops its sender.
                    let _ = stopped.recv();
                    drop(streams);
                }
                Err(e) => {
                    let _ = report.send(Err(e));
                }
            })
            .map_err(|e| failed("spawn the stream's thread", e))?;
        let facts = match opened.recv() {
            Ok(Ok(facts)) => facts,
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(failed("open", "the stream's thread died")),
        };
        let stream = Stream {
            output: config.output,
            bridged: config.input.is_some_and(|i| i != config.output),
            sample_rate: facts.sample_rate,
            buffer_frames: config.buffer_frames,
            input_channels: facts.input_channels,
            output_channels: facts.output_channels,
            shared,
            stop: Some(stop),
            owner: Some(owner),
        };
        stream.await_first_blocks();
        Ok(stream)
    }

    /// Wait (up to `FIRST_BLOCK_TIMEOUT`) until each direction has
    /// delivered a block, so [`Stream::latency`] is measured from the
    /// start. A host's first block is its whole buffer.
    fn await_first_blocks(&self) {
        let pending = |d: &Direction| d.largest_block.load(Ordering::Relaxed) == 0;
        let deadline = Instant::now() + FIRST_BLOCK_TIMEOUT;
        while (pending(&self.shared.output)
            || (self.input_channels > 0 && pending(&self.shared.input)))
            && self.is_alive()
            && Instant::now() < deadline
        {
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

    /// Latency per direction, estimated from what the streams have done
    /// so far: what each part holds is in the `host` module's docs.
    pub fn latency(&self) -> Latencies {
        let measured = |d: &Direction, bridge: u32| {
            let block = d.largest_block.load(Ordering::Relaxed);
            let buffer = if block == 0 {
                self.buffer_frames
            } else {
                block
            };
            DirectionLatency {
                device: d.delay.load(Ordering::Relaxed).saturating_sub(buffer),
                safety_offset: bridge,
                buffer,
                stream: 0,
            }
        };
        let cushion = self.shared.input.largest_block.load(Ordering::Relaxed);
        Latencies {
            sample_rate: self.sample_rate,
            input: (self.input_channels > 0).then(|| measured(&self.shared.input, cushion)),
            output: measured(&self.shared.output, 0),
        }
    }

    /// Callback invocations completed.
    pub fn cycles(&self) -> u64 {
        self.shared.cycles.load(Ordering::Acquire)
    }

    /// Dropouts since open: device blocks the callback took longer than
    /// their own duration to fill, bridge underruns and overruns, and
    /// stream errors (an ALSA xrun the host reports).
    pub fn overloads(&self) -> u64 {
        self.shared.overloads.load(Ordering::Relaxed)
    }

    /// Always 0: a device block larger than the scratch is rendered in
    /// pieces.
    pub fn oversize_cycles(&self) -> u64 {
        0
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
        self.stop.take();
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
