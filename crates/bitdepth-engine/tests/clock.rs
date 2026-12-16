//! The engine's clock: each device cycle's song frame and output host
//! time, published for placing timestamped controller messages.

use bitdepth_engine::{Engine, EngineConfig, GraphDesc, TransportCommand};

#[test]
fn each_device_cycle_publishes_its_first_frame_and_host_time() {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64));
    let clock = h.clock();
    assert_eq!(clock.anchor(), None, "nothing before the first cycle");
    h.submit(GraphDesc::new()).unwrap();
    let mut out = [0f32; 64];
    a.process_at(&[], &mut [&mut out], 64, 5_000);
    let first = clock.anchor().unwrap();
    assert_eq!((first.frame, first.host, first.playing), (0, 5_000, false));

    assert!(h.transport(TransportCommand::Play));
    // The play takes effect in this cycle; its anchor is where it began.
    a.process_at(&[], &mut [&mut out], 64, 6_000);
    a.process_at(&[], &mut [&mut out], 64, 7_000);
    let a3 = clock.anchor().unwrap();
    assert_eq!((a3.host, a3.playing), (7_000, true));
    assert_eq!(a3.frame, 64, "one cycle played before this one");
    // A time 1 ms after the cycle's start falls 48 frames into it.
    assert_eq!(a3.frame_at(7_000 + 1_000_000, 48_000.0), 64.0 + 48.0);

    // A plain `process` (an offline render) publishes nothing.
    a.process(&[], &mut [&mut out], 64);
    assert_eq!(clock.anchor().unwrap().host, 7_000);
}
