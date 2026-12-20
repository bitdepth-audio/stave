//! Drive the dock with egui pointer events against installed, hosted effects.

use eframe::egui::{self, pos2, Event, FullOutput, Modifiers, PointerButton, Pos2, Rect, Vec2};

use super::{Ctx, Detail, Mixer, BAR_H};
use crate::session::Kind;
use crate::studio::{self, Shared};

struct Window {
    ctx: egui::Context,
    mixer: Mixer,
    st: Shared,
}

impl Window {
    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        let s = studio::snapshot(&self.st);
        let height = if s.strip_view.is_some() { 780.0 } else { 380.0 };
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, height))),
            events,
            ..Default::default()
        };
        let meters = studio::meters(&self.st);
        self.ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::none()
                        .fill(crate::theme::PANEL)
                        .inner_margin(8.0),
                )
                .show(ctx, |ui| {
                    let cx = Ctx {
                        io: &s.io,
                        output: &s.device.output,
                        rec_db: -60.0,
                        meters: &meters,
                        flash: None,
                        keys: &crate::keys::Keymap::defaults(),
                    };
                    self.mixer.show(ui, &s, &self.st, &cx);
                    if self.mixer.detail == Detail::Effects {
                        let full = ui.max_rect();
                        let body =
                            Rect::from_min_max(pos2(full.left(), full.top() + BAR_H), full.max);
                        self.mixer.effects(ui, body, &s, &self.st);
                    }
                    self.mixer.picker(ui.ctx(), &self.st);
                    self.mixer.channel_window(ui.ctx(), &s, &self.st);
                });
        })
    }

    fn click(&mut self, at: Pos2) {
        self.frame(vec![Event::PointerMoved(at)]);
        for pressed in [true, false] {
            self.frame(vec![Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
    }

    fn label(&mut self, name: &str) -> Rect {
        let frame = self.frame(vec![]);
        frame
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(text) if text.galley.text().eq_ignore_ascii_case(name) => {
                    let rect = text.visual_bounding_rect();
                    s.clip_rect.intersects(rect).then_some(rect)
                }
                _ => None,
            })
            .next()
            .unwrap_or_else(|| {
                let labels: Vec<_> = frame
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Text(t) => Some(t.galley.text()),
                        _ => None,
                    })
                    .collect();
                panic!("missing visible label {name} in {labels:?}");
            })
    }

    fn click_label(&mut self, name: &str) {
        let at = self.label(name).center();
        self.click(at);
    }
}

#[test]
#[ignore = "requires the installed Heirloom, Shiver and Ribbon VST3s"]
fn mixer_opens_insert_on_its_own_track_and_edits_the_real_controls() {
    let dir = crate::projects::scratch("effects-pointer");
    let st = studio::effects_test::open_studio(&dir);
    let guitar = studio::new_track(&st, Kind::Audio);
    studio::rename(&st, guitar, "Clean electric").unwrap();
    let guitar_return = studio::new_track(&st, Kind::Return);
    studio::rename(&st, guitar_return, "Guitar return").unwrap();
    let plugins = studio::installed(&st);
    let mut chain = Vec::new();
    for name in ["Heirloom", "Shiver", "Ribbon"] {
        let plugin = plugins
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name) && p.format == "VST3")
            .unwrap();
        chain.push(studio::add_insert(&st, guitar, &plugin.id).unwrap());
    }
    let mut window = Window {
        ctx: Default::default(),
        mixer: Default::default(),
        st,
    };
    window.frame(vec![]);
    // The mixer click must follow the clicked strip, even if another track was selected.
    window.click_label("Shiver");
    assert_eq!(studio::snapshot(&window.st).selected, Some(guitar));
    assert!(window.mixer.detail == Detail::Effects);
    assert_eq!(window.mixer.focus, Some(chain[1]));
    window.click_label("+ Close");
    window.click_label("Bypass");
    assert!(studio::snapshot(&window.st).tracks[0].inserts[1].bypass);
    window.click_label("+ Wide");
    window.click_label("Close");
    assert!(!studio::snapshot(&window.st).tracks[0].inserts[1].bypass);

    let params = studio::insert_parameters(&window.st, guitar, chain[1]).unwrap();
    let first = params
        .iter()
        .find(|p| !p.read_only && p.steps == 0)
        .unwrap();
    let label = window.label(&first.name);
    let click_x = if first.value > 0.5 { 32.0 } else { 105.0 };
    window.click(pos2(label.left() + click_x, label.bottom() + 26.0));
    let updated = studio::insert_parameters(&window.st, guitar, chain[1]).unwrap();
    let after = updated.iter().find(|p| p.index == first.index).unwrap();
    assert!(
        (first.value - after.value).abs() > 0.01,
        "{} slider did not change",
        first.name
    );

    window.click_label("Ribbon");
    assert_eq!(window.mixer.focus, Some(chain[2]));
    window.click_label("Clean electric");
    window.click_label("Guitar return");
    assert_eq!(studio::snapshot(&window.st).selected, Some(guitar_return));
    window.label("This track has no inserts. Use + Insert to add a plugin.");
    window.click_label("+ Insert");
    window.frame(vec![]);
    assert!(window.mixer.picking(), "opening click dismissed the picker");
    window.frame(vec![Event::Text("ribb".into())]);
    window.click_label("Ribbon");
    let return_track = studio::snapshot(&window.st)
        .tracks
        .into_iter()
        .find(|t| t.id == guitar_return)
        .unwrap();
    assert_eq!(return_track.inserts.len(), 1);
    assert_eq!(window.mixer.focus, Some(return_track.inserts[0].uid));
    assert!(window.mixer.error.is_none());
    drop(window);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn arrangement_fx_button_selects_the_clicked_track() {
    let dir = crate::projects::scratch("arrange-effects-pointer");
    let st = studio::effects_test::open_studio(&dir);
    let audio = studio::new_track(&st, Kind::Audio);
    studio::new_track(&st, Kind::Midi);
    let ret = studio::new_track(&st, Kind::Return);
    studio::select(&st, audio);
    let ctx = egui::Context::default();
    let mut arrange = crate::arrange::Arrange::default();
    let keys = crate::keys::Keymap::defaults();
    let mut frame = |events| {
        let s = studio::snapshot(&st);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 380.0))),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let cx = crate::arrange::Ctx {
                    rec_db: -60.0,
                    input_peak: 0.0,
                    draw_mode: false,
                    follow: false,
                    keys: &keys,
                };
                arrange.show(ui, &s, &st, &cx);
            });
        })
    };
    let screen = frame(vec![]);
    let fx: Vec<_> = screen
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "FX" => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
        .collect();
    assert_eq!(fx.len(), 3);
    let at = fx[2];
    frame(vec![Event::PointerMoved(at)]);
    for pressed in [true, false] {
        frame(vec![Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }]);
    }
    assert!(arrange.open_effects);
    assert_eq!(studio::snapshot(&st).selected, Some(ret));
    drop(st);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "requires the installed Superior Drummer 3 VST3"]
fn mixer_creates_and_repatches_real_instrument_outputs() {
    let dir = crate::projects::scratch("instrument-routing-pointer");
    let st = studio::effects_test::open_studio(&dir);
    let source = studio::new_track(&st, Kind::Midi);
    let plugins = studio::installed(&st);
    let plugin = plugins
        .iter()
        .find(|p| p.name == "Superior Drummer 3" && p.format == "VST3")
        .unwrap();
    let uid = studio::add_insert(&st, source, &plugin.id).unwrap();
    let mut window = Window {
        ctx: Default::default(),
        mixer: Default::default(),
        st,
    };
    window.click_label("I/O");
    window.click_label("Stereo");
    window.click_label("Create six drum channels");
    assert!(window.mixer.error.is_none(), "{:?}", window.mixer.error);
    let s = studio::snapshot(&window.st);
    let kick = s.tracks.iter().find(|t| t.name == "Kick").unwrap().id;
    let hat = s.tracks.iter().find(|t| t.name == "Hats").unwrap().id;
    let input = crate::session::PluginInput {
        track: source,
        insert: uid,
        bus: 0,
    };
    let label = |pair| super::controls::short(&format!("{pair} · Superior Drummer 3"), 14);
    window.click_label("Kick");
    assert_eq!(studio::snapshot(&window.st).selected, Some(kick));
    window.click_label(&label("1/2"));
    window.click_label("Disconnect plugin input");
    window.click_label(&label("5/6"));
    window.click_label("Stereo 1/2");
    let s = studio::snapshot(&window.st);
    assert_eq!(
        s.tracks.iter().find(|t| t.id == hat).unwrap().plugin_input,
        Some(input)
    );
    assert!(s
        .tracks
        .iter()
        .find(|t| t.id == kick)
        .unwrap()
        .plugin_input
        .is_none());
    drop(window);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "requires the installed Bitdepth Contour and Eddy VST3s"]
fn the_effects_chain_scrolls_sideways_by_wheel_and_trackpad() {
    let dir = crate::projects::scratch("effects-scroll");
    let st = studio::effects_test::open_studio(&dir);
    let track = studio::new_track(&st, Kind::Audio);
    let plugins = studio::installed(&st);
    let pick = |name: &str| {
        plugins
            .iter()
            .find(|p| p.name.contains(name) && p.format == "VST3")
            .unwrap_or_else(|| panic!("{name} is not installed"))
            .id
            .clone()
    };
    let (contour, eddy) = (pick("Contour"), pick("Eddy"));
    for i in 0..16 {
        studio::add_insert(&st, track, if i % 2 == 0 { &contour } else { &eddy }).unwrap();
    }
    studio::select(&st, track);
    let mut w = Window {
        ctx: Default::default(),
        mixer: Mixer {
            detail: Detail::Effects,
            ..Mixer::default()
        },
        st,
    };
    w.frame(vec![]);
    let row_y = w.label("Audio").center().y;
    // How far the chain row has turned (it starts at its left end).
    let turned = |w: &mut Window| {
        w.frame(vec![]);
        w.mixer.chain_scroll
    };
    assert_eq!(turned(&mut w), 0.0);
    let row = pos2(480.0, row_y);
    // Scroll events exactly as egui-winit makes them from an AppKit scroll:
    // a MouseWheel, then the Scroll egui acts on (50 points a line).
    let wheel = |unit, delta: Vec2| {
        let points = if unit == egui::MouseWheelUnit::Line {
            delta * 50.0
        } else {
            delta
        };
        vec![
            Event::MouseWheel {
                unit,
                delta,
                modifiers: Modifiers::NONE,
            },
            Event::Scroll(points),
        ]
    };
    // A mouse wheel notch down (vertical lines) moves the row left by all
    // of the notch (egui spreads it over a few frames).
    w.frame(vec![Event::PointerMoved(row)]);
    w.frame(wheel(egui::MouseWheelUnit::Line, Vec2::new(0.0, -3.0)));
    for _ in 0..30 {
        w.frame(vec![]);
    }
    let after_wheel = turned(&mut w);
    assert!(
        (after_wheel - 150.0).abs() < 2.0,
        "the wheel did not turn the chain by its 150 points: {after_wheel}"
    );
    // A trackpad swipe left (horizontal points) moves it further.
    w.frame(wheel(egui::MouseWheelUnit::Point, Vec2::new(-150.0, 0.0)));
    for _ in 0..30 {
        w.frame(vec![]);
    }
    let after_swipe = turned(&mut w);
    assert!(
        (after_swipe - after_wheel - 150.0).abs() < 2.0,
        "the trackpad did not turn the chain by its 150 points: {after_wheel} -> {after_swipe}"
    );
    drop(w);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn channel_strip_pointer_controls_follow_selection_and_save() {
    let dir = crate::projects::scratch("channel-strip-pointer");
    let st = studio::effects_test::open_studio(&dir);
    let a = studio::new_track(&st, Kind::Audio);
    let b = studio::new_track(&st, Kind::Return);
    studio::rename(&st, a, "Clean guitar").unwrap();
    studio::rename(&st, b, "Drum bus").unwrap();
    studio::select(&st, a);
    let mut w = Window {
        ctx: Default::default(),
        mixer: Default::default(),
        st,
    };
    w.frame(vec![]);
    w.click_label("Strip");
    assert_eq!(
        studio::snapshot(&w.st).strip_view,
        Some(crate::channel_strip::ChannelTarget::Track(a))
    );
    w.frame(vec![]);
    w.label("Channel strip · Clean guitar");
    w.label("Waiting for pitch");
    for band in ["80 Hz", "250 Hz", "630 Hz", "1.6k", "4k", "10k"] {
        w.label(band);
    }
    w.click_label("Graphic EQ");
    w.click_label("Compressor");
    w.label("Pan");
    let s = studio::snapshot(&w.st);
    let edited = s.tracks.iter().find(|t| t.id == a).unwrap();
    assert!(edited.strip.eq && edited.strip.comp);
    assert!(s.tracks.iter().find(|t| t.id == b).unwrap().strip.neutral());
    studio::select(&w.st, b);
    w.frame(vec![]);
    w.label("Channel strip · Drum bus");
    assert_eq!(
        studio::selected_tuner(&w.st).unwrap(),
        crate::channel_strip::ChannelTarget::Track(b)
    );
    studio::request(&w.st, studio::Op::Save).unwrap();
    let restored = crate::projects::read(&dir).unwrap();
    assert_eq!(
        restored.tracks.iter().find(|t| t.id == a).unwrap().strip,
        edited.strip
    );
}
