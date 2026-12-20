//! The launch clip: Bloom's own window (top bar, the 3D room with the Mix
//! Desk, the mixer bar) drawn frame by frame at 60 fps from a real project
//! and its offline export, then encoded with ffmpeg. Nothing here is a
//! mockup: the views are the app's, the session is the project the export
//! played, and the instruments react to the export's own stems (their
//! peaks drive the meters, the clips' notes the active notes).
//!
//! The frames are painted by a small software rasteriser of egui's meshes
//! (premultiplied alpha, blended in gamma space as egui_glow does), so the
//! clip is made on a machine with no GPU and comes out the same each time.
//!
//! Run by `scripts/promo/launch-clip.sh`, which makes the project and the
//! export first; ignored otherwise:
//!
//! ```text
//! PROMO_PROJECT=… PROMO_STEMS=… PROMO_MAIN=… PROMO_FFMPEG=… PROMO_OUT=… \
//!   cargo test --release -p bitdepth-daw --lib promo_test -- --ignored --nocapture
//! ```

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use eframe::egui::{
    self,
    epaint::{textures::TexturesDelta, ImageData, Primitive},
    Align2, ClippedPrimitive, Color32, FontId, Pos2, Rect, TextureId, Vec2,
};

use crate::arrange::{self, Arrange};
use crate::keys::{Chords, Keymap};
use crate::mixer::{self, Mixer};
use crate::studio::{snapshot, test_shared, Activity, Meters};
use crate::theme::{FG, GROUND, LINE, PANEL, RAISE, TEAL};
use crate::topbar::{self, TopBar};

const FPS: usize = 60;
/// The room plays this long; the end card holds the rest.
const ROOM_SECONDS: f64 = 18.0;
const SECONDS: f64 = 20.0;
/// How long the end card takes to come up.
const CARD_FADE: f64 = 0.35;

fn env_path(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("{name} is not set")))
}

/// One cut of the clip.
struct Cut {
    name: &'static str,
    width: usize,
    height: usize,
    /// Physical pixels per point: the window is `width / ppp` points wide.
    ppp: f32,
    /// Where the camera starts and ends: (yaw, pitch, distance).
    from: (f32, f32, f32),
    to: (f32, f32, f32),
    /// What it looks at, on the floor plan (x, height, z).
    target: (f32, f32, f32),
    poster_at: f64,
}

const CUTS: [Cut; 2] = [
    Cut {
        name: "9x16",
        width: 1080,
        height: 1920,
        ppp: 1.25,
        from: (-0.45, 0.52, 12.6),
        to: (0.05, 0.60, 14.2),
        target: (0.0, 1.6, -0.6),
        poster_at: 11.0,
    },
    Cut {
        name: "16x9",
        width: 1920,
        height: 1080,
        ppp: 1.25,
        from: (-0.38, 0.36, 6.4),
        to: (0.34, 0.52, 9.8),
        target: (0.0, 0.95, -0.45),
        poster_at: 11.0,
    },
];

fn smooth(x: f64) -> f32 {
    let x = x.clamp(0.0, 1.0);
    (x * x * (3.0 - 2.0 * x)) as f32
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// A track's stem: per-frame peaks (linear) at [`FPS`].
fn stem_peaks(path: &Path) -> Vec<f32> {
    let audio = stave_wav::read(&mut std::fs::File::open(path).unwrap()).unwrap();
    let per = audio.sample_rate as usize / FPS;
    let frames = audio.channels[0].len();
    (0..frames.div_ceil(per))
        .map(|f| {
            let span = f * per..((f + 1) * per).min(frames);
            audio
                .channels
                .iter()
                .flat_map(|c| c[span.clone()].iter())
                .fold(0.0_f32, |m, x| m.max(x.abs()))
        })
        .collect()
}

/// The stem whose file name ends with the track's name.
fn stem_for(stems: &Path, track: &str) -> Option<PathBuf> {
    let want = track.to_lowercase();
    std::fs::read_dir(stems)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.extension().is_some_and(|x| x == "wav")
                && p.file_stem()
                    .is_some_and(|s| s.to_string_lossy().to_lowercase().ends_with(&want))
        })
}

/// The app's look, as `app::Studio::new` sets it.
fn studio_look(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = PANEL;
    v.extreme_bg_color = GROUND;
    v.widgets.inactive.bg_fill = RAISE;
    v.widgets.inactive.weak_bg_fill = RAISE;
    v.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, LINE);
    v.selection.bg_fill = Color32::from_rgb(40, 70, 80);
    v.override_text_color = Some(FG);
    ctx.set_visuals(v);
    crate::fonts::install(ctx);
}

/// A texture, premultiplied, in gamma space, 0..1.
struct Tex {
    w: usize,
    h: usize,
    px: Vec<[f32; 4]>,
}

impl Tex {
    fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        let x = (u * self.w as f32 - 0.5).clamp(0.0, (self.w - 1) as f32);
        let y = (v * self.h as f32 - 0.5).clamp(0.0, (self.h - 1) as f32);
        let (x0, y0) = (x as usize, y as usize);
        let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let at = |x, y| self.px[y * self.w + x];
        let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
        std::array::from_fn(|i| {
            let top = a[i] + (b[i] - a[i]) * fx;
            let bottom = c[i] + (d[i] - c[i]) * fx;
            top + (bottom - top) * fy
        })
    }
}

fn unit(c: Color32) -> [f32; 4] {
    c.to_array().map(|v| v as f32 / 255.0)
}

fn apply(textures: &mut HashMap<TextureId, Tex>, delta: &TexturesDelta) {
    for (id, d) in &delta.set {
        let (w, h, px): (usize, usize, Vec<[f32; 4]>) = match &d.image {
            ImageData::Color(img) => (
                img.size[0],
                img.size[1],
                img.pixels.iter().map(|c| unit(*c)).collect(),
            ),
            ImageData::Font(img) => (
                img.size[0],
                img.size[1],
                img.srgba_pixels(None).map(unit).collect(),
            ),
        };
        match d.pos {
            None => {
                textures.insert(*id, Tex { w, h, px });
            }
            Some([x0, y0]) => {
                let t = textures
                    .get_mut(id)
                    .expect("a partial update of a texture never set");
                for y in 0..h {
                    for x in 0..w {
                        t.px[(y0 + y) * t.w + x0 + x] = px[y * w + x];
                    }
                }
            }
        }
    }
}

/// Paint `prims` over `ground` into an RGB frame `w` × `h`.
fn paint(
    prims: &[ClippedPrimitive],
    textures: &HashMap<TextureId, Tex>,
    ppp: f32,
    (w, h): (usize, usize),
    ground: Color32,
) -> Vec<u8> {
    let mut acc = vec![unit(ground); w * h];
    let band = 32;
    std::thread::scope(|scope| {
        for (b, rows) in acc.chunks_mut(band * w).enumerate() {
            scope.spawn(move || {
                let top = b * band;
                let bottom = top + rows.len() / w;
                for cp in prims {
                    let Primitive::Mesh(mesh) = &cp.primitive else {
                        continue;
                    };
                    let Some(tex) = textures.get(&mesh.texture_id) else {
                        continue;
                    };
                    let clip = cp.clip_rect;
                    let cx0 = ((clip.min.x * ppp).round().max(0.0) as usize).min(w);
                    let cx1 = ((clip.max.x * ppp).round().max(0.0) as usize).min(w);
                    let cy0 = ((clip.min.y * ppp).round().max(0.0) as usize).clamp(top, bottom);
                    let cy1 = ((clip.max.y * ppp).round().max(0.0) as usize).clamp(top, bottom);
                    if cx0 >= cx1 || cy0 >= cy1 {
                        continue;
                    }
                    for tri in mesh.indices.chunks_exact(3) {
                        let v = [0, 1, 2].map(|i| &mesh.vertices[tri[i] as usize]);
                        let p = v.map(|v| (v.pos.x * ppp, v.pos.y * ppp));
                        let area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1)
                            - (p[2].0 - p[0].0) * (p[1].1 - p[0].1);
                        if area.abs() < 1e-8 {
                            continue;
                        }
                        let min_x = p.iter().map(|q| q.0).fold(f32::MAX, f32::min);
                        let max_x = p.iter().map(|q| q.0).fold(f32::MIN, f32::max);
                        let min_y = p.iter().map(|q| q.1).fold(f32::MAX, f32::min);
                        let max_y = p.iter().map(|q| q.1).fold(f32::MIN, f32::max);
                        let x0 = (min_x.floor().max(0.0) as usize).max(cx0);
                        let x1 = ((max_x.ceil().max(0.0)) as usize).min(cx1);
                        let y0 = (min_y.floor().max(0.0) as usize).max(cy0);
                        let y1 = ((max_y.ceil().max(0.0)) as usize).min(cy1);
                        if x0 >= x1 || y0 >= y1 {
                            continue;
                        }
                        let col = v.map(|v| unit(v.color));
                        let inv = 1.0 / area;
                        let edge = |a: (f32, f32), b: (f32, f32), x: f32, y: f32| {
                            (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0)
                        };
                        for y in y0..y1 {
                            let py = y as f32 + 0.5;
                            let row = &mut rows[(y - top) * w..(y - top + 1) * w];
                            for (x, dst) in row.iter_mut().enumerate().take(x1).skip(x0) {
                                let px = x as f32 + 0.5;
                                let w0 = edge(p[1], p[2], px, py) * inv;
                                let w1 = edge(p[2], p[0], px, py) * inv;
                                let w2 = 1.0 - w0 - w1;
                                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                                    continue;
                                }
                                let u = w0 * v[0].uv.x + w1 * v[1].uv.x + w2 * v[2].uv.x;
                                let t = w0 * v[0].uv.y + w1 * v[1].uv.y + w2 * v[2].uv.y;
                                let s = tex.sample(u, t);
                                let src: [f32; 4] = std::array::from_fn(|i| {
                                    (w0 * col[0][i] + w1 * col[1][i] + w2 * col[2][i]) * s[i]
                                });
                                let keep = 1.0 - src[3];
                                for i in 0..4 {
                                    dst[i] = src[i] + dst[i] * keep;
                                }
                            }
                        }
                    }
                }
            });
        }
    });
    acc.iter()
        .flat_map(|c| [c[0], c[1], c[2]].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8))
        .collect()
}

/// The end card over whatever was drawn, `fade` 0..1 of the way up.
fn end_card(ctx: &egui::Context, screen: Rect, fade: f32) {
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Debug,
        egui::Id::new("end card"),
    ));
    painter.rect_filled(screen, 0.0, GROUND.gamma_multiply(fade));
    let unit = screen.width().min(screen.height());
    let c = screen.center();
    let rise = (1.0 - fade) * unit * 0.03;
    let ink = |c: Color32| c.gamma_multiply(fade);
    painter.text(
        c + Vec2::new(0.0, -unit * 0.11 + rise),
        Align2::CENTER_CENTER,
        "Bloom",
        FontId::proportional(unit * 0.17),
        ink(FG),
    );
    painter.text(
        c + Vec2::new(0.0, unit * 0.06 + rise),
        Align2::CENTER_CENTER,
        "Early Access — $19",
        FontId::proportional(unit * 0.062),
        ink(FG),
    );
    painter.line_segment(
        [
            c + Vec2::new(-unit * 0.12, unit * 0.135 + rise),
            c + Vec2::new(unit * 0.12, unit * 0.135 + rise),
        ],
        egui::Stroke::new(1.5_f32, ink(LINE)),
    );
    painter.text(
        c + Vec2::new(0.0, unit * 0.2 + rise),
        Align2::CENTER_CENTER,
        "bitdepth.audio",
        FontId::proportional(unit * 0.058),
        ink(TEAL),
    );
}

fn ffmpeg(bin: &Path, cut: &Cut, main: &Path, out: &Path) -> std::process::Child {
    Command::new(bin)
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-s"])
        .arg(format!("{}x{}", cut.width, cut.height))
        .args(["-r", &FPS.to_string(), "-i", "-", "-i"])
        .arg(main)
        .args(["-map", "0:v", "-map", "1:a", "-t", &SECONDS.to_string()])
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "slow",
            "-crf",
            "16",
            "-profile:v",
            "high",
        ])
        .args([
            "-pix_fmt",
            "yuv420p",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
        ])
        .args(["-color_trc", "bt709", "-vf", "scale=out_color_matrix=bt709"])
        .args(["-af", &format!("afade=t=out:st={}:d=0.8", SECONDS - 0.8)])
        .args([
            "-c:a",
            "aac",
            "-b:a",
            "256k",
            "-ar",
            "48000",
            "-movflags",
            "+faststart",
        ])
        .arg(out)
        .stdin(Stdio::piped())
        .spawn()
        .expect("could not start ffmpeg")
}

fn poster(bin: &Path, cut: &Cut, rgb: &[u8], out: &Path) {
    let mut child = Command::new(bin)
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-s"])
        .arg(format!("{}x{}", cut.width, cut.height))
        .args(["-i", "-", "-frames:v", "1"])
        .arg(out)
        .stdin(Stdio::piped())
        .spawn()
        .expect("could not start ffmpeg");
    child.stdin.take().unwrap().write_all(rgb).unwrap();
    assert!(
        child.wait().unwrap().success(),
        "ffmpeg could not write {}",
        out.display()
    );
}

#[test]
#[ignore = "makes the launch clip: scripts/promo/launch-clip.sh"]
fn promo_launch_clip() {
    let (project, stems, main) = (
        env_path("PROMO_PROJECT"),
        env_path("PROMO_STEMS"),
        env_path("PROMO_MAIN"),
    );
    let (bin, out) = (env_path("PROMO_FFMPEG"), env_path("PROMO_OUT"));
    // PROMO_STILLS=1,9.5,18.5: write only those moments, as PNGs, to look at.
    let stills: Option<Vec<f64>> = std::env::var("PROMO_STILLS")
        .ok()
        .map(|s| s.split(',').filter_map(|t| t.parse().ok()).collect());
    let target_override = std::env::var("PROMO_TARGET").ok().map(|v| {
        let n: Vec<f32> = v.split(',').map(|x| x.parse().unwrap()).collect();
        (n[0], n[1], n[2])
    });
    let only: Option<String> = std::env::var("PROMO_CUT").ok();
    // PROMO_CAM=yaw,pitch,distance,yaw,pitch,distance: try another camera move.
    let cam_override = std::env::var("PROMO_CAM").ok().map(|v| {
        let n: Vec<f32> = v.split(',').map(|x| x.parse().unwrap()).collect();
        ((n[0], n[1], n[2]), (n[3], n[4], n[5]))
    });
    std::fs::create_dir_all(&out).unwrap();

    let session = crate::projects::read(&project).unwrap();
    let tracks: Vec<_> = session.tracks.iter().cloned().collect();
    let peaks: HashMap<u32, Vec<f32>> = tracks
        .iter()
        .filter_map(|t| Some((t.id, stem_peaks(&stem_for(&stems, &t.name)?))))
        .collect();
    assert!(
        !peaks.is_empty(),
        "no stems in {} match the tracks",
        stems.display()
    );
    let st = test_shared(tracks.clone());
    let drums = tracks
        .iter()
        .find(|t| t.name == "Drums")
        .map_or(tracks[0].id, |t| t.id);
    crate::studio::select(&st, drums);
    let keys = Keymap {
        chords: Chords::Mac,
        ..Keymap::defaults()
    };
    let bpm = session.transport.tempo;

    for cut in CUTS
        .iter()
        .filter(|c| only.as_deref().is_none_or(|o| o == c.name))
    {
        let ctx = egui::Context::default();
        studio_look(&ctx);
        ctx.set_pixels_per_point(cut.ppp);
        let screen = Rect::from_min_size(
            Pos2::ZERO,
            Vec2::new(cut.width as f32 / cut.ppp, cut.height as f32 / cut.ppp),
        );
        let (mut bar, mut mixer, mut view) =
            (TopBar::default(), Mixer::default(), Arrange::default());
        view.mode = arrange::ViewMode::Room;
        let mut textures = HashMap::new();
        let mut enc = stills.is_none().then(|| {
            ffmpeg(
                &bin,
                cut,
                &main,
                &out.join(format!("bloom-launch-{}.mp4", cut.name)),
            )
        });
        let frames = (SECONDS * FPS as f64).round() as usize;
        let wanted: Option<Vec<usize>> = stills.as_ref().map(|v| {
            v.iter()
                .map(|t| (t * FPS as f64).round() as usize)
                .collect()
        });
        let poster_frame = (cut.poster_at * FPS as f64).round() as usize;
        for f in 0..frames {
            // Stills still step every frame before them: the room animates.
            if wanted
                .as_ref()
                .is_some_and(|w| f > *w.iter().max().unwrap())
            {
                break;
            }
            let t = f as f64 / FPS as f64;
            let room_t = t.min(ROOM_SECONDS);
            let mut s = snapshot(&st);
            s.transport = session.transport.clone();
            s.folder = "/Projects/Launch".into();
            s.device.sample_rate = 48_000.0;
            let playing = t < ROOM_SECONDS;
            s.activity = if playing {
                Activity::Playing
            } else {
                Activity::Idle
            };
            s.position = room_t;
            s.beat = room_t * bpm / 60.0;
            let meters = Meters {
                tracks: peaks
                    .iter()
                    .map(|(id, p)| {
                        (
                            *id,
                            if playing {
                                p.get(f).copied().unwrap_or(0.0)
                            } else {
                                0.0
                            },
                        )
                    })
                    .collect(),
                main: 0.0,
                input: 0.0,
            };
            let (from, to) = cam_override.unwrap_or((cut.from, cut.to));
            let k = smooth(room_t / ROOM_SECONDS);
            view.room.cam.reset_goal = None;
            view.room.cam.yaw = lerp(from.0, to.0, k);
            view.room.cam.pitch = lerp(from.1, to.1, k);
            view.room.cam.distance = lerp(from.2, to.2, k);
            let (tx, ty, tz) = target_override.unwrap_or(cut.target);
            view.room.cam.target = crate::arrange::room::math::Vec3::new(tx, ty, tz);

            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(1.0 + t),
                predicted_dt: 1.0 / FPS as f32,
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| {
                egui::TopBottomPanel::top("bar")
                    .exact_height(topbar::HEIGHT)
                    .frame(
                        egui::Frame::none()
                            .fill(PANEL)
                            .inner_margin(egui::Margin::symmetric(8.0, 0.0))
                            .stroke(egui::Stroke::new(1.0_f32, LINE)),
                    )
                    .show(ctx, |ui| {
                        bar.show(ui, &s, &st, &keys);
                    });
                let mcx = mixer::Ctx {
                    io: &s.io,
                    output: &s.device.output,
                    rec_db: -60.0,
                    meters: &meters,
                    flash: None,
                    keys: &keys,
                };
                egui::TopBottomPanel::bottom("mixer")
                    .frame(
                        egui::Frame::none()
                            .fill(PANEL)
                            .stroke(egui::Stroke::new(1.0_f32, LINE)),
                    )
                    .exact_height(mixer::BAR_H)
                    .show(ctx, |ui| {
                        mixer.show(ui, &s, &st, &mcx);
                    });
                let acx = arrange::Ctx {
                    rec_db: -60.0,
                    input_peak: 0.0,
                    draw_mode: false,
                    follow: true,
                    meters: &meters.tracks,
                    dragging_from_browser: false,
                    keys: &keys,
                };
                let resp = egui::CentralPanel::default()
                    .frame(egui::Frame::none().fill(GROUND))
                    .show(ctx, |ui| view.show(ui, &s, &st, &acx));
                view.show_mode_switcher(ctx, resp.response.rect);
                if t >= ROOM_SECONDS {
                    end_card(ctx, screen, smooth((t - ROOM_SECONDS) / CARD_FADE));
                }
            });
            apply(&mut textures, &output.textures_delta);
            let take = match &wanted {
                Some(w) => w.contains(&f),
                None => true,
            };
            if take {
                let prims = ctx.tessellate(output.shapes, output.pixels_per_point);
                let rgb = paint(&prims, &textures, cut.ppp, (cut.width, cut.height), GROUND);
                if let Some(child) = &mut enc {
                    child.stdin.as_mut().unwrap().write_all(&rgb).unwrap();
                }
                if wanted.is_some() {
                    poster(
                        &bin,
                        cut,
                        &rgb,
                        &out.join(format!("still-{}-{:05.2}.png", cut.name, t)),
                    );
                } else if f == poster_frame {
                    poster(
                        &bin,
                        cut,
                        &rgb,
                        &out.join(format!("bloom-launch-{}-poster.png", cut.name)),
                    );
                }
            }
            for id in &output.textures_delta.free {
                textures.remove(id);
            }
            if f % FPS == 0 {
                eprintln!("{} {:.0} s", cut.name, t);
            }
        }
        if let Some(mut child) = enc {
            drop(child.stdin.take());
            assert!(
                child.wait().unwrap().success(),
                "ffmpeg failed on {}",
                cut.name
            );
        }
    }
}
