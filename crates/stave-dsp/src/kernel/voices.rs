//! **Voices** — event-keyed lanes: a fixed pool of per-note voice
//! instances under a declared allocation policy.
//!
//! Layering: the kernel does not know hosts exist — [`VoiceEvent`] is
//! the form's own note vocabulary, and engines bridge host events to it.
//! Tuning is the caller's: events carry **hz**, never keys-as-pitch
//! ([`hz_of_key`](crate::hz_of_key) is the equal-temperament helper, not
//! an assumption), so microtuning is a different bridge, not a form
//! change.
//!
//! Sample-accurate by construction: the rack exposes per-frame
//! `dispatch` + `tick` — a note-on dispatched at frame 173 sounds at
//! frame 173 because there is no other place for it to sound. No
//! block-splitting machinery.
//!
//! The invariants the form owns (tests/voice_properties.rs, driven by TWO
//! consumer voices — a sine voice and a 2-op FM voice whose
//! modulator has its own envelope instance, proving per-voice
//! control instancing fits the trait):
//! * a note-on takes an idle voice; with none idle the POLICY picks
//!   the victim (quietest by `level()`, oldest by age) and
//!   retriggers it — never a dropped note;
//! * stealing is click-free: a stolen voice fades over ~2 ms before
//!   the incoming note retriggers it (the rack owns the fade — a naive
//!   immediate retrigger resets phase mid-sound and measured a 6×
//!   waveform discontinuity);
//! * note-off matches id-then-key and RELEASES (the voice rings
//!   through its release; `active()` reports until silent);
//! * choke silences its match immediately;
//! * the sum is superposition: rack output ≡ the per-slot sum of
//!   each voice ticked alone.
//!
//! Per-note expression ([`VoiceEvent::Expression`]) reaches every slot
//! whose note identity matches it — released and pending-steal voices
//! included, so a release keeps bending; only a choke or a steal ends a
//! slot's identity. Each slot keeps a [`NoteExpressions`]: one smoother
//! per [`NoteExpressionKind`], reset at its note on. An expressive voice
//! (`Voice::EXPRESSIVE`) reads it every frame through
//! [`Voice::tick_expressive`] once its note has any expression; until
//! then, and always in a rack of plain voices, the rack calls
//! [`Voice::tick`] in the loop it ran before expression existed.

use crate::units::{seconds, Seconds};

/// One per-note node. Stereo out — spread/detune are voice business.
pub trait Voice {
    fn prepare(&mut self, sample_rate: f32);
    fn reset(&mut self);
    /// Begin (or steal-retrigger) a note.
    fn note_on(&mut self, hz: f32, velocity: f32);
    /// Enter release; keep sounding until silent.
    fn note_off(&mut self);
    /// Immediate silence.
    fn choke(&mut self);
    /// Still sounding? False = the slot is reclaimable.
    fn active(&self) -> bool;
    /// Current loudness — what the quietest-steal policy compares.
    fn level(&self) -> f32;
    fn tick(&mut self) -> (f32, f32);

    /// Whether the rack hands this voice its note's expression
    /// ([`tick_expressive`](Self::tick_expressive) instead of
    /// [`tick`](Self::tick)).
    const EXPRESSIVE: bool = false;

    /// One frame with the note's smoothed expression, already advanced
    /// for this frame. Called instead of `tick` when `EXPRESSIVE`, once
    /// an event has touched the note's expression: until then the rack
    /// calls `tick`, which must play what `tick_expressive` would with
    /// every kind at rest and untouched.
    fn tick_expressive(&mut self, _expression: &NoteExpressions) -> (f32, f32) {
        self.tick()
    }
}

/// What a per-note expression moves: CLAP's note expressions, which
/// every format's per-note input maps onto (MPE, MIDI 2.0, VST3 note
/// expression). Values are in the units below, at the note's own scale.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum NoteExpressionKind {
    /// Semitones from the note's pitch, unbounded (microtonal as well
    /// as bends); 0 at rest. Adds to the channel's bend.
    Pitch,
    /// 0..=1: MPE's Y axis (CC 74), CLAP and VST3 brightness.
    Timbre,
    /// 0..=1: the note's own pressure (aftertouch).
    Pressure,
    /// Linear gain 0..=4, 1 unity.
    Volume,
    /// 0..=1, 0.5 centre.
    Pan,
    /// 0..=1.
    Vibrato,
    /// 0..=1: CLAP's expression (VST3's, MIDI's CC 11, per note).
    Expression,
}

impl NoteExpressionKind {
    pub const ALL: [Self; 7] = [
        Self::Pitch,
        Self::Timbre,
        Self::Pressure,
        Self::Volume,
        Self::Pan,
        Self::Vibrato,
        Self::Expression,
    ];
    /// How many kinds there are.
    pub const COUNT: usize = Self::ALL.len();

    /// The value a note starts at before any event moves it.
    pub const fn rest(self) -> f32 {
        match self {
            Self::Volume => 1.0,
            Self::Pan => 0.5,
            Self::Pitch | Self::Timbre | Self::Pressure | Self::Vibrato | Self::Expression => 0.0,
        }
    }

    /// `value` held to this kind's range (Pitch is unbounded; a NaN is
    /// rest).
    pub fn clamp(self, value: f32) -> f32 {
        if value.is_nan() {
            return self.rest();
        }
        match self {
            Self::Pitch => value,
            Self::Volume => value.clamp(0.0, 4.0),
            Self::Timbre | Self::Pressure | Self::Pan | Self::Vibrato | Self::Expression => {
                value.clamp(0.0, 1.0)
            }
        }
    }

    /// The kind's position in [`ALL`](Self::ALL).
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// The default expression smoothing: a 5 ms one-pole time constant.
pub const EXPRESSION_SMOOTHING: Seconds = seconds(0.005);

/// One note's expression, smoothed: a one-pole per
/// [`NoteExpressionKind`] toward the latest value. Fixed size, no
/// allocation. Whether a kind was ever moved
/// ([`touched`](Self::touched)) lets an instrument keep its own
/// control (a knob) until a note's expression takes over.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct NoteExpressions {
    value: [f32; NoteExpressionKind::COUNT],
    target: [f32; NoteExpressionKind::COUNT],
    touched: u8,
    /// Moving: some value has not reached its target.
    moving: u8,
}

impl Default for NoteExpressions {
    fn default() -> Self {
        Self::new()
    }
}

impl NoteExpressions {
    /// Every kind at rest, none touched.
    pub const fn new() -> Self {
        let mut rest = [0.0; NoteExpressionKind::COUNT];
        let mut i = 0;
        while i < NoteExpressionKind::COUNT {
            rest[i] = NoteExpressionKind::ALL[i].rest();
            i += 1;
        }
        Self {
            value: rest,
            target: rest,
            touched: 0,
            moving: 0,
        }
    }

    /// The smoothed value of `kind` now.
    #[inline]
    pub fn get(&self, kind: NoteExpressionKind) -> f32 {
        self.value[kind.index()]
    }

    /// The value `kind` is gliding to.
    pub fn target(&self, kind: NoteExpressionKind) -> f32 {
        self.target[kind.index()]
    }

    /// Whether any event has moved any kind since the note began.
    #[inline]
    pub fn any_touched(&self) -> bool {
        self.touched != 0
    }

    /// Whether any event has moved `kind` since the note began.
    #[inline]
    pub fn touched(&self, kind: NoteExpressionKind) -> bool {
        self.touched & (1 << kind.index()) != 0
    }

    /// Glide `kind` to `value` (held to its range); `snap` jumps there
    /// at once (a value that arrives with its note on is where the note
    /// starts, not a glide from rest).
    pub fn set(&mut self, kind: NoteExpressionKind, value: f32, snap: bool) {
        let (i, value) = (kind.index(), kind.clamp(value));
        self.target[i] = value;
        self.touched |= 1 << i;
        if snap {
            self.value[i] = value;
            self.moving &= !(1 << i);
        } else if self.value[i] != value {
            self.moving |= 1 << i;
        }
    }

    /// One frame of smoothing with one-pole coefficient `coef`
    /// ([`smoothing_coefficient`]). A value within 1e-6 of its target
    /// (or a step f32 cannot hold) lands on it, so a settled note costs
    /// one branch.
    #[inline]
    pub fn advance(&mut self, coef: f32) {
        if self.moving == 0 {
            return;
        }
        let mut moving = self.moving;
        while moving != 0 {
            let i = moving.trailing_zeros() as usize;
            moving &= moving - 1;
            let d = self.target[i] - self.value[i];
            let next = self.value[i] + d * coef;
            // Within 1e-6, or a step too small to move an f32: landed.
            if d.abs() <= 1e-6 || next == self.value[i] {
                self.value[i] = self.target[i];
                self.moving &= !(1 << i);
            } else {
                self.value[i] = next;
            }
        }
    }

    /// `frames` frames at once, for an instrument that reads expression
    /// per block: `kind`'s value before and after, the ends of a linear
    /// ramp across the block. Advances every kind.
    pub fn block(&mut self, frames: usize, coef: f32, kind: NoteExpressionKind) -> (f32, f32) {
        let start = self.get(kind);
        for _ in 0..frames {
            self.advance(coef);
        }
        (start, self.get(kind))
    }
}

/// The per-frame one-pole coefficient for time constant `time` at
/// `sample_rate` Hz (no time: 1, no smoothing).
pub fn smoothing_coefficient(time: Seconds, sample_rate: f32) -> f32 {
    let samples = time.get() * f64::from(sample_rate);
    if samples <= 0.0 {
        return 1.0;
    }
    (1.0 - (-1.0 / samples).exp()) as f32
}

/// Who loses when the pool is full. Data, not code.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Steal {
    /// The voice with the lowest `level()` (least missed).
    Quietest,
    /// The longest-held note (round-robin feel).
    Oldest,
}

/// The form's note vocabulary. `id` is the host's note id (CLAP
/// contract: ≥ 0 identifies the exact note; −1 = match by key and
/// channel, where −1 again matches any).
#[derive(Copy, Clone, Debug)]
pub enum VoiceEvent {
    On {
        id: i32,
        key: i16,
        channel: i16,
        hz: f32,
        velocity: f32,
    },
    Off {
        id: i32,
        key: i16,
        channel: i16,
    },
    Choke {
        id: i32,
        key: i16,
        channel: i16,
    },
    /// Move one kind of the matching notes' expression.
    Expression {
        id: i32,
        key: i16,
        channel: i16,
        kind: NoteExpressionKind,
        value: f32,
    },
}

#[derive(Copy, Clone, Debug)]
struct Tag {
    id: i32,
    key: i16,
    channel: i16,
    /// Monotone allocation stamp — the Oldest policy's clock.
    age: u64,
    /// Held = between on and off. A released voice still sounds
    /// (`active()`), but no longer matches note-offs.
    held: bool,
}

const EMPTY_TAG: Tag = Tag {
    id: -1,
    key: -1,
    channel: -1,
    age: 0,
    held: false,
};

/// The note a stolen slot will retrigger once its fade lands.
#[derive(Copy, Clone)]
struct PendingOn {
    hz: f32,
    velocity: f32,
    /// Note-off arrived DURING the fade: retrigger straight into
    /// release (the note happened; it was just short).
    released: bool,
}

#[derive(Clone)]
pub struct VoiceRack<V: Voice, const MAX: usize> {
    voices: [V; MAX],
    tags: [Tag; MAX],
    steal: Steal,
    clock: u64,
    /// Steal declick: linear fade length in samples (~2 ms at
    /// prepare; 0 before prepare = immediate retrigger).
    fade_len: u32,
    fades: [u32; MAX],
    pending: [Option<PendingOn>; MAX],
    /// Each slot's note expression; a pending slot's new note collects
    /// its own in `pending_expression` while the old one fades.
    expression: [NoteExpressions; MAX],
    pending_expression: [NoteExpressions; MAX],
    /// The frame each slot's note began on: until the rack has ticked
    /// past it, an expression value snaps (it is where the note starts).
    on_frame: [u64; MAX],
    /// Frames ticked (an expressive rack's clock for `on_frame`).
    frame: u64,
    /// Slots whose note any expression has touched: only those run
    /// [`Voice::tick_expressive`]. With none, the rack runs the plain
    /// loop, exactly as for a voice that is not expressive.
    touched: u64,
    smoothing_time: Seconds,
    smoothing: f32,
}

impl<V: Voice, const MAX: usize> VoiceRack<V, MAX> {
    pub fn new(steal: Steal, make: impl FnMut(usize) -> V) -> Self {
        const { assert!(MAX <= 64, "a VoiceRack holds at most 64 voices") };
        Self {
            voices: core::array::from_fn(make),
            tags: [EMPTY_TAG; MAX],
            steal,
            clock: 0,
            fade_len: 0,
            fades: [0; MAX],
            pending: [None; MAX],
            expression: [NoteExpressions::new(); MAX],
            pending_expression: [NoteExpressions::new(); MAX],
            on_frame: [0; MAX],
            frame: 0,
            touched: 0,
            smoothing_time: EXPRESSION_SMOOTHING,
            smoothing: 1.0,
        }
    }

    /// The expression smoothing's time constant (default
    /// [`EXPRESSION_SMOOTHING`]); takes effect at `prepare`.
    pub fn with_expression_smoothing(mut self, time: Seconds) -> Self {
        self.smoothing_time = time;
        self
    }

    pub fn prepare(&mut self, sample_rate: f32) {
        for v in self.voices.iter_mut() {
            v.prepare(sample_rate);
        }
        self.fade_len = ((0.002 * sample_rate) as u32).max(1);
        self.smoothing = smoothing_coefficient(self.smoothing_time, sample_rate);
        self.reset();
    }

    pub fn reset(&mut self) {
        for v in self.voices.iter_mut() {
            v.reset();
        }
        self.tags = [EMPTY_TAG; MAX];
        self.clock = 0;
        self.fades = [0; MAX];
        self.pending = [None; MAX];
        self.expression = [NoteExpressions::new(); MAX];
        self.pending_expression = [NoteExpressions::new(); MAX];
        self.on_frame = [0; MAX];
        self.frame = 0;
        self.touched = 0;
    }

    /// Block-rate access to every voice (retuning envelopes, shapes —
    /// the engine's apply_changes reaches voices through here).
    pub fn voices_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.voices.iter_mut()
    }

    /// Sounding voices right now (invariants + telemetry).
    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|v| v.active()).count()
    }

    /// Apply one event at the CURRENT frame position.
    pub fn dispatch(&mut self, ev: VoiceEvent) {
        match ev {
            VoiceEvent::On {
                id,
                key,
                channel,
                hz,
                velocity,
            } => {
                let slot = self.allocate();
                self.clock += 1;
                // The new note claims the slot's IDENTITY immediately
                // (its off must match from now on); a SOUNDING victim
                // fades first and retriggers when the fade lands.
                self.tags[slot] = Tag {
                    id,
                    key,
                    channel,
                    age: self.clock,
                    held: true,
                };
                if self.voices[slot].active() && self.fade_len > 0 {
                    // Only start a fresh fade if this slot isn't already fading out;
                    // resetting `fade_len` mid-fade jumps gain back to 1.0 (audible click).
                    if self.fades[slot] == 0 {
                        self.fades[slot] = self.fade_len;
                    }
                    self.pending[slot] = Some(PendingOn {
                        hz,
                        velocity,
                        released: false,
                    });
                    self.pending_expression[slot] = NoteExpressions::new();
                } else {
                    self.fades[slot] = 0;
                    self.pending[slot] = None;
                    self.expression[slot] = NoteExpressions::new();
                    self.touched &= !(1 << slot);
                    self.on_frame[slot] = self.frame;
                    self.voices[slot].note_on(hz, velocity);
                }
            }
            VoiceEvent::Off { id, key, channel } => {
                for i in 0..MAX {
                    if self.tags[i].held && Self::hit(self.tags[i], id, key, channel) {
                        self.tags[i].held = false;
                        match self.pending[i].as_mut() {
                            Some(p) => p.released = true,
                            None => self.voices[i].note_off(),
                        }
                    }
                }
            }
            VoiceEvent::Choke { id, key, channel } => {
                // Released notes too: a choke silences whatever still
                // rings under the identity.
                for i in 0..MAX {
                    if self.tags[i].age != 0 && Self::hit(self.tags[i], id, key, channel) {
                        self.tags[i] = EMPTY_TAG;
                        self.fades[i] = 0;
                        self.pending[i] = None;
                        self.voices[i].choke();
                    }
                }
            }
            VoiceEvent::Expression {
                id,
                key,
                channel,
                kind,
                value,
            } => {
                for i in 0..MAX {
                    if self.tags[i].age != 0 && Self::hit(self.tags[i], id, key, channel) {
                        match self.pending[i] {
                            Some(_) => self.pending_expression[i].set(kind, value, true),
                            None => {
                                let snap = self.on_frame[i] == self.frame;
                                self.expression[i].set(kind, value, snap);
                                self.touched |= 1 << i;
                            }
                        }
                    }
                }
            }
        }
    }

    /// The note-matching contract (CLAP shape): an id ≥ 0 names the
    /// exact note; −1 falls back to the key and channel, each −1 for
    /// any, which may match SEVERAL voices — all of them take the
    /// event.
    #[inline]
    fn hit(t: Tag, id: i32, key: i16, channel: i16) -> bool {
        if id >= 0 {
            t.id == id
        } else {
            (key == -1 || t.key == key) && (channel == -1 || t.channel == channel)
        }
    }

    /// Slot `i`'s note expression (tests and block-rate instruments).
    pub fn expression(&self, slot: usize) -> &NoteExpressions {
        &self.expression[slot]
    }

    /// One frame: the superposition of every active voice. Stolen
    /// slots ramp their OLD content to zero, then retrigger — the
    /// non-steal path is untouched (superposition stays bit-exact).
    #[inline]
    pub fn tick(&mut self) -> (f32, f32) {
        if !V::EXPRESSIVE {
            return self.tick_with(false);
        }
        // Untouched notes play the plain path: the per-slot check runs
        // only while some note has expression.
        let out = if self.touched == 0 {
            self.tick_with(false)
        } else {
            self.tick_with(true)
        };
        self.frame += 1;
        out
    }

    #[inline(always)]
    fn tick_with(&mut self, expressive: bool) -> (f32, f32) {
        let (mut l, mut r) = (0.0f32, 0.0f32);
        for i in 0..MAX {
            if self.fades[i] > 0 {
                self.fades[i] -= 1;
                let g = self.fades[i] as f32 / self.fade_len as f32;
                let (vl, vr) = self.tick_slot(i, expressive);
                l += vl * g;
                r += vr * g;
                if self.fades[i] == 0 {
                    if let Some(p) = self.pending[i].take() {
                        let v = &mut self.voices[i];
                        v.note_on(p.hz, p.velocity);
                        if p.released {
                            v.note_off();
                        }
                        self.expression[i] = self.pending_expression[i];
                        if self.expression[i].any_touched() {
                            self.touched |= 1 << i;
                        } else {
                            self.touched &= !(1 << i);
                        }
                        // The note begins with the next frame (this one
                        // has ticked the fade).
                        self.on_frame[i] = self.frame + 1;
                    }
                }
            } else if self.voices[i].active() {
                let (vl, vr) = self.tick_slot(i, expressive);
                l += vl;
                r += vr;
            }
        }
        (l, r)
    }

    #[inline(always)]
    fn tick_slot(&mut self, i: usize, expressive: bool) -> (f32, f32) {
        if expressive && self.touched & (1 << i) != 0 {
            self.expression[i].advance(self.smoothing);
            self.voices[i].tick_expressive(&self.expression[i])
        } else {
            self.voices[i].tick()
        }
    }

    /// An idle slot, or the policy's victim. A slot mid-fade with a
    /// pending note is CLAIMED, never idle (its old voice may have
    /// parked, but the pending note owns it).
    fn allocate(&self) -> usize {
        if let Some(i) = (0..MAX).find(|&i| !self.voices[i].active() && self.pending[i].is_none()) {
            return i;
        }
        match self.steal {
            Steal::Quietest => {
                // Prefer un-claimed slots so rapid chords don't overwrite a pending voice.
                let mut best = (0..MAX)
                    .filter(|&i| self.pending[i].is_none())
                    .min_by(|&a, &b| self.voices[a].level().total_cmp(&self.voices[b].level()));
                if best.is_none() {
                    best = (0..MAX)
                        .min_by(|&a, &b| self.voices[a].level().total_cmp(&self.voices[b].level()));
                }
                best.unwrap_or(0)
            }
            Steal::Oldest => {
                let mut best = (0..MAX)
                    .filter(|&i| self.pending[i].is_none())
                    .min_by_key(|&i| self.tags[i].age);
                if best.is_none() {
                    best = (0..MAX).min_by_key(|&i| self.tags[i].age);
                }
                best.unwrap_or(0)
            }
        }
    }
}
