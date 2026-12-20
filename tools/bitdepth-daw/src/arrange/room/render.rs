//! Lightweight 3D shaded mesh & architectural wireframe renderer on top of `egui::Mesh`.
//! Clips polygons and segments against the near plane so walls and floors stay solid
//! at any camera orbit or zoom level, and paints stage, floor markers, and sorted
//! 3D objects in separate depth layers to eliminate line bleed-through.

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
    cull: Option<(Vec3, Option<Vec3>)>,
}

#[derive(Clone, Copy)]
struct ProjectedTri {
    p: [Pos2; 3],
    depth: f32,
    color: Color32,
}

#[derive(Clone, Copy)]
struct ProjectedLine {
    a: Pos2,
    b: Pos2,
    depth: f32,
    width: f32,
    color: Color32,
}

struct Object3D {
    anchor: Vec3,
    tris: Vec<Tri3D>,
    lines: Vec<Line3D>,
}

#[derive(Clone, Copy, Default)]
enum Target {
    #[default]
    Stage,
    Floor,
    Object(usize),
}

#[derive(Default)]
pub struct Scene3D {
    stage_tris: Vec<Tri3D>,
    stage_lines: Vec<Line3D>,
    floor_tris: Vec<Tri3D>,
    floor_lines: Vec<Line3D>,
    objects: Vec<Object3D>,
    object_count: usize,
    target: Target,
    // Reused scratch buffers to avoid per-frame allocations on large sessions.
    out_tris: Vec<ProjectedTri>,
    out_lines: Vec<ProjectedLine>,
    object_order: Vec<(usize, f32)>,
}

impl Scene3D {
    pub fn clear(&mut self) {
        self.stage_tris.clear();
        self.stage_lines.clear();
        self.floor_tris.clear();
        self.floor_lines.clear();
        self.object_count = 0;
        self.target = Target::Stage;
    }

    pub fn begin_stage(&mut self) {
        self.target = Target::Stage;
    }

    pub fn begin_floor(&mut self) {
        self.target = Target::Floor;
    }

    pub fn begin_object(&mut self, anchor: Vec3) {
        let idx = self.object_count;
        if idx < self.objects.len() {
            let obj = &mut self.objects[idx];
            obj.anchor = anchor;
            obj.tris.clear();
            obj.lines.clear();
        } else {
            self.objects.push(Object3D {
                anchor,
                tris: Vec::new(),
                lines: Vec::new(),
            });
        }
        self.object_count += 1;
        self.target = Target::Object(idx);
    }

    #[cfg(test)]
    pub(crate) fn objects_capacity(&self) -> usize {
        self.objects.len()
    }

    /// The stage's faces: each one's outward normal and colour.
    #[cfg(test)]
    pub(super) fn stage_faces(&self) -> impl Iterator<Item = (Vec3, Color32)> + '_ {
        self.stage_tris.iter().map(|t| (t.normal, t.color))
    }

    fn buffers_mut(&mut self) -> (&mut Vec<Tri3D>, &mut Vec<Line3D>) {
        match self.target {
            Target::Stage => (&mut self.stage_tris, &mut self.stage_lines),
            Target::Floor => (&mut self.floor_tris, &mut self.floor_lines),
            Target::Object(idx) => {
                let obj = &mut self.objects[idx];
                (&mut obj.tris, &mut obj.lines)
            }
        }
    }

    pub fn add_line(&mut self, a: Vec3, b: Vec3, width: f32, color: Color32) {
        self.add_line_culled(a, b, width, color, None);
    }

    fn add_line_culled(
        &mut self,
        a: Vec3,
        b: Vec3,
        width: f32,
        color: Color32,
        cull: Option<(Vec3, Option<Vec3>)>,
    ) {
        let (_, lines) = self.buffers_mut();
        lines.push(Line3D {
            a,
            b,
            width,
            color,
            cull,
        });
    }

    pub fn add_tri(&mut self, a: Vec3, b: Vec3, c: Vec3, color: Color32, emissive: f32, double_sided: bool) {
        let normal = b.sub(a).cross(c.sub(a)).norm();
        let (tris, _) = self.buffers_mut();
        tris.push(Tri3D {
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
        let (tris, _) = self.buffers_mut();
        tris.push(Tri3D {
            v: [a, b, c],
            normal,
            color,
            emissive,
            double_sided,
        });
        tris.push(Tri3D {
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
            let n_front = Vec3::new(0.0, 0.0, 1.0).rotate_y(yaw);
            let n_back = Vec3::new(0.0, 0.0, -1.0).rotate_y(yaw);
            let n_right = Vec3::new(1.0, 0.0, 0.0).rotate_y(yaw);
            let n_left = Vec3::new(-1.0, 0.0, 0.0).rotate_y(yaw);
            let n_top = Vec3::new(0.0, 1.0, 0.0);
            let n_bot = Vec3::new(0.0, -1.0, 0.0);
            let edges = [
                (0, 1, n_back, n_bot),
                (1, 2, n_back, n_right),
                (2, 3, n_back, n_top),
                (3, 0, n_back, n_left),
                (4, 5, n_front, n_bot),
                (5, 6, n_front, n_right),
                (6, 7, n_front, n_top),
                (7, 4, n_front, n_left),
                (0, 4, n_left, n_bot),
                (1, 5, n_right, n_bot),
                (2, 6, n_right, n_top),
                (3, 7, n_left, n_top),
            ];
            for (a, b, n0, n1) in edges {
                self.add_line_culled(p[a], p[b], 1.0, ec, Some((n0, Some(n1))));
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
        let segs = segs.clamp(5, 32);
        let mut bot = [Vec3::ZERO; 32];
        let mut top = [Vec3::ZERO; 32];
        for i in 0..segs {
            let a = yaw + (i as f32) * std::f32::consts::TAU / (segs as f32);
            let (s, c) = a.sin_cos();
            bot[i] = base_center.add(Vec3::new(c * r_bot, 0.0, s * r_bot));
            top[i] = base_center.add(Vec3::new(c * r_top, height, s * r_top));
        }
        let top_c = base_center.add(Vec3::new(0.0, height, 0.0));
        for i in 0..segs {
            let j = (i + 1) % segs;
            self.add_quad(bot[i], bot[j], top[j], top[i], color, emissive, false);
            self.add_tri(top_c, top[i], top[j], color, emissive, false);
            if let Some(ec) = edge {
                self.add_line_culled(
                    top[i],
                    top[j],
                    1.0,
                    ec,
                    Some((Vec3::new(0.0, 1.0, 0.0), None)),
                );
            }
        }
    }

    /// Add a horizontal cylinder aligned along local +Z/-Z (for kick drums) rotated around Y by `yaw`.
    #[allow(clippy::too_many_arguments)]
    pub fn add_barrel_z(
        &mut self,
        center: Vec3,
        radius: f32,
        depth: f32,
        segs: usize,
        yaw: f32,
        shell_color: Color32,
        head_color: Color32,
        rim: Option<Color32>,
        emissive: f32,
    ) {
        let segs = segs.clamp(6, 32);
        let hz = depth * 0.5;
        let mut back = [Vec3::ZERO; 32];
        let mut front = [Vec3::ZERO; 32];
        for i in 0..segs {
            let a = (i as f32) * std::f32::consts::TAU / (segs as f32);
            let (s, c) = a.sin_cos();
            let lx = c * radius;
            let ly = s * radius;
            back[i] = center.add(Vec3::new(lx, ly, -hz).rotate_y(yaw));
            front[i] = center.add(Vec3::new(lx, ly, hz).rotate_y(yaw));
        }
        let back_c = center.add(Vec3::new(0.0, 0.0, -hz).rotate_y(yaw));
        let front_c = center.add(Vec3::new(0.0, 0.0, hz).rotate_y(yaw));
        let front_normal = Vec3::new(0.0, 0.0, 1.0).rotate_y(yaw);
        for i in 0..segs {
            let j = (i + 1) % segs;
            self.add_quad(back[i], back[j], front[j], front[i], shell_color, emissive * 0.5, false);
            self.add_tri(front_c, front[i], front[j], head_color, emissive, false);
            self.add_tri(back_c, back[j], back[i], shell_color, emissive * 0.3, false);
            if let Some(rc) = rim {
                self.add_line_culled(front[i], front[j], 1.4, rc, Some((front_normal, None)));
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
        let segs = segs.clamp(6, 32);
        let (txs, txc) = tilt_x.sin_cos();
        let mut pts = [Vec3::ZERO; 32];
        for i in 0..segs {
            let a = (i as f32) * std::f32::consts::TAU / (segs as f32);
            let (s, c) = a.sin_cos();
            let lx = c * radius;
            let lz = s * radius;
            let ly = -lz * txs;
            let lz_tilted = lz * txc;
            pts[i] = center.add(Vec3::new(lx, ly, lz_tilted).rotate_y(yaw));
        }
        for i in 0..segs {
            let j = (i + 1) % segs;
            self.add_tri(center, pts[i], pts[j], color, emissive, true);
            if let Some(ec) = edge {
                self.add_line(pts[i], pts[j], 1.1, ec);
            }
        }
    }

    /// Add a glowing circular ring on the horizontal XZ plane.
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

    /// Add a circular ring in the vertical XY plane rotated around Y by `yaw` (for amp speaker cones).
    pub fn add_front_ring(
        &mut self,
        center: Vec3,
        radius: f32,
        segs: usize,
        yaw: f32,
        width: f32,
        color: Color32,
    ) {
        let segs = segs.max(8);
        let front_normal = Vec3::new(0.0, 0.0, 1.0).rotate_y(yaw);
        let cull = Some((front_normal, None));
        let mut prev = None;
        let mut first = None;
        for i in 0..segs {
            let a = (i as f32) * std::f32::consts::TAU / (segs as f32);
            let p = center.add(Vec3::new(a.cos() * radius, a.sin() * radius, 0.0).rotate_y(yaw));
            if first.is_none() {
                first = Some(p);
            }
            if let Some(pr) = prev {
                self.add_line_culled(pr, p, width, color, cull);
            }
            prev = Some(p);
        }
        if let (Some(pr), Some(fi)) = (prev, first) {
            self.add_line_culled(pr, fi, width, color, cull);
        }
    }

    /// Add a smooth quadratic Bezier cable arc along the room floor (`y = 0.018`).
    pub fn add_floor_arc(
        &mut self,
        from: Vec3,
        to: Vec3,
        bend: f32,
        segs: usize,
        width: f32,
        color: Color32,
    ) {
        let segs = segs.max(4);
        let p0 = Vec3::new(from.x, 0.018, from.z);
        let p2 = Vec3::new(to.x, 0.018, to.z);
        let dx = p2.x - p0.x;
        let dz = p2.z - p0.z;
        let len = (dx * dx + dz * dz).sqrt().max(1e-4);
        let perp_x = -dz / len;
        let perp_z = dx / len;
        let ctrl = Vec3::new(
            0.5 * (p0.x + p2.x) + perp_x * bend,
            0.018,
            0.5 * (p0.z + p2.z) + perp_z * bend,
        );
        let eval = |t: f32| -> Vec3 {
            let u = 1.0 - t;
            Vec3::new(
                u * u * p0.x + 2.0 * u * t * ctrl.x + t * t * p2.x,
                0.018,
                u * u * p0.z + 2.0 * u * t * ctrl.z + t * t * p2.z,
            )
        };
        let mut prev = p0;
        for i in 1..=segs {
            let cur = eval((i as f32) / (segs as f32));
            self.add_line(prev, cur, width, color);
            prev = cur;
        }
    }

    pub fn paint(&mut self, painter: &egui::Painter, cam: &Camera, rect: Rect) {
        let basis = cam.basis(rect);
        let painter = painter.with_clip_rect(rect);

        // 1. Static room stage (walls, floor, rug, diffuser slats, acoustic panels).
        paint_layer(
            &painter,
            &basis,
            &self.stage_tris,
            &self.stage_lines,
            &mut self.out_tris,
            &mut self.out_lines,
        );

        // 2. Floor decals (contact shadows, meter halos, selection/solo/arm rings, drop target).
        paint_layer(
            &painter,
            &basis,
            &self.floor_tris,
            &self.floor_lines,
            &mut self.out_tris,
            &mut self.out_lines,
        );

        // 3. 3D instrument/bus objects sorted back-to-front by anchor camera depth.
        self.object_order.clear();
        self.object_order.reserve(self.object_count);
        for (i, obj) in self.objects[..self.object_count].iter().enumerate() {
            let depth = to_cam(&basis, obj.anchor).z;
            self.object_order.push((i, depth));
        }
        self.object_order.sort_by(|a, b| b.1.total_cmp(&a.1));

        for idx in 0..self.object_order.len() {
            let obj_idx = self.object_order[idx].0;
            let obj = &self.objects[obj_idx];
            paint_layer(
                &painter,
                &basis,
                &obj.tris,
                &obj.lines,
                &mut self.out_tris,
                &mut self.out_lines,
            );
        }
    }
}

fn paint_layer(
    painter: &egui::Painter,
    basis: &CameraBasis,
    tris: &[Tri3D],
    lines: &[Line3D],
    out_tris: &mut Vec<ProjectedTri>,
    out_lines: &mut Vec<ProjectedLine>,
) {
    out_tris.clear();
    out_tris.reserve(tris.len());
    for t in tris {
        if !t.double_sided {
            let centroid = t.v[0].add(t.v[1]).add(t.v[2]).scale(1.0 / 3.0);
            if t.normal.dot(basis.eye.sub(centroid)) <= 0.0 {
                continue;
            }
        }
        let cv = t.v.map(|v| to_cam(basis, v));
        let (clipped, clipped_len) = clip_tri_near(&cv);
        if clipped_len < 3 {
            continue;
        }
        let centroid = t.v[0].add(t.v[1]).add(t.v[2]).scale(1.0 / 3.0);
        let view_dist = centroid.sub(basis.eye).len();
        let shaded = shade_color(t.color, t.normal, centroid, t.emissive, view_dist, basis);
        let p0 = cam_to_screen(basis, clipped[0]);
        for k in 1..(clipped_len - 1) {
            let p1 = cam_to_screen(basis, clipped[k]);
            let p2 = cam_to_screen(basis, clipped[k + 1]);
            let depth = (clipped[0].z + clipped[k].z + clipped[k + 1].z) / 3.0;
            out_tris.push(ProjectedTri {
                p: [p0, p1, p2],
                depth,
                color: shaded,
            });
        }
    }
    out_tris.sort_by(|a, b| b.depth.total_cmp(&a.depth));

    if !out_tris.is_empty() {
        let mut mesh = Mesh::default();
        mesh.vertices.reserve(out_tris.len() * 3);
        mesh.indices.reserve(out_tris.len() * 3);
        let uv = egui::Pos2::ZERO;
        for tri in out_tris.iter() {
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
        painter.add(Shape::mesh(mesh));
    }

    out_lines.clear();
    out_lines.reserve(lines.len());
    for l in lines {
        if let Some((n0, n1)) = l.cull {
            let mid = l.a.add(l.b).scale(0.5);
            let to_eye = basis.eye.sub(mid);
            if n0.dot(to_eye) <= 0.0 && !n1.is_some_and(|n| n.dot(to_eye) > 0.0) {
                continue;
            }
        }
        let ca = to_cam(basis, l.a);
        let cb = to_cam(basis, l.b);
        let Some((ca, cb)) = clip_seg_near(ca, cb) else {
            continue;
        };
        let sa = cam_to_screen(basis, ca);
        let sb = cam_to_screen(basis, cb);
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
    for l in out_lines.iter() {
        painter.line_segment([l.a, l.b], Stroke::new(l.width, l.color));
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

fn clip_tri_near(v: &[Vec3; 3]) -> ([Vec3; 4], usize) {
    let mut out = [Vec3::ZERO; 4];
    let mut len = 0;
    for i in 0..3 {
        let cur = v[i];
        let nxt = v[(i + 1) % 3];
        let cur_in = cur.z >= NEAR_Z;
        let nxt_in = nxt.z >= NEAR_Z;
        if cur_in {
            out[len] = cur;
            len += 1;
            if !nxt_in {
                let t = (NEAR_Z - cur.z) / (nxt.z - cur.z);
                out[len] = cur.lerp(nxt, t);
                len += 1;
            }
        } else if nxt_in {
            let t = (NEAR_Z - cur.z) / (nxt.z - cur.z);
            out[len] = cur.lerp(nxt, t);
            len += 1;
        }
    }
    (out, len)
}

const KEY_DIR: Vec3 = Vec3::new(0.280393, 0.881235, 0.380533);
const RIM_DIR: Vec3 = Vec3::new(-0.701757, 0.451129, -0.551380);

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
    let key = n.dot(KEY_DIR).max(0.0);
    let rim = n.dot(RIM_DIR).max(0.0);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn front_ring_lies_in_vertical_plane_and_barrel_z_faces_forward() {
        let mut scene = Scene3D::default();
        scene.begin_object(Vec3::ZERO);
        scene.add_front_ring(Vec3::new(0.0, 0.5, 0.25), 0.15, 12, 0.0, 1.5, Color32::WHITE);
        assert_eq!(scene.objects[0].lines.len(), 12);
        for l in &scene.objects[0].lines {
            assert!((l.a.z - 0.25).abs() < 1e-5);
            assert!((l.b.z - 0.25).abs() < 1e-5);
            assert!(l.cull.is_some());
        }

        scene.clear();
        scene.begin_object(Vec3::ZERO);
        scene.add_barrel_z(
            Vec3::new(0.0, 0.35, 0.0),
            0.34,
            0.44,
            10,
            0.0,
            Color32::GRAY,
            Color32::WHITE,
            Some(Color32::LIGHT_BLUE),
            0.1,
        );
        let obj = &scene.objects[0];
        assert_eq!(obj.tris.len(), 10 * 4); // 10 quads (2 tris) + 10 front + 10 back tris
        assert_eq!(obj.lines.len(), 10);
        let min_z = obj.tris.iter().flat_map(|t| t.v).map(|v| v.z).fold(f32::INFINITY, f32::min);
        let max_z = obj.tris.iter().flat_map(|t| t.v).map(|v| v.z).fold(f32::NEG_INFINITY, f32::max);
        assert!((min_z - -0.22).abs() < 1e-4 && (max_z - 0.22).abs() < 1e-4);
    }

    #[test]
    fn layered_scene_separates_stage_floor_and_objects() {
        let mut scene = Scene3D::default();
        scene.begin_stage();
        scene.add_line(Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0), 1.0, Color32::WHITE);
        scene.begin_floor();
        scene.add_ring(Vec3::ZERO, 0.5, 10, 1.0, Color32::WHITE);
        scene.begin_object(Vec3::new(0.0, 0.5, 0.0));
        scene.add_box(Vec3::new(0.0, 0.5, 0.0), Vec3::new(0.2, 0.2, 0.2), 0.0, Color32::GRAY, Some(Color32::WHITE), 0.0);

        assert_eq!(scene.stage_lines.len(), 1);
        assert_eq!(scene.floor_lines.len(), 10);
        assert_eq!(scene.objects.len(), 1);
        assert_eq!(scene.objects[0].tris.len(), 12);
        assert_eq!(scene.objects[0].lines.len(), 12);
    }

    #[test]
    fn floor_arc_emits_connected_bezier_segments() {
        let mut scene = Scene3D::default();
        scene.begin_floor();
        let from = Vec3::new(-2.0, 0.0, 1.0);
        let to = Vec3::new(2.0, 0.0, -2.5);
        scene.add_floor_arc(from, to, 0.6, 8, 1.5, Color32::WHITE);
        assert_eq!(scene.floor_lines.len(), 8);
        assert!((scene.floor_lines.first().unwrap().a.x - from.x).abs() < 1e-4);
        assert!((scene.floor_lines.last().unwrap().b.x - to.x).abs() < 1e-4);
        assert!((scene.floor_lines.last().unwrap().b.z - to.z).abs() < 1e-4);
    }

    #[test]
    fn scene_object_pool_reuses_allocations_across_frames() {
        let mut scene = Scene3D::default();
        for _ in 0..4 {
            scene.clear();
            for i in 0..10 {
                scene.begin_object(Vec3::new(i as f32, 0.0, 0.0));
                scene.add_box(Vec3::ZERO, Vec3::new(0.1, 0.1, 0.1), 0.0, Color32::GRAY, None, 0.0);
            }
        }
        assert_eq!(scene.objects_capacity(), 10);
        assert_eq!(scene.object_count, 10);
        scene.clear();
        assert_eq!(scene.objects_capacity(), 10);
        assert_eq!(scene.object_count, 0);
    }
}
