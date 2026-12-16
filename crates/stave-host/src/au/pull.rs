//! One `AudioUnitRender` call (a pull) on an Audio Unit: notes and
//! expression in, input fed through the input callback, output copied out. Shared by the offline
//! [`AuInstance`](super::AuInstance) and the real-time
//! [`AuProcessor`](super::AuProcessor); allocation-free.

use std::ptr;

use stave_core::Event;

use crate::realtime::MidiOut;

use super::ffi::*;
use super::Feed;
use crate::realtime::Expression;

/// What one pull needs that outlives it: the unit, its input feed, its
/// own output buffers and its running sample time.
pub(super) struct Puller<'a> {
    pub unit: AudioUnit,
    pub feed: &'a mut Feed,
    pub out: &'a mut [Vec<f32>],
    pub sample_time: &'a mut f64,
}

impl Puller<'_> {
    /// Pull `n` frames (`n ≤` the feed's room) from frames
    /// `start..start + n` of `inputs` into the same frames of `outputs`.
    /// A failed pull writes silence.
    pub fn pull(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], start: usize, n: usize) {
        for (c, ch) in self.feed.channels.iter_mut().enumerate() {
            match inputs.get(c).or(inputs.first()) {
                Some(src) => ch[..n].copy_from_slice(&src[start..start + n]),
                None => ch[..n].fill(0.0),
            }
        }
        self.feed.frames = n;
        let mut list = BufferList {
            mNumberBuffers: self.out.len() as u32,
            mBuffers: [AuBuffer {
                mNumberChannels: 1,
                mDataByteSize: 0,
                mData: ptr::null_mut(),
            }; MAX_CHANNELS],
        };
        for (c, (b, o)) in list
            .mBuffers
            .iter_mut()
            .zip(self.out.iter_mut())
            .enumerate()
        {
            // (an instrument's buffer list is the same shape: outputs only)
            b.mDataByteSize = (n * 4) as u32;
            let dst = outputs
                .get_mut(c)
                .and_then(|out| out.get_mut(start..start + n));
            b.mData = match dst {
                Some(slice) => slice.as_mut_ptr().cast(),
                None => o.as_mut_ptr().cast(),
            };
        }
        let time = AudioTimeStamp {
            mSampleTime: *self.sample_time,
            mFlags: kAudioTimeStampSampleTimeValid,
            ..Default::default()
        };
        let mut flags = 0u32;
        // SAFETY: a live, initialised unit; `list` points at `n` floats
        // per channel; the feed the callback reads holds `n` frames.
        let status =
            unsafe { AudioUnitRender(self.unit, &mut flags, &time, 0, n as u32, list.as_raw()) };
        *self.sample_time += n as f64;
        for (c, out) in outputs.iter_mut().enumerate() {
            let b = &list.mBuffers[c.min(self.out.len().saturating_sub(1))];
            let Some(dst) = out.get_mut(start..start + n) else {
                continue;
            };
            if status != 0 || b.mData.is_null() {
                dst.fill(0.0);
            } else if !ptr::eq(b.mData.cast::<f32>(), dst.as_ptr()) {
                // SAFETY: after a successful call each buffer holds `n`
                // floats (ours, or the unit's own for this call).
                let src = unsafe { std::slice::from_raw_parts(b.mData.cast::<f32>(), n) };
                dst.copy_from_slice(src);
            }
        }
    }
}

/// The notes and expression in frames `start..start + frames` of a block
/// (and, for the block's `last` slice, any later ones, clamped to its
/// last frame) to an instrument or music effect, each at its offset from
/// `start`, in frame order (expression before a note on the same frame),
/// as MIDI 1.0 through `out` (notes on their own channels, or MPE), or
/// as MIDI 2.0 when `out` says so.
pub(super) fn send_midi(
    unit: AudioUnit,
    out: &mut MidiOut,
    events: &[Event],
    expression: &[Expression],
    start: usize,
    frames: usize,
    last: bool,
) {
    let due = |frame: usize| frame >= start && (last || frame < start + frames);
    let offset = |frame: usize| (frame - start).min(frames.saturating_sub(1)) as u32;
    let mut notes = events.iter().filter(|e| due(e.frame)).peekable();
    let mut exprs = expression
        .iter()
        .filter(|x| due(x.frame as usize))
        .peekable();
    let send = |frame: usize| {
        move |[status, d1, d2]: [u8; 3]| {
            // SAFETY: a live, initialised unit; plain MIDI bytes.
            unsafe {
                MusicDeviceMIDIEvent(
                    unit,
                    u32::from(status),
                    u32::from(d1),
                    u32::from(d2),
                    offset(frame),
                )
            };
        }
    };
    let send_ump = |frame: usize| {
        move |words: &[u32]| {
            let mut w = [0u32; 64];
            w[..words.len()].copy_from_slice(words);
            let list = MIDIEventList {
                protocol: kMIDIProtocol_2_0,
                numPackets: 1,
                packet: [MIDIEventPacket {
                    timeStamp: 0,
                    wordCount: words.len() as u32,
                    words: w,
                }],
            };
            // SAFETY: a live, initialised unit; a one-packet list.
            unsafe { MusicDeviceMIDIEventList(unit, offset(frame), &list) };
        }
    };
    let midi2 = out.is_midi2();
    loop {
        let take_expr = match (exprs.peek(), notes.peek()) {
            (Some(x), Some(e)) => x.frame as usize <= e.frame,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        if take_expr {
            let Some(x) = exprs.next() else { break };
            let frame = x.frame as usize;
            if midi2 {
                let [status, d1, d2] = x.midi();
                if let Ok(m) = stave_core::ump::from_midi1(status, d1, d2) {
                    let words = m.to_words();
                    send_ump(frame)(&words[..stave_core::ump::packet_words(words[0])]);
                }
            } else {
                send(frame)(x.midi());
            }
        } else {
            let Some(e) = notes.next() else { break };
            if midi2 {
                out.event_ump(e, &mut send_ump(e.frame));
            } else {
                out.event(e, &mut send(e.frame));
            }
        }
    }
}
