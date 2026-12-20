//! A track or return strip: I/O (where it records from, monitoring,
//! where it goes), Sends (one knob per return; returns also choose
//! pre/post fader for the sends feeding them) and the mix section
//! (level, pan, activator, solo, arm, meter with fader).

use eframe::egui::{self, pos2, Align, Align2, Layout, Rect, Sense, Stroke, Vec2};

use super::controls::*;
use super::{Ctx, Mixer, Sections, SENDS_PER_ROW, SEND_HEAD, SEND_ROW};
use crate::automation::{self, Param};
use crate::session::groups::Node;
use crate::session::{return_letters, HwInsert, Kind, Monitor, Track};
use crate::studio::{self, Shared, Snapshot};
use crate::theme::*;
use crate::widgets::{self, button, rule, Look};

impl Mixer {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn strip(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        sec: Sections,
        number: usize,
        t: &Track,
        node: &Node,
        returns: &[&Track],
        s: &Snapshot,
        st: &Shared,
        cx: &Ctx,
    ) {
        let selected = s.selected == Some(t.id) || s.selected_tracks.contains(&t.id);
        if ui
            .interact(rect, ui.id().with("bg"), Sense::click())
            .clicked()
        {
            pick(ui, st, t.id);
        }
        ui.painter()
            .rect_filled(rect, 0.0, if selected { RAISE } else { PANEL });
        let col = tree_color(t, node);
        ui.painter().rect_filled(
            Rect::from_min_size(rect.min, Vec2::new(rect.width(), 2.0)),
            0.0,
            if selected {
                col
            } else {
                col.gamma_multiply(0.4)
            },
        );
        // A group's strip folds its tracks' strips away.
        let fold_w = if t.is_group() { 14.0 } else { 0.0 };
        if t.is_group() {
            let fold = Rect::from_min_size(rect.min + Vec2::new(3.0, 3.0), Vec2::splat(14.0));
            let r = ui
                .interact(fold, ui.id().with("strip-fold"), Sense::click())
                .on_hover_text("Show / hide the tracks in this group");
            let c = fold.center();
            let pts = if t.folded {
                vec![
                    c + Vec2::new(-2.5, -4.0),
                    c + Vec2::new(3.5, 0.0),
                    c + Vec2::new(-2.5, 4.0),
                ]
            } else {
                vec![
                    c + Vec2::new(-4.0, -2.5),
                    c + Vec2::new(4.0, -2.5),
                    c + Vec2::new(0.0, 3.5),
                ]
            };
            let ink = if r.hovered() { FG } else { col };
            ui.painter()
                .add(egui::Shape::convex_polygon(pts, ink, Stroke::NONE));
            if r.clicked() {
                let _ = studio::set_folded(st, t.id, !t.folded);
            }
        }
        let name_rect = Rect::from_min_size(
            rect.min + Vec2::new(5.0 + fold_w, 2.0),
            Vec2::new(rect.width() - 10.0 - fold_w, super::STRIP_HEADER_H - 2.0),
        );
        let header = ui
            .painter()
            .with_clip_rect(ui.clip_rect().intersect(name_rect));
        widgets::text_fit(
            &header,
            name_rect.left_center(),
            Align2::LEFT_CENTER,
            &t.name,
            sans(CONTROL),
            FG,
            name_rect.width(),
        );
        let name = ui
            .interact(name_rect, ui.id().with("strip-name"), Sense::click())
            .on_hover_text(&t.name);
        if name.double_clicked() && t.split_instrument().is_none() {
            studio::select(st, t.id);
            studio::show_strip(st, Some(crate::channel_strip::ChannelTarget::Track(t.id)));
        } else if name.clicked() {
            pick(ui, st, t.id);
        }
        let letters = return_letters(&s.tracks);
        let letter = letters.iter().find(|(id, _)| *id == t.id).map(|l| l.1);

        if let Some(io) = sec.io {
            self.io(ui, io, t, st, s, cx);
        }
        // Inserts and Sends may be given less than they fill (`sections`):
        // what overflows is clipped, not drawn over the faders.
        let whole = ui.clip_rect();
        if let Some(area) = sec.inserts {
            ui.set_clip_rect(whole.intersect(area));
            self.inserts(ui, area, t, st);
        }
        if let Some(area) = sec.sends.filter(|_| t.split_instrument().is_none()) {
            ui.set_clip_rect(whole.intersect(area));
            self.sends(ui, area, t, returns, &letters, s.beat, st);
        }
        ui.set_clip_rect(whole);
        if let Some(mix) = sec.mix {
            self.mix(ui, mix, t, number, letter, s, st, cx);
        }
        ui.painter().line_segment(
            [rect.right_top(), rect.right_bottom()],
            Stroke::new(1.0_f32, GROUND),
        );
    }

    fn io(&mut self, ui: &mut egui::Ui, io: Rect, t: &Track, st: &Shared, s: &Snapshot, cx: &Ctx) {
        let id = t.id;
        let mut c = ui.child_ui(
            io.shrink2(Vec2::new(6.0, 6.0)),
            Layout::top_down(Align::Min),
        );
        c.spacing_mut().item_spacing.y = 2.0;
        let w = io.width() - 12.0;
        let inputs: Vec<&str> = cx.io.inputs.iter().map(|p| p.name.as_str()).collect();
        let outputs: Vec<&str> = cx.io.outputs.iter().map(|p| p.name.as_str()).collect();
        match t.kind {
            Kind::Audio => {
                heading(&mut c, "Audio From");
                self.audio_from(&mut c, w, t, s, st);
                heading(&mut c, "Monitor");
                c.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for (m, label, tip) in [
                        (Monitor::In, "In", "Always hear the input"),
                        (Monitor::Auto, "Auto", if t.plugin_input.is_some() {
                            "Hear the instrument on an empty track or while recording. Play existing clips otherwise."
                        } else {
                            "Hear the input while armed; play the clips otherwise"
                        }),
                        (Monitor::Off, "Off", "Never hear the input"),
                    ] {
                        if toggle(ui, label, t.monitor == m).on_hover_text(tip).clicked() {
                            let _ = studio::edit_track(st, id, |t| t.monitor = m);
                        }
                    }
                });
            }
            Kind::Midi => {
                heading(&mut c, "MIDI From");
                let sources: Vec<&str> = s.midi_sources.iter().map(|m| m.name.as_str()).collect();
                let current = t.midi_input.as_deref().unwrap_or("All Ins");
                if let Some(pick) =
                    port_combo(&mut c, "midi-from", w, current, &sources, Some("All Ins"))
                {
                    // Only a MIDI track that exists gets here: nothing to refuse.
                    let _ = studio::set_midi_input(st, id, pick);
                }
                heading(&mut c, "Monitor");
                c.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for (m, label, tip) in [
                        (Monitor::In, "In", "Always play what the controller plays"),
                        (Monitor::Auto, "Auto", "Play the controller while armed (or selected, with no MIDI track armed)"),
                        (Monitor::Off, "Off", "Never play the controller"),
                    ] {
                        if toggle(ui, label, t.monitor == m).on_hover_text(tip).clicked() {
                            let _ = studio::edit_track(st, id, |t| t.monitor = m);
                        }
                    }
                });
                self.instrument_outputs(&mut c, t, s, st, w);
            }
            Kind::Return => {
                // Outboard gear on the return: out of one port, back on another.
                let ins = t.insert.clone();
                heading(&mut c, "FX Send");
                let send = ins.as_ref().map_or("None".to_string(), |i| i.send.clone());
                if let Some(p) = port_combo(&mut c, "fx-send", w, &send, &outputs, Some("None")) {
                    let ret = ins
                        .as_ref()
                        .map(|i| i.ret.clone())
                        .or_else(|| inputs.first().map(|s| s.to_string()))
                        .unwrap_or_default();
                    let _ = studio::set_insert(
                        st,
                        id,
                        p.map(|send| HwInsert {
                            send,
                            ret,
                            latency: ins.as_ref().map_or(0, |i| i.latency),
                        }),
                    );
                }
                if let Some(i) = &ins {
                    heading(&mut c, "FX Return");
                    if let Some(Some(ret)) =
                        port_combo(&mut c, "fx-return", w, &i.ret, &inputs, None)
                    {
                        let _ = studio::set_insert(st, id, Some(HwInsert { ret, ..i.clone() }));
                    }
                }
            }
            // What feeds a group is the tracks in it.
            Kind::Group => {}
        }
        heading(&mut c, "Audio To");
        if t.split_instrument().is_some() {
            super::plugin_outputs::split_destination(&mut c);
            return;
        }
        // A grouped track plays into its group unless sent to a port.
        let into = s
            .tracks
            .iter()
            .find(|g| Some(g.id) == t.group)
            .map_or_else(|| "Main".to_string(), |g| format!("Group: {}", g.name));
        let current = t.output.clone().unwrap_or_else(|| into.clone());
        if let Some(p) = port_combo(&mut c, "to", w, &current, &outputs, Some(into.as_str())) {
            let _ = studio::edit_track(st, id, |t| t.output = p);
        }
        rule(ui.painter(), io.left_bottom(), io.right_bottom());
    }

    /// One knob per return this track can feed (a return feeds only the
    /// returns after it); a return also gets its Pre/Post switch.
    #[allow(clippy::too_many_arguments)]
    fn sends(
        &mut self,
        ui: &mut egui::Ui,
        area: Rect,
        t: &Track,
        returns: &[&Track],
        letters: &[(u32, char)],
        beat: f64,
        st: &Shared,
    ) {
        let id = t.id;
        let p = ui.painter().clone();
        p.text(
            area.left_top() + Vec2::new(6.0, 5.0),
            Align2::LEFT_TOP,
            "Sends",
            sans(SMALL),
            DIM,
        );
        if t.is_return() {
            // Pre/Post share the heading's row, on the right.
            let r = Rect::from_min_max(
                pos2(area.right() - 68.0, area.top() + 2.0),
                pos2(area.right() - 4.0, area.top() + 18.0),
            );
            let mut c = ui.child_ui(r, Layout::right_to_left(Align::Center));
            c.spacing_mut().item_spacing.x = 2.0;
            for (pre, label, tip) in [
                (
                    false,
                    "Post",
                    "Sends into this return tap their tracks after the fader",
                ),
                (
                    true,
                    "Pre",
                    "Sends into this return tap their tracks before the fader",
                ),
            ] {
                if toggle(&mut c, label, t.pre == pre)
                    .on_hover_text(tip)
                    .clicked()
                {
                    let _ = studio::edit_track(st, id, |t| t.pre = pre);
                }
            }
        }
        // One knob per later return, side by side, each over its return's letter.
        let own = returns.iter().position(|r| r.id == id);
        let cell = (area.width() - 8.0) / SENDS_PER_ROW as f32;
        for (row, ret) in returns.iter().enumerate() {
            if own.is_some_and(|o| row <= o) {
                continue;
            }
            let (line, col) = (row / SENDS_PER_ROW, row % SENDS_PER_ROW);
            let cx_ = area.left() + 4.0 + (col as f32 + 0.5) * cell;
            let top = area.top() + SEND_HEAD + line as f32 * SEND_ROW;
            let letter = letters.iter().find(|l| l.0 == ret.id).map_or('?', |l| l.1);
            let knob_r = Rect::from_center_size(pos2(cx_, top + 11.0), Vec2::splat(20.0));
            let param = Param::Send(ret.id);
            let mut pos = t.value(param, beat);
            let db = automation::send_db(pos);
            let tip = format!(
                "Send to {letter} ({}): {} — drag; double-click for off",
                ret.name,
                db_text(db)
            );
            if knob(ui, knob_r, &mut pos, Range::Unipolar, 0.0, &tip) {
                let _ = studio::set_param(st, id, param, pos);
            }
            Auto::of(t, param).paint(&p, knob_r.right_top());
            p.text(
                pos2(cx_, knob_r.bottom() + 6.0),
                Align2::CENTER_CENTER,
                letter.to_string(),
                sans(SMALL),
                if db > -70.0 {
                    ROSE
                } else {
                    ROSE.gamma_multiply(0.55)
                },
            );
        }
        rule(&p, area.left_bottom(), area.right_bottom());
    }

    #[allow(clippy::too_many_arguments)]
    fn mix(
        &mut self,
        ui: &mut egui::Ui,
        mix: Rect,
        t: &Track,
        number: usize,
        letter: Option<char>,
        s: &Snapshot,
        st: &Shared,
        cx: &Ctx,
    ) {
        let id = t.id;
        // A section squeezed below its height clips its controls rather
        // than drawing them over the section above.
        let mut sub = ui.child_ui(mix, *ui.layout());
        sub.set_clip_rect(ui.clip_rect().intersect(mix));
        let ui = &mut sub;
        // The engine's post-fader peak; tracks being recorded also show their input.
        let peak = cx
            .meters
            .tracks
            .iter()
            .find(|(tid, _)| *tid == id)
            .map_or(0.0, |m| m.1);
        let mut level = self.meter(super::MeterKey::Track(id), peak, ui.input(|i| i.time));
        if t.plugin_input.is_none() && s.rec_tracks.contains(&id) {
            level = level.max(cx.rec_db);
        }
        let inner = mix.shrink2(Vec2::new(6.0, 8.0));
        let left = Rect::from_min_size(inner.min, Vec2::new(48.0, inner.height()));
        let right = Rect::from_min_max(pos2(left.right() + 4.0, inner.top()), inner.max);

        let beat = s.beat;
        let shown_db = automation::volume_db(t.value(Param::Volume, beat));
        let split = t.split_instrument();
        let mut vol = shown_db;
        let db_r = Rect::from_min_size(left.min, Vec2::new(48.0, 18.0));
        let knob_r = Rect::from_center_size(
            pos2(left.center().x, db_r.bottom() + 19.0),
            Vec2::splat(28.0),
        );
        if let Some(ins) = split {
            ui.painter().text(
                inner.center_top() + Vec2::new(0.0, 7.0),
                Align2::CENTER_TOP,
                format!("{} stereo outs", ins.stereo_outputs),
                sans(SMALL),
                TEAL,
            );
        } else {
            if db_box(ui, db_r, &mut vol) {
                let _ = studio::set_param(st, id, Param::Volume, automation::volume_norm(vol));
            }
            let mut pan = automation::pan_value(t.value(Param::Pan, beat));
            let tip = format!("Pan {} (drag; double-click to centre)", pan_label(pan));
            if knob(ui, knob_r, &mut pan, Range::Bipolar, 0.0, &tip) {
                let _ = studio::set_param(st, id, Param::Pan, automation::pan_norm(pan));
            }
            Auto::of(t, Param::Pan).paint(ui.painter(), knob_r.right_top());
        }
        // Bottom up: solo and arm side by side, the activator above them,
        // never higher than just under the pan knob.
        let row_y = left.bottom() - 8.0;
        let num_h = (row_y - 10.0 - 4.0 - (knob_r.bottom() + 4.0)).clamp(16.0, 26.0);
        let num = Rect::from_min_max(
            pos2(left.left() + 2.0, row_y - 10.0 - 4.0 - num_h),
            pos2(left.right() - 2.0, row_y - 10.0 - 4.0),
        );
        let (hit, ink) = button(
            ui,
            num,
            "act",
            !t.mute,
            LIT,
            "Track on/off",
            Look::ACTIVATOR,
        );
        let label = letter.map_or(number.to_string(), |l| l.to_string());
        ui.painter()
            .text(num.center(), Align2::CENTER_CENTER, label, sans(GLYPH), ink);
        if hit {
            let _ = studio::toggle_mute(st, id);
        }
        let half = (left.width() - 6.0) / 2.0;
        let solo = Rect::from_min_size(
            pos2(left.left() + 2.0, row_y - 10.0),
            Vec2::new(
                if t.kind != Kind::Return {
                    half
                } else {
                    left.width() - 4.0
                },
                18.0,
            ),
        );
        let tip = "Solo (in place: sends to returns stay audible)";
        let (hit, ink) = button(ui, solo, "solo", t.solo, BLUE, tip, Look::MIXER);
        ui.painter()
            .text(solo.center(), Align2::CENTER_CENTER, "S", sans(BODY), ink);
        if hit {
            let _ = studio::edit_track(st, id, |t| t.solo = !t.solo);
        }
        if t.kind != Kind::Return {
            let arm =
                Rect::from_min_size(pos2(solo.right() + 2.0, solo.top()), Vec2::new(half, 18.0));
            let (hit, ink) = button(ui, arm, "arm", t.arm, RED, "Record arm", Look::MIXER);
            ui.painter().circle_filled(arm.center(), 3.5, ink);
            if hit {
                let _ = studio::toggle_arm(st, id);
            }
        }
        if split.is_some() {
            return;
        }
        let mut vol = shown_db;
        if fader(ui, right, level, &mut vol, false) {
            let _ = studio::set_param(st, id, Param::Volume, automation::volume_norm(vol));
        }
        Auto::of(t, Param::Volume).paint(ui.painter(), db_r.right_top() + Vec2::new(-3.0, 3.0));
    }
}

/// Select track `id` as a click with these modifiers does: ⇧ a range, ⌘
/// one more (or one fewer), else just it.
fn pick(ui: &egui::Ui, st: &Shared, id: u32) {
    let m = ui.input(|i| i.modifiers);
    if m.shift {
        studio::select_range(st, id);
    } else if m.command {
        studio::select_toggle(st, id);
    } else {
        studio::select(st, id);
    }
}
