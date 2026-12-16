//! How exactly a played MIDI message lands on the song: a 16-voice MPE
//! performance through CoreMIDI, recorded the way Bloom records it.
//!
//! The engine runs on the default output device with no graph (silence:
//! nothing is played) at 64-frame buffers, publishing each cycle's song
//! frame and output host time (`bitdepth_engine::clock`). A virtual source plays
//! 16 voices of MPE (a forced lower zone of 15 member channels): note-ons
//! staggered over the first second, then each voice's bend, CC74 and
//! pressure every 2 ms for 10 s, each message stamped with the host time
//! it was played at. When played, a message's frame is where the song
//! was then (the clock as it stood at that moment); when the input
//! delivers it, the recorder places its timestamp with the clock as it
//! stands then, as Bloom's take does (a message's time moved onto the
//! device's clock with a `ClockMap`). The report is |recorded − played|
//! in frames: p50, p99 and max (target p99 ≤ 1), plus messages lost and
//! overloads.
//!
//! macOS, in a logged-in (Aqua) session — CoreMIDI's server runs only
//! there: `cargo run --release -p bitdepth-midi --example jitter`.

#[cfg(target_os = "macos")]
fn main() {
    if let Err(e) = run() {
        eprintln!("jitter: {e}");
        std::process::exit(1);
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("jitter: needs CoreMIDI and CoreAudio (macOS)");
}

#[cfg(target_os = "macos")]
fn run() -> Result<(), String> {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use bitdepth_coreaudio::{default_device, host_time_now, Driver, StreamConfig};
    use bitdepth_engine::{Engine, EngineConfig, GraphDesc, TransportCommand};
    use bitdepth_midi::{host_now, ClockMap, Input, VirtualSource};

    const FRAMES: u32 = 64;
    let (mut handle, engine) = Engine::new(EngineConfig::new(48_000.0, FRAMES as usize));
    let mut driver = Driver::new(engine).map_err(|e| e.to_string())?;
    driver
        .open(StreamConfig {
            input: None,
            output: default_device(false).map_err(|e| e.to_string())?,
            sample_rate: None,
            buffer_frames: FRAMES,
        })
        .map_err(|e| e.to_string())?;
    let rate = handle.compile_env().sample_rate;
    handle
        .submit(GraphDesc::new())
        .map_err(|e| format!("{e:?}"))?;
    handle.transport(TransportCommand::Play);
    let clock = handle.clock();
    let map = ClockMap::measure(host_time_now);
    let frame_now =
        |t: u64| -> Option<f64> { clock.anchor().map(|a| a.frame_at(map.nanos(t), rate)) };
    std::thread::sleep(Duration::from_millis(500));

    let (input, mut rx) = Input::open()?;
    let src = VirtualSource::new("Bitdepth jitter")?;
    // Wait for the hot-plug connection.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        src.send(&[0xB0, 1, 0])?;
        std::thread::sleep(Duration::from_millis(10));
        let mut seen = false;
        rx.drain(|m| seen |= m.source == src.id());
        if seen {
            break;
        }
        if Instant::now() > deadline {
            return Err("the virtual source never connected".into());
        }
    }
    input.set_mpe(src.id(), 15);
    std::thread::sleep(Duration::from_millis(50));
    rx.drain(|_| {});

    // The recorder: drains continuously, placing each timestamp.
    let recorded = Arc::new(Mutex::new(Vec::<(u64, f64)>::with_capacity(200_000)));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = {
        let (recorded, stop) = (recorded.clone(), stop.clone());
        let clock = handle.clock();
        let id = src.id();
        std::thread::spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                rx.drain(|m| {
                    if m.source == id {
                        if let Some(a) = clock.anchor() {
                            let f = a.frame_at(map.nanos(m.time), rate);
                            recorded.lock().unwrap().push((m.time, f));
                        }
                    }
                });
                std::thread::sleep(Duration::from_millis(1));
            }
            rx.dropped()
        })
    };

    // The performer: 16 voices on member channels 2..16 and the master.
    let mut played: Vec<(u64, f64)> = Vec::with_capacity(200_000);
    let mut send = |bytes: &[u8]| -> Result<(), String> {
        let t = host_now();
        if let Some(f) = frame_now(t) {
            played.push((t, f));
        }
        src.send_at(bytes, t)
    };
    let start = Instant::now();
    for v in 0..16u8 {
        let ch = 1 + v % 15;
        send(&[0x90 | ch, 48 + 3 * v, 64 + v])?;
        std::thread::sleep(Duration::from_millis(60));
    }
    let mut step = 0u32;
    while start.elapsed() < Duration::from_secs(11) {
        for v in 0..16u8 {
            let ch = 1 + v % 15;
            let x = (step as f32 * 0.01 + f32::from(v)).sin();
            let bend = (8192.0 + 4000.0 * x) as u16;
            send(&[0xE0 | ch, (bend & 0x7F) as u8, (bend >> 7) as u8])?;
            send(&[0xB0 | ch, 74, (64.0 + 60.0 * x) as u8])?;
            send(&[0xD0 | ch, (64.0 - 60.0 * x) as u8, 0])?;
        }
        step += 1;
        std::thread::sleep(Duration::from_millis(2));
    }
    for v in 0..16u8 {
        send(&[0x80 | (1 + v % 15), 48 + 3 * v, 0])?;
    }
    std::thread::sleep(Duration::from_millis(200));
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let dropped = reader.join().map_err(|_| "reader panicked")?;
    let overloads = driver.stream().map_or(0, |s| s.overloads());

    // Match each recorded message to its played one by timestamp (the
    // performer stamps each send with a distinct host time).
    let played: std::collections::HashMap<u64, f64> = played.into_iter().collect();
    let rec = recorded.lock().unwrap();
    let mut err: Vec<f64> = rec
        .iter()
        .filter_map(|(t, f)| played.get(t).map(|p| (f - p).abs()))
        .collect();
    if err.is_empty() {
        return Err("nothing was recorded".into());
    }
    err.sort_by(f64::total_cmp);
    let q = |p: f64| err[((err.len() - 1) as f64 * p).round() as usize];
    println!(
        "jitter: {} messages at {rate} Hz, {FRAMES}-frame buffers: |recorded - played| p50 {:.3}, p99 {:.3}, max {:.3} frames; {} sent, {} lost in the ring, {} overloads",
        err.len(),
        q(0.5),
        q(0.99),
        err[err.len() - 1],
        played.len(),
        dropped,
        overloads
    );
    if q(0.99) > 1.0 {
        return Err(format!(
            "p99 {:.3} frames is over the 1-frame target",
            q(0.99)
        ));
    }
    Ok(())
}
