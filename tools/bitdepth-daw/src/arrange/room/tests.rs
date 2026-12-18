//! Unit, end-to-end pointer interaction, and 167-track performance tests for `RoomView`.

use super::*;
use crate::automation::{self, Param};
use crate::session::Track;
use crate::studio::{snapshot, test_shared};
use eframe::egui::{Event, Modifiers, PointerButton};

fn run_room_frame(
    ctx: &egui::Context,
    room: &mut RoomView,
    st: &Shared,
    meters: &[(u32, f32)],
    dragging_from_browser: bool,
    time: f64,
    events: Vec<Event>,
) {
    let s = snapshot(st);
    let keys = Keymap::defaults();
    let mut modifiers = Modifiers::NONE;
    for ev in &events {
        match ev {
            Event::PointerButton { modifiers: m, .. } | Event::Key { modifiers: m, .. } => {
                modifiers = *m;
            }
            _ => {}
        }
    }
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0))),
            time: Some(time),
            modifiers,
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                room.show(ui, &s, st, meters, dragging_from_browser, &keys);
            });
        },
    );
}

#[test]
fn empty_session_renders_empty_room_and_adding_tracks_populates_hits() {
    let st = test_shared(Vec::new());
    let ctx = egui::Context::default();
    let mut room = RoomView::default();

    run_room_frame(&ctx, &mut room, &st, &[], false, 1.0, Vec::new());
    assert!(room.hits.is_empty(), "empty session must render an empty 3D room");

    let mut t1 = Track::new(1, Kind::Midi, "Chime".into());
    t1.inserts.push(crate::session::Insert {
        uid: 10,
        plugin: "chime".into(),
        stereo_outputs: 1,
        name: "Bitdepth Chime".into(),
        vendor: "Bitdepth Audio".into(),
        bypass: false,
        state: Default::default(),
        values: Default::default(),
        mpe_bend: crate::session::MPE_BEND,
    });
    let t2 = Track::new(2, Kind::Audio, "Lead Vox".into());
    let st2 = test_shared(vec![t1, t2]);

    run_room_frame(&ctx, &mut room, &st2, &[(1, 0.4), (2, 0.2)], false, 1.1, Vec::new());
    assert_eq!(room.hits.len(), 2);
    assert_ne!(room.hits[0].rect.center(), room.hits[1].rect.center());
    let drop_on_first = room.drop_at(room.hits[0].rect.center()).unwrap();
    assert_eq!(drop_on_first.track.map(|(id, _)| id), Some(1));
}

#[test]
fn floor_drag_updates_pan_volume_send_and_persists_in_one_undo_step() {
    let st = test_shared(vec![
        Track::new(1, Kind::Midi, "Keys".into()),
        Track::new(2, Kind::Return, "Verb".into()),
    ]);
    let mut room = RoomView::default();

    room.set_track_floor_pos(&st, 1, Some(2), -1.5, 1.2);
    room.set_track_floor_pos(&st, 1, Some(2), 2.2, 0.0);
    room.set_track_floor_pos(&st, 1, Some(2), 2.6, -2.0);

    let s_after = snapshot(&st);
    assert_eq!(s_after.can_undo, Some("Move in room"));
    assert!((s_after.tracks[0].pan - x_to_pan(2.6)).abs() < 1e-4);
    assert!((s_after.tracks[0].volume_db - z_to_volume(-2.0)).abs() < 1e-3);
    assert_eq!(s_after.tracks[0].room_pos, Some([2.6, -2.0]));
    assert!((s_after.tracks[0].send_db(2) - z_to_send_db(-2.0)).abs() < 1e-3);

    let _ = studio::set_param(&st, 1, Param::Pan, automation::pan_norm(-0.75));
    let s_pan = snapshot(&st);
    room.resolve_positions(&s_pan.tracks);
    assert!((room.pos_cache[0].1.0 - pan_to_x(-0.75)).abs() < 1e-4);
    assert!((room.pos_cache[0].1.1 - -2.0).abs() < 1e-4);

    studio::undo(&st);
    studio::undo(&st);
    let s_undone = snapshot(&st);
    assert_eq!(s_undone.tracks[0].room_pos, None);
    assert!((s_undone.tracks[0].pan - 0.0).abs() < 1e-4);
}

#[test]
fn pointer_drag_on_canvas_moves_instrument_and_updates_mix() {
    let st = test_shared(vec![Track::new(1, Kind::Midi, "Keys".into())]);
    let ctx = egui::Context::default();
    let mut room = RoomView::default();

    run_room_frame(&ctx, &mut room, &st, &[], false, 1.0, Vec::new());
    let start_pos = room.hits[0].rect.center();
    let end_pos = start_pos + Vec2::new(120.0, -45.0);

    run_room_frame(&ctx, &mut room, &st, &[], false, 1.05, vec![Event::PointerMoved(start_pos)]);
    run_room_frame(
        &ctx,
        &mut room,
        &st,
        &[],
        false,
        1.10,
        vec![Event::PointerButton {
            pos: start_pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
    );
    run_room_frame(&ctx, &mut room, &st, &[], false, 1.15, vec![Event::PointerMoved(end_pos)]);
    run_room_frame(
        &ctx,
        &mut room,
        &st,
        &[],
        false,
        1.20,
        vec![Event::PointerButton {
            pos: end_pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
    );

    let after = snapshot(&st);
    assert_eq!(after.can_undo, Some("Move in room"));
    assert!(after.tracks[0].room_pos.is_some());
    assert!(after.tracks[0].pan.abs() > 0.05);
}

#[test]
fn double_click_bay_focuses_cluster_and_escape_exits() {
    let tracks: Vec<Track> = (1..=40)
        .map(|i| Track::new(i, Kind::Audio, format!("Vocal {i}")))
        .collect();
    let st = test_shared(tracks);
    let ctx = egui::Context::default();
    let mut room = RoomView::default();

    run_room_frame(&ctx, &mut room, &st, &[], false, 1.0, Vec::new());
    assert_eq!(room.filter, RoomFilter::Groups);
    assert_eq!(room.hits.len(), 1);
    let bay_pos = room.hits[0].rect.center();

    run_room_frame(&ctx, &mut room, &st, &[], false, 1.05, vec![Event::PointerMoved(bay_pos)]);
    for t in [1.08, 1.12, 1.16, 1.20] {
        let pressed = t == 1.08 || t == 1.16;
        run_room_frame(
            &ctx,
            &mut room,
            &st,
            &[],
            false,
            t,
            vec![Event::PointerButton {
                pos: bay_pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }],
        );
    }
    assert_eq!(room.focused_cluster, Some(ClusterKey::VocalBooth));
    assert_eq!(room.hits.len(), 40);

    run_room_frame(
        &ctx,
        &mut room,
        &st,
        &[],
        false,
        1.30,
        vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert_eq!(room.focused_cluster, None);
    assert_eq!(room.hits.len(), 1);
}

#[test]
fn alt_click_auditions_midi_instrument_and_releases() {
    let st = test_shared(vec![Track::new(1, Kind::Midi, "Keys".into())]);
    let ctx = egui::Context::default();
    let mut room = RoomView::default();

    run_room_frame(&ctx, &mut room, &st, &[], false, 1.0, Vec::new());
    let hit_pos = room.hits[0].rect.center();

    run_room_frame(&ctx, &mut room, &st, &[], false, 1.05, vec![Event::PointerMoved(hit_pos)]);
    run_room_frame(
        &ctx,
        &mut room,
        &st,
        &[],
        false,
        1.10,
        vec![Event::PointerButton {
            pos: hit_pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::ALT,
        }],
    );
    run_room_frame(
        &ctx,
        &mut room,
        &st,
        &[],
        false,
        1.14,
        vec![Event::PointerButton {
            pos: hit_pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::ALT,
        }],
    );
    assert_eq!(snapshot(&st).active_notes, vec![(1, 60)]);
    assert!(room.is_animating());

    // After audition duration (0.22s), note releases cleanly.
    run_room_frame(&ctx, &mut room, &st, &[], false, 1.50, Vec::new());
    assert!(snapshot(&st).active_notes.is_empty());
}

#[test]
fn switching_projects_resets_state_and_large_session_reuses_scene_pool() {
    let mut t1 = Track::new(1, Kind::Audio, "Gtr".into());
    t1.room_pos = Some([2.0, -1.0]);
    let st = test_shared(vec![t1]);
    let ctx = egui::Context::default();
    let mut room = RoomView::default();

    let mut s1 = snapshot(&st);
    s1.folder = "/tmp/project-a".into();
    let keys = Keymap::defaults();
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                room.show(ui, &s1, &st, &[], false, &keys);
            });
        },
    );
    assert_eq!(room.filter, RoomFilter::All);

    // 167 tracks auto-group in Groups mode, and switching to All reuses the Scene3D object pool.
    let tracks: Vec<Track> = (1..=167)
        .map(|i| Track::new(i, Kind::Audio, format!("Track {i}")))
        .collect();
    let st2 = test_shared(tracks);
    let mut s2 = snapshot(&st2);
    s2.folder = "/tmp/project-b".into();
    for frame in 0..6 {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0))),
                time: Some(2.0 + frame as f64 * 0.05),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    room.show(ui, &s2, &st2, &[], false, &keys);
                });
            },
        );
    }
    assert_eq!(room.filter, RoomFilter::Groups);
    assert_eq!(room.pos_cache.len(), 167);
    assert!(!room.hits.is_empty() && room.hits.len() <= 9);

    room.filter_user_set = true;
    room.filter = RoomFilter::All;
    for frame in 0..6 {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0))),
                time: Some(3.0 + frame as f64 * 0.05),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    room.show(ui, &s2, &st2, &[], false, &keys);
                });
            },
        );
    }
    let cap_first = room.scene.objects_capacity();
    assert_eq!(cap_first, 168); // 167 tracks + Mix Desk object
    for frame in 6..12 {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0))),
                time: Some(3.0 + frame as f64 * 0.05),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    room.show(ui, &s2, &st2, &[], false, &keys);
                });
            },
        );
    }
    assert_eq!(room.scene.objects_capacity(), cap_first);
}

#[test]
fn double_click_mix_desk_opens_timeline_or_mixer() {
    let st = test_shared(vec![Track::new(1, Kind::Midi, "Keys".into())]);
    let ctx = egui::Context::default();
    let mut room = RoomView::default();

    run_room_frame(&ctx, &mut room, &st, &[], false, 1.0, Vec::new());
    let screen_r = room.desk_vis.screen_rect.expect("screen rect must project");
    let faders_r = room.desk_vis.faders_rect.expect("faders rect must project");
    let screen_pos = screen_r.center();
    let faders_pos = Pos2::new(faders_r.center().x, faders_r.bottom() - 4.0);
    assert!(!screen_r.contains(faders_pos));

    // Double-click Mix Desk screen -> switches to Timeline.
    run_room_frame(&ctx, &mut room, &st, &[], false, 1.05, vec![Event::PointerMoved(screen_pos)]);
    for (t, pressed) in [(1.08, true), (1.11, false), (1.14, true), (1.17, false)] {
        run_room_frame(
            &ctx,
            &mut room,
            &st,
            &[],
            false,
            t,
            vec![Event::PointerButton {
                pos: screen_pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }],
        );
    }
    assert!(room.switch_to_timeline);

    // Double-click Mix Desk faders -> opens Mixer.
    room.cam = Camera::default();
    run_room_frame(&ctx, &mut room, &st, &[], false, 2.0, Vec::new());
    let faders_r2 = room.desk_vis.faders_rect.unwrap();
    let faders_pos2 = Pos2::new(faders_r2.center().x, faders_r2.bottom() - 4.0);
    run_room_frame(&ctx, &mut room, &st, &[], false, 2.05, vec![Event::PointerMoved(faders_pos2)]);
    for (t, pressed) in [(2.08, true), (2.11, false), (2.14, true), (2.17, false)] {
        run_room_frame(
            &ctx,
            &mut room,
            &st,
            &[],
            false,
            t,
            vec![Event::PointerButton {
                pos: faders_pos2,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }],
        );
    }
    assert!(room.open_mixer);
}

#[test]
fn room_pos_persists_across_session_json_round_trip() {
    let mut t = Track::new(1, Kind::Midi, "Chime".into());
    t.room_pos = Some([1.75, -1.25]);
    let session = crate::session::Session {
        next: 2,
        tracks: vec![t].into(),
        ..Default::default()
    };
    let encoded = serde_json::to_vec(&session).unwrap();
    let decoded = crate::session::Session::parse(&encoded).unwrap();
    assert_eq!(decoded.tracks[0].room_pos, Some([1.75, -1.25]));
}
