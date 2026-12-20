//! The empty 3D studio room: floor, acoustic rug, diffuser back wall,
//! corner bass traps, side acoustic panels, suspended ceiling cloud, and
//! subtle empty-room beacon.

use eframe::egui::Color32;

use super::math::{Vec3, ROOM_HALF_W, ROOM_H, ROOM_Z_BACK, ROOM_Z_FRONT};
use super::render::Scene3D;
use crate::theme::{AMBER, LINE, TEAL};

const FLOOR_A: Color32 = Color32::from_rgb(16, 22, 34);
const FLOOR_B: Color32 = Color32::from_rgb(18, 25, 38);
const RUG: Color32 = Color32::from_rgb(22, 28, 43);
const WALL_BACK: Color32 = Color32::from_rgb(19, 25, 38);
const WALL_SIDE: Color32 = Color32::from_rgb(16, 21, 32);
const CEILING: Color32 = Color32::from_rgb(11, 15, 24);
const PANEL_ACOUSTIC: Color32 = Color32::from_rgb(26, 34, 52);
const SLAT_WOOD: Color32 = Color32::from_rgb(56, 44, 38);
const BASS_TRAP: Color32 = Color32::from_rgb(14, 18, 28);
const TRIM: Color32 = Color32::from_rgb(31, 40, 58);

pub fn build_room(scene: &mut Scene3D, empty: bool, time_sec: f64) {
    scene.begin_stage();
    let w = ROOM_HALF_W;
    let zb = ROOM_Z_BACK;
    let zf = ROOM_Z_FRONT;
    let h = ROOM_H;

    // 1. Tiled studio floor (split into strips so near-clipping & lighting stay smooth).
    let nx = 6usize;
    let nz = 6usize;
    let dx = (2.0 * w) / (nx as f32);
    let dz = (zf - zb) / (nz as f32);
    for ix in 0..nx {
        for iz in 0..nz {
            let x0 = -w + (ix as f32) * dx;
            let x1 = x0 + dx;
            let z0 = zb + (iz as f32) * dz;
            let z1 = z0 + dz;
            let col = if (ix + iz) % 2 == 0 { FLOOR_A } else { FLOOR_B };
            scene.add_quad(
                Vec3::new(x0, 0.0, z1),
                Vec3::new(x1, 0.0, z1),
                Vec3::new(x1, 0.0, z0),
                Vec3::new(x0, 0.0, z0),
                col,
                0.0,
                true,
            );
        }
    }

    // Subtle floor perspective grid lines.
    let grid_col = Color32::from_rgba_unmultiplied(44, 58, 84, 110);
    for ix in 1..nx {
        let x = -w + (ix as f32) * dx;
        scene.add_line(Vec3::new(x, 0.004, zb), Vec3::new(x, 0.004, zf), 1.0, grid_col);
    }
    for iz in 1..nz {
        let z = zb + (iz as f32) * dz;
        scene.add_line(Vec3::new(-w, 0.004, z), Vec3::new(w, 0.004, z), 1.0, grid_col);
    }

    // Center studio acoustic rug (sits flush just above floor).
    let rx = 3.2;
    let rzb = -2.6;
    let rzf = 2.2;
    scene.add_quad(
        Vec3::new(-rx, 0.008, rzf),
        Vec3::new(rx, 0.008, rzf),
        Vec3::new(rx, 0.008, rzb),
        Vec3::new(-rx, 0.008, rzb),
        RUG,
        0.02,
        true,
    );
    let rug_border = Color32::from_rgba_unmultiplied(70, 96, 128, 130);
    scene.add_line(Vec3::new(-rx, 0.012, rzf), Vec3::new(rx, 0.012, rzf), 1.2, rug_border);
    scene.add_line(Vec3::new(rx, 0.012, rzf), Vec3::new(rx, 0.012, rzb), 1.2, rug_border);
    scene.add_line(Vec3::new(rx, 0.012, rzb), Vec3::new(-rx, 0.012, rzb), 1.2, rug_border);
    scene.add_line(Vec3::new(-rx, 0.012, rzb), Vec3::new(-rx, 0.012, rzf), 1.2, rug_border);

    // Subtle overhead light pool on the center floor.
    let pool_a = Color32::from_rgba_unmultiplied(55, 227, 207, if empty { 22 } else { 14 });
    let pool_b = Color32::from_rgba_unmultiplied(255, 181, 71, if empty { 16 } else { 10 });
    scene.add_disc(Vec3::new(0.0, 0.011, -0.3), 2.3, 24, 0.0, 0.0, pool_a, None, 0.9);
    scene.add_disc(Vec3::new(0.0, 0.013, -0.3), 1.15, 20, 0.0, 0.0, pool_b, None, 0.9);

    // 2. Back wall (facing +Z), Left wall (facing +X), Right wall (facing -X), Ceiling (facing -Y).
    scene.add_quad(
        Vec3::new(-w, 0.0, zb),
        Vec3::new(w, 0.0, zb),
        Vec3::new(w, h, zb),
        Vec3::new(-w, h, zb),
        WALL_BACK,
        0.0,
        false,
    );
    scene.add_quad(
        Vec3::new(-w, 0.0, zf),
        Vec3::new(-w, 0.0, zb),
        Vec3::new(-w, h, zb),
        Vec3::new(-w, h, zf),
        WALL_SIDE,
        0.0,
        false,
    );
    scene.add_quad(
        Vec3::new(w, 0.0, zb),
        Vec3::new(w, 0.0, zf),
        Vec3::new(w, h, zf),
        Vec3::new(w, h, zb),
        WALL_SIDE,
        0.0,
        false,
    );
    scene.add_quad(
        Vec3::new(-w, h, zb),
        Vec3::new(w, h, zb),
        Vec3::new(w, h, zf),
        Vec3::new(-w, h, zf),
        CEILING,
        0.0,
        false,
    );

    // Corner seams & baseboard trim.
    let seam = Color32::from_rgb(38, 50, 72);
    scene.add_line(Vec3::new(-w, 0.0, zb), Vec3::new(-w, h, zb), 1.2, seam);
    scene.add_line(Vec3::new(w, 0.0, zb), Vec3::new(w, h, zb), 1.2, seam);
    scene.add_line(Vec3::new(-w, 0.0, zb), Vec3::new(w, 0.0, zb), 1.2, seam);
    scene.add_line(Vec3::new(-w, 0.0, zb), Vec3::new(-w, 0.0, zf), 1.2, seam);
    scene.add_line(Vec3::new(w, 0.0, zb), Vec3::new(w, 0.0, zf), 1.2, seam);

    // Baseboard along back and side walls.
    scene.add_box(Vec3::new(0.0, 0.08, zb + 0.03), Vec3::new(w - 0.1, 0.08, 0.03), 0.0, TRIM, None, 0.0);
    scene.add_box(Vec3::new(-w + 0.03, 0.08, 0.1), Vec3::new(0.03, 0.08, (zf - zb) * 0.49), 0.0, TRIM, None, 0.0);
    scene.add_box(Vec3::new(w - 0.03, 0.08, 0.1), Vec3::new(0.03, 0.08, (zf - zb) * 0.49), 0.0, TRIM, None, 0.0);

    // 3. Corner bass traps in the back corners.
    for sign in [-1.0_f32, 1.0_f32] {
        let cx = sign * (w - 0.34);
        let cz = zb + 0.34;
        scene.add_box(
            Vec3::new(cx, h * 0.5, cz),
            Vec3::new(0.46, h * 0.49, 0.24),
            sign * 0.785,
            BASS_TRAP,
            Some(LINE),
            0.0,
        );
    }

    // 4. Back-wall acoustic diffuser bay & warm walnut slats.
    scene.add_box(
        Vec3::new(0.0, 1.95, zb + 0.04),
        Vec3::new(3.35, 1.35, 0.04),
        0.0,
        Color32::from_rgb(12, 16, 25),
        Some(LINE),
        0.0,
    );
    let slat_count = 15;
    for i in 0..slat_count {
        let x = -3.08 + (i as f32) * (6.16 / (slat_count - 1) as f32);
        let depth = 0.045 + 0.025 * (((i * 3) % 5) as f32 / 4.0);
        scene.add_box(
            Vec3::new(x, 1.95, zb + 0.07 + depth * 0.5),
            Vec3::new(0.08, 1.26, depth * 0.5),
            0.0,
            SLAT_WOOD,
            None,
            0.04,
        );
    }

    // Subtle warm/teal studio light bar across the top of the back acoustic bay.
    let cove_teal = Color32::from_rgba_unmultiplied(TEAL.r(), TEAL.g(), TEAL.b(), 150);
    scene.add_box(
        Vec3::new(0.0, 3.36, zb + 0.09),
        Vec3::new(3.30, 0.025, 0.025),
        0.0,
        cove_teal,
        None,
        0.95,
    );

    // 5. Side wall acoustic panels (3 per wall).
    for side in [-1.0_f32, 1.0_f32] {
        let px = side * (w - 0.05);
        for k in 0..3 {
            let pz = -2.4 + (k as f32) * 2.2;
            scene.add_box(
                Vec3::new(px, 2.05, pz),
                Vec3::new(0.05, 1.05, 0.68),
                0.0,
                PANEL_ACOUSTIC,
                Some(LINE),
                0.02,
            );
        }
    }

    // 6. Suspended overhead acoustic cloud with amber studio rim.
    scene.add_box(
        Vec3::new(0.0, h - 0.24, -0.4),
        Vec3::new(2.5, 0.06, 1.7),
        0.0,
        Color32::from_rgb(17, 23, 35),
        Some(LINE),
        0.0,
    );
    // The rim is a box under the cloud without its top face: from above
    // the cloud hides it, but each face is sorted by its own depth, so the
    // rim's top painted over the cloud's.
    let cove_amber = Color32::from_rgba_unmultiplied(AMBER.r(), AMBER.g(), AMBER.b(), 110);
    let (y0, y1) = (h - 0.31 - 0.015, h - 0.31 + 0.015);
    let (x, z0, z1) = (2.2, -0.4 - 1.4, -0.4 + 1.4);
    let p = |x: f32, y: f32, z: f32| Vec3::new(x, y, z);
    for (a, b, c, d) in [
        (p(-x, y0, z1), p(x, y0, z1), p(x, y1, z1), p(-x, y1, z1)), // +Z front
        (p(x, y0, z0), p(-x, y0, z0), p(-x, y1, z0), p(x, y1, z0)), // -Z back
        (p(x, y0, z1), p(x, y0, z0), p(x, y1, z0), p(x, y1, z1)),   // +X right
        (p(-x, y0, z0), p(-x, y0, z1), p(-x, y1, z1), p(-x, y1, z0)), // -X left
        (p(-x, y0, z0), p(x, y0, z0), p(x, y0, z1), p(-x, y0, z1)), // -Y bottom
    ] {
        scene.add_quad(a, b, c, d, cove_amber, 0.85, false);
    }

    // 7. Empty-room floor beacon when no instruments/tracks are in the room.
    if empty {
        scene.begin_floor();
        let pulse = 0.5 + 0.5 * (time_sec as f32 * 0.8).sin();
        let ring_r = 0.76;
        let ring_alpha = (90.0 + 30.0 * pulse) as u8;
        let c = Color32::from_rgba_unmultiplied(TEAL.r(), TEAL.g(), TEAL.b(), ring_alpha);
        scene.add_ring(Vec3::new(0.0, 0.022, -0.3), ring_r, 32, 1.6, c);
        let inner = Color32::from_rgba_unmultiplied(TEAL.r(), TEAL.g(), TEAL.b(), 55);
        scene.add_ring(Vec3::new(0.0, 0.020, -0.3), 0.38, 24, 1.1, inner);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cloud_rim_has_no_face_up_to_paint_over_the_cloud() {
        let mut scene = Scene3D::default();
        build_room(&mut scene, false, 0.0);
        let rim = Color32::from_rgba_unmultiplied(AMBER.r(), AMBER.g(), AMBER.b(), 110);
        let faces: Vec<_> = scene.stage_faces().filter(|(_, c)| *c == rim).collect();
        assert!(!faces.is_empty(), "the rim is drawn");
        assert!(
            faces.iter().all(|(n, _)| n.y < 0.5),
            "a rim face looks up, over the cloud: {:?}",
            faces.iter().map(|(n, _)| (n.x, n.y, n.z)).collect::<Vec<_>>()
        );
    }
}
