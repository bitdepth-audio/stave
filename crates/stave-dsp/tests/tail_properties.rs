//! Tail and latency are forwarded: every composite reports what its
//! parts imply. (That a leaf's reported tail covers its measured ring,
//! tightly, is a law over the whole library:
//! `stave-test/tests/stage_laws.rs`.)

use stave_dsp::units::Hz;
use stave_dsp::{
    Biquad, Chain, FilterSpec, Oversampled2x, Par2, PerChannel, Serial, Stage, StageKind, Tail,
};

const SR: f32 = 48_000.0;

#[test]
fn composites_forward_tail_and_latency() {
    let lp = || {
        Biquad::new(FilterSpec::Lowpass {
            frequency: Hz::new(200.0),
            q: 0.707,
        })
    };
    let mut single = lp();
    single.prepare(SR);
    let t = single.tail();

    let mut serial = Serial((lp(), lp()));
    serial.prepare(SR);
    assert_eq!(serial.tail(), t.then(t), "serial sums");

    let mut par = Par2::new(lp(), Biquad::default());
    par.prepare(SR);
    assert_eq!(par.tail(), t, "parallel maxes");

    let mut kind = StageKind::Filter(lp());
    kind.prepare(SR);
    assert_eq!(kind.tail(), t, "StageKind forwards");
    assert_eq!(StageKind::Bypass.tail(), Tail::None);

    let mut chain = Chain::<2>::new();
    chain.push(StageKind::Filter(lp())).unwrap();
    chain.push(StageKind::Filter(lp())).unwrap();
    chain.prepare(SR);
    assert_eq!(chain.tail(), t.then(t), "chain sums");

    let mut lanes: PerChannel<Biquad> = PerChannel::new(|_| lp());
    lanes.prepare(SR);
    assert_eq!(lanes.tail(), t, "lanes are parallel");

    // A region: the interior's tail at half the rate, plus the pair.
    let mut region = Oversampled2x::front(lp());
    region.prepare(SR);
    let mut inner = lp();
    inner.prepare(2.0 * SR);
    assert_eq!(region.tail(), inner.tail().div_ceil(2).plus(66));
    assert_eq!(region.latency(), 66);
}
