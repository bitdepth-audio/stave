//! The studio palette and type scale: blue-black ground, flat panels,
//! neon accents, twelve text sizes.

use eframe::egui::{Color32, FontId};

pub const GROUND: Color32 = Color32::from_rgb(7, 9, 15);
pub const PANEL: Color32 = Color32::from_rgb(14, 19, 29);
pub const RAISE: Color32 = Color32::from_rgb(22, 29, 43);
pub const HOVER: Color32 = Color32::from_rgb(30, 39, 57);
pub const LINE: Color32 = Color32::from_rgb(35, 44, 62);
pub const FG: Color32 = Color32::from_rgb(223, 229, 240);
pub const DIM: Color32 = Color32::from_rgb(122, 132, 160);
pub const TEAL: Color32 = Color32::from_rgb(55, 227, 207);
pub const AMBER: Color32 = Color32::from_rgb(255, 181, 71);
pub const RED: Color32 = Color32::from_rgb(255, 77, 94);
pub const VIOLET: Color32 = Color32::from_rgb(167, 139, 250);
pub const BLUE: Color32 = Color32::from_rgb(86, 132, 255);
/// The lit track-activator / number box (Ableton's light grey).
pub const LIT: Color32 = Color32::from_rgb(168, 176, 196);
/// Return tracks.
pub const ROSE: Color32 = Color32::from_rgb(244, 114, 182);

/// The type scale, in points: every size text is drawn at. Each step keeps
/// the size its views drew before they shared a scale.
pub const MICRO: f32 = 9.0;
pub const TINY: f32 = 9.5;
pub const MARK: f32 = 10.0;
pub const SMALL: f32 = 10.5;
pub const BODY: f32 = 11.0;
pub const CONTROL: f32 = 11.5;
pub const TITLE: f32 = 12.0;
pub const NAME: f32 = 12.5;
pub const GLYPH: f32 = 13.0;
pub const VALUE: f32 = 14.0;
pub const DEVICE: f32 = 16.0;
pub const WORDMARK: f32 = 22.0;

/// The proportional face at `size`.
pub const fn sans(size: f32) -> FontId {
    FontId::proportional(size)
}

/// The fixed-width face at `size` (numbers that must not jitter).
pub const fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

/// Each kind of track's colour (header stripe, strip top, badge).
pub fn kind_color(kind: crate::session::Kind) -> Color32 {
    match kind {
        crate::session::Kind::Audio => TEAL,
        crate::session::Kind::Midi => VIOLET,
        crate::session::Kind::Return => ROSE,
        crate::session::Kind::Group => AMBER,
    }
}

/// Track colours: saturated, distinct on the dark ground (Ableton's idea,
/// Bitdepth's neon), in hue order.
pub const PALETTE: [Color32; 16] = [
    Color32::from_rgb(255, 92, 92),
    Color32::from_rgb(255, 138, 76),
    Color32::from_rgb(255, 181, 71),
    Color32::from_rgb(240, 222, 90),
    Color32::from_rgb(170, 230, 90),
    Color32::from_rgb(92, 214, 120),
    Color32::from_rgb(55, 227, 207),
    Color32::from_rgb(70, 200, 255),
    Color32::from_rgb(86, 132, 255),
    Color32::from_rgb(130, 110, 255),
    Color32::from_rgb(167, 139, 250),
    Color32::from_rgb(214, 120, 255),
    Color32::from_rgb(244, 114, 182),
    Color32::from_rgb(255, 120, 150),
    Color32::from_rgb(190, 170, 140),
    Color32::from_rgb(168, 176, 196),
];

/// A track's colour: its own, or its kind's.
pub fn track_color(t: &crate::session::Track) -> Color32 {
    t.color
        .and_then(|i| PALETTE.get(usize::from(i)).copied())
        .unwrap_or_else(|| kind_color(t.kind))
}

/// A track's colour where it sits: its own, else the nearest coloured
/// group's above it (a group's tracks wear its colour), else its kind's.
pub fn tree_color(t: &crate::session::Track, node: &crate::session::groups::Node) -> Color32 {
    node.color
        .and_then(|i| PALETTE.get(usize::from(i)).copied())
        .unwrap_or_else(|| kind_color(t.kind))
}
