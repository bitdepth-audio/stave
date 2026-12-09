//! Read the DAW graph at its hardware output, with no tracks and silent device inputs.
use crate::{
    graph::{Build, METRONOME},
    prefs::IoSetup,
    processors::Metronome,
};
use bitdepth_engine::{AudioEngine, Engine, EngineConfig, Event, EventKind, TransportCommand};
use std::collections::{HashMap, HashSet};

fn output(engine: &mut AudioEngine, frames: usize, block: usize, pair: usize) -> Vec<f32> {
    let mut result = Vec::with_capacity(frames);
    let mut channels = vec![vec![0.0; block]; 4];
    let silence = vec![0.0; block];
    while result.len() < frames {
        let count = (frames - result.len()).min(block);
        let mut outputs: Vec<_> = channels.iter_mut().map(|c| &mut c[..count]).collect();
        engine.process(&[&silence[..count], &silence[..count]], &mut outputs, count);
        assert_eq!(
            outputs[pair],
            outputs[pair + 1],
            "left and right must match"
        );
        assert!(outputs[(pair + 2) % 4]
            .iter()
            .chain(outputs[(pair + 3) % 4].iter())
            .all(|x| *x == 0.0));
        result.extend_from_slice(outputs[pair]);
    }
    result
}

pub(crate) fn verify(rate: f64, block: usize, pair: usize) {
    let (mut handle, mut engine) = Engine::new(EngineConfig::new(rate, block));
    let io = IoSetup {
        inputs: vec![],
        outputs: vec![],
        main: vec![pair, pair + 1],
    };
    let desc = Build {
        skip: &std::collections::HashSet::new(),
        tracks: &[],
        main_db: -3.0,
        input_channels: 2,
        output_channels: 4,
        io: &io,
        round_trip: 0,
        scan: None,
        probing: false,
        probe: None,
        plugins: &mut HashMap::new(),
        sample_rate: rate,
        metronome: (false, 6, 8),
        media: &Default::default(),
        tempo: 92.0,
        take: None,
        playback: false,
        running: &HashSet::new(),
        ids: &mut Default::default(),
        meters: &mut HashMap::new(),
        lanes: &mut HashMap::new(),
        strips: None,
        taps: None,
    }
    .graph();
    handle.submit(desc).unwrap();
    let enable = |on| Event {
        frame: 0,
        kind: EventKind::Param {
            index: Metronome::ON,
            value: if on { 1.0 } else { 0.0 },
        },
    };
    handle.transport(TransportCommand::Tempo(92.0));
    handle.transport(TransportCommand::Play);
    let quiet = |samples: &[f32]| samples.iter().all(|x| *x == 0.0);
    assert!(
        quiet(&output(&mut engine, rate as usize, block, pair)),
        "disabled during playback"
    );
    handle.transport(TransportCommand::Stop);
    assert!(handle.send_event(METRONOME, enable(true)));
    assert!(
        quiet(&output(&mut engine, rate as usize, block, pair)),
        "enabled while stopped"
    );
    handle.transport(TransportCommand::Locate(0));
    handle.transport(TransportCommand::Play);
    let spacing = rate * 30.0 / 92.0;
    let audio = output(&mut engine, (spacing * 12.0).ceil() as usize, block, pair);
    let peak = audio.iter().map(|x| x.abs()).fold(0.0, f32::max);
    eprintln!(
        "{rate:.0} Hz / {block} frames / pair {}/{}: peak {peak:.6}",
        pair + 1,
        pair + 2
    );
    assert!(
        peak > 0.23 && peak < 0.25,
        "click peak after Main at -3 dB: {peak}"
    );
    for beat in 0..12 {
        let start = (beat as f64 * spacing).ceil() as usize;
        let click = &audio[start..start + 64];
        // The first sample is sin(0). The next sample checks both timing and accent pitch.
        let hz = if beat % 6 == 0 { 1760.0 } else { 1320.0 };
        let expected = (std::f64::consts::TAU * hz / rate).sin()
            * 0.35
            * 10.0_f64.powf(-3.0 / 20.0)
            * (-1.0 / (0.03 * rate)).exp();
        assert!(
            click[0].abs() < 1e-5 && (f64::from(click[1]) - expected).abs() < 0.0001,
            "click {beat}: expected {expected}, got {:?}",
            &click[..2]
        );
        assert!(click.iter().any(|x| x.abs() > 0.22));
    }
    assert!(handle.send_event(METRONOME, enable(false)));
    let release = output(&mut engine, rate as usize, block, pair);
    assert!(
        quiet(&release[release.len() / 2..]),
        "disabled click must finish and stay silent"
    );
    assert!(handle.send_event(METRONOME, enable(true)));
    let resumed = output(&mut engine, rate as usize, block, pair);
    assert!(
        resumed[(rate as usize) / 2..]
            .iter()
            .any(|x| x.abs() > 0.22),
        "toggle on during playback"
    );
}

#[test]
fn metronome_reaches_main_on_silent_input_after_idle_and_tracks_six_eighths() {
    for rate in [44_100.0, 48_000.0] {
        verify(rate, 32, 0);
        verify(rate, 64, 2);
    }
}
