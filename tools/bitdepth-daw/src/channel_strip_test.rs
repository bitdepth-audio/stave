//! Exercise the DAW graph and its real output buffers with deterministic sources.
use crate::{
    channel_strip::{Master, PitchFeed, Settings},
    graph::Build,
    prefs::{IoSetup, Port},
    session::{Kind, Monitor, Session, Track},
};
use bitdepth_engine::{Engine, EngineConfig, Gain, ProcessContext, Processor, TransportCommand};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
fn tracks(settings: Settings) -> [Track; 2] {
    let mut a = Track::new(1, Kind::Audio, "Anvil".into());
    a.input = Some("A".into());
    a.monitor = Monitor::In;
    a.pan = -1.;
    a.strip = settings;
    let mut b = Track::new(2, Kind::Audio, "Vocal".into());
    b.input = Some("B".into());
    b.monitor = Monitor::In;
    b.pan = 1.;
    [a, b]
}
fn render(
    block: usize,
    tracks: &[Track],
    master: Master,
    tuner: Option<crate::channel_strip::ChannelTarget>,
    hz: f64,
    plugins: &mut HashMap<u32, Box<dyn Processor>>,
) -> ([f32; 2], Option<f64>, usize) {
    let rate = 44100.;
    let io = IoSetup {
        inputs: vec![
            Port {
                name: "A".into(),
                channels: vec![0],
            },
            Port {
                name: "B".into(),
                channels: vec![1],
            },
        ],
        outputs: vec![],
        main: vec![0, 1],
    };
    let feed = Arc::new(PitchFeed::new());
    let mut media = crate::media::Library::default();
    if tracks
        .iter()
        .any(|t| t.clips.iter().any(|c| c.file == "fixture.wav"))
    {
        let sine = (0..44100)
            .map(|i| (0.25 * (std::f64::consts::TAU * 196. * i as f64 / rate).sin()) as f32)
            .collect();
        media.insert(
            "fixture.wav".into(),
            crate::media::from_channels(vec![sine], 44100),
        );
    }
    let graph = Build {
        skip: &std::collections::HashSet::new(),
        tracks,
        main_db: 0.,
        input_channels: 2,
        output_channels: 2,
        io: &io,
        round_trip: 0,
        scan: None,
        probing: false,
        probe: None,
        plugins,
        sample_rate: rate,
        metronome: (false, 4, 4),
        media: &media,
        tempo: 120.,
        take: None,
        playback: false,
        running: &HashSet::new(),
        ids: &mut Default::default(),
        meters: &mut HashMap::new(),
        lanes: &mut HashMap::new(),
        strips: None,
        taps: None,
    }
    .graph_with_strip(master, tuner.map(|id| (id, feed.clone())));
    let count = graph.nodes.len();
    let (mut handle, mut engine) = Engine::new(EngineConfig::new(rate, block));
    handle.submit(graph).unwrap();
    handle.transport(TransportCommand::Play);
    let (mut left, mut right, mut out_l, mut out_r) = (
        vec![0.; block],
        vec![0.; block],
        vec![0.; block],
        vec![0.; block],
    );
    let mut power = [0.; 2];
    let mut n = 0;
    for base in (0..44100).step_by(block) {
        for i in 0..block {
            let at = (base + i) as f64 / rate;
            left[i] = (0.4 * (std::f64::consts::TAU * hz * at).sin()) as f32;
            right[i] = (0.21 * (std::f64::consts::TAU * 330. * at).sin()) as f32;
        }
        engine.process(&[&left, &right], &mut [&mut out_l, &mut out_r], block);
        if base > 22050 {
            power[0] += out_l.iter().map(|x| x * x).sum::<f32>();
            power[1] += out_r.iter().map(|x| x * x).sum::<f32>();
            n += block;
        }
    }
    (power.map(|v| (v / n as f32).sqrt()), feed.read(rate), count)
}
/// Each successive stereo pair has its own tone. Silence downstream is an
/// intentional negative control for a mistakenly post-insert tuner.
struct Source {
    frame: usize,
    rate: f64,
}
impl Processor for Source {
    fn prepare(&mut self, rate: f64, _: usize) {
        self.rate = rate;
    }
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        for (ch, out) in cx.outputs.iter_mut().enumerate() {
            let freq = 110. * (1 + ch / 2) as f64;
            for (i, sample) in out.iter_mut().take(cx.frames).enumerate() {
                *sample = (0.2
                    * (std::f64::consts::TAU * freq * (self.frame + i) as f64 / self.rate).sin())
                    as f32;
            }
        }
        self.frame += cx.frames;
    }
}
fn fixture_insert(uid: u32, name: &str, pairs: u8) -> crate::session::Insert {
    serde_json::from_value(serde_json::json!({"uid":uid,"plugin":"fixture","name":name,"vendor":"Bitdepth Audio","stereo_outputs":pairs,"bypass":false})).unwrap()
}
fn clean_sources(block: usize) {
    let default = Settings::default();
    let run = |tracks: &[Track],
               target: u32,
               expected: f64,
               mut plugins: HashMap<u32, Box<dyn Processor>>| {
        let (_, pitch, _) = render(
            block,
            tracks,
            Master::default(),
            Some(crate::channel_strip::ChannelTarget::Track(target)),
            110.,
            &mut plugins,
        );
        assert!(
            (pitch.unwrap_or(0.) - expected).abs() < 1.,
            "track {target}: expected {expected}, detected {pitch:?}"
        );
    };
    let source = || {
        Box::new(Source {
            frame: 0,
            rate: 44100.,
        }) as Box<dyn Processor>
    };
    let silent = || Box::new(Gain::new(0.)) as Box<dyn Processor>;

    let mut guitar = tracks(default)[0].clone();
    guitar.name = "Halo".into();
    guitar.input = Some("B".into());
    guitar.monitor = Monitor::Off;
    guitar.inserts.push(fixture_insert(20, "Halo", 1));
    run(&[guitar], 1, 330., HashMap::from([(20, silent())]));

    let mut clip = tracks(default)[0].clone();
    clip.monitor = Monitor::Off;
    clip.inserts.push(fixture_insert(21, "Muted insert", 1));
    clip.clips.push(
        serde_json::from_value(
            serde_json::json!({"id":22,"name":"Sine","file":"fixture.wav","start":0.,"length":1.}),
        )
        .unwrap(),
    );
    run(&[clip], 1, 196., HashMap::from([(21, silent())]));

    let mut ins = Track::new(3, Kind::Midi, "Keys".into());
    ins.inserts.push(fixture_insert(23, "Synth", 1));
    ins.inserts.push(fixture_insert(24, "Muted insert", 1));
    run(
        &[ins.clone()],
        3,
        110.,
        HashMap::from([(23, source()), (24, silent())]),
    );

    ins.inserts.truncate(1);
    ins.inserts[0].stereo_outputs = 6;
    let mut receiver = Track::new(4, Kind::Audio, "Virtual return".into());
    receiver.plugin_input = Some(crate::session::PluginInput {
        track: 3,
        insert: 23,
        bus: 4,
    });
    receiver.inserts.push(fixture_insert(25, "Muted insert", 1));
    run(
        &[ins, receiver],
        4,
        550.,
        HashMap::from([(23, source()), (25, silent())]),
    );

    let mut send = tracks(default)[1].clone();
    send.sends.insert(5, 0.);
    let mut aux = Track::new(5, Kind::Return, "Parallel".into());
    aux.inserts.push(fixture_insert(26, "Muted insert", 1));
    run(&[send, aux], 5, 330., HashMap::from([(26, silent())]));

    // A hard-right master balance removes the only signal (left) from Main's
    // outputs. Its pre-strip tuner must still detect that signal.
    let mut a = tracks(default)[0].clone();
    a.pan = -1.0;
    let (out, pitch, _) = render(
        block,
        &[a],
        Master {
            pan: 1.,
            strip: default,
            ..Master::default()
        },
        Some(crate::channel_strip::ChannelTarget::Main),
        110.,
        &mut HashMap::new(),
    );
    assert_eq!(out, [0., 0.]);
    assert!((pitch.unwrap() - 110.).abs() < 1.);
}
pub(crate) fn verify() {
    for block in [32, 64] {
        clean_sources(block);
        let dry = Settings::default();
        let master = Master::default();
        let render_settings = |s, m, t| render(block, &tracks(s), m, t, 250., &mut HashMap::new());
        let (baseline, _, idle_nodes) = render_settings(dry, master, None);
        assert!((baseline[0] - 0.4 / 2f32.sqrt()).abs() < 0.002);
        let mut eq = dry;
        eq.eq = true;
        assert_eq!(
            render_settings(eq, master, None).2,
            idle_nodes,
            "flat EQ adds no graph processing"
        );
        eq.bands[1] = 6.;
        let (raised, _, eq_nodes) = render_settings(eq, master, None);
        let gain = 20. * (raised[0] / baseline[0]).log10();
        assert!((gain - 6.).abs() < 0.1, "{gain}");
        assert_eq!(raised[1], baseline[1]);
        assert_eq!(eq_nodes, idle_nodes + 1);
        let mut comp = dry;
        comp.comp = true;
        comp.threshold = -24.;
        comp.ratio = 4.;
        let (reduced, _, _) = render_settings(comp, master, None);
        assert!(reduced[0] < baseline[0] * 0.6 && reduced[1] == baseline[1]);
        let (sum, _, _) = render_settings(
            dry,
            Master {
                strip: comp,
                pan: 0.,
                ..Master::default()
            },
            None,
        );
        assert!(sum[0] < baseline[0] * 0.6 && sum[1] < baseline[1] * 0.7);
        for cents in [-25., 0., 25.] {
            let f = 110. * 2f64.powf(cents / 1200.);
            let mut t = tracks(dry);
            t[0].inserts.push(serde_json::from_value(serde_json::json!({"uid":8,"plugin":"fixture","name":"Anvil","vendor":"Bitdepth Audio","bypass":false})).unwrap());
            t[0].monitor = Monitor::Off;
            let mut plugins: HashMap<u32, Box<dyn Processor>> = HashMap::new();
            plugins.insert(8, Box::new(Gain::new(0.)));
            let (signal, detected, _) = render(
                block,
                &t,
                master,
                Some(crate::channel_strip::ChannelTarget::Track(1)),
                f,
                &mut plugins,
            );
            let measured = 1200. * (detected.unwrap() / 110.).log2();
            assert!((measured - cents).abs() < 2., "{cents} {measured}");
            assert_eq!(signal[0], 0., "clean tuner cannot monitor into the mix");
            assert_eq!(signal[1], baseline[1]);
        }
        let (_, detected, _) = render_settings(
            dry,
            master,
            Some(crate::channel_strip::ChannelTarget::Track(2)),
        );
        assert!((detected.unwrap() - 330.).abs() < 1.);
        eprintln!("{block} frames: EQ {gain:.2} dB, isolated right {unchanged:.4} RMS; compressor {after:.4}/{before:.4} RMS; sharp, centered and flat clean-input pitches passed",unchanged=raised[1],after=reduced[0],before=baseline[0]);
    }
    let mut old: Session =
        serde_json::from_str(r#"{"next":4,"tracks":[{"id":1,"name":"old","kind":"audio"}]}"#)
            .unwrap();
    assert!(old.main_strip.neutral() && old.tracks[0].strip.neutral());
    assert!(
        old.main_strip.limiter && old.main_strip.ceiling_db == -1.0,
        "a project from before the limiter opens with it on"
    );
    let off: Session = serde_json::from_str(
        r#"{"next":1,"main_strip":{"limiter":false,"ceiling_db":-3.0},"tracks":[]}"#,
    )
    .unwrap();
    assert!(
        !off.main_strip.limiter && off.main_strip.ceiling_db == -3.0,
        "a project that turned it off keeps it off"
    );
    old.main_strip.pan = 0.25;
    old.tracks[0].strip.comp = true;
    old.tracks[0].strip.threshold = -31.;
    let dir = std::env::temp_dir().join(format!(
        "bitdepth-strip-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    crate::projects::write(&dir, &old).unwrap();
    let restored = crate::projects::read(&dir).unwrap();
    assert_eq!(restored.main_strip, old.main_strip);
    assert_eq!(restored.tracks[0].strip, old.tracks[0].strip);
    std::fs::remove_dir_all(dir).unwrap();
}
#[test]
fn strip_graph_routing_tuning_and_project_roundtrip() {
    verify()
}
