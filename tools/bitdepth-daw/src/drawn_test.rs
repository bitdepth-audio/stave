//! What the views draw, as text: one line per shape with its place, size,
//! colours and (for text) its words and font. Each view is drawn headless
//! in a fixed state and compared with a kept snapshot (`drawn/*.txt`), so
//! a change to a shared widget shows every pixel it moves.
//!
//! Numbers are written to two decimals: a platform's maths library may
//! differ in the last bit of a sine, never in the hundredth of a point.

use std::fmt::Write;

use eframe::egui::{self, Color32, Event, FullOutput, Pos2, Rect, Shape, Stroke, Vec2};

use crate::arrange::{self, Arrange};
use crate::automation::Param;
use crate::keys::{Chords, Keymap};
use crate::mixer::{self, Mixer};
use crate::piano::PianoRoll;
use crate::session::{Clip, Insert, Kind, Monitor, Note, Track};
use crate::studio::{snapshot, test_shared, Meters, Shared};
use crate::topbar::TopBar;

fn num(v: f32) -> f32 {
    (v * 100.0).round() / 100.0 + 0.0
}

fn at(p: Pos2) -> String {
    format!("{},{}", num(p.x), num(p.y))
}

fn ink(c: Color32) -> String {
    let [r, g, b, a] = c.to_array();
    format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
}

fn pen(s: Stroke) -> String {
    if s.is_empty() {
        "none".into()
    } else {
        format!("{} {}", num(s.width), ink(s.color))
    }
}

fn line(shape: &Shape, out: &mut String) {
    let _ = match shape {
        Shape::Noop => Ok(()),
        Shape::Vec(all) => {
            all.iter().for_each(|s| line(s, out));
            Ok(())
        }
        Shape::Circle(c) => writeln!(
            out,
            "circle {} radius {} fill {} pen {}",
            at(c.center),
            num(c.radius),
            ink(c.fill),
            pen(c.stroke)
        ),
        Shape::LineSegment { points, stroke } => writeln!(
            out,
            "line {} to {} pen {}",
            at(points[0]),
            at(points[1]),
            pen(*stroke)
        ),
        Shape::Path(p) => {
            let points: Vec<String> = p.points.iter().map(|q| at(*q)).collect();
            writeln!(
                out,
                "path {}{} fill {} pen {}",
                points.join(" "),
                if p.closed { " closed" } else { "" },
                ink(p.fill),
                pen(p.stroke)
            )
        }
        Shape::Rect(r) => writeln!(
            out,
            "rect {} to {} round {} fill {} pen {}",
            at(r.rect.min),
            at(r.rect.max),
            num(r.rounding.nw),
            ink(r.fill),
            pen(r.stroke)
        ),
        Shape::Text(t) => {
            let format = t.galley.job.sections.first().map(|s| &s.format);
            let color = t
                .override_text_color
                .or(format.map(|f| f.color))
                .filter(|c| *c != Color32::PLACEHOLDER)
                .unwrap_or(t.fallback_color);
            writeln!(
                out,
                "text {:?} at {} font {:?} {} ink {}",
                t.galley.text(),
                at(t.pos),
                format.map(|f| &f.font_id.family),
                format.map_or(0.0, |f| f.font_id.size),
                ink(color)
            )
        }
        Shape::Mesh(m) => writeln!(out, "mesh of {} vertices", m.vertices.len()),
        Shape::Ellipse(_) => writeln!(out, "ellipse"),
        Shape::QuadraticBezier(_) | Shape::CubicBezier(_) => writeln!(out, "curve"),
        Shape::Callback(_) => writeln!(out, "callback"),
    };
}

fn drawn(frame: &FullOutput) -> String {
    let mut out = String::new();
    for clipped in &frame.shapes {
        line(&clipped.shape, &mut out);
    }
    out
}

/// Where `words` were drawn.
fn place(frame: &FullOutput, words: &str) -> Pos2 {
    fn find(shape: &Shape, words: &str) -> Option<Pos2> {
        match shape {
            Shape::Text(t) if t.galley.text() == words => Some(t.visual_bounding_rect().center()),
            Shape::Vec(all) => all.iter().find_map(|s| find(s, words)),
            _ => None,
        }
    }
    frame
        .shapes
        .iter()
        .find_map(|c| find(&c.shape, words))
        .unwrap_or_else(|| panic!("{words:?} was not drawn"))
}

/// One frame of `view` in a window of `size` at `time` seconds.
fn frame(
    ctx: &egui::Context,
    size: [f32; 2],
    time: f64,
    events: Vec<Event>,
    mut view: impl FnMut(&mut egui::Ui),
) -> FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::from(size))),
        time: Some(time),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| {
        egui::CentralPanel::default()
            .frame(egui::Frame::none())
            .show(ctx, |ui| view(ui));
    })
}

/// The default keymap with its chords written the Mac's way on every
/// platform (⌘T, not this platform's Ctrl+T): the kept drawings hold those
/// labels, and are compared wherever the tests run.
fn mac_keys() -> Keymap {
    Keymap {
        chords: Chords::Mac,
        ..Keymap::defaults()
    }
}

fn same(name: &str, actual: &str, kept: &str) {
    assert!(actual == kept, "{name} now draws:\n<<<{name}\n{actual}>>>");
}

fn insert(uid: u32, name: &str, bypass: bool) -> Insert {
    Insert {
        uid,
        plugin: format!("test.{name}"),
        stereo_outputs: 1,
        name: name.into(),
        vendor: "Bitdepth".into(),
        bypass,
        state: Default::default(),
        values: Default::default(),
        automation: Default::default(),
        mpe_bend: crate::session::MPE_BEND,
    }
}

/// An armed, soloed audio track with two inserts and a volume lane, a
/// muted MIDI track with a clip of two notes, and a return.
fn session() -> Shared {
    let mut guitar = Track::new(1, Kind::Audio, "Guitar".into());
    guitar.arm = true;
    guitar.solo = true;
    guitar.monitor = Monitor::In;
    guitar.inserts = vec![insert(7, "Reverb", false), insert(8, "Delay", true)];
    guitar.show_lanes = true;
    guitar.lanes = vec![Param::Volume];
    guitar.sends.insert(3, 0.5);
    let mut keys = Track::new(2, Kind::Midi, "Keys".into());
    keys.mute = true;
    let note = |beat, key| Note {
        beat,
        len: 1.0,
        key,
        velocity: 0.8,
        ..Default::default()
    };
    keys.clips.push(Clip {
        id: 5,
        name: "Chords".into(),
        file: String::new(),
        start: 0.0,
        offset: 0.0,
        length: 4.0,
        gain_db: 0.0,
        fade_in: 0.0,
        fade_out: 0.0,
        notes: vec![note(0.0, 60), note(1.0, 64)].into(),
        expression: Vec::new(),
        transpose: 0,
        detune: 0,
    });
    let verb = Track::new(3, Kind::Return, "Verb".into());
    test_shared(vec![guitar, keys, verb])
}

#[test]
fn the_arrangement_draws_as_kept() {
    let st = session();
    let mut s = snapshot(&st);
    s.rec_tracks = vec![1];
    s.selected = Some(2);
    let (ctx, keys) = (egui::Context::default(), mac_keys());
    let mut view = Arrange::default();
    let cx = arrange::Ctx {
        rec_db: -6.0,
        input_peak: 0.5,
        draw_mode: false,
        follow: true,
        keys: &keys,
    };
    let mut out = String::new();
    for rec_db in [-6.0, -2.0] {
        let cx = arrange::Ctx { rec_db, ..cx };
        let f = frame(&ctx, [960.0, 420.0], 1.0, Vec::new(), |ui| {
            view.show(ui, &s, &st, &cx);
        });
        out = out + &drawn(&f) + "--\n";
    }
    same("arrange", &out, include_str!("drawn/arrange.txt"));
}

#[test]
fn the_mixer_draws_as_kept() {
    let st = session();
    let s = snapshot(&st);
    let (ctx, keys) = (egui::Context::default(), mac_keys());
    let mut view = Mixer::default();
    view.show_io = true;
    let mut show = |time: f64, events: Vec<Event>, meters: Meters| {
        let cx = mixer::Ctx {
            io: &s.io,
            output: &s.device.output,
            rec_db: -30.0,
            meters: &meters,
            flash: Some("a refused action"),
            keys: &keys,
        };
        frame(&ctx, [960.0, 560.0], time, events, |ui| {
            view.show(ui, &s, &st, &cx);
        })
    };
    // Loud, then silent half a second later with the pointer on an insert:
    // the meters have fallen and the insert shows its remove cross.
    let loud = show(
        1.0,
        Vec::new(),
        Meters {
            tracks: vec![(1, 0.9), (2, 1.2), (3, 0.01)],
            main: 0.2,
            input: 0.0,
        },
    );
    let quiet = Meters {
        tracks: Vec::new(),
        main: 0.0,
        input: 0.0,
    };
    let over = vec![Event::PointerMoved(place(&loud, "Reverb"))];
    let fallen = show(1.5, over, quiet);
    let out = drawn(&loud) + "--\n" + &drawn(&fallen);
    same("mixer", &out, include_str!("drawn/mixer.txt"));
}

#[test]
fn the_top_bar_draws_as_kept() {
    let st = session();
    let mut s = snapshot(&st);
    s.transport.metronome = true;
    s.auto_arm = true;
    let (ctx, keys) = (egui::Context::default(), mac_keys());
    let mut view = TopBar::default();
    let f = frame(&ctx, [960.0, 30.0], 1.0, Vec::new(), |ui| {
        view.show(ui, &s, &st, &keys);
    });
    same("topbar", &drawn(&f), include_str!("drawn/topbar.txt"));
}

#[test]
fn the_piano_roll_draws_as_kept() {
    let st = session();
    let s = snapshot(&st);
    let (ctx, keys) = (egui::Context::default(), mac_keys());
    let mut view = PianoRoll::default();
    view.open(5);
    let f = frame(&ctx, [960.0, 300.0], 1.0, Vec::new(), |ui| {
        let area = ui.max_rect();
        view.show(ui, area, &s, &st, &keys);
    });
    same("piano", &drawn(&f), include_str!("drawn/piano.txt"));
}

// ---- Layout sweep: no text on text, no text cut by its clip --------------

/// One drawn text: its words, where it shows, and the area it may show in.
#[derive(Debug, Clone)]
struct Words {
    text: String,
    rect: Rect,
    clip: Rect,
}

fn words(frame: &FullOutput) -> Vec<Words> {
    fn walk(shape: &Shape, clip: Rect, out: &mut Vec<Words>) {
        match shape {
            Shape::Text(t) if !t.galley.text().trim().is_empty() => out.push(Words {
                text: t.galley.text().to_string(),
                rect: t.visual_bounding_rect(),
                clip,
            }),
            Shape::Vec(all) => all.iter().for_each(|s| walk(s, clip, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for c in &frame.shapes {
        walk(&c.shape, c.clip_rect, &mut out);
    }
    out
}

/// Layout faults in one frame: texts that overlap each other (both
/// visible where they meet), and texts cut by their clip (a word sliced
/// off mid-letter, not elided).
fn faults(frame: &FullOutput, screen: Rect) -> Vec<String> {
    const SLACK: f32 = 1.5;
    let ws = words(frame);
    let mut out = Vec::new();
    for (i, a) in ws.iter().enumerate() {
        let shown = a.rect.intersect(a.clip).intersect(screen);
        if shown.width() <= 0.0 || shown.height() <= 0.0 {
            continue; // scrolled away entirely: not a fault
        }
        // Cut: part of the word is clipped away on the side it reads along.
        if a.rect.left() < a.clip.left() - SLACK || a.rect.right() > a.clip.right() + SLACK {
            out.push(format!(
                "cut {:?} at {:?} by clip {:?}",
                a.text, a.rect, a.clip
            ));
        }
        for b in &ws[i + 1..] {
            let other = b.rect.intersect(b.clip).intersect(screen);
            let meet = shown.intersect(other);
            if meet.width() > SLACK && meet.height() > SLACK && a.rect != b.rect {
                out.push(format!(
                    "overlap {:?} {:?} with {:?} {:?}",
                    a.text, a.rect, b.text, b.rect
                ));
            }
        }
    }
    out
}

/// A session whose names are as long as people make them.
fn long_session() -> Shared {
    let mut guitar = Track::new(
        1,
        Kind::Audio,
        "Lead vocal take 7 (comp, double-tracked)".into(),
    );
    guitar.inserts = vec![
        insert(7, "FabFilter Pro-Q 3 (Mid/Side)", false),
        insert(8, "Valhalla VintageVerb Long Hall", true),
    ];
    guitar.sends.insert(3, 0.5);
    let keys = Track::new(2, Kind::Midi, "Rhodes Mark I through the Leslie".into());
    let verb = Track::new(3, Kind::Return, "Big plate reverb return".into());
    test_shared(vec![guitar, keys, verb])
}

#[test]
fn views_lay_out_without_text_collisions_at_every_size() {
    let mut all = Vec::new();
    for st in [session(), long_session()] {
        let s = snapshot(&st);
        let keys = mac_keys();
        let meters = Meters {
            tracks: vec![(1, 0.9)],
            main: 0.2,
            input: 0.0,
        };
        // The window is at least 820 × 480 (app.rs); the panels inside it
        // are shorter, down to a mixer squeezed to 200.
        for (w, h) in [
            (1920.0, 1080.0),
            (1440.0, 900.0),
            (1180.0, 700.0),
            (960.0, 560.0),
            (820.0, 480.0),
            (820.0, 260.0),
            (960.0, 200.0),
        ] {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h));
            let ctx = egui::Context::default();
            let mut mixer = Mixer::default();
            mixer.show_io = true;
            let cx = mixer::Ctx {
                io: &s.io,
                output: &s.device.output,
                rec_db: -30.0,
                meters: &meters,
                flash: None,
                keys: &keys,
            };
            // Two frames: the first lays out, the second draws settled.
            let mut f = None;
            for t in [1.0, 1.1] {
                f = Some(frame(&ctx, [w, h], t, Vec::new(), |ui| {
                    mixer.show(ui, &s, &st, &cx);
                }));
            }
            all.extend(
                faults(&f.unwrap(), screen)
                    .into_iter()
                    .map(|e| format!("mixer {w}x{h}: {e}")),
            );

            let ctx = egui::Context::default();
            let mut arrange = Arrange::default();
            let acx = arrange::Ctx {
                rec_db: -6.0,
                input_peak: 0.5,
                draw_mode: false,
                follow: true,
                keys: &keys,
            };
            let mut f = None;
            for t in [1.0, 1.1] {
                f = Some(frame(&ctx, [w, h], t, Vec::new(), |ui| {
                    arrange.show(ui, &s, &st, &acx);
                }));
            }
            all.extend(
                faults(&f.unwrap(), screen)
                    .into_iter()
                    .map(|e| format!("arrange {w}x{h}: {e}")),
            );

            let ctx = egui::Context::default();
            let mut bar = TopBar::default();
            let bar_screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, 30.0));
            let mut f = None;
            for t in [1.0, 1.1] {
                f = Some(frame(&ctx, [w, 30.0], t, Vec::new(), |ui| {
                    bar.show(ui, &s, &st, &keys);
                }));
            }
            let f = f.unwrap();
            all.extend(
                faults(&f, bar_screen)
                    .into_iter()
                    .map(|e| format!("topbar {w}: {e}")),
            );
        }
    }
    all.sort();
    all.dedup();
    assert!(
        all.is_empty(),
        "{} layout faults:\n{}",
        all.len(),
        all.join("\n")
    );
}

/// A clip drag never applies a stale copy: when the clip changes under
/// the drag (an undo, the API), the release leaves the change alone.
#[test]
fn a_drag_whose_clip_changed_underneath_is_dropped_not_applied() {
    use egui::{Modifiers, PointerButton};
    let st = session();
    let keys = mac_keys();
    let ctx = egui::Context::default();
    let mut view = Arrange::default();
    let cx = arrange::Ctx {
        rec_db: -6.0,
        input_peak: 0.5,
        draw_mode: false,
        follow: false,
        keys: &keys,
    };
    let mut show = |t: f64, events: Vec<Event>| {
        let s = snapshot(&st);
        frame(&ctx, [960.0, 420.0], t, events, |ui| {
            view.show(ui, &s, &st, &cx);
        })
    };
    let first = show(1.0, Vec::new());
    let at = place(&first, "Chords") + Vec2::new(20.0, 12.0);
    let press = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    show(1.1, vec![Event::PointerMoved(at)]);
    show(1.2, vec![press(true)]);
    show(1.3, vec![Event::PointerMoved(at + Vec2::new(80.0, 0.0))]);
    // The clip changes underneath the drag.
    crate::studio::set_fades(&st, 5, 0.25, 0.0);
    let changed = snapshot(&st)
        .tracks
        .iter()
        .flat_map(|t| t.clips.iter())
        .find(|c| c.id == 5)
        .cloned()
        .unwrap();
    show(1.4, vec![Event::PointerMoved(at + Vec2::new(80.0, 0.0))]);
    show(
        1.5,
        vec![Event::PointerButton {
            pos: at + Vec2::new(80.0, 0.0),
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
    );
    let after = snapshot(&st)
        .tracks
        .iter()
        .flat_map(|t| t.clips.iter())
        .find(|c| c.id == 5)
        .cloned()
        .unwrap();
    assert_eq!(after, changed, "the drag overwrote the clip's change");
}

/// The control for the test above: the same gesture with nothing
/// changing underneath moves the clip, also when it is released far
/// outside the clip (its own widget never sees the release).
#[test]
fn a_clip_drag_released_anywhere_moves_the_clip() {
    use egui::{Modifiers, PointerButton};
    let st = session();
    let keys = mac_keys();
    let ctx = egui::Context::default();
    let mut view = Arrange::default();
    let cx = arrange::Ctx {
        rec_db: -6.0,
        input_peak: 0.5,
        draw_mode: false,
        follow: false,
        keys: &keys,
    };
    let mut show = |t: f64, events: Vec<Event>| {
        let s = snapshot(&st);
        frame(&ctx, [960.0, 420.0], t, events, |ui| {
            view.show(ui, &s, &st, &cx);
        })
    };
    let first = show(1.0, Vec::new());
    let at = place(&first, "Chords") + Vec2::new(20.0, 12.0);
    let start = |st: &Shared| {
        snapshot(st)
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .find(|c| c.id == 5)
            .unwrap()
            .start
    };
    let before = start(&st);
    show(1.1, vec![Event::PointerMoved(at)]);
    show(
        1.2,
        vec![Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
    );
    let far = at + Vec2::new(160.0, 0.0);
    show(1.3, vec![Event::PointerMoved(far)]);
    show(1.4, vec![Event::PointerMoved(far)]);
    show(
        1.5,
        vec![Event::PointerButton {
            pos: far,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert!(
        start(&st) > before,
        "the clip did not move: {} -> {}",
        before,
        start(&st)
    );
}

/// Every text a frame painted.
fn texts(frame: &FullOutput) -> Vec<String> {
    fn walk(shape: &Shape, out: &mut Vec<String>) {
        match shape {
            Shape::Text(t) => out.push(t.galley.text().to_owned()),
            Shape::Vec(all) => all.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for c in &frame.shapes {
        walk(&c.shape, &mut out);
    }
    out
}

/// A group of Guitar and Keys: unfolded, its tracks show indented under
/// it in both views, its lane sums up their clips in their colour; folded,
/// they are gone from the arrangement and the mixer.
#[test]
fn a_group_folds_its_tracks_in_the_arrangement_and_the_mixer() {
    let st = session();
    crate::studio::group_tracks(&st, &[1, 2]).unwrap();
    let group = snapshot(&st).tracks[0].id;
    let keys_colour = crate::theme::PALETTE[4];
    crate::studio::edit_track(&st, 2, |t| t.color = Some(4)).unwrap();
    let (ctx, kmap) = (egui::Context::default(), mac_keys());
    let draw = |st: &Shared| {
        let s = snapshot(st);
        let mut view = Arrange::default();
        let cx = arrange::Ctx {
            rec_db: -60.0,
            input_peak: 0.0,
            draw_mode: false,
            follow: false,
            keys: &kmap,
        };
        let arr = frame(&ctx, [960.0, 420.0], 1.0, Vec::new(), |ui| {
            view.show(ui, &s, st, &cx);
        });
        let mut mix = Mixer::default();
        let meters = Meters {
            tracks: Vec::new(),
            main: 0.0,
            input: 0.0,
        };
        let mcx = mixer::Ctx {
            io: &s.io,
            output: &s.device.output,
            rec_db: -60.0,
            meters: &meters,
            flash: None,
            keys: &kmap,
        };
        let m = frame(&ctx, [960.0, 560.0], 1.0, Vec::new(), |ui| {
            mix.show(ui, &s, st, &mcx);
        });
        (arr, m)
    };
    let (arr, mix) = draw(&st);
    let (a, m) = (texts(&arr), texts(&mix));
    for name in ["Group", "Guitar", "Keys"] {
        assert!(
            a.iter().any(|t| t == name),
            "{name} in the arrangement: {a:?}"
        );
        assert!(m.iter().any(|t| t == name), "{name} in the mixer: {m:?}");
    }
    assert!(
        place(&arr, "Guitar").x > place(&arr, "Group").x,
        "indented under the group"
    );
    // The group's lane sums up Keys' clip in Keys' colour (beside the clip's own).
    let summary = drawn(&arr)
        .lines()
        .filter(|l| {
            l.starts_with("rect")
                && l.contains(&format!("fill {}", {
                    let [r, g, b, a] = keys_colour.gamma_multiply(0.3).to_array();
                    format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
                }))
        })
        .count();
    assert!(
        summary >= 1,
        "a muted track's clip shows dimmed in the summary"
    );
    crate::studio::set_folded(&st, group, true).unwrap();
    let (arr, mix) = draw(&st);
    let (a, m) = (texts(&arr), texts(&mix));
    assert!(a.iter().any(|t| t == "Group") && m.iter().any(|t| t == "Group"));
    for name in ["Guitar", "Keys"] {
        assert!(
            !a.iter().any(|t| t == name),
            "{name} folded away in the arrangement"
        );
        assert!(
            !m.iter().any(|t| t == name),
            "{name} folded away in the mixer"
        );
    }
}
