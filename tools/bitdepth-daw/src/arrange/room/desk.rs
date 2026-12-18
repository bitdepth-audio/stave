//! 3D Studio Mix Desk in the foreground of the room: walnut-cheeked motorized
//! fader console, twin studio monitor speakers, and an angled ultrawide display
//! showing a live mini Bloom Session UI (timeline clips + playhead + mixer).

use std::collections::HashMap;

use eframe::egui::{Color32, Pos2, Rect};

use super::math::{CameraBasis, Vec3};
use super::render::Scene3D;
use crate::studio::Snapshot;
use crate::theme::{AMBER, LINE, RED, ROSE, TEAL, track_color};

pub const DESK_Z: f32 = 3.65;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeskPart {
    Screen,
    Faders,
}

#[derive(Default, Clone, Copy, Debug)]
pub struct DeskVisual {
    pub screen_rect: Option<Rect>,
    pub faders_rect: Option<Rect>,
    pub bounds_rect: Option<Rect>,
    pub anchor_top: Option<Pos2>,
    pub depth: f32,
}

fn project_bounds(basis: &CameraBasis, points: &[Vec3]) -> Option<Rect> {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut any = false;
    for &p in points {
        if let Some((sp, _)) = basis.project(p) {
            any = true;
            min_x = min_x.min(sp.x);
            min_y = min_y.min(sp.y);
            max_x = max_x.max(sp.x);
            max_y = max_y.max(sp.y);
        }
    }
    any.then(|| Rect::from_min_max(Pos2::new(min_x, min_y), Pos2::new(max_x, max_y)).expand(4.0))
}

fn screen_pt(u: f32, v: f32, depth_off: f32) -> Vec3 {
    let half_w = 0.86;
    Vec3::new(
        u * half_w,
        0.88 + v * 0.44 + depth_off * 0.33,
        3.45 - v * 0.15 + depth_off * 0.94,
    )
}

fn fader_pt(u: f32, v: f32, lift: f32) -> Vec3 {
    let half_w = 1.04;
    Vec3::new(
        u * half_w,
        0.73 + v * 0.11 + lift * 0.96,
        3.90 - v * 0.40 + lift * 0.27,
    )
}

fn visible_window(s: &Snapshot, count: usize) -> usize {
    if s.tracks.len() <= count {
        return 0;
    }
    let Some(sel_id) = s.selected else {
        return 0;
    };
    let Some(sel_idx) = s.tracks.iter().position(|t| t.id == sel_id) else {
        return 0;
    };
    let max_start = s.tracks.len().saturating_sub(count);
    sel_idx.saturating_sub(count / 2).min(max_start)
}

/// Draw the 3D Mix Desk in the foreground studio sweet spot and return its projected hitboxes.
pub fn draw_mix_desk(
    scene: &mut Scene3D,
    basis: &CameraBasis,
    s: &Snapshot,
    meters: &HashMap<u32, f32>,
    hovered: Option<DeskPart>,
    time_sec: f64,
) -> DeskVisual {
    let max_meter = meters.values().copied().fold(0.0_f32, f32::max).clamp(0.0, 1.0);

    // 1. Floor contact shadow under desk.
    scene.begin_floor();
    scene.add_quad(
        Vec3::new(-1.42, 0.014, DESK_Z + 0.34),
        Vec3::new(1.42, 0.014, DESK_Z + 0.34),
        Vec3::new(1.42, 0.014, DESK_Z - 0.34),
        Vec3::new(-1.42, 0.014, DESK_Z - 0.34),
        Color32::from_rgba_unmultiplied(3, 4, 8, 145),
        0.0,
        true,
    );

    // 2. 3D Console Body + Motorized Faders + Nearfield Monitors + Live Bloom Session Screen.
    scene.begin_object(Vec3::new(0.0, 0.58, DESK_Z));

    let metal = Color32::from_rgb(26, 33, 46);
    let chassis = Color32::from_rgb(20, 25, 36);
    let walnut = Color32::from_rgb(64, 48, 39);
    let dark_trim = Color32::from_rgb(38, 48, 68);
    let screen_edge = if hovered == Some(DeskPart::Screen) { TEAL } else { LINE };
    let faders_edge = if hovered == Some(DeskPart::Faders) { TEAL } else { LINE };

    // Legs & crossbeam
    for sx in [-1.24_f32, 1.24_f32] {
        scene.add_box(Vec3::new(sx, 0.34, DESK_Z + 0.16), Vec3::new(0.04, 0.34, 0.04), 0.0, metal, Some(dark_trim), 0.02);
        scene.add_box(Vec3::new(sx, 0.34, DESK_Z - 0.18), Vec3::new(0.04, 0.34, 0.04), 0.0, metal, Some(dark_trim), 0.02);
        scene.add_box(Vec3::new(sx, 0.03, DESK_Z - 0.01), Vec3::new(0.05, 0.03, 0.25), 0.0, metal, None, 0.0);
    }
    // Lower desk chassis & walnut studio cheeks
    scene.add_box(Vec3::new(0.0, 0.70, DESK_Z - 0.02), Vec3::new(1.26, 0.06, 0.34), 0.0, chassis, Some(dark_trim), 0.04);
    scene.add_box(Vec3::new(-1.29, 0.75, DESK_Z - 0.02), Vec3::new(0.04, 0.11, 0.36), 0.0, walnut, Some(dark_trim), 0.06);
    scene.add_box(Vec3::new(1.29, 0.75, DESK_Z - 0.02), Vec3::new(0.04, 0.11, 0.36), 0.0, walnut, Some(dark_trim), 0.06);
    // Padded front wrist bolster + rear meter bridge shelf
    scene.add_box(Vec3::new(0.0, 0.72, DESK_Z + 0.30), Vec3::new(1.22, 0.03, 0.045), 0.0, Color32::from_rgb(16, 20, 30), Some(dark_trim), 0.02);
    scene.add_box(Vec3::new(0.0, 0.85, DESK_Z - 0.24), Vec3::new(1.30, 0.04, 0.12), 0.0, chassis, Some(dark_trim), 0.04);

    // Twin nearfield monitor speakers on the left/right console wings
    for side in [-1.0_f32, 1.0_f32] {
        let sx = side * 1.16;
        let sy = 1.04;
        let sz = DESK_Z - 0.22;
        let syaw = -side * 0.26;
        let spt = |lx: f32, ly: f32, lz: f32| Vec3::new(sx, sy, sz).add(Vec3::new(lx, ly, lz).rotate_y(syaw));
        scene.add_box(Vec3::new(sx, sy, sz), Vec3::new(0.13, 0.18, 0.12), syaw, Color32::from_rgb(18, 22, 32), Some(LINE), 0.03);
        let cone_col = if max_meter > 0.04 { TEAL } else { Color32::from_rgb(58, 72, 96) };
        scene.add_front_ring(spt(0.0, -0.045, 0.125), 0.065, 14, syaw, 1.4 + max_meter * 0.8, cone_col);
        scene.add_front_ring(spt(0.0, 0.085, 0.125), 0.028, 10, syaw, 1.2, AMBER);
    }

    // 3. Slanted Motorized Fader Surface (tracks + master)
    scene.add_quad(
        fader_pt(-1.0, 0.0, 0.0),
        fader_pt(1.0, 0.0, 0.0),
        fader_pt(1.0, 1.0, 0.0),
        fader_pt(-1.0, 1.0, 0.0),
        Color32::from_rgb(14, 18, 28),
        0.04,
        false,
    );
    if hovered == Some(DeskPart::Faders) {
        let p = [
            fader_pt(-1.0, 0.0, 0.004),
            fader_pt(1.0, 0.0, 0.004),
            fader_pt(1.0, 1.0, 0.004),
            fader_pt(-1.0, 1.0, 0.004),
        ];
        for i in 0..4 {
            scene.add_line(p[i], p[(i + 1) % 4], 1.6, faders_edge);
        }
    }

    let fader_slots = 16usize;
    let f_start = visible_window(s, fader_slots);
    for slot in 0..fader_slots {
        let u_c = -0.92 + (slot as f32) * (1.68 / (fader_slots - 1) as f32);
        let track = s.tracks.get(f_start + slot);
        // Vertical fader rail
        scene.add_line(fader_pt(u_c, 0.14, 0.005), fader_pt(u_c, 0.84, 0.005), 1.2, dark_trim);
        if let Some(t) = track {
            let norm = ((t.volume_db + 70.0) / 76.0).clamp(0.0, 1.0);
            let fv = 0.16 + norm * 0.64;
            let col = if t.mute { Color32::from_rgb(50, 58, 74) } else { track_color(t) };
            let cap_col = if s.selected == Some(t.id) { TEAL } else { Color32::from_rgb(188, 198, 214) };
            // Top channel strip status LED
            let led_col = if t.arm {
                RED
            } else if t.solo {
                AMBER
            } else {
                col
            };
            scene.add_quad(
                fader_pt(u_c - 0.025, 0.88, 0.005),
                fader_pt(u_c + 0.025, 0.88, 0.005),
                fader_pt(u_c + 0.025, 0.94, 0.005),
                fader_pt(u_c - 0.025, 0.94, 0.005),
                led_col,
                if t.mute { 0.05 } else { 0.65 },
                false,
            );
            // Motorized fader cap
            scene.add_quad(
                fader_pt(u_c - 0.032, fv - 0.035, 0.010),
                fader_pt(u_c + 0.032, fv - 0.035, 0.010),
                fader_pt(u_c + 0.032, fv + 0.035, 0.010),
                fader_pt(u_c - 0.032, fv + 0.035, 0.010),
                cap_col,
                if s.selected == Some(t.id) { 0.8 } else { 0.2 },
                false,
            );
            // Live meter beside fader
            let lv = meters.get(&t.id).copied().unwrap_or(0.0).clamp(0.0, 1.0);
            if lv > 0.02 && !t.mute {
                let mv = 0.14 + lv * 0.70;
                scene.add_line(fader_pt(u_c + 0.038, 0.14, 0.006), fader_pt(u_c + 0.038, mv, 0.006), 1.8, col);
            }
        }
    }
    // Master fader on far right
    let m_norm = ((s.main_db + 70.0) / 76.0).clamp(0.0, 1.0);
    let m_fv = 0.16 + m_norm * 0.64;
    scene.add_line(fader_pt(0.90, 0.14, 0.005), fader_pt(0.90, 0.84, 0.005), 1.4, LINE);
    scene.add_quad(
        fader_pt(0.86, m_fv - 0.038, 0.010),
        fader_pt(0.94, m_fv - 0.038, 0.010),
        fader_pt(0.94, m_fv + 0.038, 0.010),
        fader_pt(0.86, m_fv + 0.038, 0.010),
        AMBER,
        0.55,
        false,
    );

    // 4. Angled Ultrawide Display running Mini Bloom Session UI (Timeline + Mixer)
    scene.add_quad(
        screen_pt(-1.02, -0.02, -0.01),
        screen_pt(1.02, -0.02, -0.01),
        screen_pt(1.02, 1.02, -0.01),
        screen_pt(-1.02, 1.02, -0.01),
        Color32::from_rgb(10, 13, 20),
        0.04,
        false,
    );
    // Screen glow canvas
    scene.add_quad(
        screen_pt(-0.99, 0.01, 0.0),
        screen_pt(0.99, 0.01, 0.0),
        screen_pt(0.99, 0.99, 0.0),
        screen_pt(-0.99, 0.99, 0.0),
        Color32::from_rgb(13, 18, 28),
        0.18,
        false,
    );
    // Bezel frame outline
    let bez = [
        screen_pt(-1.01, -0.01, 0.004),
        screen_pt(1.01, -0.01, 0.004),
        screen_pt(1.01, 1.01, 0.004),
        screen_pt(-1.01, 1.01, 0.004),
    ];
    for i in 0..4 {
        scene.add_line(bez[i], bez[(i + 1) % 4], if hovered == Some(DeskPart::Screen) { 2.0 } else { 1.2 }, screen_edge);
    }

    // Mini Top Transport Bar (v: 0.90..0.98)
    scene.add_quad(
        screen_pt(-0.98, 0.90, 0.003),
        screen_pt(0.98, 0.90, 0.003),
        screen_pt(0.98, 0.98, 0.003),
        screen_pt(-0.98, 0.98, 0.003),
        Color32::from_rgb(20, 27, 40),
        0.25,
        false,
    );
    let play_col = if s.activity.is_playing() { TEAL } else { Color32::from_rgb(65, 84, 110) };
    scene.add_quad(
        screen_pt(-0.10, 0.92, 0.006),
        screen_pt(0.02, 0.92, 0.006),
        screen_pt(0.02, 0.96, 0.006),
        screen_pt(-0.10, 0.96, 0.006),
        play_col,
        if s.activity.is_playing() { 0.95 } else { 0.2 },
        false,
    );
    let rec_col = if s.activity.is_recording() { RED } else { Color32::from_rgb(76, 44, 52) };
    scene.add_quad(
        screen_pt(0.05, 0.92, 0.006),
        screen_pt(0.14, 0.92, 0.006),
        screen_pt(0.14, 0.96, 0.006),
        screen_pt(0.05, 0.96, 0.006),
        rec_col,
        if s.activity.is_recording() { 0.95 } else { 0.15 },
        false,
    );

    // Upper Half: Mini Arrangement Timeline (v: 0.46..0.88)
    let lane_rows = 6usize;
    let t_start = visible_window(s, lane_rows);
    let tempo = s.transport.tempo.max(20.0);
    let longest_beat = s
        .tracks
        .iter()
        .skip(t_start)
        .take(lane_rows)
        .flat_map(|t| t.clips.iter())
        .map(|c| c.end(tempo))
        .fold(32.0_f64, f64::max)
        .max(s.beat + 8.0);

    for row in 0..lane_rows {
        let v_top = 0.88 - (row as f32) * (0.42 / lane_rows as f32);
        let v_bot = v_top - (0.42 / lane_rows as f32) + 0.006;
        let Some(t) = s.tracks.get(t_start + row) else {
            continue;
        };
        let t_col = if t.mute { Color32::from_rgb(45, 52, 68) } else { track_color(t) };
        let sel = s.selected == Some(t.id);
        // Header pill
        scene.add_quad(
            screen_pt(-0.97, v_bot, 0.004),
            screen_pt(-0.78, v_bot, 0.004),
            screen_pt(-0.78, v_top, 0.004),
            screen_pt(-0.97, v_top, 0.004),
            if sel { TEAL } else { t_col },
            if sel { 0.85 } else { 0.45 },
            false,
        );
        // Clips inside lane
        for c in t.clips.iter().take(16) {
            let u0 = -0.75 + ((c.start / longest_beat) as f32).clamp(0.0, 1.0) * 1.70;
            let u1 = -0.75 + (((c.start + c.length) / longest_beat) as f32).clamp(0.0, 1.0) * 1.70;
            if u1 - u0 < 0.012 {
                continue;
            }
            scene.add_quad(
                screen_pt(u0, v_bot + 0.004, 0.005),
                screen_pt(u1, v_bot + 0.004, 0.005),
                screen_pt(u1, v_top - 0.004, 0.005),
                screen_pt(u0, v_top - 0.004, 0.005),
                t_col,
                0.55,
                false,
            );
        }
    }
    // Live Playhead line across Timeline
    let ph_u = -0.75 + ((s.beat / longest_beat) as f32).clamp(0.0, 1.0) * 1.70;
    let ph_col = if s.activity.is_playing() {
        TEAL
    } else {
        let pulse = 0.65 + 0.35 * (time_sec as f32 * 2.0).sin();
        Color32::from_rgba_unmultiplied(TEAL.r(), TEAL.g(), TEAL.b(), (180.0 * pulse) as u8)
    };
    scene.add_line(screen_pt(ph_u, 0.46, 0.009), screen_pt(ph_u, 0.89, 0.009), 1.6, ph_col);

    // Lower Half Divider & Mini Bloom Mixer Dock (v: 0.03..0.44)
    scene.add_line(screen_pt(-0.98, 0.45, 0.006), screen_pt(0.98, 0.45, 0.006), 1.2, LINE);
    let mix_cols = 12usize;
    let m_start = visible_window(s, mix_cols);
    for col_i in 0..mix_cols {
        let u0 = -0.96 + (col_i as f32) * (1.76 / mix_cols as f32);
        let u1 = u0 + (1.76 / mix_cols as f32) - 0.015;
        let Some(t) = s.tracks.get(m_start + col_i) else {
            continue;
        };
        let sel = s.selected == Some(t.id);
        let col = if t.mute { Color32::from_rgb(44, 52, 66) } else { track_color(t) };
        scene.add_quad(
            screen_pt(u0, 0.04, 0.003),
            screen_pt(u1, 0.04, 0.003),
            screen_pt(u1, 0.42, 0.003),
            screen_pt(u0, 0.42, 0.003),
            if sel { Color32::from_rgb(28, 44, 58) } else { Color32::from_rgb(19, 25, 36) },
            0.25,
            false,
        );
        // Header stripe
        scene.add_quad(
            screen_pt(u0, 0.39, 0.006),
            screen_pt(u1, 0.39, 0.006),
            screen_pt(u1, 0.42, 0.006),
            screen_pt(u0, 0.42, 0.006),
            if sel { TEAL } else { col },
            0.85,
            false,
        );
        // Mini fader + meter bar
        let f_norm = ((t.volume_db + 70.0) / 76.0).clamp(0.0, 1.0);
        let fv = 0.06 + f_norm * 0.28;
        let uc = 0.5 * (u0 + u1);
        scene.add_line(screen_pt(uc - 0.02, 0.06, 0.007), screen_pt(uc - 0.02, 0.36, 0.007), 1.0, dark_trim);
        scene.add_quad(
            screen_pt(uc - 0.04, fv - 0.015, 0.009),
            screen_pt(uc, fv - 0.015, 0.009),
            screen_pt(uc, fv + 0.015, 0.009),
            screen_pt(uc - 0.04, fv + 0.015, 0.009),
            Color32::from_rgb(210, 220, 234),
            0.4,
            false,
        );
        let lv = meters.get(&t.id).copied().unwrap_or(0.0).clamp(0.0, 1.0);
        if lv > 0.02 && !t.mute {
            let mv = 0.06 + lv * 0.30;
            scene.add_line(screen_pt(uc + 0.025, 0.06, 0.008), screen_pt(uc + 0.025, mv, 0.008), 1.6, col);
        }
    }
    // Right-most Master Meter column on screen
    let master_col = if s.tracks.is_empty() { ROSE } else { AMBER };
    scene.add_quad(
        screen_pt(0.84, 0.04, 0.004),
        screen_pt(0.96, 0.04, 0.004),
        screen_pt(0.96, 0.42, 0.004),
        screen_pt(0.84, 0.42, 0.004),
        Color32::from_rgb(22, 28, 40),
        0.25,
        false,
    );
    scene.add_quad(
        screen_pt(0.86, 0.06, 0.007),
        screen_pt(0.94, 0.06, 0.007),
        screen_pt(0.94, 0.06 + m_norm * 0.32, 0.007),
        screen_pt(0.86, 0.06 + m_norm * 0.32, 0.007),
        master_col,
        0.75,
        false,
    );

    // 5. Project interactive screen, fader surface, and full console bounds.
    let screen_pts = [
        screen_pt(-1.02, -0.02, 0.01),
        screen_pt(1.02, -0.02, 0.01),
        screen_pt(1.02, 1.02, 0.01),
        screen_pt(-1.02, 1.02, 0.01),
    ];
    let faders_pts = [
        fader_pt(-1.04, 0.0, 0.01),
        fader_pt(1.04, 0.0, 0.01),
        fader_pt(1.04, 1.0, 0.01),
        fader_pt(-1.04, 1.0, 0.01),
    ];
    let all_pts = [
        screen_pts[0],
        screen_pts[1],
        screen_pts[2],
        screen_pts[3],
        faders_pts[0],
        faders_pts[1],
        faders_pts[2],
        faders_pts[3],
    ];
    let screen_rect = project_bounds(basis, &screen_pts);
    let faders_rect = project_bounds(basis, &faders_pts);
    let bounds_rect = project_bounds(basis, &all_pts);
    let anchor_top = basis.project(screen_pt(0.0, 1.08, 0.01)).map(|(p, _)| p);
    let depth = basis.project(Vec3::new(0.0, 0.80, DESK_Z)).map_or(999.0, |(_, d)| d);

    DeskVisual {
        screen_rect,
        faders_rect,
        bounds_rect,
        anchor_top,
        depth,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arrange::room::math::Camera;
    use crate::session::{Clip, Kind, Track};
    use crate::studio::{snapshot, test_shared};
    use eframe::egui::Vec2;

    #[test]
    fn mix_desk_projects_screen_and_fader_hitboxes_and_reflects_session_tracks() {
        let mut t1 = Track::new(1, Kind::Midi, "Keys".into());
        t1.clips.push(Clip {
            id: 5,
            name: "Part".into(),
            file: String::new(),
            start: 2.0,
            offset: 0.0,
            length: 4.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        });
        let t2 = Track::new(2, Kind::Audio, "Vox".into());
        let st = test_shared(vec![t1, t2]);
        let s = snapshot(&st);
        let mut scene = Scene3D::default();
        let cam = Camera::default();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0));
        let basis = cam.basis(rect);
        let mut meters = HashMap::new();
        meters.insert(1, 0.6);

        let vis = draw_mix_desk(&mut scene, &basis, &s, &meters, Some(DeskPart::Screen), 1.0);
        assert!(vis.screen_rect.is_some());
        assert!(vis.faders_rect.is_some());
        assert!(vis.bounds_rect.is_some());
        assert!(rect.intersects(vis.screen_rect.unwrap()));
        assert!(rect.intersects(vis.faders_rect.unwrap()));
    }
}
