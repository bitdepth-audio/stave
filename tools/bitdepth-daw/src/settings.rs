//! Audio settings (⌘,): the devices and buffer size, what the device
//! reports, the device's ports (named inputs and outputs, mono or
//! stereo, and Main's outputs — saved for this Mac), and Detect
//! Connections, which finds what is plugged in and turns an outboard loop
//! into hardware FX on a return track.

use std::sync::{mpsc, Arc};

use eframe::egui::{self, RichText};

use crate::prefs::{IoSetup, Port};
use crate::studio::{self, Shared, Snapshot};
use crate::theme::*;

/// Device names for the pickers: the inputs, the outputs.
type Names = (Vec<String>, Vec<String>);

pub struct Settings {
    pub open: bool,
    /// Device names for the pickers (refreshed in the background when the window opens).
    inputs: Vec<String>,
    outputs: Vec<String>,
    pending_devices: Option<mpsc::Receiver<Names>>,
    /// Lists the devices: the system's, which can be slow or blocked.
    lister: Arc<dyn Fn() -> Names + Send + Sync>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            open: false,
            inputs: Vec::new(),
            outputs: Vec::new(),
            pending_devices: None,
            lister: Arc::new(system_devices),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn system_devices() -> Names {
    let list = bitdepth_coreaudio::devices().unwrap_or_default();
    let named = |has: fn(&bitdepth_coreaudio::DeviceInfo) -> bool| {
        let with = list.iter().filter(|d| has(d));
        with.map(|d| d.name.clone()).collect()
    };
    (
        named(|d| d.input_channels > 0),
        named(|d| d.output_channels > 0),
    )
}

#[cfg(target_arch = "wasm32")]
fn system_devices() -> Names {
    (
        vec!["Web Audio Input".into()],
        vec!["Web Audio Output".into()],
    )
}

fn short(s: &str) -> String {
    if s.chars().count() > 26 {
        format!("{}…", s.chars().take(25).collect::<String>())
    } else {
        s.to_string()
    }
}

/// "LINE 5 + LINE 6" for channels by the driver's names.
fn channel_names(names: &[String], channels: &[usize]) -> String {
    channels
        .iter()
        .map(|c| {
            names
                .get(*c)
                .filter(|n| !n.is_empty())
                .cloned()
                .unwrap_or_else(|| format!("{}", c + 1))
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

/// Choices for a port's channels: every channel alone, then every pair.
fn channel_choices(n: usize) -> Vec<Vec<usize>> {
    (0..n)
        .map(|c| vec![c])
        .chain((0..n.saturating_sub(1)).step_by(2).map(|c| vec![c, c + 1]))
        .collect()
}

impl Settings {
    /// Open or close; opening refreshes the device list on a background thread
    /// so a slow or blocked CoreAudio HAL call never freezes the UI thread.
    pub fn toggle(&mut self) {
        self.open = !self.open;
        if self.open {
            let (tx, rx) = mpsc::channel();
            self.pending_devices = Some(rx);
            let list = self.lister.clone();
            #[cfg(not(target_arch = "wasm32"))]
            std::thread::Builder::new()
                .name("bitdepth-list-devices".into())
                .spawn(move || tx.send(list()))
                .ok();
            // The browser has no threads, and nothing to wait for.
            #[cfg(target_arch = "wasm32")]
            let _ = tx.send(list());
        }
    }

    fn poll_devices(&mut self) {
        let Some(rx) = &self.pending_devices else {
            return;
        };
        match rx.try_recv() {
            Ok((inputs, outputs)) => {
                self.inputs = inputs;
                self.outputs = outputs;
                self.pending_devices = None;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.pending_devices = None;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }

    /// Draw the window; returns an error to show, if a change failed.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        s: &Snapshot,
        st: &Shared,
        api: &str,
        updates: &crate::update::Updates,
    ) -> Option<String> {
        self.poll_devices();
        if self.pending_devices.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        let mut open = self.open;
        let mut result: Option<Result<(), String>> = None;
        egui::Window::new("Audio")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::RIGHT_TOP, [-10.0, 8.0])
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(ctx.screen_rect().height() - 120.0)
                    .show(ui, |ui| {
                        self.device(ui, s, st, api, &mut result);
                        ui.separator();
                        if let Some(r) = ports(ui, s, st) {
                            result = Some(r);
                        }
                        ui.separator();
                        if let Some(r) = scan(ui, s, st) {
                            result = Some(r);
                        }
                        ui.separator();
                        if let Some(r) = crate::settings_midi::midi(ui, s, st) {
                            result = Some(r);
                        }
                        ui.separator();
                        if let Some(e) = updates.settings(ui) {
                            result = Some(Err(e));
                        }
                    });
            });
        self.open = open;
        match result {
            Some(Err(e)) => Some(e),
            _ => None,
        }
    }

    fn device(
        &self,
        ui: &mut egui::Ui,
        s: &Snapshot,
        st: &Shared,
        api: &str,
        result: &mut Option<Result<(), String>>,
    ) {
        egui::Grid::new("device")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                for (label, list, cur, input) in [
                    ("Input", &self.inputs, &s.device.input, true),
                    ("Output", &self.outputs, &s.device.output, false),
                ] {
                    ui.label(RichText::new(label).color(DIM));
                    let mut pick = None;
                    egui::ComboBox::from_id_source(label)
                        .selected_text(short(if cur.is_empty() { "None" } else { cur }))
                        .width(260.0)
                        .show_ui(ui, |ui| {
                            for d in list {
                                if ui.selectable_label(d == cur, d).clicked() {
                                    pick = Some(d.clone());
                                }
                            }
                        });
                    if let Some(d) = pick {
                        *result = Some(if input {
                            studio::set_input(st, Some(d))
                        } else {
                            studio::set_output(st, Some(d))
                        });
                    }
                    ui.end_row();
                }
                ui.label(RichText::new("Buffer").color(DIM));
                let mut pick = None;
                egui::ComboBox::from_id_source("buffer")
                    .selected_text(format!("{} samples", s.device.buffer_frames))
                    .width(260.0)
                    .show_ui(ui, |ui| {
                        for n in [16u32, 32, 64, 128, 256, 512, 1024] {
                            if ui
                                .selectable_label(
                                    n == s.device.buffer_frames,
                                    format!("{n} samples"),
                                )
                                .clicked()
                            {
                                pick = Some(n);
                            }
                        }
                    });
                if let Some(n) = pick {
                    *result = Some(studio::set_buffer(st, n));
                }
                ui.end_row();
                let d = &s.device;
                for (k, v) in [
                    ("Rate", format!("{} Hz", d.sample_rate)),
                    (
                        "Latency",
                        format!("in {:.1} ms · out {:.1} ms", d.latency_ms.0, d.latency_ms.1),
                    ),
                    ("Overloads", s.overloads.to_string()),
                    ("Project", s.folder.clone()),
                    ("API", api.to_string()),
                ] {
                    ui.label(RichText::new(k).color(DIM));
                    ui.label(RichText::new(v).small());
                    ui.end_row();
                }
            });
    }
}

/// The ports editor: inputs, outputs and Main.
fn ports(ui: &mut egui::Ui, s: &Snapshot, st: &Shared) -> Option<Result<(), String>> {
    let mut io = s.io.clone();
    let mut changed = false;
    let d = &s.device;
    for (title, list, names, n) in [
        ("Inputs", &mut io.inputs, &d.input_names, d.input_channels),
        (
            "Outputs",
            &mut io.outputs,
            &d.output_names,
            d.output_channels,
        ),
    ] {
        ui.label(RichText::new(title).strong());
        let mut remove = None;
        egui::Grid::new(title)
            .num_columns(3)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                for (i, p) in list.iter_mut().enumerate() {
                    let mut name = p.name.clone();
                    if ui
                        .add(egui::TextEdit::singleline(&mut name).desired_width(140.0))
                        .lost_focus()
                        && name != p.name
                        && !name.trim().is_empty()
                    {
                        p.name = name.trim().to_string();
                        changed = true;
                    }
                    egui::ComboBox::from_id_source((title, i))
                        .selected_text(channel_names(names, &p.channels))
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            for ch in channel_choices(n) {
                                if ui
                                    .selectable_label(ch == p.channels, channel_names(names, &ch))
                                    .clicked()
                                {
                                    p.channels = ch;
                                    changed = true;
                                }
                            }
                        });
                    if ui.small_button("Remove").clicked() {
                        remove = Some(i);
                    }
                    ui.end_row();
                }
            });
        if let Some(i) = remove {
            list.remove(i);
            changed = true;
        }
        ui.horizontal(|ui| {
            for (label, width) in [("+ Mono", 1), ("+ Stereo", 2)] {
                if ui.small_button(label).clicked() && n > 0 {
                    let used: Vec<usize> = list.iter().flat_map(|p| p.channels.clone()).collect();
                    let first = (0..n)
                        .find(|c| !used.contains(c) && (width == 1 || c % 2 == 0))
                        .unwrap_or(0);
                    let channels: Vec<usize> = (first..first + width).filter(|c| *c < n).collect();
                    list.push(Port {
                        name: channel_names(names, &channels),
                        channels,
                    });
                    changed = true;
                }
            }
        });
        ui.add_space(6.0);
    }
    ui.horizontal(|ui| {
        ui.label(RichText::new("Main out").color(DIM));
        egui::ComboBox::from_id_source("main-out")
            .selected_text(channel_names(&d.output_names, &io.main))
            .width(180.0)
            .show_ui(ui, |ui| {
                for ch in channel_choices(d.output_channels)
                    .into_iter()
                    .filter(|c| c.len() == 2)
                {
                    if ui
                        .selectable_label(ch == io.main, channel_names(&d.output_names, &ch))
                        .clicked()
                    {
                        io.main = ch;
                        changed = true;
                    }
                }
            });
        if ui
            .small_button("Reset ports")
            .on_hover_text("Start again from the device's own channel names")
            .clicked()
        {
            io = IoSetup::from_channels(&d.input_names, &d.output_names);
            changed = true;
        }
    });
    changed.then(|| studio::set_io(st, io))
}

/// Detect Connections and what it found.
fn scan(ui: &mut egui::Ui, s: &Snapshot, st: &Shared) -> Option<Result<(), String>> {
    let mut result = None;
    ui.horizontal(|ui| {
        let running = s.scan.as_ref().is_some_and(|r| r.running);
        if ui.add_enabled(!running && s.activity.is_idle(), egui::Button::new("Detect connections")).on_hover_text("Measures every input, then plays a short quiet tone out of each pair of line outputs (never Main) to find outboard gear").clicked() {
            result = Some(studio::start_scan(st));
        }
        if let Some(r) = s.scan.as_ref().filter(|r| r.running) {
            ui.label(RichText::new(format!("testing outputs… {}/{}", r.done_pairs, r.total_pairs)).color(AMBER));
        }
    });
    let Some(r) = &s.scan else { return result };
    let live: Vec<String> = r
        .inputs
        .iter()
        .filter(|i| i.live)
        .map(|i| format!("{} ({:.0} dB)", i.name, i.floor_db))
        .collect();
    ui.label(RichText::new("Something plugged in and on:").color(DIM));
    ui.label(if live.is_empty() {
        "no inputs above an empty input's noise".to_string()
    } else {
        live.join(", ")
    });
    if !r.running {
        ui.label(RichText::new("Outboard loops:").color(DIM));
        if r.loops.is_empty() {
            ui.label("none: no test tone came back on any input");
        }
        let returns: Vec<(u32, String)> = s
            .tracks
            .iter()
            .filter(|t| t.is_return())
            .map(|t| (t.id, t.name.clone()))
            .collect();
        for l in &r.loops {
            ui.horizontal(|ui| {
                let ms = l
                    .latency
                    .map(|f| {
                        format!(
                            "{:.1} ms",
                            f64::from(f) / s.device.sample_rate.max(1.0) * 1000.0
                        )
                    })
                    .unwrap_or_else(|| "?".into());
                ui.label(format!(
                    "{} + {} → {}  ({:.0} dB, round trip {ms})",
                    l.output_names[0], l.output_names[1], l.input_name, l.level_db
                ));
            });
        }
        if let Some(first) = r.loops.first() {
            ui.horizontal(|ui| {
                ui.label(format!("Use {} as hardware FX on", first.input_name));
                for (id, name) in &returns {
                    if ui.small_button(name).clicked() {
                        result = Some(studio::insert_from_scan(st, *id, "Outboard FX"));
                    }
                }
            });
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Listing can take as long as the audio system likes: `toggle` must
    /// not do it on the window's thread, nor wait for it.
    #[test]
    fn toggle_returns_while_the_devices_are_still_being_listed() {
        let window = std::thread::current().id();
        let (release, held) = mpsc::channel::<()>();
        let held = Mutex::new(held);
        let mut settings = Settings {
            lister: Arc::new(move || {
                assert_ne!(
                    std::thread::current().id(),
                    window,
                    "the devices are listed on the window's thread"
                );
                let _ = held.lock().unwrap().recv();
                (vec!["In 1".into()], vec!["Out 1".into()])
            }),
            ..Settings::default()
        };
        settings.toggle();
        assert!(settings.open);
        settings.poll_devices();
        assert!(settings.pending_devices.is_some(), "still listing");
        assert!(settings.inputs.is_empty() && settings.outputs.is_empty());
        release.send(()).unwrap();
        while settings.pending_devices.is_some() {
            settings.poll_devices();
            std::thread::yield_now();
        }
        assert_eq!(settings.inputs, vec!["In 1"]);
        assert_eq!(settings.outputs, vec!["Out 1"]);
    }
}
