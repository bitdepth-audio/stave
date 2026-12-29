//! Standard MIDI File type 1 writer for a session's MIDI clips.

use crate::session::{ExprKind, Kind, Session};

const PPQ: u16 = 480;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub tracks: usize,
    pub notes: usize,
    pub dropped_expression: usize,
}

#[derive(Clone)]
struct Event {
    tick: u32,
    order: u8,
    bytes: Vec<u8>,
}

fn vlq(mut n: u32, out: &mut Vec<u8>) {
    let mut b = [0u8; 4];
    let mut i = 3;
    b[i] = (n & 0x7f) as u8;
    while {
        n >>= 7;
        n != 0
    } {
        i -= 1;
        b[i] = ((n & 0x7f) as u8) | 0x80;
    }
    out.extend_from_slice(&b[i..]);
}

fn chunk(tag: &[u8; 4], bytes: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(tag);
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
}

fn track(events: &mut Vec<Event>) -> Vec<u8> {
    events.sort_by_key(|e| (e.tick, e.order));
    let (mut out, mut prev) = (Vec::new(), 0);
    for event in events.drain(..) {
        vlq(event.tick.saturating_sub(prev), &mut out);
        out.extend_from_slice(&event.bytes);
        prev = event.tick;
    }
    out.extend_from_slice(&[0, 0xff, 0x2f, 0]);
    out
}

/// Encode every MIDI track in `session` as a type-1 SMF at 480 PPQ.
pub fn encode(session: &Session) -> (Vec<u8>, Report) {
    let midi: Vec<_> = session
        .tracks
        .iter()
        .filter(|t| t.kind == Kind::Midi)
        .collect();
    let mut out = b"MThd\0\0\0\x06\0\x01".to_vec();
    out.extend_from_slice(&((midi.len() + 1) as u16).to_be_bytes());
    out.extend_from_slice(&PPQ.to_be_bytes());

    let micros = (60_000_000.0 / session.transport.tempo).round() as u32;
    let mut meta = vec![Event {
        tick: 0,
        order: 0,
        bytes: vec![
            0xff,
            0x51,
            3,
            (micros >> 16) as u8,
            (micros >> 8) as u8,
            micros as u8,
        ],
    }];
    let den_pow = session.transport.den.trailing_zeros().min(7) as u8;
    meta.push(Event {
        tick: 0,
        order: 1,
        bytes: vec![
            0xff,
            0x58,
            4,
            session.transport.num.min(255) as u8,
            den_pow,
            24,
            8,
        ],
    });
    chunk(b"MTrk", &track(&mut meta), &mut out);

    let (mut notes, mut dropped) = (0, 0);
    for (channel, t) in midi.iter().enumerate() {
        let mut events = Vec::new();
        let name = t.name.as_bytes();
        let mut named = vec![0xff, 0x03];
        vlq(name.len() as u32, &mut named);
        named.extend_from_slice(name);
        events.push(Event {
            tick: 0,
            order: 0,
            bytes: named,
        });
        for clip in &t.clips {
            for expr in &clip.expression {
                let tick = ((clip.start + expr.beat - clip.offset).max(0.0) * f64::from(PPQ))
                    .round() as u32;
                let ch = (channel % 16) as u8;
                let bytes = match expr.kind {
                    ExprKind::Cc(cc) => vec![
                        0xb0 | ch,
                        cc,
                        (expr.value.clamp(0.0, 1.0) * 127.0).round() as u8,
                    ],
                    ExprKind::Pressure => vec![
                        0xd0 | ch,
                        (expr.value.clamp(0.0, 1.0) * 127.0).round() as u8,
                    ],
                    ExprKind::PitchBend => {
                        let value = ((expr.value.clamp(-1.0, 1.0) + 1.0) * 8191.5).round() as u16;
                        vec![0xe0 | ch, (value & 0x7f) as u8, ((value >> 7) & 0x7f) as u8]
                    }
                };
                events.push(Event {
                    tick,
                    order: 1,
                    bytes,
                });
            }
            for n in &clip.notes {
                if n.tuning != 0.0 || n.expressive() {
                    dropped += 1;
                }
                let start =
                    ((clip.start + n.beat - clip.offset).max(0.0) * f64::from(PPQ)).round() as u32;
                let end = (f64::from(start) + n.len.max(0.0) * f64::from(PPQ)).round() as u32;
                let ch = (channel % 16) as u8;
                let velocity = (n.velocity.clamp(0.0, 1.0) * 127.0).round() as u8;
                events.push(Event {
                    tick: start,
                    order: 2,
                    bytes: vec![0x90 | ch, n.key, velocity],
                });
                events.push(Event {
                    tick: end,
                    order: 0,
                    bytes: vec![0x80 | ch, n.key, 0],
                });
                notes += 1;
            }
        }
        chunk(b"MTrk", &track(&mut events), &mut out);
    }
    (
        out,
        Report {
            tracks: midi.len(),
            notes,
            dropped_expression: dropped,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_exported_notes(bytes: &[u8]) -> Vec<(usize, u32, u32, u8, u8)> {
        fn read_vlq(bytes: &[u8], at: &mut usize) -> u32 {
            let mut out = 0;
            loop {
                let b = bytes[*at];
                *at += 1;
                out = (out << 7) | u32::from(b & 0x7f);
                if b & 0x80 == 0 {
                    return out;
                }
            }
        }
        let mut at = 14;
        let mut result = Vec::new();
        let mut track_no = 0;
        while at < bytes.len() {
            assert_eq!(&bytes[at..at + 4], b"MTrk");
            let len = u32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
            at += 8;
            let end = at + len;
            let (mut tick, mut active) = (0u32, Vec::<(u32, u8, u8)>::new());
            while at < end {
                tick += read_vlq(bytes, &mut at);
                let status = bytes[at];
                at += 1;
                if status == 0xff {
                    at += 1;
                    let n = read_vlq(bytes, &mut at) as usize;
                    at += n;
                } else if status & 0xf0 == 0x90 {
                    let (key, vel) = (bytes[at], bytes[at + 1]);
                    at += 2;
                    if vel > 0 {
                        active.push((tick, key, vel));
                    } else if let Some(i) = active.iter().position(|(_, k, _)| *k == key) {
                        let (start, k, v) = active.remove(i);
                        result.push((track_no, start, tick, k, v));
                    }
                } else if status & 0xf0 == 0x80 {
                    let key = bytes[at];
                    at += 2;
                    if let Some(i) = active.iter().position(|(_, k, _)| *k == key) {
                        let (start, k, v) = active.remove(i);
                        result.push((track_no, start, tick, k, v));
                    }
                } else {
                    at += if status & 0xf0 == 0xc0 || status & 0xf0 == 0xd0 {
                        1
                    } else {
                        2
                    };
                }
            }
            at = end;
            track_no += 1;
        }
        result
    }

    #[test]
    fn writes_type_one_header_tempo_meter_names_and_ordered_notes() {
        let mut s = Session::default();
        s.transport.tempo = 120.0;
        s.transport.num = 3;
        s.transport.den = 4;
        let mut t = crate::session::Track::new(1, Kind::Midi, "Piano".into());
        let mut notes = vec![
            crate::session::Note::new(0.0, 1.0, 60, 1.0),
            crate::session::Note::new(0.5, 0.5, 60, 0.5),
            crate::session::Note::new(1.0, 2.25, 67, 0.75),
        ];
        notes[2].tuning = 0.25;
        let c = crate::session::Clip {
            id: 1,
            name: "Clip".into(),
            file: String::new(),
            start: 2.0,
            offset: 0.0,
            length: 1.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: notes.into(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
            gain_db: 0.0,
        };
        t.clips.push(c);
        s.tracks.push(t);
        let (bytes, report) = encode(&s);
        assert_eq!(&bytes[..10], b"MThd\0\0\0\x06\0\x01");
        assert_eq!(u16::from_be_bytes([bytes[10], bytes[11]]), 2);
        assert_eq!(u16::from_be_bytes([bytes[12], bytes[13]]), 480);
        assert!(bytes.windows(3).any(|w| w == [0xff, 0x51, 3]));
        assert!(bytes.windows(5).any(|w| w == [0xff, 0x58, 4, 3, 2]));
        assert!(bytes.windows(5).any(|w| w == [0x87, 0x40, 0x90, 60, 127]));
        assert_eq!(
            report,
            Report {
                tracks: 1,
                notes: 3,
                dropped_expression: 1
            }
        );
        assert_eq!(
            read_exported_notes(&bytes),
            vec![
                (1, 960, 1440, 60, 127),
                (1, 1200, 1440, 60, 64),
                (1, 1440, 2520, 67, 95),
            ]
        );
    }
}
