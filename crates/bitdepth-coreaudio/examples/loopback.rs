//! A self-check that what the stream renders is what the device plays:
//! opens the default output, plays a 1 kHz sine at -20 dBFS for a few
//! seconds, records what was rendered, and fails (exit 1) unless the
//! recording is that tone at a sane level, the stream rendered the
//! device's frames at the device's rate, and nothing overloaded once
//! the streams had settled.
//!
//!     cargo run -p bitdepth-coreaudio --example loopback -- [--capture loopback|input]
//!         [--seconds N] [--buffer FRAMES]
//!
//! `--capture loopback` (Windows, the default there) records the render
//! endpoint itself with a WASAPI loopback stream. `--capture input` (the
//! default elsewhere) opens the stream duplex on the default input and
//! records its first channel, so the default input must hear the output:
//! a sink's monitor (PulseAudio, PipeWire) or a cable.

use bitdepth_coreaudio::{default_device, devices, Stream, StreamConfig};
use std::f64::consts::TAU;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const TONE_HZ: f64 = 1000.0;
const TONE_PEAK: f32 = 0.1;
/// The recording is judged in windows of this many seconds.
const WINDOW: f64 = 0.1;
/// The start of the run is not judged (streams starting up): not the
/// recording's, and not the stream's overloads or its frame rate.
const SETTLE: f64 = 1.0;

/// A recording the audio threads write without locking or allocating.
struct Tape {
    samples: Box<[AtomicU32]>,
    len: AtomicUsize,
}

impl Tape {
    fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            samples: (0..capacity).map(|_| AtomicU32::new(0)).collect(),
            len: AtomicUsize::new(0),
        })
    }

    /// Append from the one thread that records; what does not fit is dropped.
    fn record(&self, samples: impl Iterator<Item = f32>) {
        let mut at = self.len.load(Ordering::Relaxed);
        for s in samples {
            let Some(slot) = self.samples.get(at) else {
                break;
            };
            slot.store(s.to_bits(), Ordering::Relaxed);
            at += 1;
        }
        self.len.store(at, Ordering::Release);
    }

    fn recorded(&self) -> Vec<f32> {
        let n = self.len.load(Ordering::Acquire);
        self.samples[..n]
            .iter()
            .map(|s| f32::from_bits(s.load(Ordering::Relaxed)))
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Capture {
    /// A WASAPI loopback stream on the render endpoint.
    Loopback,
    /// The stream's own input.
    Input,
}

struct Args {
    capture: Capture,
    seconds: f64,
    buffer: u32,
}

fn args() -> Result<Args, String> {
    let mut parsed = Args {
        capture: if cfg!(windows) {
            Capture::Loopback
        } else {
            Capture::Input
        },
        seconds: 4.0,
        buffer: 256,
    };
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let value = it.next().ok_or(format!("{flag} needs a value"))?;
        let bad = || format!("{flag} {value}: not understood");
        match flag.as_str() {
            "--capture" => {
                parsed.capture = match value.as_str() {
                    "loopback" => Capture::Loopback,
                    "input" => Capture::Input,
                    _ => return Err(bad()),
                }
            }
            "--seconds" => parsed.seconds = value.parse().map_err(|_| bad())?,
            "--buffer" => parsed.buffer = value.parse().map_err(|_| bad())?,
            _ => return Err(format!("unknown flag {flag}")),
        }
    }
    Ok(parsed)
}

/// Record the default render endpoint's first channel onto `tape` until
/// the returned stream is dropped.
#[cfg(windows)]
fn loopback(tape: Arc<Tape>) -> Result<cpal::Stream, String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("no default output device to loop back")?;
    let config = device.default_output_config().map_err(|e| e.to_string())?;
    if config.sample_format() != cpal::SampleFormat::F32 {
        return Err(format!(
            "the endpoint mixes in {}, not f32",
            config.sample_format()
        ));
    }
    let channels = usize::from(config.channels());
    // An input stream on a render endpoint is a loopback stream.
    let stream = device
        .build_input_stream(
            &config.config(),
            move |data: &[f32], _: &cpal::InputCallbackInfo| {
                tape.record(data.iter().step_by(channels).copied());
            },
            |e| eprintln!("loopback stream error: {e}"),
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

#[cfg(not(windows))]
fn loopback(_tape: Arc<Tape>) -> Result<(), String> {
    Err("--capture loopback is WASAPI's; use --capture input here".into())
}

/// One window of the recording against the tone.
struct Heard {
    /// Peak of the component at `TONE_HZ`.
    peak: f64,
    /// That component's share of the window's power.
    purity: f64,
    /// Upward zero crossings per second.
    crossings_hz: f64,
}

fn hear(window: &[f32], rate: f64) -> Heard {
    let n = window.len() as f64;
    let (mut re, mut im, mut power) = (0.0, 0.0, 0.0);
    for (i, &s) in window.iter().enumerate() {
        let (s, phase) = (f64::from(s), TAU * TONE_HZ * i as f64 / rate);
        re += s * phase.cos();
        im += s * phase.sin();
        power += s * s;
    }
    let peak = 2.0 * re.hypot(im) / n;
    let crossings = window
        .windows(2)
        .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
        .count();
    Heard {
        peak,
        purity: if power > 0.0 {
            (peak * peak / 2.0) / (power / n)
        } else {
            0.0
        },
        crossings_hz: crossings as f64 * rate / n,
    }
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values.get(values.len() / 2).copied().unwrap_or(0.0)
}

fn run(args: &Args) -> Result<Vec<String>, String> {
    let list = devices().map_err(|e| e.to_string())?;
    println!("devices:");
    for d in &list {
        println!(
            "  id {} in {} out {} {} Hz {:?}{}{}",
            d.id.0,
            d.input_channels,
            d.output_channels,
            d.nominal_sample_rate,
            d.name,
            if d.is_default_input {
                " [default in]"
            } else {
                ""
            },
            if d.is_default_output {
                " [default out]"
            } else {
                ""
            },
        );
    }
    let output = default_device(false).map_err(|e| e.to_string())?;
    let input = match args.capture {
        Capture::Input => Some(default_device(true).map_err(|e| e.to_string())?),
        Capture::Loopback => None,
    };
    let nominal = list
        .iter()
        .find(|d| d.id == output)
        .map_or(48_000.0, |d| d.nominal_sample_rate);
    // Room for twice the run, at up to 192 kHz.
    let tape = Tape::new((args.seconds * 2.0 * 192_000.0) as usize);

    let _loopback = match args.capture {
        Capture::Loopback => Some(loopback(tape.clone())?),
        Capture::Input => None,
    };
    let config = StreamConfig {
        input,
        output,
        sample_rate: None,
        buffer_frames: args.buffer,
    };
    let (recorder, step) = (tape.clone(), TAU * TONE_HZ / nominal);
    let mut phase = 0.0f64;
    let largest = Arc::new(AtomicUsize::new(0));
    let rendered = Arc::new(AtomicU64::new(0));
    let (seen, counted) = (largest.clone(), rendered.clone());
    let stream = Stream::open(config, move |io| {
        let frames = io.frames();
        seen.fetch_max(frames, Ordering::Relaxed);
        counted.fetch_add(frames as u64, Ordering::Relaxed);
        if io.input_channels() > 0 {
            recorder.record(io.input(0).iter().copied());
        }
        for ch in 0..io.output_channels() {
            let out = io.output(ch);
            for (f, s) in out.iter_mut().enumerate() {
                *s = TONE_PEAK * (phase + step * f as f64).sin() as f32;
            }
        }
        phase = (phase + step * frames as f64) % TAU;
    })
    .map_err(|e| format!("could not open the stream: {e}"))?;
    let rate = stream.sample_rate();
    println!(
        "stream: output id {} input {:?} at {rate} Hz, {} in / {} out channels, buffer {} frames, aggregate {}",
        output.0,
        input.map(|i| i.0),
        stream.input_channels(),
        stream.output_channels(),
        stream.buffer_frames(),
        stream.is_aggregate(),
    );

    std::thread::sleep(Duration::from_secs_f64(SETTLE));
    let settled = (
        Instant::now(),
        rendered.load(Ordering::Relaxed),
        stream.overloads(),
    );
    std::thread::sleep(Duration::from_secs_f64((args.seconds - SETTLE).max(0.0)));
    let frames_per_second =
        (rendered.load(Ordering::Relaxed) - settled.1) as f64 / settled.0.elapsed().as_secs_f64();
    let (cycles, overloads, latency) = (stream.cycles(), stream.overloads(), stream.latency());
    let late_overloads = overloads - settled.2;
    let (panicked, alive, event) = (stream.panicked(), stream.is_alive(), stream.poll_event());
    drop(stream);

    let recording = tape.recorded();
    let skip = ((SETTLE * rate) as usize).min(recording.len());
    let size = (WINDOW * rate) as usize;
    let heard: Vec<Heard> = recording[skip..]
        .chunks_exact(size)
        .map(|w| hear(w, rate))
        .collect();
    let pure = heard.iter().filter(|h| h.purity >= 0.9).count();
    let peak = median(heard.iter().map(|h| h.peak).collect());
    let purity = median(heard.iter().map(|h| h.purity).collect());
    let crossings = median(heard.iter().map(|h| h.crossings_hz).collect());
    println!(
        "counters: cycles {cycles}, {frames_per_second:.0} frames/s and {late_overloads} overloads after {SETTLE} s ({overloads} in all), largest callback block {} frames, panicked {panicked}, alive {alive}, event {event:?}",
        largest.load(Ordering::Relaxed),
    );
    println!(
        "latency: output {} frames ({:.1} ms: buffer {} + device {}), input {:?}",
        latency.output.total_frames(),
        latency.output.millis(rate),
        latency.output.buffer,
        latency.output.device,
        latency.input,
    );
    println!(
        "recording: {} samples ({:.2} s), {} windows of {WINDOW} s after {SETTLE} s: {pure} pure, median peak {peak:.4} (played {TONE_PEAK}), median purity {purity:.4}, median zero-crossing rate {crossings:.1} Hz",
        recording.len(),
        recording.len() as f64 / rate,
        heard.len(),
    );

    let mut failures = Vec::new();
    let mut check = |ok: bool, what: String| {
        if !ok {
            failures.push(what);
        }
    };
    // A sound server may take over a second to start the capture (PulseAudio
    // behind ALSA: 1.2 s), so two seconds of the run may go unrecorded.
    let wanted_windows = ((args.seconds - SETTLE - 2.0) / WINDOW).max(1.0) as usize;
    check(!panicked, "the callback panicked".into());
    check(
        alive && event.is_none(),
        format!("the stream lost its device: {event:?}"),
    );
    check(
        (frames_per_second - rate).abs() < 0.05 * rate,
        format!("rendered {frames_per_second:.0} frames/s on a {rate} Hz device"),
    );
    check(
        late_overloads == 0,
        format!("{late_overloads} overloads after the first {SETTLE} s"),
    );
    check(
        largest.load(Ordering::Relaxed) <= args.buffer as usize,
        format!(
            "a callback block exceeded the {} frames asked for",
            args.buffer
        ),
    );
    check(
        heard.len() >= wanted_windows,
        format!(
            "recorded {} windows; at least {wanted_windows} expected",
            heard.len()
        ),
    );
    check(
        pure * 10 >= heard.len() * 9 && !heard.is_empty(),
        format!(
            "only {pure} of {} windows are the tone (purity >= 0.9)",
            heard.len()
        ),
    );
    check(
        (0.3 * f64::from(TONE_PEAK)..=3.0 * f64::from(TONE_PEAK)).contains(&peak),
        format!("tone peak {peak:.4} is not near the {TONE_PEAK} played"),
    );
    check(
        (crossings - TONE_HZ).abs() <= 0.01 * TONE_HZ,
        format!("zero-crossing rate {crossings:.1} Hz is not {TONE_HZ} Hz"),
    );
    Ok(failures)
}

fn main() -> ExitCode {
    let failures = match args().and_then(|a| run(&a)) {
        Ok(failures) => failures,
        Err(e) => vec![e],
    };
    if failures.is_empty() {
        println!("PASS");
        return ExitCode::SUCCESS;
    }
    for f in &failures {
        eprintln!("FAIL: {f}");
    }
    ExitCode::FAILURE
}
