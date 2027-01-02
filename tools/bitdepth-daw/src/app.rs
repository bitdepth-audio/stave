//! The native studio window (eframe/egui, as stave-play): a transport
//! bar (see `topbar.rs`; I/O lives in the ⌘, settings window) over
//! the arrangement (a header and a waveform lane per track). It drives
//! the engine in `studio.rs` directly; the local API keeps running for
//! the CLI and agents.

mod admin;
mod midi;

use crate::modal::Modal;
use eframe::egui::{self, Color32, Stroke};

use crate::arrange::{self, Arrange};
use crate::browser::Browser;
use crate::capture_window::CaptureWindow;
use crate::dock::Dock;
use crate::keys::{Command, Keymap};
use crate::menubar::Action;
use crate::mixer::{self, Detail, Mixer};
use crate::piano::PianoRoll;
use crate::projects::dialogs::ProjectUi;
use crate::session::Kind;
use crate::settings::Settings;
use crate::studio::{self, Activity, Meters, Shared, Snapshot};
use crate::theme::*;
use crate::topbar::{self, TopBar};
use crate::widgets::{self, Falling};

/// The arrangement never shrinks below this (ruler and a track row) when
/// a bottom panel grows.
const ARRANGE_MIN_H: f32 = 150.0;

pub struct Studio {
    st: Shared,
    api: String,
    mixer: Mixer,
    arrange: Arrange,
    /// The input level, dB, falling.
    meter: Falling,
    flash: Option<String>,
    /// The studio's error as last seen.
    studio_error: Option<String>,
    keys: Keymap,
    bar: TopBar,
    settings: Settings,
    dock: Dock,
    /// The bottom panel's height last frame, and before a plugin was
    /// expanded (shrinking returns to it).
    panel_h: f32,
    panel_before_expand: Option<f32>,
    capture: CaptureWindow,
    /// Plugin development: builds, reloads, checks (☰ → Develop plugins…).
    develop: crate::develop::window::DevelopWindow,
    /// ⌘Q was pressed: close the window (next frame, with the context at hand).
    quit: bool,
    piano: PianoRoll,
    /// Controllers (every MIDI source, hot-plugged); `None` if the system's MIDI refused.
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
    /// DAWproject imports and exports running off the window's thread:
    /// what to say when each is done.
    interchange: Vec<std::sync::mpsc::Receiver<Result<String, String>>>,
    /// Wakes the window when a plugin editor's X connection has input
    /// (stave-host's main loop; `None` if its thread would not start).
    #[cfg(all(unix, not(target_os = "macos")))]
    _editor_waker: Option<stave_host::main_loop::Waker>,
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
        v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, LINE);
        v.widgets.hovered.weak_bg_fill = Color32::from_rgb(30, 39, 57);
        v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(58, 71, 99));
        v.selection.bg_fill = Color32::from_rgb(40, 70, 80);
        v.override_text_color = Some(FG);
        cc.egui_ctx.set_visuals(v);
        let repaint = cc.egui_ctx.clone();
        studio::on_change(&st, move || repaint.request_repaint());
        let midi = midi::MidiInput::open(st.clone(), cc.egui_ctx.clone());
        #[cfg(all(unix, not(target_os = "macos")))]
        let editor_waker = {
            let wake = cc.egui_ctx.clone();
            stave_host::main_loop::waker(move || wake.request_repaint())
                .map_err(|e| eprintln!("plugin editors' input waker did not start: {e}"))
                .ok()
        };
        crate::fonts::install(&cc.egui_ctx);
        let (keys, keys_problem) = Keymap::load();
        crate::menubar::install(&cc.egui_ctx, &keys);
        Studio {
            st,
            api,
            mixer: Mixer::default(),
            arrange: Arrange::default(),
            meter: Falling {
                value: -60.0,
                at: 0.0,
            },
            flash: keys_problem,
            studio_error: None,
            keys,
            bar: TopBar::default(),
            settings: Settings::default(),
            dock: Dock::default(),
            panel_h: 0.0,
            panel_before_expand: None,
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
            interchange: Vec::new(),
            #[cfg(all(unix, not(target_os = "macos")))]
            _editor_waker: editor_waker,
        }
    }

    /// What a menu or the top bar asked for.
    fn pick(&mut self, a: Action, s: &Snapshot) {
        match a {
            Action::Run(c) => self.run(c, s),
            Action::OpenRecent(dir) => {
                self.flash = self.projects.open(dir, s, &self.st).err();
            }
        }
    }

    /// Run a command: every shortcut, menu item and button that names one ends here.
    fn run(&mut self, c: Command, s: &Snapshot) {
        use crate::finder::{open_folder, open_url};
        crate::crash::breadcrumb(c.title());
        let st = self.st.clone();
        let (st, selected) = (&st, s.tracks.iter().find(|t| Some(t.id) == s.selected));
        // What went wrong, else a note for the status line.
        let (mut r, mut note) = (Ok(()), Ok(None));
        match c {
            Command::NewAudioTrack => _ = studio::new_track(st, Kind::Audio),
            Command::NewMidiTrack => _ = studio::new_track(st, Kind::Midi),
            Command::NewReturnTrack => _ = studio::new_track(st, Kind::Return),
            Command::PlayStop => match s.activity {
                Activity::Idle => r = studio::start_play(st),
                Activity::Playing | Activity::Recording => studio::stop(st),
                Activity::Capturing => studio::cancel_capture(st),
                Activity::Rendering => r = Err("wait for the render to finish".into()),
            },
            Command::Record if s.activity.is_recording() => studio::stop(st),
            Command::Record => r = studio::start_record(st),
            Command::DeleteTrack => {
                if let Some(t) = selected.filter(|t| !s.rec_tracks.contains(&t.id)) {
                    studio::delete(st, t.id);
                }
            }
            Command::ToggleMixer => self.mixer.show_mix = !self.mixer.show_mix,
            Command::DrawMode => self.bar.draw = !self.bar.draw,
            Command::AutomationArm => studio::set_auto_arm(st, !s.auto_arm),
            Command::ReenableAutomation => studio::reenable_all(st),
            Command::Undo => _ = studio::undo(st),
            Command::Redo => _ = studio::redo(st),
            Command::Split => self.arrange.clips.split(st, s),
            Command::Duplicate => self.arrange.clips.duplicate(st),
            Command::Copy => self.arrange.copy(st, s),
            Command::Paste => self.arrange.paste(st, s),
            // The showing view's selection, never a hidden one's.
            Command::DeleteSelection if self.mixer.detail == Detail::Clip => {
                self.piano.delete_selection(st, s);
            }
            Command::DeleteSelection => self.arrange.delete(st, s),
            Command::Settings => self.settings.toggle(),
            Command::Crossfade => r = studio::crossfade(st, &self.arrange.clips.selected),
            // Through the window's close, so unsaved work is asked about and the quit is clean.
            Command::Quit => self.quit = true,
            Command::CaptureHardware => self.capture.toggle(),
            Command::Develop => self.develop.toggle(),
            Command::NewProject => self.projects.new_project(),
            Command::OpenProject => r = self.projects.open_picked(s, st),
            Command::SaveProject => r = studio::request(st, studio::Op::Save),
            Command::SaveProjectAs => r = ProjectUi::save_as(s, st),
            Command::CollectProject => note = ProjectUi::collect_as(s, st),
            Command::SaveAsTemplate => self.projects.save_as_template(s),
            Command::RevertProject => r = self.projects.revert(s),
            Command::RevealProject => r = ProjectUi::reveal(s),
            Command::RevealBackups => r = ProjectUi::reveal_backups(s),
            Command::ClearRecent => r = studio::clear_recent(st),
            Command::ToggleLoop => r = studio::set_transport(st, |t| t.looping = !t.looping),
            Command::ToggleMetronome => {
                r = studio::set_transport(st, |t| t.metronome = !t.metronome);
            }
            Command::ImportAudio => self.import_audio(s),
            Command::ImportAls => {
                r = self.import_als(s);
                if r.is_ok() {
                    note = Ok(Some(
                        "Live set imported. Review Import report.txt in the new project.".into(),
                    ));
                }
            }
            Command::ExportSettings => note = admin::export(st),
            Command::ImportSettings => {
                let held = admin::Held {
                    keys: &mut self.keys,
                    browser: &mut self.browser,
                };
                note = admin::import(s, st, held);
            }
            Command::ResetSettings => r = self.admin.reset(s),
            Command::RevealSettings => r = open_folder(&crate::projects::support()),
            Command::RevealKeyCommands => note = admin::reveal_key_commands(),
            Command::RescanPlugins => note = self.admin.rescan(),
            Command::RevealPlugins => {
                r = bitdepth_plugins::user_plugins()
                    .ok_or_else(|| "this user has no plug-in folder".to_string())
                    .and_then(|dir| open_folder(&dir));
            }
            Command::Help => r = open_url(crate::menubar::HELP_URL),
            Command::ReportProblem => r = open_url(crate::menubar::REPORT_URL),
            Command::RevealCrashReports => r = open_folder(&crate::crash::dir()),
            Command::ToggleBrowser => self.browser.open = !self.browser.open,
            Command::Export => self.export.toggle(),
            Command::ExportMidi => {
                if let Some(dest) = crate::finder::FileDialog::new()
                    .set_title("Export MIDI")
                    .set_directory(std::path::Path::new(&s.folder).join("Exports"))
                    .set_file_name(format!(
                        "{}.mid",
                        std::path::Path::new(&s.folder)
                            .file_name()
                            .map_or("Bitdepth".into(), |n| n.to_string_lossy())
                    ))
                    .add_filter("Standard MIDI File", &["mid"])
                    .save_file()
                {
                    r = studio::export_midi(st, Some(dest)).map(|(_, report)| {
                        note = Ok(Some(format!("Exported {} MIDI track(s), {} note(s); dropped tuning/expression on {} note(s)", report.tracks, report.notes, report.dropped_expression)));
                    });
                }
            }
            Command::ImportDawproject if s.dirty => {
                r = Err(
                    "save the project first: Import DAWproject opens the imported one in its place"
                        .into(),
                );
            }
            Command::ImportDawproject => {
                if let Some(file) = crate::finder::FileDialog::new()
                    .set_title("Import DAWproject")
                    .add_filter("DAWproject", &["dawproject"])
                    .pick_file()
                {
                    let st = st.clone();
                    self.interchange
                        .push(in_background(move || studio::import_dawproject(&st, &file)));
                    note = Ok(Some("Importing the DAWproject…".into()));
                }
            }
            Command::ExportDawproject => {
                if let Some(dest) = crate::finder::FileDialog::new()
                    .set_title("Export DAWproject")
                    .set_directory(std::path::Path::new(&s.folder).join("Exports"))
                    .set_file_name(format!(
                        "{}.dawproject",
                        std::path::Path::new(&s.folder)
                            .file_name()
                            .map_or("Bitdepth".into(), |n| n.to_string_lossy())
                    ))
                    .add_filter("DAWproject", &["dawproject"])
                    .save_file()
                {
                    let st = st.clone();
                    self.interchange.push(in_background(move || {
                        studio::export_dawproject_to(&st, dest)
                    }));
                    note = Ok(Some("Exporting the DAWproject…".into()));
                }
            }
            Command::About => self.about.open = !self.about.open,
            Command::Chat => self.chat.toggle(),
            Command::CheckForUpdates => self.updates.check_now(),
            Command::Quantize if self.mixer.detail == Detail::Clip => self.piano.quantize(st, s),
            Command::Quantize => {}
            Command::BounceTrack => {
                r = selected
                    .ok_or_else(|| "select a track to bounce".to_string())
                    .and_then(|t| studio::bounce(st, t.id).map(drop));
            }
            Command::FreezeTrack => {
                r = selected
                    .ok_or_else(|| "select a track to freeze".to_string())
                    .and_then(|t| studio::freeze(st, t.id, t.frozen.is_none()).map(drop));
            }
            // The selection becomes one group, its name ready to type over.
            Command::GroupTracks => match studio::group_tracks(st, &[]) {
                Ok(id) => self.arrange.rename = Some(id),
                Err(e) => r = Err(e),
            },
            Command::UngroupTracks => r = studio::ungroup_tracks(st, &[]).map(drop),
        }
        self.flash = r.and(note).unwrap_or_else(Some);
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

    /// File › Import Ableton Live Set: create a separate project, then use
    /// the normal Open flow so unsaved work is handled by the project dialog.
    fn import_als(&mut self, s: &Snapshot) -> Result<(), String> {
        let Some(file) = crate::finder::FileDialog::new()
            .set_title("Import Ableton Live Set")
            .add_filter("Ableton Live Set", &["als"])
            .pick_file()
        else {
            return Ok(());
        };
        let bytes = std::fs::read(&file)
            .map_err(|error| format!("could not read {}: {error}", file.display()))?;
        let live = crate::projects::als::read(&bytes)
            .map_err(|error| format!("{}: {error}", file.display()))?;
        let catalog = studio::catalog(&self.st);
        let (project, _imported) = crate::projects::als::write_project_with_catalog(
            &live,
            &file,
            &crate::projects::root(),
            &catalog,
        )?;
        self.projects.open(project, s, &self.st)?;
        Ok(())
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
            group: s
                .tracks
                .iter()
                .any(|t| t.is_group() && s.selected_tracks.contains(&t.id)),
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
/// Why the last frame asked for the full frame rate: a bit a reason
/// ([`AwakeReason::bit`]).
pub static AWAKE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Why a frame asks for the full frame rate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AwakeReason {
    Busy,
    Capture,
    Settings,
    MeterTail,
    MainSignal,
    TrackSignal,
}

impl AwakeReason {
    pub const ALL: [AwakeReason; 6] = [
        Self::Busy,
        Self::Capture,
        Self::Settings,
        Self::MeterTail,
        Self::MainSignal,
        Self::TrackSignal,
    ];

    /// Its bit in [`AWAKE`].
    pub fn bit(self) -> u32 {
        1 << self as u32
    }

    /// As GET /api/frames names it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Busy => "busy",
            Self::Capture => "capture",
            Self::Settings => "settings",
            Self::MeterTail => "meter tail",
            Self::MainSignal => "main signal",
            Self::TrackSignal => "track signal",
        }
    }
}

impl eframe::App for Studio {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let began = crate::Instant::now();
        // Plugin editors on X11 live on this loop: their timers and
        // their display connections' input, by the deadline it says.
        #[cfg(all(unix, not(target_os = "macos")))]
        if let Some(next) = stave_host::main_loop::service(began) {
            ctx.request_repaint_after(next.saturating_duration_since(began));
        }
        crate::dock_scroll::install();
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
        let rec_db = self
            .meter
            .show(widgets::db(m.input), ctx.input(|i| i.time), 50.0);
        // The studio's standing error shows until it clears (then its flash goes too).
        if s.error != self.studio_error {
            if s.error.is_some() || self.flash == self.studio_error {
                self.flash.clone_from(&s.error);
            }
            self.studio_error.clone_from(&s.error);
        }
        // Keyboard commands from the keymap (plain keys wait while a name is being typed).
        let typing = ctx.wants_keyboard_input();
        let modal = crate::modal::turn(|m| match m {
            Modal::Recovery => s.recovery,
            Modal::ProjectDialog => self.projects.asking(),
            Modal::Reset => self.admin.asking(),
            Modal::CrashOffer | Modal::Update => false,
        })
        .is_some_and(Modal::takes_keys);
        let scope = crate::keyscope::KeyScope::of(modal, self.mixer.detail == Detail::Clip);
        for c in ctx.input(|i| self.keys.pressed(i, typing)) {
            use crate::keyscope::{route, Route};
            match route(c, scope) {
                Route::Run => self.run(c, &s),
                Route::DeleteNotes => {
                    self.piano.delete_selection(&self.st, &s);
                }
                Route::DeleteArrangement => self.arrange.delete(&self.st, &s),
                Route::Ignore => {}
            }
        }
        // The menu bar's picks, through the same commands.
        for a in crate::menubar::take() {
            self.pick(a, &s);
        }
        let mut asked = (Vec::new(), None);
        egui::TopBottomPanel::top("bar")
            .exact_height(topbar::HEIGHT)
            .frame(
                egui::Frame::none()
                    .fill(PANEL)
                    .inner_margin(egui::Margin::symmetric(8.0, 0.0))
                    .stroke(Stroke::new(1.0_f32, LINE)),
            )
            .show(ctx, |ui| {
                asked = self.bar.show(ui, &s, &self.st, &self.keys);
            });
        for a in asked.0 {
            self.pick(a, &s);
        }
        // The recording's notice (a take that stopped on its own, one
        // recovered after a crash) stands here until it is dismissed: the
        // status line's messages come and go with every command.
        if let Some(notice) = &s.take_notice {
            egui::TopBottomPanel::top("take notice")
                .frame(
                    egui::Frame::none()
                        .fill(PANEL)
                        .inner_margin(egui::Margin::symmetric(8.0, 6.0))
                        .stroke(Stroke::new(1.0_f32, RED)),
                )
                .show(ctx, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Dismiss").clicked() {
                            studio::dismiss_take_notice(&self.st);
                        }
                        ui.colored_label(RED, notice);
                    });
                });
        }
        // What the windows and panels report this frame: the last to speak is shown.
        let mut said = asked.1;
        said = self.projects.show(ctx, &s, &self.st, &self.keys).or(said);
        said = self.admin.poll(&self.st, &mut self.browser).or(said);
        let held = admin::Held {
            keys: &mut self.keys,
            browser: &mut self.browser,
        };
        said = self.admin.show(ctx, &s, &self.st, held).or(said);
        crate::crash::note_plugins(&s.tracks);
        self.updates.tick();
        self.about.show(ctx);
        said = self.chat.show(ctx, &self.st, &s.folder, &self.api).or(said);
        // One modal at a time (see modal.rs): an offer waits for any
        // question, and the crash offer goes before an update.
        let turn = crate::modal::turn(|m| match m {
            Modal::Recovery => s.recovery,
            Modal::ProjectDialog => self.projects.asking(),
            Modal::Reset => self.admin.asking(),
            Modal::CrashOffer => self.crash.pending(),
            Modal::Update => true,
        });
        match turn {
            Some(Modal::CrashOffer) => said = self.crash.show(ctx).or(said),
            Some(Modal::Update) => said = self.updates.show(ctx).or(said),
            Some(Modal::Recovery | Modal::ProjectDialog | Modal::Reset) | None => {}
        }
        // The browser runs down the left, beside the arrangement and the mixer.
        said = self.browser.poll(&s).or(said);
        if self.browser.open {
            said = self.browser.show(ctx, &s, &self.st).or(said);
        }
        if self.settings.open {
            let (api, updates) = (&self.api, &self.updates);
            said = self.settings.show(ctx, &s, &self.st, api, updates).or(said);
        }
        if self.capture.open {
            said = self.capture.show(ctx, &s, &self.st).or(said);
        }
        if self.develop.open {
            said = self.develop.show(ctx, &s, &self.st).or(said);
        }
        let picked = &self.arrange.clips.selected;
        said = self.export.show(ctx, &s, &self.st, picked).or(said);
        self.interchange.retain(|rx| match rx.try_recv() {
            Ok(done) => {
                said = Some(done.unwrap_or_else(|e| e));
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
        });
        if said.is_some() {
            self.flash = said;
        }
        let cx = mixer::Ctx {
            io: &s.io,
            output: &s.device.output,
            rec_db,
            meters: &m,
            flash: self.flash.as_deref(),
            keys: &self.keys,
        };
        // Drag the mixer's top edge to resize it (only the bar shows when every section is closed).
        let returns = s.tracks.iter().filter(|t| t.is_return()).count();
        let longest = s.tracks.iter().map(|t| t.inserts.len()).max().unwrap_or(0);
        crate::ui_state::set_waker(ctx);
        for c in crate::ui_state::take_commands() {
            use crate::ui_state::UiCommand;
            match c {
                UiCommand::Detail(d) => self.mixer.detail = d,
                UiCommand::Expand(uid) => {
                    self.mixer.detail = Detail::Devices;
                    self.mixer.expand = Some(uid);
                }
                UiCommand::Shrink => {
                    self.dock.view = self.dock.view.step(crate::dock::ViewEvent::Shrink)
                }
            }
        }
        if let Some(uid) = self.mixer.expand.take() {
            self.dock.view = self.dock.view.step(crate::dock::ViewEvent::Expand(uid));
        }
        // An expanded plugin sets the panel to its full size (within the window).
        let expanded_h = self
            .dock
            .expanded_height()
            .filter(|_| self.mixer.detail == Detail::Devices)
            // The arrangement keeps its ruler and a track row above it.
            .map(|h| {
                (h + mixer::BAR_H).min(ctx.screen_rect().height() - topbar::HEIGHT - ARRANGE_MIN_H)
            });
        let panel = egui::TopBottomPanel::bottom(if self.mixer.detail != Detail::Mixer {
            "detail"
        } else {
            "mixer"
        })
        .frame(
            egui::Frame::none()
                .fill(PANEL)
                .stroke(Stroke::new(1.0_f32, LINE)),
        );
        // Expanding remembers the panel's height; shrinking returns to it.
        let restore = match (expanded_h, self.panel_before_expand) {
            (Some(_), None) => {
                self.panel_before_expand = Some(self.panel_h);
                None
            }
            (None, Some(h)) => {
                self.panel_before_expand = None;
                Some(h)
            }
            _ => None,
        };
        let panel = if let Some(h) = expanded_h {
            panel.exact_height(h)
        } else if let Some(h) = restore {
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
        // native faces hide under egui overlays, and leave the window while
        // the window itself cannot be seen.
        let unseen = window_unseen(frame);
        crate::ui_state::publish(
            "window",
            serde_json::json!({
                "unseen": unseen,
                "overlay": self.settings.open || self.export.open || self.capture.open
                    || self.about.open || self.mixer.picking() || self.projects.asking()
                    || self.chat.covers() || self.admin.asking() || self.develop.open
                    || s.strip_view.is_some(),
                "detail": format!("{:?}", self.mixer.detail),
            }),
        );
        let covered = unseen
            || self.settings.open
            || self.export.open
            || self.capture.open
            || self.about.open
            || self.mixer.picking()
            || self.projects.asking()
            || self.chat.covers()
            || self.admin.asking()
            || self.develop.open
            || s.strip_view.is_some();
        let mut fired = None;
        let shown = panel.show(ctx, |ui| {
            let mut said = self.mixer.show(ui, &s, &self.st, &cx);
            let full = ui.max_rect();
            let body = egui::Rect::from_min_max(
                egui::pos2(full.left(), full.top() + mixer::BAR_H),
                full.max,
            );
            match self.mixer.detail {
                Detail::Clip => {
                    let (command, failed) = self.piano.show(ui, body, &s, &self.st, &self.keys);
                    fired = command;
                    said = failed.or(said);
                }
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
                .or(said)
        });
        self.panel_h = shown.response.rect.height();
        let docked = shown.inner;
        if let Some(e) = docked {
            self.flash = Some(e);
        }
        let acx = arrange::Ctx {
            rec_db,
            input_peak: m.input,
            draw_mode: self.bar.draw,
            follow: self.bar.follow,
            keys: &self.keys,
        };
        let (added, failed) = egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(GROUND))
            .show(ctx, |ui| self.arrange.show(ui, &s, &self.st, &acx))
            .inner;
        for c in fired.into_iter().chain(added) {
            self.run(c, &s);
        }
        if let Some(e) = failed {
            self.flash = Some(e);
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
        let meter_tail = self.mixer.has_visible_meter_tail(ctx.input(|i| i.time));
        let awake = AwakeReason::ALL
            .into_iter()
            .filter(|reason| match reason {
                AwakeReason::Busy => !s.activity.is_idle(),
                AwakeReason::Capture => self.capture.open,
                AwakeReason::Settings => self.settings.open,
                AwakeReason::MeterTail => meter_tail,
                // A meter wakes the window only when it would draw:
                // input noise under the scale's floor (a monitored Hi-Z
                // input at -70 dB) costs no frames.
                AwakeReason::MainSignal => crate::widgets::meter_visible(m.main),
                AwakeReason::TrackSignal => m
                    .tracks
                    .iter()
                    .any(|&(_, peak)| crate::widgets::meter_visible(peak)),
            })
            .fold(0, |bits, reason| bits | reason.bit());
        AWAKE.store(awake, std::sync::atomic::Ordering::Relaxed);
        let active = awake != 0;
        studio::perf::frame(began.elapsed());
        // Busy and seen: the display's rate (vsync caps it), so controls
        // and meters answer within a frame.
        ctx.request_repaint_after(std::time::Duration::from_millis(if unseen {
            250
        } else if active {
            16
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
    // On Linux, X11 (XWayland on a Wayland desktop): plugin editors are
    // X11 windows, which a native Wayland window cannot hold.
    // BLOOM_WAYLAND=1 keeps native Wayland, without plugin editors.
    let menu: eframe::EventLoopBuilderHook = Box::new(|b| {
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::EventLoopBuilderExtMacOS;
            b.with_default_menu(false);
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        if std::env::var_os("BLOOM_WAYLAND").is_none() {
            use winit::platform::x11::EventLoopBuilderExtX11;
            b.with_x11();
        }
        #[cfg(not(unix))]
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

/// Whether Bloom's window cannot be seen (minimized, wholly covered, on
/// another Space, hidden): plugin editors leave it meanwhile.
#[cfg(not(target_arch = "wasm32"))]
fn window_unseen(frame: &eframe::Frame) -> bool {
    !bitdepth_editor::window_visible(frame)
}

#[cfg(target_arch = "wasm32")]
fn window_unseen(_frame: &eframe::Frame) -> bool {
    false
}

/// Run `work` on a thread of its own; its outcome arrives on the receiver.
fn in_background(
    work: impl FnOnce() -> Result<String, String> + Send + 'static,
) -> std::sync::mpsc::Receiver<Result<String, String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::AwakeReason;

    /// GET /api/frames names each reason by its bit: the bits and names
    /// its callers have always read.
    #[test]
    fn every_awake_reason_has_its_own_bit_and_name() {
        let named: Vec<(u32, &str)> = AwakeReason::ALL
            .iter()
            .map(|r| (r.bit(), r.name()))
            .collect();
        assert_eq!(
            named,
            [
                (1, "busy"),
                (2, "capture"),
                (4, "settings"),
                (8, "meter tail"),
                (16, "main signal"),
                (32, "track signal"),
            ]
        );
    }
}
