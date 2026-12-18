//! Instrument & track archetype classification and procedural 3D studio models.

use eframe::egui::{Color32, Pos2, Rect};

use super::math::{CameraBasis, Vec3};
use super::render::Scene3D;
use crate::session::{Kind, Track};
use crate::theme::{AMBER, FG, LINE, RAISE, RED, ROSE, TEAL, VIOLET, track_color};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Archetype {
    SynthKeys,
    GuitarRig,
    BassRig,
    DrumKit,
    VocalMic,
    ModularFx,
    ReturnTower,
    Pedestal,
}

impl Archetype {
    pub fn label(self) -> &'static str {
        match self {
            Self::SynthKeys => "Synth / Keys",
            Self::GuitarRig => "Guitar Rig",
            Self::BassRig => "Bass Rig",
            Self::DrumKit => "Drum Kit",
            Self::VocalMic => "Vocal Mic",
            Self::ModularFx => "Pedals / Modular",
            Self::ReturnTower => "Return Bus",
            Self::Pedestal => "Empty MIDI Stand",
        }
    }

    pub fn bounds_half(self) -> Vec3 {
        match self {
            Self::SynthKeys => Vec3::new(0.68, 0.56, 0.34),
            Self::GuitarRig => Vec3::new(0.62, 0.68, 0.36),
            Self::BassRig => Vec3::new(0.46, 0.72, 0.34),
            Self::DrumKit => Vec3::new(0.82, 0.64, 0.58),
            Self::VocalMic => Vec3::new(0.34, 0.85, 0.34),
            Self::ModularFx => Vec3::new(0.56, 0.44, 0.36),
            Self::ReturnTower => Vec3::new(0.34, 0.86, 0.34),
            Self::Pedestal => Vec3::new(0.42, 0.42, 0.42),
        }
    }
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

/// Classify a track into a 3D studio object archetype from its inserts, kind, and name.
pub fn classify(track: &Track) -> Archetype {
    if track.kind == Kind::Return {
        return Archetype::ReturnTower;
    }

    let insert_names: Vec<String> = track
        .inserts
        .iter()
        .map(|i| i.name.to_ascii_lowercase())
        .collect();
    let track_name = track.name.to_ascii_lowercase();

    // 1. Inspect plugins first (most reliable signal of what instrument is actually loaded).
    for ins in &insert_names {
        if contains_any(ins, &["superior drummer", "ezdrummer", "addictive drum", "bfd", "drum", "sd3"]) {
            return Archetype::DrumKit;
        }
        if contains_any(ins, &["chime", "opal", "synth", "piano", "keys", "serum", "massive", "diva", "prophet", "kontakt"]) {
            return Archetype::SynthKeys;
        }
        if contains_any(ins, &["alnico", "halo", "anvil", "replica", "tolex", "guitar", "amp"]) {
            // Alnico can be used for bass if track name says bass.
            if contains_any(&track_name, &["bass", "sub"]) {
                return Archetype::BassRig;
            }
            return Archetype::GuitarRig;
        }
        if contains_any(ins, &["ballast", "undertow", "bass"]) {
            return Archetype::BassRig;
        }
        if contains_any(ins, &["aeolian", "dynamo", "revenant", "smear", "worldline", "heirloom", "mood", "engram", "ribbon", "saga"]) {
            return Archetype::ModularFx;
        }
    }

    // 2. Inspect track name keywords.
    if contains_any(&track_name, &["drum", "kick", "snare", "tom", "hat", "cymbal", "perc", "kit"]) {
        return Archetype::DrumKit;
    }
    if contains_any(&track_name, &["bass", "sub", "808", "reese"]) {
        return Archetype::BassRig;
    }
    if contains_any(&track_name, &["vox", "vocal", "mic", "ooh", "voice", "scream", "breath", "gang"]) {
        return Archetype::VocalMic;
    }
    if contains_any(&track_name, &["gtr", "guitar", "halo", "anvil", "alnico", "chorus oct", "heavy l", "heavy r", "clean tap", "clean arp", "lead"]) {
        return Archetype::GuitarRig;
    }
    if contains_any(&track_name, &["synth", "keys", "piano", "pad", "bell", "rhodes", "organ", "chime", "opal", "clockwork", "choir"]) {
        return Archetype::SynthKeys;
    }
    if contains_any(&track_name, &["mood", "pedal", "organism", "wash", "drone", "pour", "tails", "fracture", "ear candy", "modular"]) {
        return Archetype::ModularFx;
    }

    // 3. Fallback by track kind.
    match track.kind {
        Kind::Midi => {
            if track.inserts.is_empty() {
                Archetype::Pedestal
            } else {
                Archetype::SynthKeys
            }
        }
        Kind::Audio => Archetype::VocalMic,
        Kind::Return => Archetype::ReturnTower,
    }
}

/// Primary plugin/instrument name to display on badges.
pub fn primary_device_name(track: &Track) -> Option<&str> {
    let ins = track
        .inserts
        .iter()
        .find(|i| !i.bypass)
        .or_else(|| track.inserts.first())?;
    let name = ins
        .name
        .strip_prefix("Bitdepth ")
        .or_else(|| ins.name.strip_prefix("Bitdepth"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(ins.name.as_str());
    Some(name)
}

#[derive(Clone, Copy, Debug)]
pub struct VisualFlags {
    pub mute: bool,
    pub solo: bool,
    pub arm: bool,
}

pub struct InstrumentVisual {
    pub archetype: Archetype,
    pub hit_rect: Option<Rect>,
    pub anchor_top: Option<Pos2>,
    pub depth: f32,
}

fn dim_if(c: Color32, muted: bool) -> Color32 {
    if !muted {
        return c;
    }
    let [r, g, b, a] = c.to_array();
    Color32::from_rgba_unmultiplied(r / 2, g / 2, b / 2, (a as f32 * 0.65) as u8)
}

fn boost_glow(c: Color32, meter: f32) -> Color32 {
    let [r, g, b, a] = c.to_array();
    let k = 1.0 + meter.clamp(0.0, 1.0) * 0.55;
    Color32::from_rgba_unmultiplied(
        (f32::from(r) * k).min(255.0) as u8,
        (f32::from(g) * k).min(255.0) as u8,
        (f32::from(b) * k).min(255.0) as u8,
        a,
    )
}

/// Draw one track/instrument into `scene` at floor `(x, z)` with `scale` (for spawn pop-in)
/// and return its projected screen bounds + depth for mouse picking.
#[allow(clippy::too_many_arguments)]
pub fn draw_instrument(
    scene: &mut Scene3D,
    basis: &CameraBasis,
    track: &Track,
    arch: Archetype,
    flags: VisualFlags,
    x: f32,
    z: f32,
    scale: f32,
    meter: f32,
    active_notes: &[u8],
    stack_count: usize,
    selected: bool,
    hovered: bool,
    time_sec: f64,
) -> InstrumentVisual {
    let accent = dim_if(track_color(track), flags.mute);
    let note_boost = if active_notes.is_empty() { 0.0 } else { 0.45 };
    let glow = if flags.mute {
        0.0
    } else {
        meter.clamp(0.0, 1.0).max(note_boost)
    };
    let yaw = (-x * 0.10).clamp(-0.45, 0.45); // subtly face toward studio center
    let origin = Vec3::new(x, 0.0, z);
    let s = scale.clamp(0.05, 1.15);

    scene.begin_floor();

    // Contact shadow on floor.
    let shadow_r = arch.bounds_half().x.max(arch.bounds_half().z) * 1.15 * s;
    scene.add_disc(
        Vec3::new(x, 0.015, z),
        shadow_r,
        18,
        0.0,
        0.0,
        Color32::from_rgba_unmultiplied(3, 4, 8, 130),
        None,
        0.0,
    );

    // Floor status rings: selection, hover, solo spotlight, live meter halo.
    if glow > 0.04 {
        let mr = shadow_r * (1.05 + glow * 0.35);
        let mc = Color32::from_rgba_unmultiplied(
            accent.r(),
            accent.g(),
            accent.b(),
            (40.0 + glow * 150.0) as u8,
        );
        scene.add_ring(Vec3::new(x, 0.024, z), mr, 24, 1.6 + glow * 1.5, mc);
    }
    if selected || hovered {
        let rc = if selected {
            TEAL
        } else {
            Color32::from_rgba_unmultiplied(FG.r(), FG.g(), FG.b(), 150)
        };
        let rr = shadow_r * if selected { 1.24 } else { 1.16 };
        scene.add_ring(Vec3::new(x, 0.028, z), rr, 28, if selected { 2.2 } else { 1.4 }, rc);
    }
    if stack_count > 1 {
        let sc = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 105);
        scene.add_ring(Vec3::new(x, 0.022, z), shadow_r * 1.44, 28, 1.5, sc);
    }
    if flags.solo {
        let sc = Color32::from_rgba_unmultiplied(AMBER.r(), AMBER.g(), AMBER.b(), 34);
        scene.add_disc(Vec3::new(x, 0.020, z), shadow_r * 1.4, 24, 0.0, 0.0, sc, None, 0.9);
    }
    if flags.arm {
        let pulse = 0.5 + 0.5 * (time_sec as f32 * 4.5).sin();
        let rc = Color32::from_rgba_unmultiplied(RED.r(), RED.g(), RED.b(), (90.0 + 130.0 * pulse) as u8);
        scene.add_ring(Vec3::new(x, 0.032, z), shadow_r * 1.32, 24, 1.8, rc);
    }

    let pt = |lx: f32, ly: f32, lz: f32| -> Vec3 {
        origin.add(Vec3::new(lx * s, ly * s, lz * s).rotate_y(yaw))
    };
    let sz = |hx: f32, hy: f32, hz: f32| -> Vec3 { Vec3::new(hx * s, hy * s, hz * s) };

    let dark_metal = dim_if(Color32::from_rgb(36, 44, 60), flags.mute);
    let chassis = dim_if(Color32::from_rgb(28, 35, 50), flags.mute);
    let trim = dim_if(LINE, flags.mute);
    let bright = boost_glow(accent, glow);

    scene.begin_object(Vec3::new(x, arch.bounds_half().y * s, z));

    match arch {
        Archetype::SynthKeys => {
            // X-stand legs
            for sx in [-0.46_f32, 0.46_f32] {
                scene.add_line(pt(sx, 0.0, -0.22), pt(sx, 0.72, 0.20), 2.2, dark_metal);
                scene.add_line(pt(sx, 0.0, 0.22), pt(sx, 0.72, -0.20), 2.2, dark_metal);
            }
            scene.add_line(pt(-0.46, 0.72, 0.0), pt(0.46, 0.72, 0.0), 2.2, dark_metal);
            // Main synth body
            scene.add_box(pt(0.0, 0.78, 0.0), sz(0.64, 0.06, 0.24), yaw, chassis, Some(trim), 0.05);
            // Rear control panel / glowing OLED screen
            scene.add_box(pt(0.0, 0.85, -0.10), sz(0.60, 0.03, 0.11), yaw, dark_metal, Some(trim), 0.08);
            scene.add_box(pt(0.0, 0.885, -0.11), sz(0.16, 0.012, 0.05), yaw, bright, None, 0.5 + glow * 0.5);
            // White keybed + black sharps bar
            scene.add_box(
                pt(0.04, 0.845, 0.10),
                sz(0.50, 0.016, 0.09),
                yaw,
                dim_if(Color32::from_rgb(228, 234, 244), flags.mute),
                None,
                0.15 + glow * 0.25,
            );
            scene.add_box(pt(0.04, 0.865, 0.05), sz(0.48, 0.012, 0.045), yaw, Color32::from_rgb(12, 16, 24), None, 0.0);
            // Live lit keys for held/sequenced MIDI notes
            if !flags.mute {
                for &k in active_notes.iter().take(12) {
                    let norm = f32::from(k % 24) / 23.0;
                    let kx = -0.42 + norm * 0.92;
                    scene.add_box(pt(kx, 0.868, 0.11), sz(0.022, 0.014, 0.065), yaw, bright, None, 0.95);
                }
            }
        }
        Archetype::GuitarRig => {
            // 4x12 Cabinet
            scene.add_box(pt(-0.10, 0.44, 0.0), sz(0.38, 0.44, 0.24), yaw, chassis, Some(trim), 0.04);
            scene.add_box(pt(-0.10, 0.44, 0.245), sz(0.33, 0.38, 0.01), yaw, Color32::from_rgb(16, 20, 30), Some(trim), 0.0);
            // Dual visible speaker cones on front (piston excursion on level)
            let cone_z = 0.258 + glow * 0.032;
            let cone_col = boost_glow(dim_if(Color32::from_rgb(56, 68, 92), flags.mute), glow);
            for (cx, cy) in [(-0.22_f32, 0.29_f32), (0.02_f32, 0.29_f32), (-0.22_f32, 0.59_f32), (0.02_f32, 0.59_f32)] {
                scene.add_front_ring(pt(cx, cy, cone_z), 0.10 * s, 14, yaw, 1.3 + glow * 0.8, cone_col);
            }
            // Amp head on top + jewel LED
            scene.add_box(pt(-0.10, 1.00, 0.0), sz(0.35, 0.13, 0.20), yaw, dark_metal, Some(trim), 0.06);
            scene.add_box(pt(-0.10, 0.99, 0.205), sz(0.30, 0.045, 0.008), yaw, bright, None, 0.45 + glow * 0.55);
            scene.add_box(pt(0.18, 0.99, 0.212), sz(0.016, 0.016, 0.006), yaw, boost_glow(AMBER, glow), None, 0.65 + glow * 0.35);
            // Guitar resting on stand beside cab
            scene.add_box(pt(0.42, 0.36, 0.10), sz(0.16, 0.22, 0.035), yaw + 0.25, accent, Some(trim), 0.12 + glow * 0.2);
            scene.add_box(pt(0.42, 0.78, 0.07), sz(0.03, 0.24, 0.02), yaw + 0.25, dim_if(Color32::from_rgb(190, 165, 130), flags.mute), None, 0.05);
            scene.add_box(pt(0.42, 1.06, 0.06), sz(0.045, 0.07, 0.02), yaw + 0.25, dark_metal, None, 0.05);
        }
        Archetype::BassRig => {
            // Tall bass cab + head
            scene.add_box(pt(0.0, 0.54, 0.0), sz(0.38, 0.54, 0.26), yaw, chassis, Some(trim), 0.04);
            scene.add_box(pt(0.0, 0.54, 0.265), sz(0.33, 0.47, 0.01), yaw, Color32::from_rgb(15, 19, 28), Some(trim), 0.0);
            let cone_z = 0.278 + glow * 0.035;
            for cy in [0.34_f32, 0.74_f32] {
                scene.add_front_ring(pt(0.0, cy, cone_z), 0.15 * s, 16, yaw, 1.8 + glow * 1.1, bright);
            }
            scene.add_box(pt(0.0, 1.20, 0.0), sz(0.34, 0.12, 0.22), yaw, dark_metal, Some(trim), 0.06);
            scene.add_box(pt(0.0, 1.20, 0.225), sz(0.28, 0.04, 0.008), yaw, bright, None, 0.45 + glow * 0.55);
        }
        Archetype::DrumKit => {
            let shell = dim_if(Color32::from_rgb(42, 54, 78), flags.mute);
            let brass = dim_if(AMBER, flags.mute);
            let kick_hit = !flags.mute && (active_notes.iter().any(|&k| k == 35 || k == 36) || glow > 0.35);
            let snare_hit = !flags.mute && (active_notes.iter().any(|&k| k == 38 || k == 40) || glow > 0.45);
            let cym_hit = !flags.mute
                && (active_notes
                    .iter()
                    .any(|&k| matches!(k, 42 | 44 | 46 | 49 | 51 | 55 | 57))
                    || glow > 0.30);
            // Kick drum shell (horizontal along Z, pulses forward on kick hit)
            scene.add_barrel_z(
                pt(0.0, 0.35, if kick_hit { 0.01 } else { -0.05 }),
                0.34 * s,
                0.44 * s,
                16,
                yaw,
                shell,
                dim_if(Color32::from_rgb(210, 216, 228), flags.mute),
                Some(bright),
                if kick_hit { 0.55 } else { 0.08 + glow * 0.25 },
            );
            // Snare drum on stand (left-front)
            scene.add_line(pt(-0.44, 0.0, 0.20), pt(-0.44, 0.60, 0.20), 2.0, dark_metal);
            scene.add_cylinder(
                pt(-0.44, 0.56, 0.20),
                0.19 * s,
                0.19 * s,
                0.13 * s,
                12,
                yaw,
                if snare_hit { bright } else { accent },
                Some(FG),
                if snare_hit { 0.72 } else { 0.14 + glow * 0.35 },
            );
            // Floor tom (right)
            scene.add_cylinder(pt(0.46, 0.16, 0.05), 0.22 * s, 0.22 * s, 0.38 * s, 12, yaw, shell, Some(trim), 0.06 + glow * 0.2);
            // Cymbal stands + brass cymbals (flare + tilt on cymbal hit)
            let cym_em = if cym_hit { 0.75 } else { 0.2 + glow * 0.4 };
            let cym_col = boost_glow(brass, if cym_hit { 0.9 } else { glow });
            let cym_tilt = if cym_hit { 0.09 } else { 0.0 };
            scene.add_line(pt(-0.56, 0.0, -0.18), pt(-0.56, 1.06, -0.18), 1.6, dark_metal);
            scene.add_disc(pt(-0.56, 1.08, -0.18), 0.28 * s, 16, 0.22 + cym_tilt, yaw, cym_col, Some(brass), cym_em);
            scene.add_line(pt(0.56, 0.0, -0.20), pt(0.56, 1.14, -0.20), 1.6, dark_metal);
            scene.add_disc(pt(0.56, 1.16, -0.20), 0.32 * s, 16, 0.20 + cym_tilt, yaw, cym_col, Some(brass), cym_em);
        }
        Archetype::VocalMic => {
            // Tripod / round base + tall stand + boom arm + condenser capsule + pop shield
            scene.add_cylinder(pt(0.0, 0.0, 0.0), 0.22 * s, 0.16 * s, 0.04 * s, 14, yaw, dark_metal, Some(trim), 0.02);
            scene.add_line(pt(0.0, 0.04, 0.0), pt(0.0, 1.32, 0.0), 2.4, dark_metal);
            scene.add_line(pt(0.0, 1.28, -0.16), pt(0.0, 1.44, 0.16), 2.0, dark_metal);
            scene.add_cylinder(pt(0.0, 1.32, 0.14), 0.045 * s, 0.045 * s, 0.16 * s, 10, yaw, bright, Some(FG), 0.25 + glow * 0.55);
            scene.add_disc(pt(0.0, 1.40, 0.24), 0.11 * s, 14, 1.35, yaw, Color32::from_rgba_unmultiplied(35, 45, 65, 190), Some(bright), 0.1);
        }
        Archetype::ModularFx => {
            // Slanted desk / pedalboard stand + glowing pedal units
            scene.add_box(pt(0.0, 0.34, 0.0), sz(0.46, 0.34, 0.26), yaw, Color32::from_rgb(20, 26, 38), Some(trim), 0.03);
            scene.add_box(pt(0.0, 0.72, 0.0), sz(0.50, 0.05, 0.30), yaw, dark_metal, Some(trim), 0.06);
            // Three colorful glowing pedal / modular blocks on top
            for (i, px) in [-0.26_f32, 0.0_f32, 0.26_f32].into_iter().enumerate() {
                let pc = match i {
                    0 => accent,
                    1 => boost_glow(VIOLET, glow),
                    _ => boost_glow(AMBER, glow),
                };
                scene.add_box(pt(px, 0.80, 0.02), sz(0.11, 0.035, 0.14), yaw, dim_if(pc, flags.mute), Some(FG), 0.32 + glow * 0.5);
            }
        }
        Archetype::ReturnTower => {
            // Tall monolithic studio reverb/bus resonator column
            let col = dim_if(ROSE, flags.mute);
            scene.add_cylinder(pt(0.0, 0.0, 0.0), 0.28 * s, 0.24 * s, 1.48 * s, 10, yaw, chassis, Some(col), 0.08);
            for h in [0.38_f32, 0.76_f32, 1.14_f32, 1.46_f32] {
                scene.add_ring(pt(0.0, h, 0.0), 0.27 * s, 14, 1.8, boost_glow(col, glow));
            }
        }
        Archetype::Pedestal => {
            // Empty MIDI track waiting for an instrument
            let pc = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 150);
            scene.add_cylinder(pt(0.0, 0.0, 0.0), 0.26 * s, 0.20 * s, 0.62 * s, 12, yaw, RAISE, Some(pc), 0.1);
            scene.add_ring(pt(0.0, 0.64, 0.0), 0.24 * s, 16, 1.8, pc);
        }
    }

    // Compute projected 2D hit box & anchor top.
    let b = arch.bounds_half().scale(s);
    let center = Vec3::new(x, b.y, z);
    let corners = [
        Vec3::new(-b.x, -b.y, -b.z),
        Vec3::new(b.x, -b.y, -b.z),
        Vec3::new(b.x, b.y, -b.z),
        Vec3::new(-b.x, b.y, -b.z),
        Vec3::new(-b.x, -b.y, b.z),
        Vec3::new(b.x, -b.y, b.z),
        Vec3::new(b.x, b.y, b.z),
        Vec3::new(-b.x, b.y, b.z),
    ];
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut any_proj = false;
    for c in corners {
        if let Some((sp, _)) = basis.project(center.add(c.rotate_y(yaw))) {
            any_proj = true;
            min_x = min_x.min(sp.x);
            min_y = min_y.min(sp.y);
            max_x = max_x.max(sp.x);
            max_y = max_y.max(sp.y);
        }
    }
    let depth = basis.project(center).map_or(999.0, |(_, d)| d);
    let hit_rect = any_proj.then(|| {
        Rect::from_min_max(Pos2::new(min_x, min_y), Pos2::new(max_x, max_y)).expand(6.0)
    });
    let anchor_top = basis
        .project(Vec3::new(x, b.y * 2.0 + 0.14, z))
        .map(|(p, _)| p);

    InstrumentVisual {
        archetype: arch,
        hit_rect,
        anchor_top,
        depth,
    }
}

/// Draw a glowing floor placement target ring when dragging a plugin/sample into the room.
pub fn draw_floor_target(scene: &mut Scene3D, x: f32, z: f32, time_sec: f64) {
    scene.begin_floor();
    let pulse = 0.5 + 0.5 * (time_sec as f32 * 5.0).sin();
    let r = 0.55 + 0.08 * pulse;
    let c = Color32::from_rgba_unmultiplied(TEAL.r(), TEAL.g(), TEAL.b(), (130.0 + 95.0 * pulse) as u8);
    scene.add_ring(Vec3::new(x, 0.025, z), r, 24, 2.0, c);
    scene.add_disc(
        Vec3::new(x, 0.020, z),
        r * 0.85,
        24,
        0.0,
        0.0,
        Color32::from_rgba_unmultiplied(TEAL.r(), TEAL.g(), TEAL.b(), 36),
        None,
        0.8,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Insert, Track};

    fn make_track(id: u32, kind: Kind, name: &str, inserts: &[&str]) -> Track {
        let mut t = Track::new(id, kind, name.into());
        t.inserts = inserts
            .iter()
            .enumerate()
            .map(|(i, n)| Insert {
                uid: (i + 1) as u32,
                plugin: format!("id-{i}"),
                stereo_outputs: 1,
                name: (*n).into(),
                vendor: String::new(),
                bypass: false,
                state: Default::default(),
                values: Default::default(),
                mpe_bend: crate::session::MPE_BEND,
            })
            .collect();
        t
    }

    #[test]
    fn classifies_plugins_and_track_kinds_accurately() {
        assert_eq!(classify(&make_track(1, Kind::Midi, "MIDI 1", &[])), Archetype::Pedestal);
        assert_eq!(classify(&make_track(2, Kind::Midi, "MIDI 1", &["Bitdepth Chime"])), Archetype::SynthKeys);
        assert_eq!(classify(&make_track(3, Kind::Midi, "MIDI 2", &["Bitdepth Opal"])), Archetype::SynthKeys);
        assert_eq!(classify(&make_track(4, Kind::Midi, "MIDI 3", &["Bitdepth Alnico"])), Archetype::GuitarRig);
        assert_eq!(classify(&make_track(5, Kind::Midi, "Sub Bass", &["Bitdepth Alnico"])), Archetype::BassRig);
        assert_eq!(classify(&make_track(6, Kind::Midi, "Drums", &["Superior Drummer 3"])), Archetype::DrumKit);
        assert_eq!(classify(&make_track(7, Kind::Audio, "Lead Vox", &[])), Archetype::VocalMic);
        assert_eq!(classify(&make_track(8, Kind::Audio, "Chase Bliss Mood", &[])), Archetype::ModularFx);
        assert_eq!(classify(&make_track(9, Kind::Return, "Hall Verb", &["Vault"])), Archetype::ReturnTower);
    }
}
