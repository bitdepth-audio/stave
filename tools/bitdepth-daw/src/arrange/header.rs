//! Headers down the left of the arrangement: a track's (fold triangle for
//! its automation lanes, or a group's for its tracks; editable name, kind
//! badge, mute, arm, clip length) and an automation lane's (parameter
//! chooser, its value now, add and hide).

use crate::plugins::AllLabels;

use eframe::egui::{self, pos2, Align, Align2, Layout, Rect, Sense, Shape, Stroke, Vec2};

use crate::automation::Param;
use crate::keys::{Command, Keymap};
use crate::session::groups::Node;
use crate::session::{Kind, Track};
use crate::studio::{self, Shared};
use crate::theme::*;
use crate::widgets::{button, cross, rule, Look};

/// What a header asked for (applied after the rows are drawn).
pub enum Act {
    Select(u32),
    /// ⌘-click: add to the selection or take out of it.
    SelectToggle(u32),
    /// ⇧-click: select from the focused track to this one.
    SelectRange(u32),
    /// Group the selection (with this track in it).
    Group(u32),
    Ungroup(u32),
    /// Fold or unfold a group's tracks.
    FoldGroup(u32, bool),
    Effects(u32),
    Mute(u32),
    Solo(u32),
    Arm(u32),
    Fold(u32),
    AddLane(u32),
    HideLane(u32, usize),
    SetLane(u32, usize, Param),
    Duplicate(u32),
    Bounce(u32),
    /// Freeze (or unfreeze) a track.
    Freeze(u32, bool),
}

fn fold_triangle(p: &egui::Painter, c: egui::Pos2, open: bool, col: egui::Color32) {
    let pts = if open {
        vec![
            c + Vec2::new(-4.0, -2.5),
            c + Vec2::new(4.0, -2.5),
            c + Vec2::new(0.0, 3.5),
        ]
    } else {
        vec![
            c + Vec2::new(-2.5, -4.0),
            c + Vec2::new(3.5, 0.0),
            c + Vec2::new(-2.5, 4.0),
        ]
    };
    p.add(Shape::convex_polygon(pts, col, Stroke::NONE));
}

/// A track name being typed. It exists only while its field has focus:
/// every other frame the header shows the track's name as it is.
pub struct Naming {
    track: u32,
    text: String,
    /// The track's name as the field last showed it unedited.
    was: String,
}

/// The name field of track `id`.
pub(super) fn name_id(id: u32) -> egui::Id {
    egui::Id::new(("track name", id))
}

/// A track's header, one compact row as in Ableton: colour strip, fold
/// (automation lanes), name, then mute, solo and arm on the right; under
/// it, what feeds the track (its input, or a MIDI track's instrument).
#[allow(clippy::too_many_arguments)]
pub fn track(
    ui: &mut egui::Ui,
    head: Rect,
    t: &Track,
    letter: Option<char>,
    node: &Node,
    selected: bool,
    naming: &mut Option<Naming>,
    st: &Shared,
    keys: &Keymap,
    acts: &mut Vec<Act>,
) {
    let col = tree_color(t, node);
    let resp = ui.interact(head, ui.id().with(("head", t.id)), Sense::click());
    if resp.clicked() {
        acts.push(select_act(ui, t.id));
    }
    resp.context_menu(|ui| {
        // The colour: a row of swatches.
        ui.horizontal_wrapped(|ui| {
            ui.set_max_width(8.0 * 22.0);
            ui.spacing_mut().item_spacing = Vec2::splat(4.0);
            for (i, c) in PALETTE.iter().enumerate() {
                let (r, resp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
                ui.painter().rect_filled(r, 3.0, *c);
                if t.color == Some(i as u8) {
                    ui.painter()
                        .rect_stroke(r.expand(1.5), 3.0, Stroke::new(1.5_f32, FG));
                }
                if resp.clicked() {
                    let _ = studio::edit_track(st, t.id, |t| t.color = Some(i as u8));
                    ui.close_menu();
                }
            }
        });
        let mut pick = |ui: &mut egui::Ui, label: &str, act: Act| {
            if ui.button(label).clicked() {
                acts.push(act);
                ui.close_menu();
            }
        };
        pick(ui, "Duplicate track", Act::Duplicate(t.id));
        if t.is_return() {
            return;
        }
        let group = keys.tip("Group Tracks", Command::GroupTracks);
        pick(ui, &group, Act::Group(t.id));
        if t.is_group() {
            let ungroup = keys.tip("Ungroup Tracks", Command::UngroupTracks);
            pick(ui, &ungroup, Act::Ungroup(t.id));
            let lanes = if t.show_lanes {
                "Hide automation"
            } else {
                "Show automation"
            };
            pick(ui, lanes, Act::Fold(t.id));
        }
        ui.separator();
        // Bounce in place and freeze render on their own thread.
        let bounce = keys.tip("Bounce in place", Command::BounceTrack);
        pick(ui, &bounce, Act::Bounce(t.id));
        let freeze = if t.frozen.is_some() {
            "Unfreeze"
        } else {
            "Freeze"
        };
        pick(ui, freeze, Act::Freeze(t.id, t.frozen.is_none()));
    });
    let p = ui.painter().clone();
    p.rect_filled(head, 0.0, if selected { RAISE } else { PANEL });
    p.rect_filled(
        Rect::from_min_size(head.min, Vec2::new(3.0, head.height())),
        0.0,
        if selected {
            col
        } else {
            col.gamma_multiply(0.55)
        },
    );
    rule(&p, head.left_bottom(), head.right_bottom());
    rule(&p, head.right_top(), head.right_bottom());
    let row = head.top() + 14.0;
    let fold = Rect::from_center_size(pos2(head.left() + 14.0, row), Vec2::splat(14.0));
    // A group's triangle folds its tracks (its lanes are in its menu).
    let tip = if t.is_group() {
        "Show / hide the tracks in this group"
    } else {
        "Show / hide automation lanes"
    };
    let r = ui
        .interact(fold, ui.id().with(("fold", t.id)), Sense::click())
        .on_hover_text(tip);
    let open = if t.is_group() {
        !t.folded
    } else {
        t.show_lanes
    };
    let ink = match (r.hovered(), t.is_group()) {
        (true, _) => FG,
        (false, true) => col,
        (false, false) => DIM,
    };
    fold_triangle(&p, fold.center(), open, ink);
    if r.clicked() {
        acts.push(if t.is_group() {
            Act::FoldGroup(t.id, !t.folded)
        } else {
            Act::Fold(t.id)
        });
    }
    // Buttons from the right edge: arm (audio), solo, mute.
    const B: Vec2 = Vec2::new(20.0, 16.0);
    let mut x = head.right() - 8.0 - B.x / 2.0;
    if matches!(t.kind, Kind::Audio | Kind::Midi) {
        let r = Rect::from_center_size(pos2(x, row), B);
        let (hit, ink) = button(ui, r, ("arm", t.id), t.arm, RED, "Record arm", Look::HEADER);
        let dot = if t.arm { ink } else { RED.gamma_multiply(0.7) };
        ui.painter().circle_filled(r.center(), 3.5, dot);
        if hit {
            acts.push(Act::Arm(t.id));
        }
        x -= B.x + 3.0;
    }
    for (glyph, id, on, lit, tip, act) in [
        ("S", "solo", t.solo, BLUE, "Solo", Act::Solo(t.id)),
        ("M", "mute", t.mute, AMBER, "Mute", Act::Mute(t.id)),
    ] {
        let r = Rect::from_center_size(pos2(x, row), B);
        let (hit, ink) = button(ui, r, (id, t.id), on, lit, tip, Look::HEADER);
        ui.painter()
            .text(r.center(), Align2::CENTER_CENTER, glyph, sans(SMALL), ink);
        if hit {
            acts.push(act);
        }
        x -= B.x + 3.0;
    }
    // The name, editable in place.
    let name_r = Rect::from_min_max(
        pos2(fold.right() + 2.0, row - 9.0),
        pos2(x + 3.0 + B.x / 2.0 - 6.0, row + 9.0),
    );
    let mut child = ui.child_ui(name_r, Layout::left_to_right(Align::Center));
    let mut name = naming
        .take_if(|n| n.track == t.id)
        .unwrap_or_else(|| Naming {
            track: t.id,
            text: t.name.clone(),
            was: t.name.clone(),
        });
    // Renamed elsewhere (the API, undo) before anything was typed: follow it.
    if name.text == name.was && name.was != t.name {
        name.text.clone_from(&t.name);
        name.was.clone_from(&t.name);
    }
    // Not being edited: the name elided to fit (editing shows it whole).
    let editing = child.ctx().memory(|m| m.has_focus(name_id(t.id)));
    let mut shown = (!editing && name.text == name.was)
        .then(|| crate::widgets::elide(child.ctx(), &name.text, &sans(NAME), name_r.width() - 2.0));
    let buffer = match shown.as_mut() {
        Some(s) => s,
        None => &mut name.text,
    };
    let edit = child.add(
        egui::TextEdit::singleline(buffer)
            .id(name_id(t.id))
            .frame(false)
            .font(sans(NAME))
            .desired_width(name_r.width())
            .margin(Vec2::ZERO),
    );
    if edit.gained_focus() && !selected {
        acts.push(Act::Select(t.id));
    }
    if edit.has_focus() {
        *naming = Some(name);
    } else if edit.lost_focus() && name.text != name.was {
        let _ = studio::rename(st, t.id, &name.text);
    }
    // What feeds it, small and dim, if the row is tall enough.
    if head.height() >= 40.0 {
        let feed = match t.kind {
            _ if t.parked_plugin_input.is_some() => "Output parked".to_owned(),
            _ if t.frozen.is_some() => "Frozen".to_string(),
            Kind::Audio => match t.plugin_input {
                Some(route) => format!(
                    "Plugin out {}",
                    crate::mixer::plugin_outputs::pair(route.bus)
                ),
                None => t
                    .input
                    .as_deref()
                    .map_or_else(|| "In: default".to_string(), |i| format!("In: {i}")),
            },
            Kind::Midi => t
                .inserts
                .first()
                .map_or("No instrument".to_string(), |i| i.name.clone()),
            Kind::Return => format!("Return {}", letter.unwrap_or('?')),
            Kind::Group => "Group".to_string(),
        };
        let fx = Rect::from_min_size(pos2(head.right() - 35.0, row + 10.0), Vec2::new(27.0, 16.0));
        let tip = "Open this track’s effects";
        let (hit, _) = button(ui, fx, ("effects", t.id), false, TEAL, tip, Look::HEADER);
        let ink = if t.inserts.is_empty() { DIM } else { TEAL };
        ui.painter()
            .text(fx.center(), Align2::CENTER_CENTER, "FX", sans(SMALL), ink);
        if hit {
            acts.push(Act::Effects(t.id));
        }
        // Monitoring, beside FX on audio and MIDI tracks: click to cycle In, Auto, Off.
        let mut left = fx.left();
        if matches!(t.kind, Kind::Audio | Kind::Midi) && t.parked_plugin_input.is_none() {
            use crate::session::Monitor;
            let mon =
                Rect::from_min_size(pos2(fx.left() - 41.0, row + 10.0), Vec2::new(38.0, 16.0));
            let (label, tip, next) = match t.monitor {
                Monitor::In => ("IN", "Monitor: In. Always hear the input. Click for Auto.", Monitor::Auto),
                Monitor::Auto => ("AUTO", "Monitor: Auto. Hear the input when armed (stopped or recording); hear your takes on playback. Click for Off.", Monitor::Off),
                Monitor::Off => ("OFF", "Monitor: Off. Never hear the input. Click for In.", Monitor::In),
            };
            let ink = if t.monitor == Monitor::Off { DIM } else { TEAL };
            let (hit, _) = button(ui, mon, ("monitor", t.id), false, TEAL, tip, Look::HEADER);
            ui.painter()
                .text(mon.center(), Align2::CENTER_CENTER, label, sans(TINY), ink);
            if hit {
                let id = t.id;
                let _ = studio::edit_track(st, id, move |t| t.monitor = next);
            }
            left = mon.left();
        }
        // Pan, beside the buttons: drag to pan, double-click to centre.
        if t.split_instrument().is_none() {
            let pan_r = Rect::from_center_size(pos2(left - 13.0, row + 18.0), Vec2::splat(18.0));
            let mut pan = t.pan;
            let tip = format!(
                "Pan {} (drag; double-click to centre)",
                crate::mixer::controls::pan_label(pan)
            );
            if crate::mixer::controls::knob(
                ui,
                pan_r,
                &mut pan,
                crate::mixer::controls::Range::Bipolar,
                0.0,
                &tip,
            ) {
                let _ = studio::set_param(st, t.id, Param::Pan, crate::automation::pan_norm(pan));
            }
            left = pan_r.left() - 2.0;
        }
        let at = Rect::from_min_max(
            pos2(fold.right() + 2.0, row + 10.0),
            pos2(left - 4.0, row + 24.0),
        );
        crate::widgets::text_fit(
            &p.with_clip_rect(at),
            at.left_center(),
            Align2::LEFT_CENTER,
            &feed,
            sans(SMALL),
            DIM,
            at.width(),
        );
    }
}

/// What a click on track `id` selects, by its modifiers: ⇧ a range, ⌘
/// one more (or one fewer), else just it.
pub(super) fn select_act(ui: &egui::Ui, id: u32) -> Act {
    let m = ui.input(|i| i.modifiers);
    if m.shift {
        Act::SelectRange(id)
    } else if m.command {
        Act::SelectToggle(id)
    } else {
        Act::Select(id)
    }
}

/// A lane's header: which parameter it shows (choosable), its value at
/// the playhead with the automation state, and add / hide.
#[allow(clippy::too_many_arguments)]
pub fn lane(
    ui: &mut egui::Ui,
    head: Rect,
    t: &Track,
    index: usize,
    param: Param,
    choices: &[Param],
    letters: &[(u32, char)],
    plugins: &AllLabels,
    beat: f64,
    acts: &mut Vec<Act>,
) {
    // A plugin parameter is named by its plugin and its own name.
    let label = |q: Param| match q {
        Param::Plugin { insert, index } => {
            let plugin = t
                .inserts
                .iter()
                .find(|i| i.uid == insert)
                .map_or("Plugin", |i| i.name.as_str());
            let name = plugins
                .get(&insert)
                .and_then(|l| l.params.get(index as usize))
                .map_or_else(|| format!("{}", index + 1), Clone::clone);
            format!("{plugin} · {name}")
        }
        q => q.label(letters),
    };
    let p = ui.painter();
    p.rect_filled(head, 0.0, PANEL);
    p.rect_filled(
        Rect::from_min_size(head.min, Vec2::new(4.0, head.height())),
        0.0,
        track_color(t).gamma_multiply(0.25),
    );
    rule(p, head.left_bottom(), head.right_bottom());
    rule(p, head.right_top(), head.right_bottom());
    let area = Rect::from_min_max(
        head.min + Vec2::new(28.0, 6.0),
        head.max - Vec2::new(10.0, 6.0),
    );
    let mut c = ui.child_ui(area, Layout::left_to_right(Align::Min));
    c.style_mut().override_font_id = Some(sans(CONTROL));
    let mut pick = None;
    egui::ComboBox::from_id_source(("lane-param", t.id, index))
        .selected_text(label(param))
        .width(96.0)
        .show_ui(&mut c, |ui| {
            for &q in choices {
                if ui.selectable_label(q == param, label(q)).clicked() {
                    pick = Some(q);
                }
            }
        });
    if let Some(q) = pick {
        acts.push(Act::SetLane(t.id, index, q));
    }
    // Add another lane, hide this one: small painted buttons on the right.
    for (k, tip) in [(0, "Hide this lane"), (1, "Show another parameter")] {
        let r = Rect::from_center_size(
            pos2(head.right() - 16.0 - k as f32 * 20.0, head.top() + 15.0),
            Vec2::splat(16.0),
        );
        let resp = ui
            .interact(
                r,
                ui.id().with(("lane-btn", t.id, index, k)),
                Sense::click(),
            )
            .on_hover_text(tip);
        let ink = if resp.hovered() { FG } else { DIM };
        let (cx, s) = (r.center(), 4.0);
        if k == 0 {
            cross(ui.painter(), cx, s, Stroke::new(1.4_f32, ink));
        } else {
            ui.painter().line_segment(
                [cx + Vec2::new(-s, 0.0), cx + Vec2::new(s, 0.0)],
                Stroke::new(1.4_f32, ink),
            );
            ui.painter().line_segment(
                [cx + Vec2::new(0.0, -s), cx + Vec2::new(0.0, s)],
                Stroke::new(1.4_f32, ink),
            );
        }
        if resp.clicked() {
            acts.push(if k == 0 {
                Act::HideLane(t.id, index)
            } else {
                Act::AddLane(t.id)
            });
        }
    }
    // The value now, with the automation state: red playing, grey overridden.
    let env = t.envelope(param);
    let (text, state) = match env {
        Some(e) if e.plays() => (param.display(t.value(param, beat)), RED),
        Some(e) if !e.points.is_empty() => (
            format!("{} (overridden)", param.display(t.manual(param))),
            DIM,
        ),
        _ => (param.display(t.manual(param)), DIM),
    };
    ui.painter().text(
        pos2(area.left(), head.bottom() - 10.0),
        Align2::LEFT_BOTTOM,
        text,
        mono(SMALL),
        state,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::{rename, snapshot, test_shared, undo};

    /// One track's header across frames, as the arrangement draws it.
    struct Header {
        ctx: egui::Context,
        st: Shared,
        naming: Option<Naming>,
    }

    impl Header {
        fn new() -> Header {
            Header {
                ctx: egui::Context::default(),
                st: test_shared(vec![Track::new(1, Kind::Audio, "Guitar".into())]),
                naming: None,
            }
        }

        /// Draw a frame with `events` arriving; the text it painted.
        fn frame(&mut self, events: Vec<egui::Event>) -> Vec<String> {
            let s = snapshot(&self.st);
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let out = self.ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let head = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(188.0, 56.0));
                    let t = &s.tracks[0];
                    track(
                        ui,
                        head,
                        t,
                        None,
                        &crate::session::groups::nodes(&s.tracks)[0],
                        false,
                        &mut self.naming,
                        &self.st,
                        &Keymap::defaults(),
                        &mut Vec::new(),
                    );
                });
            });
            let mut texts = Vec::new();
            for clipped in &out.shapes {
                painted(&clipped.shape, &mut texts);
            }
            texts
        }

        fn focus(&mut self) {
            self.ctx.memory_mut(|m| m.request_focus(name_id(1)));
            self.frame(Vec::new());
        }

        fn press_enter(&mut self) {
            self.frame(vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]);
        }

        fn name(&self) -> String {
            snapshot(&self.st).tracks[0].name.clone()
        }
    }

    fn painted(shape: &Shape, texts: &mut Vec<String>) {
        match shape {
            Shape::Text(t) => texts.push(t.galley.text().to_owned()),
            Shape::Vec(shapes) => shapes.iter().for_each(|s| painted(s, texts)),
            _ => {}
        }
    }

    #[test]
    fn a_rename_from_outside_the_header_shows_in_it() {
        let mut h = Header::new();
        assert!(h.frame(Vec::new()).contains(&"Guitar".to_string()));
        rename(&h.st, 1, "Bass").unwrap();
        let texts = h.frame(Vec::new());
        assert!(texts.contains(&"Bass".to_string()), "{texts:?}");
        assert!(!texts.contains(&"Guitar".to_string()), "{texts:?}");
        undo(&h.st);
        let texts = h.frame(Vec::new());
        assert!(texts.contains(&"Guitar".to_string()), "{texts:?}");
    }

    #[test]
    fn leaving_the_name_field_untouched_keeps_a_rename_from_outside() {
        let mut h = Header::new();
        h.frame(Vec::new());
        rename(&h.st, 1, "Bass").unwrap();
        h.focus();
        h.press_enter();
        assert_eq!(h.name(), "Bass");
    }

    #[test]
    fn a_rename_from_outside_while_the_field_has_focus_is_not_written_over() {
        let mut h = Header::new();
        h.focus();
        rename(&h.st, 1, "Bass").unwrap();
        h.frame(Vec::new());
        h.press_enter();
        assert_eq!(h.name(), "Bass");
    }

    #[test]
    fn typing_in_the_name_field_renames_the_track_when_it_is_left() {
        let mut h = Header::new();
        h.focus();
        h.frame(vec![egui::Event::Text("s".into())]);
        assert_eq!(h.name(), "Guitar", "not before the field is left");
        h.press_enter();
        assert_eq!(h.name(), "Guitars");
        assert!(h.frame(Vec::new()).contains(&"Guitars".to_string()));
    }
}
