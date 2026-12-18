//! 3D vector math, orbit studio camera, raycasting onto the studio floor,
//! and mixer-to-room coordinate mapping.

use eframe::egui::{Pos2, Rect};

/// Room interior bounds (meters).
pub const ROOM_HALF_W: f32 = 5.4;
pub const ROOM_Z_BACK: f32 = -4.4;
pub const ROOM_Z_FRONT: f32 = 4.6;
pub const ROOM_H: f32 = 4.5;

/// Floor bounds where instruments can sit.
pub const FLOOR_X_LIMIT: f32 = 4.3;
pub const FLOOR_Z_MIN: f32 = -3.4;
pub const FLOOR_Z_MAX: f32 = 3.1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0, z: 0.0 };

    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }

    #[allow(clippy::should_implement_trait)]
    pub fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }

    pub fn scale(self, s: f32) -> Self {
        Self::new(self.x * s, self.y * s, self.z * s)
    }

    pub fn dot(self, o: Self) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    pub fn cross(self, o: Self) -> Self {
        Self::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }

    pub fn len_sq(self) -> f32 {
        self.dot(self)
    }

    pub fn len(self) -> f32 {
        self.len_sq().sqrt()
    }

    pub fn norm(self) -> Self {
        let l = self.len();
        if l > 1e-6 {
            self.scale(1.0 / l)
        } else {
            Self::new(0.0, 0.0, 1.0)
        }
    }

    pub fn lerp(self, o: Self, t: f32) -> Self {
        Self::new(
            self.x + (o.x - self.x) * t,
            self.y + (o.y - self.y) * t,
            self.z + (o.z - self.z) * t,
        )
    }

    pub fn rotate_y(self, angle: f32) -> Self {
        let (s, c) = angle.sin_cos();
        Self::new(self.x * c + self.z * s, self.y, -self.x * s + self.z * c)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CameraBasis {
    pub eye: Vec3,
    pub forward: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    pub focal_px: f32,
    pub center: Pos2,
}

#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub target: Vec3,
    pub reset_goal: Option<(f32, f32, f32, Vec3)>,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            yaw: 0.16,
            pitch: 0.34,
            distance: 10.6,
            target: Vec3::new(0.0, 0.95, -0.45),
            reset_goal: None,
        }
    }
}

impl Camera {
    pub fn reset(&mut self) {
        let def = Self::default();
        self.reset_goal = Some((def.yaw, def.pitch, def.distance, def.target));
    }

    pub fn focus_on(&mut self, target: Vec3, distance: f32) {
        self.reset_goal = Some((
            self.yaw.clamp(-0.6, 0.6),
            0.36,
            distance.clamp(5.2, 14.0),
            target,
        ));
    }

    /// Advance smooth camera reset interpolation; returns true while still moving.
    pub fn tick(&mut self, dt: f32) -> bool {
        let Some((gy, gp, gd, gt)) = self.reset_goal else {
            return false;
        };
        let t = (dt * 10.0).clamp(0.0, 1.0);
        self.yaw += (gy - self.yaw) * t;
        self.pitch += (gp - self.pitch) * t;
        self.distance += (gd - self.distance) * t;
        self.target = self.target.lerp(gt, t);
        let done = (self.yaw - gy).abs() < 0.002
            && (self.pitch - gp).abs() < 0.002
            && (self.distance - gd).abs() < 0.01
            && self.target.sub(gt).len() < 0.01;
        if done {
            self.yaw = gy;
            self.pitch = gp;
            self.distance = gd;
            self.target = gt;
            self.reset_goal = None;
            false
        } else {
            true
        }
    }

    pub fn basis(&self, rect: Rect) -> CameraBasis {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        let offset = Vec3::new(self.distance * cp * sy, self.distance * sp, self.distance * cp * cy);
        let eye = self.target.add(offset);
        let forward = self.target.sub(eye).norm();
        let right = forward.cross(Vec3::new(0.0, 1.0, 0.0)).norm();
        let up = right.cross(forward).norm();
        // ~45 deg vertical FOV, clamped nicely for wide/narrow panels.
        let fov_tan = (0.78_f32 * 0.5).tan();
        let focal_px = (rect.height().max(220.0) * 0.5) / fov_tan;
        CameraBasis {
            eye,
            forward,
            right,
            up,
            focal_px,
            center: rect.center(),
        }
    }

    pub fn project(&self, p: Vec3, rect: Rect) -> Option<(Pos2, f32)> {
        self.basis(rect).project(p)
    }

    pub fn ray_to_floor(&self, screen: Pos2, rect: Rect, floor_y: f32) -> Option<Vec3> {
        self.basis(rect).ray_to_floor(screen, floor_y)
    }
}

impl CameraBasis {
    pub fn project(&self, p: Vec3) -> Option<(Pos2, f32)> {
        let d = p.sub(self.eye);
        let vz = d.dot(self.forward);
        if vz < 0.25 {
            return None;
        }
        let vx = d.dot(self.right);
        let vy = d.dot(self.up);
        let sx = self.center.x + (vx / vz) * self.focal_px;
        let sy = self.center.y - (vy / vz) * self.focal_px;
        Some((Pos2::new(sx, sy), vz))
    }

    pub fn ray_to_floor(&self, screen: Pos2, floor_y: f32) -> Option<Vec3> {
        let nx = (screen.x - self.center.x) / self.focal_px;
        let ny = -(screen.y - self.center.y) / self.focal_px;
        let dir = self
            .forward
            .add(self.right.scale(nx))
            .add(self.up.scale(ny))
            .norm();
        if dir.y.abs() < 1e-4 {
            return None;
        }
        let t = (floor_y - self.eye.y) / dir.y;
        if t <= 0.25 {
            return None;
        }
        Some(self.eye.add(dir.scale(t)))
    }
}

pub fn pan_to_x(pan: f32) -> f32 {
    pan.clamp(-1.0, 1.0) * 3.8
}

pub fn x_to_pan(x: f32) -> f32 {
    (x / 3.8).clamp(-1.0, 1.0)
}

pub fn volume_to_z(volume_db: f32) -> f32 {
    // +6 dB -> +2.1 m (front), 0 dB -> +0.8 m, -36 dB -> -2.8 m (back)
    let norm = ((volume_db + 36.0) / 42.0).clamp(0.0, 1.0);
    -2.8 + norm * 4.9
}

pub fn z_to_volume(z: f32) -> f32 {
    let norm = ((z + 2.8) / 4.9).clamp(0.0, 1.0);
    (-36.0 + norm * 42.0).clamp(-36.0, 6.0)
}

pub fn z_to_send_db(z: f32) -> f32 {
    if z >= 0.4 {
        -70.0
    } else {
        let norm = ((0.4 - z) / 3.4).clamp(0.0, 1.0);
        -48.0 + norm * 42.0
    }
}

pub fn clamp_floor(x: f32, z: f32) -> (f32, f32) {
    (
        x.clamp(-FLOOR_X_LIMIT, FLOOR_X_LIMIT),
        z.clamp(FLOOR_Z_MIN, FLOOR_Z_MAX),
    )
}

/// Find a clean non-overlapping floor slot near `(pref_x, pref_z)` given already-occupied points.
pub fn spread_floor_slot(pref_x: f32, pref_z: f32, occupied: &[(f32, f32)], index_hint: usize) -> (f32, f32) {
    let min_dist = 1.45_f32;
    let (bx, bz) = clamp_floor(pref_x, pref_z);
    let clear = |x: f32, z: f32| {
        occupied
            .iter()
            .all(|&(ox, oz)| (x - ox) * (x - ox) + (z - oz) * (z - oz) >= min_dist * min_dist)
    };
    if clear(bx, bz) {
        return (bx, bz);
    }
    // Spiral search outward in semi-circular studio rings so instruments frame nicely.
    let base_angle = (index_hint as f32) * 2.39996; // golden angle
    for step in 1..=28 {
        let r = 1.15 + (step as f32) * 0.24;
        let a = base_angle + (step as f32) * 0.95;
        let (cx, cz) = clamp_floor(bx + a.cos() * r * 1.25, bz + a.sin() * r * 0.85);
        if clear(cx, cz) {
            return (cx, cz);
        }
    }
    clamp_floor(bx + ((index_hint % 5) as f32 - 2.0) * 1.3, bz - ((index_hint / 5) as f32) * 1.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Vec2;

    #[test]
    fn camera_projects_origin_near_center_and_ray_hits_floor() {
        let cam = Camera::default();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0));
        let (p, z) = cam.project(Vec3::new(0.0, 0.0, 0.0), rect).unwrap();
        assert!(z > 1.0);
        assert!(rect.contains(p));
        let hit = cam.ray_to_floor(p, rect, 0.0).unwrap();
        assert!(hit.x.abs() < 0.02 && hit.z.abs() < 0.02 && hit.y.abs() < 0.01);
    }

    #[test]
    fn pan_round_trips_within_limits() {
        for p in [-1.0, -0.5, 0.0, 0.5, 1.0] {
            assert!((x_to_pan(pan_to_x(p)) - p).abs() < 1e-4);
        }
    }

    #[test]
    fn spread_slot_avoids_overlap() {
        let mut pts = Vec::new();
        for i in 0..6 {
            let p = spread_floor_slot(0.0, 0.8, &pts, i);
            for &(ox, oz) in &pts {
                let d = ((p.0 - ox).powi(2) + (p.1 - oz).powi(2)).sqrt();
                assert!(d >= 1.2, "too close: {d}");
            }
            pts.push(p);
        }
    }

    #[test]
    fn volume_z_round_trips_and_depth_drives_send() {
        for db in [-36.0, -18.0, -6.0, 0.0, 6.0] {
            assert!((z_to_volume(volume_to_z(db)) - db).abs() < 1e-3);
        }
        assert_eq!(z_to_send_db(1.2), -70.0);
        assert!(z_to_send_db(-3.0) > z_to_send_db(-1.0));
        assert!((z_to_send_db(-3.0) - -6.0).abs() < 1e-3);

        let mut cam = Camera::default();
        cam.focus_on(Vec3::new(1.5, 0.85, -1.0), 7.4);
        assert!(cam.reset_goal.is_some());
    }
}
