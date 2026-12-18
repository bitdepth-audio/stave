//! Lightweight 3D shaded mesh & architectural wireframe renderer on top of `egui::Mesh`.
//! Clips polygons and segments against the near plane so walls and floors stay solid
//! at any camera orbit or zoom level.

use eframe::egui::{self, Color32, Mesh, Pos2, Rect, Shape, Stroke, epaint::Vertex};

use super::math::{Camera, CameraBasis, Vec3};
use crate::theme::GROUND;

const NEAR_Z: f32 = 0.25;

#[derive(Clone, Copy)]
struct Tri3D {
    v: [Vec3; 3],
    normal: Vec3,
    color: Color32,
    emissive: f32,
    double_sided: bool,
}

#[derive(Clone, Copy)]
struct Line3D {
    a: Vec3,
    b: Vec3,
    width: f32,
    color: Color32,
}

#[derive(Default)]
pub struct Scene3D {
    tris: Vec<Tri3D>,
    lines: Vec<Line3D>,
}

impl Scene3D {
    pub fn clear(&mut self) {
        self.tris.clear();
        self.lines.clear();
    }

    pub fn add_line(&mut self, a: Vec3, b: Vec3, width: f32, color: Color32) {
        self.lines.push(Line3D { a, b, width, color });
    }

    pub fn add_tri(&mut self, a: Vec3, b: Vec3, c: Vec3, color: Color32, emissive: f32, double_sided: bool) {
        let normal = b.sub(a).cross(c.sub(a)).norm();
        self.tris.push(Tri3D {
            v: [a, b, c],
            normal,
            color,
            emissive,
            double_sided,
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_quad(&mut self, a: Vec3, b: Vec3, c: Vec3, d: Vec3, color: Color32, emissive: f32, double_sided: bool) {
        let normal = b.sub(a).cross(c.sub(a)).norm();
        self.tris.push(Tri3D {
            v: [a, b, c],
            normal,
            color,
            emissive,
            double_sided,
        });
        self.tris.push(Tri3D {
            v: [a, c, d],
            normal,
            color,
            emissive,
            double_sided,
        });
    }

    /// Add an oriented box centered at `center` with `half` extents rotated around Y by `yaw`.
    pub fn add_box(
        &mut self,
        center: Vec3,
        half: Vec3,
        yaw: f32,
        color: Color32,
        edge: Option<Color32>,
        emissive: f32,
    ) {
        let local = [
            Vec3::new(-half.x, -half.y, -half.z), // 0: L B Back
            Vec3::new(half.x, -half.y, -half.z),  // 1: R B Back
            Vec3::new(half.x, half.y, -half.z),   // 2: R T Back
            Vec3::new(-half.x, half.y, -half.z),  // 3: L T Back
            Vec3::new(-half.x, -half.y, half.z),  // 4: L B Front
            Vec3::new(half.x, -half.y, half.z),   // 5: R B Front
            Vec3::new(half.x, half.y, half.z),    // 6: R T Front
            Vec3::new(-half.x, half.y, half.z),   // 7: L T Front
        ];
        let p = local.map(|v| center.add(v.rotate_y(yaw)));
        // Outward-facing CCW winding
        let faces = [
            (4, 5, 6, 7), // +Z front
            (1, 0, 3, 2), // -Z back
            (5, 1, 2, 6), // +X right
            (0, 4, 7, 3), // -X left
            (7, 6, 2, 3), // +Y top
            (0, 1, 5, 4), // -Y bottom
        ];
        for (i0, i1, i2, i3) in faces {
            self.add_quad(p[i0], p[i1], p[i2], p[i3], color, emissive, false);
        }
        if let Some(ec) = edge {
            let edges = [
                (0, 1), (1, 2), (2, 3), (3, 0),
                (4, 5), (5, 6), (6, 7), (7, 4),
                (0, 4), (1, 5), (2, 6), (3, 7),
            ];
            for (a, b) in edges {
                self.add_line(p[a], p[b], 1.0, ec);
            }
        }
    }

    /// Add an upright prism/cylinder whose base center is at `base_center`.
    #[allow(clippy::too_many_arguments)]
    pub fn add_cylinder(
        &mut self,
        base_center: Vec3,
        r_bot: f32,
        r_top: f32,
        height: f32,
        segs: usize,
        yaw: f32,
        color: Color32,
        edge: Option<Color32>,
        emissive: f32,
    ) {
        let segs = segs.max(5);
        let mut bot = Vec::with_capacity(segs);
        let mut top = Vec::with_capacity(segs);
        for i in 0..segs {
            let a = yaw + (i as f32) * std::f32::consts::TAU / (segs as f32);
            let (s, c) = a.sin_cos();
            bot.push(base_center.add(Vec3::new(c * r_bot, 0.0, s * r_bot)));
            top.push(base_center.add(Vec3::new(c * r_top, height, s * r_top)));
        }
        let top_c = base_center.add(Vec3::new(0.0, height, 0.0));
        for i in 0..segs {
            let j = (i + 1) % segs;
            self.add_quad(bot[i], bot[j], top[j], top[i], color, emissive, false);
            self.add_tri(top_c, top[i], top[j], color, emissive, false);
            if let Some(ec) = edge {
                self.add_line(top[i], top[j], 1.0, ec);
            }
        }
    }

    /// Add a flat or tilted horizontal disc/cymbal centered at `center`.
    #[allow(clippy::too_many_arguments)]
    pub fn add_disc(
        &mut self,
        center: Vec3,
        radius: f32,
        segs: usize,
        tilt_x: f32,
        yaw: f32,
        color: Color32,
        edge: Option<Color32>,
        emissive: f32,
    ) {
        let segs = segs.max(6);
        let (txs, txc) = tilt_x.sin_cos();
        let mut pts = Vec::with_capacity(segs);
        for i in 0..segs {
            let a = (i as f32) * std::f32::consts::TAU / (segs as f32);
            let (s, c) = a.sin_cos();
            let lx = c * radius;
            let lz = s * radius;
            let ly = -lz * txs;
            let lz_tilted = lz * txc;
            pts.push(center.add(Vec3::new(lx, ly, lz_tilted).rotate_y(yaw)));
        }
        for i in 0..segs {
            let j = (i + 1) % segs;
            self.add_tri(center, pts[i], pts[j], color, emissive, true);
            if let Some(ec) = edge {
                self.add_line(pts[i], pts[j], 1.1, ec);
            }
        }
    }

    /// Add a glowing circular ring on the horizontal plane (or slightly tilted).
    pub fn add_ring(&mut self, center: Vec3, radius: f32, segs: usize, width: f32, color: Color32) {
        let segs = segs.max(8);
        let mut prev = None;
        let mut first = None;
        for i in 0..segs {
            let a = (i as f32) * std::f32::consts::TAU / (segs as f32);
            let p = center.add(Vec3::new(a.cos() * radius, 0.0, a.sin() * radius));
            if first.is_none() {
                first = Some(p);
            }
            if let Some(pr) = prev {
                self.add_line(pr, p, width, color);
            }
            prev = Some(p);
        }
        if let (Some(pr), Some(fi)) = (prev, first) {
            self.add_line(pr, fi, width, color);
        }
    }

    pub fn paint(&self, painter: &egui::Painter, cam: &Camera, rect: Rect) {
        let basis = cam.basis(rect);
        let painter = painter.with_clip_rect(rect);

        // 1. Transform, near-clip, cull, shade, and sort triangles back-to-front.
        struct ProjectedTri {
            p: [Pos2; 3],
            depth: f32,
            color: Color32,
        }
        let mut out_tris: Vec<ProjectedTri> = Vec::with_capacity(self.tris.len());
        for t in &self.tris {
            if !t.double_sided {
                let centroid = t.v[0].add(t.v[1]).add(t.v[2]).scale(1.0 / 3.0);
                if t.normal.dot(basis.eye.sub(centroid)) <= 0.0 {
                    continue;
                }
            }
            let cv = t.v.map(|v| to_cam(&basis, v));
            let clipped = clip_tri_near(&cv);
            if clipped.len() < 3 {
                continue;
            }
            let centroid = t.v[0].add(t.v[1]).add(t.v[2]).scale(1.0 / 3.0);
            let view_dist = centroid.sub(basis.eye).len();
            let shaded = shade_color(t.color, t.normal, centroid, t.emissive, view_dist, &basis);
            let p0 = cam_to_screen(&basis, clipped[0]);
            for k in 1..(clipped.len() - 1) {
                let p1 = cam_to_screen(&basis, clipped[k]);
                let p2 = cam_to_screen(&basis, clipped[k + 1]);
                let depth = (clipped[0].z + clipped[k].z + clipped[k + 1].z) / 3.0;
                out_tris.push(ProjectedTri {
                    p: [p0, p1, p2],
                    depth,
                    color: shaded,
                });
            }
        }
        out_tris.sort_by(|a, b| b.depth.total_cmp(&a.depth));

        let mut mesh = Mesh::default();
        mesh.vertices.reserve(out_tris.len() * 3);
        mesh.indices.reserve(out_tris.len() * 3);
        let uv = egui::Pos2::ZERO;
        for tri in out_tris {
            let base = mesh.vertices.len() as u32;
            for pos in tri.p {
                mesh.vertices.push(Vertex {
                    pos,
                    uv,
                    color: tri.color,
                });
            }
            mesh.indices.extend_from_slice(&[base, base + 1, base + 2]);
        }
        if !mesh.is_empty() {
            painter.add(Shape::mesh(mesh));
        }

        // 2. Transform, near-clip, sort, and paint crisp lines.
        struct ProjectedLine {
            a: Pos2,
            b: Pos2,
            depth: f32,
            width: f32,
            color: Color32,
        }
        let mut out_lines: Vec<ProjectedLine> = Vec::with_capacity(self.lines.len());
        for l in &self.lines {
            let ca = to_cam(&basis, l.a);
            let cb = to_cam(&basis, l.b);
            let Some((ca, cb)) = clip_seg_near(ca, cb) else {
                continue;
            };
            let sa = cam_to_screen(&basis, ca);
            let sb = cam_to_screen(&basis, cb);
            let depth = 0.5 * (ca.z + cb.z);
            out_lines.push(ProjectedLine {
                a: sa,
                b: sb,
                depth,
                width: l.width,
                color: l.color,
            });
        }
        out_lines.sort_by(|a, b| b.depth.total_cmp(&a.depth));
        for l in out_lines {
            painter.line_segment([l.a, l.b], Stroke::new(l.width, l.color));
        }
    }
}

fn to_cam(b: &CameraBasis, p: Vec3) -> Vec3 {
    let d = p.sub(b.eye);
    Vec3::new(d.dot(b.right), d.dot(b.up), d.dot(b.forward))
}

fn cam_to_screen(b: &CameraBasis, c: Vec3) -> Pos2 {
    let z = c.z.max(NEAR_Z);
    Pos2::new(
        b.center.x + (c.x / z) * b.focal_px,
        b.center.y - (c.y / z) * b.focal_px,
    )
}

fn clip_seg_near(a: Vec3, b: Vec3) -> Option<(Vec3, Vec3)> {
    match (a.z >= NEAR_Z, b.z >= NEAR_Z) {
        (true, true) => Some((a, b)),
        (false, false) => None,
        (true, false) => {
            let t = (NEAR_Z - a.z) / (b.z - a.z);
            Some((a, a.lerp(b, t)))
        }
        (false, true) => {
            let t = (NEAR_Z - a.z) / (b.z - a.z);
            Some((a.lerp(b, t), b))
        }
    }
}

fn clip_tri_near(v: &[Vec3; 3]) -> Vec<Vec3> {
    let mut out = Vec::with_capacity(4);
    for i in 0..3 {
        let cur = v[i];
        let nxt = v[(i + 1) % 3];
        let cur_in = cur.z >= NEAR_Z;
        let nxt_in = nxt.z >= NEAR_Z;
        if cur_in {
            out.push(cur);
            if !nxt_in {
                let t = (NEAR_Z - cur.z) / (nxt.z - cur.z);
                out.push(cur.lerp(nxt, t));
            }
        } else if nxt_in {
            let t = (NEAR_Z - cur.z) / (nxt.z - cur.z);
            out.push(cur.lerp(nxt, t));
        }
    }
    out
}

fn shade_color(
    base: Color32,
    normal: Vec3,
    centroid: Vec3,
    emissive: f32,
    view_dist: f32,
    basis: &CameraBasis,
) -> Color32 {
    let [r0, g0, b0, a0] = base.to_array();
    if a0 == 0 {
        return Color32::TRANSPARENT;
    }
    // Flip normal toward viewer for double-sided sheets.
    let n = if normal.dot(basis.eye.sub(centroid)) < 0.0 {
        normal.scale(-1.0)
    } else {
        normal
    };
    let key_dir = Vec3::new(0.28, 0.88, 0.38).norm();
    let rim_dir = Vec3::new(-0.70, 0.45, -0.55).norm();
    let key = n.dot(key_dir).max(0.0);
    let rim = n.dot(rim_dir).max(0.0);
    let hemi = 0.5 + 0.5 * n.y;
    let ambient = 0.34 + 0.20 * hemi;
    let light_r = ambient + 0.62 * key + 0.14 * rim + emissive * 0.85;
    let light_g = ambient + 0.60 * key + 0.22 * rim + emissive * 0.85;
    let light_b = ambient + 0.58 * key + 0.30 * rim + emissive * 0.85;

    let fog = ((view_dist - 12.5) / 14.0).clamp(0.0, 0.42);
    let [fr, fg, fb, _] = GROUND.to_array();
    let mix = |c: u8, l: f32, fc: u8| -> u8 {
        let lit = (f32::from(c) * l).clamp(0.0, 255.0);
        (lit * (1.0 - fog) + f32::from(fc) * fog).round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(mix(r0, light_r, fr), mix(g0, light_g, fg), mix(b0, light_b, fb), a0)
}
