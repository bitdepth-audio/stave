//! The native studio window (eframe/egui, as stave-play): a transport
//! bar (see `topbar.rs`; I/O lives in the ⌘, settings window) over
//! the arrangement (a header and a waveform lane per track). It drives
//! the engine in `studio.rs` directly; the local API keeps running for
//! the CLI and agents.

mod admin;
mod midi;

use eframe::egui::{self, Color32, Stroke};

use crate::arrange::{self, Arrange};
use crate::browser::Browser;
use crate::capture_window::CaptureWindow;
use crate::dock::Dock;
use crate::keys::{Command, Keymap};
use crate::mixer::{self, Detail, Mixer};
use crate::piano::PianoRoll;
use crate::projects::dialogs::ProjectUi;
use crate::session::Kind;
use crate::settings::Settings;
use crate::studio::{self, Meters, Shared, Snapshot};
use crate::theme::*;
use crate::topbar::{self, TopBar};

pub struct Studio {
    st: Shared,
    api: String,
    mixer: Mixer,
    arrange: Arrange,
    meter: f32,
    flash: Option<String>,
    /// The studio's error as last seen.
    studio_error: Option<String>,
    keys: Keymap,
    bar: TopBar,
    settings: Settings,
    dock: Dock,
    capture: CaptureWindow,
    /// Plugin development: builds, reloads, checks (☰ → Develop plugins…).
    develop: crate::develop::window::DevelopWindow,
    /// ⌘Q was pressed: close the window (next frame, with the context at hand).
    quit: bool,
    piano: PianoRoll,
    /// Controllers (every MIDI source, hot-plugged); `None` if CoreMIDI refused.
    _midi: Option<midi::MidiInput>,
    projects: ProjectUi,
    browser: Browser,
    export: crate::export::Dialog,
    about: crate::about::About,
    updates: crate::update::Updates,
    /// "Send crash report?" for the last run, if it crashed.
    crash: crate::crash::Offer,
    /// The chat window (⌘K).
    chat: crate::chat::Chat,
    /// Settings management, plug-in rescans and the like (the menu bar's).
    admin: admin::Admin,
}

impl Studio {
    fn new(
        cc: &eframe::CreationContext<'_>,
        st: Shared,
        api: String,
        crashed: Option<std::path::PathBuf>,
    ) -> Self {
        let mut v = egui::Visuals::dark();
        v.panel_fill = PANEL;
        v.window_fill = PANEL;
        v.extreme_bg_color = GROUND;
        v.widgets.inactive.bg_fill = RAISE;
        v.widgets.inactive.weak_bg_fill = RAISE;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, LINE);
        v.widgets.hovered.weak_bg_fill = Color32::from_rgb(30, 39, 57);
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(58, 71, 99));
        v.selection.bg_fill = Color32::from_rgb(40, 70, 80);
        v.override_text_color = Some(FG);
        cc.egui_ctx.set_visuals(v);
        let repaint = cc.egui_ctx.clone();
        studio::on_change(&st, move || repaint.request_repaint());
        let midi = midi::MidiInput::open(st.clone(), cc.egui_ctx.clone());
        crate::fonts::install(&cc.egui_ctx);
        let (keys, keys_problem) = Keymap::load();
        crate::menubar::install(&cc.egui_ctx, &keys);
        Studio {
            st,
            api,
            mixer: Mixer::default(),
            arrange: Arrange::default(),
            meter: -60.0,
            flash: keys_problem,
            studio_error: None,
            keys,
            bar: TopBar::default(),
            settings: Settings::default(),
            dock: Dock::default(),
            piano: PianoRoll::default(),
            quit: false,
            capture: CaptureWindow::default(),
            _midi: midi,
            projects: ProjectUi::default(),
            browser: Browser::default(),
            export: crate::export::Dialog::default(),
            about: crate::about::About::default(),
            updates: crate::update::Updates::new(),
            crash: crate::crash::Offer::new(crashed),
            admin: admin::Admin::default(),
            chat: crate::chat::Chat::default(),
            develop: Default::default(),
        }
    }

    fn act(&mut self, r: Result<(), String>) {
        if let Err(e) = r {
            self.flash = Some(e);
        }
    }

    fn run(&mut self, c: Command, s: &Snapshot) {
        crate::crash::breadcrumb(c.title());
        if admin::handles(c) {
            let held = admin::Held {
                keys: &mut self.keys,
                browser: &mut self.browser,
            };
            self.flash = self.admin.run(c, s, &self.st, held).unwrap_or_else(Some);
            return;
        }
        let r = match c {
            Command::NewAudioTrack => {
                studio::new_track(&self.st, Kind::Audio);
                Ok(())
            }
            Command::NewMidiTrack => {
                studio::new_track(&self.st, Kind::Midi);
                Ok(())
            }
            Command::NewReturnTrack => {
                studio::new_track(&self.st, Kind::Return);
                Ok(())
            }
            Command::PlayStop => match s.activity {
                studio::Activity::Idle => studio::start_play(&self.st),
                studio::Activity::Playing | studio::Activity::Recording => {
                    studio::stop(&self.st);
                    Ok(())
                }
                studio::Activity::Capturing => {
                    studio::cancel_capture(&self.st);
                    Ok(())
                }
                studio::Activity::Rendering => Err("wait for the render to finish".into()),
            },
            Command::Record => {
                if s.activity.is_recording() {
                    studio::stop(&self.st);
                    Ok(())
                } else {
                    studio::start_record(&self.st)
                }
            }
            Command::DeleteTrack => {
                match s.selected {
                    Some(id) if !s.rec_tracks.contains(&id) => studio::delete(&self.st, id),
                    _ => {}
                }
                Ok(())
            }
            Command::ToggleMixer => {
                self.mixer.show_mix = !self.mixer.show_mix;
                Ok(())
            }
            Command::DrawMode => {
                self.bar.draw = !self.bar.draw;
                Ok(())
            }
            Command::AutomationArm => {
                studio::set_auto_arm(&self.st, !s.auto_arm);
                Ok(())
            }
            Command::ReenableAutomation => {
                studio::reenable_all(&self.st);
                Ok(())
            }
            Command::Undo => {
                studio::undo(&self.st);
                Ok(())
            }
            Command::Redo => {
                studio::redo(&self.st);
                Ok(())
            }
            Command::Split => {
                self.arrange.split(&self.st, s);
                Ok(())
            }
            Command::Duplicate => {
                self.arrange.duplicate(&self.st);
                Ok(())
            }
            Command::Copy => {
                self.arrange.copy(&self.st, s);
                Ok(())
            }
            Command::Paste => {
                self.arrange.paste(&self.st, s);
                Ok(())
            }
            Command::DeleteSelection => {
                if !self.piano.delete_selection(&self.st, s) {
                    self.arrange.delete(&self.st, s);
                }
                Ok(())
            }
            Command::Settings => {
                self.settings.toggle();
                Ok(())
            }
            Command::Crossfade => studio::crossfade(&self.st, &self.arrange.clips.selected),
            // Through the window's close, so unsaved work is asked about and the quit is clean.
            Command::Quit => {
                self.quit = true;
                Ok(())
            }
            Command::CaptureHardware => {
                self.capture.toggle();
                Ok(())
            }
            Command::Develop => {
                self.develop.toggle();
                Ok(())
            }
            Command::NewProject
            | Command::OpenProject
            | Command::SaveProject
            | Command::SaveProjectAs
            | Command::SaveAsTemplate
            | Command::RevertProject
            | Command::RevealProject
            | Command::RevealBackups => self.projects.run(c, s, &self.st),
            Command::ClearRecent => studio::clear_recent(&self.st),
            Command::ToggleLoop => studio::set_transport(&self.st, |t| t.looping = !t.looping),
            Command::ToggleMetronome => {
                studio::set_transport(&self.st, |t| t.metronome = !t.metronome)
            }
            Command::ImportAudio => {
                self.import_audio(s);
                Ok(())
            }
            // Run above, by `admin`.
            Command::ExportSettings
            | Command::ImportSettings
            | Command::ResetSettings
            | Command::RevealSettings
            | Command::RevealKeyCommands
            | Command::RescanPlugins
            | Command::RevealPlugins
            | Command::Help
            | Command::ReportProblem
            | Command::RevealCrashReports => Ok(()),
            Command::ToggleBrowser => {
                self.browser.open = !self.browser.open;
                Ok(())
            }
            Command::Export => {
                self.export.toggle();
                Ok(())
            }
            Command::About => {
                self.about.open = !self.about.open;
                Ok(())
            }
            Command::Chat => {
                self.chat.toggle();
                Ok(())
            }
            Command::CheckForUpdates => {
                self.updates.check_now();
                Ok(())
            }
            Command::BounceTrack => s
                .selected
                .ok_or_else(|| "select a track to bounce".to_string())
                .and_then(|id| studio::bounce(&self.st, id).map(|_| ())),
            Command::FreezeTrack => match s.tracks.iter().find(|t| Some(t.id) == s.selected) {
                Some(t) => studio::freeze(&self.st, t.id, t.frozen.is_none()).map(|_| ()),
                None => Err("select a track to freeze".into()),
            },
        };
        self.flash = None;
        self.act(r);
    }

    /// File › Import Audio: the files picked go onto the selected audio
    /// track at the start marker (the first; the rest, or all when no
    /// audio track is selected, onto new tracks), as a drop from Finder does.
    fn import_audio(&mut self, s: &Snapshot) {
        let Some(files) = crate::finder::FileDialog::new()
            .set_title("Import Audio")
            .add_filter("Audio", crate::projects::decode::EXTENSIONS)
            .pick_files()
        else {
            return;
        };
        let mut track = s.selected.filter(|id| {
            s.tracks
                .iter()
                .any(|t| t.id == *id && t.kind == Kind::Audio)
        });
        for f in files {
            self.browser
                .import(&self.st, f, track.take(), s.transport.start);
        }
    }

    /// What the menu bar shows that follows the studio and the window.
    fn menu_state(&self, s: &Snapshot) -> crate::menubar::State {
        let selected = s.tracks.iter().find(|t| Some(t.id) == s.selected);
        crate::menubar::State {
            undo: s.can_undo,
            redo: s.can_redo,
            playing: s.activity.is_playing(),
            recording: s.activity.is_recording(),
            looping: s.transport.looping,
            metronome: s.transport.metronome,
            mixer: self.mixer.show_mix,
            browser: self.browser.open,
            draw: self.bar.draw,
            auto_arm: s.auto_arm,
            track: selected.is_some(),
            frozen: selected.is_some_and(|t| t.frozen.is_some()),
            dirty: s.dirty,
            recent: s
                .recent
                .iter()
                .filter(|d| d.display().to_string() != s.folder)
                .cloned()
                .collect(),
        }
    }
}

/// Frames the window has drawn since launch (GET /api/frames): the GUI's
/// frame rate, which sets most of its idle CPU.
pub static FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Why the last frame asked for the full frame rate (bits in [`AWAKE_NAMES`] order).
pub static AWAKE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub const AWAKE_NAMES: [&str; 7] = [
    "busy",
    "capture",
    "settings",
    "meter tail",
    "main signal",
    "track signal",
    "monitoring",
];

impl eframe::App for Studio {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        studio::poll(&self.st);
        if std::mem::take(&mut self.quit) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if let Some(p) = studio::just_blocked(&self.st) {
            let name = std::path::Path::new(&p)
                .file_stem()
                .map_or(p.clone(), |n| n.to_string_lossy().into_owned());
            self.flash = Some(format!("{name} crashed Bitdepth while loading, so safe mode turned it off (click it in the Inserts to try again)"));
        }
        let s = studio::snapshot(&self.st);
        let m: Meters = studio::meters(&self.st);
        let db = if m.input > 0.0 {
            20.0 * m.input.log10()
        } else {
            -120.0
        };
        let elapsed = ctx.input(|i| i.unstable_dt).clamp(0.0, 0.5);
        self.meter = db.max(self.meter - 50.0 * elapsed);
        // The studio's standing error shows until it clears (then its flash goes too).
        if s.error != self.studio_error {
            if s.error.is_some() || self.flash == self.studio_error {
                self.flash.clone_from(&s.error);
            }
            self.studio_error.clone_from(&s.error);
        }
        // Keyboard commands from the keymap (plain keys wait while a name is being typed).
        let typing = ctx.wants_keyboard_input();
        for c in ctx.input(|i| self.keys.pressed(i, typing)) {
            self.run(c, &s);
        }
        // The menu bar's picks, through the same commands.
        for a in crate::menubar::take() {
            match a {
                crate::menubar::Action::Run(c) => self.run(c, &s),
                crate::menubar::Action::OpenRecent(dir) => ctx.data_mut(|d| {
                    d.insert_temp(egui::Id::new(crate::projects::menu::OPEN_RECENT), dir)
                }),
            }
        }
        let mut fired = Vec::new();
        egui::TopBottomPanel::top("bar")
            .exact_height(topbar::HEIGHT)
            .frame(
                egui::Frame::none()
                    .fill(PANEL)
                    .inner_margin(egui::Margin::symmetric(8.0, 0.0))
                    .stroke(Stroke::new(1.0, LINE)),
            )
            .show(ctx, |ui| {
                fired = self.bar.show(ui, &s, &self.st, &self.keys);
            });
        for c in fired {
            self.run(c, &s);
        }
        if let Some(e) = ctx.data_mut(|d| d.remove_temp::<String>(egui::Id::new("topbar.error"))) {
            self.flash = Some(e);
        }
        if let Some(e) = self.projects.show(ctx, &s, &self.st) {
            self.flash = Some(e);
        }
        if let Some(n) = self.admin.poll(&self.st, &mut self.browser) {
            self.flash = Some(n);
        }
        if let Some(n) = self.admin.show(
            ctx,
            &s,
            &self.st,
            admin::Held {
                keys: &mut self.keys,
                browser: &mut self.browser,
            },
        ) {
            self.flash = Some(n);
        }
        crate::crash::note_plugins(&s.tracks);
        self.updates.tick();
        self.about.show(ctx);
        if let Some(e) = self.chat.show(ctx, &self.st, &s.folder, &self.api) {
            self.flash = Some(e);
        }
        if let Some(e) = self.updates.show(ctx) {
            self.flash = Some(e);
        }
        if let Some(e) = self.crash.show(ctx) {
            self.flash = Some(e);
        }
        // The browser runs down the left, beside the arrangement and the mixer.
        if let Some(e) = self.browser.poll(&s) {
            self.flash = Some(e);
        }
        if self.browser.open {
            if let Some(e) = self.browser.show(ctx, &s, &self.st) {
                self.flash = Some(e);
            }
        }
        if self.settings.open {
            if let Some(e) = self
                .settings
                .show(ctx, &s, &self.st, &self.api, &self.updates)
            {
                self.flash = Some(e);
            }
        }
        if self.capture.open {
            if let Some(e) = self.capture.show(ctx, &s, &self.st) {
                self.flash = Some(e);
            }
        }
        if self.develop.open {
            if let Some(e) = self.develop.show(ctx, &s, &self.st) {
                self.flash = Some(e);
            }
        }
        if let Some(e) = self
            .export
            .show(ctx, &s, &self.st, &self.arrange.clips.selected)
        {
            self.flash = Some(e);
        }
        if let Some(e) = self.mixer.error.take() {
            self.flash = Some(e);
        }
        let cx = mixer::Ctx {
            io: &s.io,
            output: &s.device.output,
            rec_db: self.meter,
            meters: &m,
            flash: self.flash.as_deref(),
        };
        // Drag the mixer's top edge to resize it (only the bar shows when every section is closed).
        let returns = s.tracks.iter().filter(|t| t.is_return()).count();
        let longest = s.tracks.iter().map(|t| t.inserts.len()).max().unwrap_or(0);
        if let Some(uid) = self.mixer.expand.take() {
            self.dock.expanded = Some(uid);
        }
        // An expanded plugin sets the panel to its full size (within the window).
        let expanded_h = self
            .dock
            .expanded_height()
            .filter(|_| self.mixer.detail == Detail::Devices)
            .map(|h| (h + mixer::BAR_H).min(ctx.screen_rect().height() - topbar::HEIGHT - 24.0));
        let panel = egui::TopBottomPanel::bottom(if self.mixer.detail != Detail::Mixer {
            "detail"
        } else {
            "mixer"
        })
        .frame(
            egui::Frame::none()
                .fill(PANEL)
                .stroke(Stroke::new(1.0, LINE)),
        );
        let panel = if let Some(h) = expanded_h {
            panel.exact_height(h)
        } else if self.mixer.open() {
            let max =
                (ctx.screen_rect().height() - 160.0).max(self.mixer.min_height(returns, longest));
            panel
                .resizable(true)
                .min_height(self.mixer.min_height(returns, longest))
                .max_height(max)
                .default_height(self.mixer.natural_height(returns, longest).min(
                    ctx.screen_rect().height()
                        * if self.mixer.detail != Detail::Mixer {
                            0.48
                        } else {
                            0.42
                        },
                ))
        } else {
            panel.exact_height(mixer::BAR_H)
        };
        // The device dock takes the panel's body when Devices is on; its
        // native faces hide under egui overlays.
        let covered = self.settings.open
            || self.export.open
            || self.capture.open
            || self.about.open
            || self.mixer.picking()
            || self.projects.asking()
            || self.chat.covers()
            || self.admin.asking()
            || self.develop.open
            || s.strip_view.is_some();
        let docked = panel
            .show(ctx, |ui| {
                self.mixer.show(ui, &s, &self.st, &cx);
                let full = ui.max_rect();
                let body = egui::Rect::from_min_max(
                    egui::pos2(full.left(), full.top() + mixer::BAR_H),
                    full.max,
                );
                match self.mixer.detail {
                    Detail::Clip => self.piano.show(ui, body, &s, &self.st),
                    Detail::Effects => self.mixer.effects(ui, body, &s, &self.st),
                    _ => {}
                }
                self.mixer.picker(ui.ctx(), &self.st);
                // The detail views paint rather than allocate; claim the whole
                // panel so it keeps its height instead of shrinking to its minimum.
                ui.expand_to_include_rect(full);
                let area = (self.mixer.detail == Detail::Devices).then_some((ui, body));
                self.dock
                    .show(area, frame, &s, &self.st, &mut self.mixer.focus, covered)
            })
            .inner;
        if let Some(e) = docked {
            self.flash = Some(e);
        }
        let acx = arrange::Ctx {
            rec_db: self.meter,
            input_peak: m.input,
            draw_mode: self.bar.draw,
            follow: self.bar.follow,
            keys: &self.keys,
        };
        let added = egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(GROUND))
            .show(ctx, |ui| self.arrange.show(ui, &s, &self.st, &acx))
            .inner;
        if let Some(c) = added {
            self.run(c, &s);
        }
        if std::mem::take(&mut self.arrange.stop_following) {
            self.bar.follow = false;
        }
        if std::mem::take(&mut self.arrange.open_effects) {
            self.mixer.detail = Detail::Effects;
        }
        // Files dropped from Finder or dragged from the browser.
        if let Some(e) =
            crate::browser::drop::handle(ctx, &self.st, &s, &self.arrange, &mut self.browser)
        {
            self.flash = Some(e);
        }
        // A model just played (dragged, double-clicked, Play it) opens in the dock.
        if let Some(uid) = self
            .browser
            .open_device
            .take()
            .or(self.capture.open_device.take())
        {
            self.mixer.focus = Some(uid);
            self.mixer.detail = Detail::Devices;
        }
        // A MIDI clip double-clicked in the arrangement opens in the piano roll.
        if let Some(id) = self.arrange.clips.open.take() {
            self.piano.open(id);
            self.mixer.detail = Detail::Clip;
        }
        self.mixer.channel_window(ctx, &s, &self.st);
        crate::menubar::publish(self.menu_state(&s));
        // Controls not moved this frame end their automation touch.
        studio::end_frame(&self.st);
        // Stopped, an open Devices/Effects view only follows edits made in a
        // plugin's own window: 10 fps is plenty (input repaints at once).
        let watching =
            s.activity.is_idle() && matches!(self.mixer.detail, Detail::Devices | Detail::Effects);
        #[repr(u32)]
        enum AwakeReason {
            Busy = 1 << 0,
            Capture = 1 << 1,
            Settings = 1 << 2,
            MeterTail = 1 << 3,
            MainSignal = 1 << 4,
            TrackSignal = 1 << 5,
            Monitoring = 1 << 6,
        }
        let monitoring = s.tracks.iter().any(|t| {
            t.kind == Kind::Audio
                && t.plugin_input.is_none()
                && t.monitor == crate::session::Monitor::In
                && t.frozen.is_none()
        });
        let awake = (u32::from(!s.activity.is_idle()) * AwakeReason::Busy as u32)
            | (u32::from(self.capture.open) * AwakeReason::Capture as u32)
            | (u32::from(self.settings.open) * AwakeReason::Settings as u32)
            | (u32::from(self.mixer.has_visible_meter_tail(ctx.input(|i| i.time)))
                * AwakeReason::MeterTail as u32)
            | (u32::from(m.main > 0.00003) * AwakeReason::MainSignal as u32)
            | (u32::from(m.tracks.iter().any(|(_, peak)| *peak > 0.00003))
                * AwakeReason::TrackSignal as u32)
            | (u32::from(monitoring) * AwakeReason::Monitoring as u32);
        AWAKE.store(awake, std::sync::atomic::Ordering::Relaxed);
        let active = awake != 0;
        ctx.request_repaint_after(std::time::Duration::from_millis(if active {
            45
        } else if watching {
            120
        } else {
            250
        }));
    }

    /// A clean quit (no recovery offered next launch).
    #[cfg(not(target_arch = "wasm32"))]
    fn on_exit(&mut self) {
        studio::close(&self.st, true);
        self.updates.finish();
        crate::quit::now();
    }

    #[cfg(target_arch = "wasm32")]
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        studio::close(&self.st, true);
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn run(st: Shared, api: String, crashed: Option<std::path::PathBuf>) -> Result<(), String> {
    crate::quit::on_terminate(&st);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Bloom")
        .with_inner_size([1200.0, 720.0])
        .with_min_inner_size([820.0, 480.0]);
    // Bloom's own icon in the Dock: without one, eframe sets egui's "e"
    // over the bundle's. Rendered by scripts/ship/art.swift (`art icon … 512`).
    match eframe::icon_data::from_png_bytes(include_bytes!("../assets/bloom-icon.png")) {
        Ok(icon) => viewport = viewport.with_icon(icon),
        Err(e) => eprintln!("the app icon did not decode: {e}"),
    }
    // No default macOS menu: its Quit would end the process at once, past
    // the unsaved-work question and the clean shutdown. ⌘Q is a command here.
    let menu: eframe::EventLoopBuilderHook = Box::new(|b| {
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::EventLoopBuilderExtMacOS;
            b.with_default_menu(false);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = b;
    });
    let options = eframe::NativeOptions {
        viewport,
        follow_system_theme: false,
        event_loop_builder: Some(menu),
        ..Default::default()
    };
    eframe::run_native(
        "Bloom",
        options,
        Box::new(move |cc| Box::new(Studio::new(cc, st, api, crashed))),
    )
    .map_err(|e| e.to_string())
}

#[cfg(target_arch = "wasm32")]
pub async fn start_web(canvas_id: &str, st: Shared) -> Result<(), eframe::wasm_bindgen::JsValue> {
    let options = eframe::WebOptions::default();
    eframe::WebRunner::new()
        .start(
            canvas_id,
            options,
            Box::new(move |cc| Box::new(Studio::new(cc, st, String::new(), None))),
        )
        .await
}
