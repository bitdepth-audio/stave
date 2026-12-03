//! Patch an audio strip to a device port or one stereo output of a hosted instrument.

use super::controls::{heading, short};
use super::Mixer;
use crate::session::{PluginInput, Track};
use crate::studio::{self, Shared, Snapshot};
use crate::theme::DIM;
use eframe::egui::{self, RichText};

/// Plugin bus zero is the first stereo pair on the instrument's mixer.
pub(crate) fn pair(bus: u8) -> String {
    let left = u16::from(bus) * 2 + 1;
    format!("{left}/{}", left + 1)
}

enum SourceChoice {
    Disconnect,
    Hardware(Option<String>),
    Instrument(PluginInput),
}

impl Mixer {
    pub(super) fn audio_from(
        &mut self,
        ui: &mut egui::Ui,
        width: f32,
        track: &Track,
        s: &Snapshot,
        st: &Shared,
    ) {
        let current = if let Some(input) = track.plugin_input {
            let name = s
                .tracks
                .iter()
                .find(|t| t.id == input.track)
                .and_then(|t| t.inserts.first())
                .filter(|i| i.uid == input.insert && i.stereo_outputs > input.bus)
                .map_or("Offline", |i| i.name.as_str());
            format!("{} · {name}", pair(input.bus))
        } else if let Some(parked) = track.parked_plugin_input {
            format!("Parked · {}", pair(parked.input.bus))
        } else {
            track
                .input
                .as_deref()
                .or_else(|| s.io.inputs.first().map(|p| p.name.as_str()))
                .unwrap_or("Default input")
                .to_owned()
        };
        let mut choice = None;
        let available =
            track.frozen.is_none() && s.busy != studio::RENDERING && s.busy != "recording";
        ui.add_enabled_ui(available, |ui| {
            egui::ComboBox::from_id_source("from")
                .width(width - 8.0)
                .selected_text(short(&current, 14))
                .show_ui(ui, |ui| {
                    if (track.plugin_input.is_some() || track.parked_plugin_input.is_some())
                        && ui
                            .selectable_label(false, "Disconnect plugin input")
                            .clicked()
                    {
                        choice = Some(SourceChoice::Disconnect);
                    }
                    heading(ui, "Device inputs");
                    let physical =
                        track.plugin_input.is_none() && track.parked_plugin_input.is_none();
                    if ui
                        .selectable_label(physical && track.input.is_none(), "Default input")
                        .clicked()
                    {
                        choice = Some(SourceChoice::Hardware(None));
                    }
                    for port in &s.io.inputs {
                        if ui
                            .selectable_label(
                                physical && track.input.as_deref() == Some(&port.name),
                                &port.name,
                            )
                            .clicked()
                        {
                            choice = Some(SourceChoice::Hardware(Some(port.name.clone())));
                        }
                    }
                    for source in s.tracks.iter().filter(|t| t.split_instrument().is_some()) {
                        let insert = &source.inserts[0];
                        ui.separator();
                        heading(ui, &format!("{} · {}", source.name, insert.name));
                        for bus in 0..insert.stereo_outputs {
                            let input = PluginInput {
                                track: source.id,
                                insert: insert.uid,
                                bus,
                            };
                            let label = format!("Stereo {}", pair(bus));
                            let assigned = s
                                .tracks
                                .iter()
                                .find(|t| t.id != track.id && t.plugin_input == Some(input));
                            let pick = ui.add_enabled(
                                assigned.is_none(),
                                egui::SelectableLabel::new(
                                    track.plugin_input == Some(input),
                                    label,
                                ),
                            );
                            let pick = if let Some(t) = assigned {
                                pick.on_disabled_hover_text(format!(
                                    "Assigned to {}. Disconnect it there first.",
                                    t.name
                                ))
                            } else {
                                pick
                            };
                            if pick.clicked() {
                                choice = Some(SourceChoice::Instrument(input));
                            }
                        }
                    }
                })
                .response
                .on_hover_text(current);
        });
        let result = match choice {
            Some(SourceChoice::Disconnect) => studio::set_plugin_input(st, track.id, None),
            Some(SourceChoice::Hardware(port)) => studio::set_hardware_input(st, track.id, port),
            Some(SourceChoice::Instrument(input)) => {
                studio::set_plugin_input(st, track.id, Some(input))
            }
            None => return,
        };
        if let Err(e) = result {
            self.error = Some(e);
        }
    }

    pub(super) fn instrument_outputs(
        &mut self,
        ui: &mut egui::Ui,
        track: &Track,
        s: &Snapshot,
        st: &Shared,
        width: f32,
    ) {
        let Some(ins) = track.inserts.first() else {
            return;
        };
        let multi = track.split_instrument().is_some();
        if !multi
            && s.plugins
                .get(&ins.uid)
                .is_none_or(|l| l.output_buses.len() < 6)
        {
            return;
        }
        heading(ui, "Instrument outs");
        ui.add_enabled_ui(s.busy.is_empty() && track.frozen.is_none(), |ui| {
            egui::ComboBox::from_id_source("instrument-outputs")
                .width(width - 8.0)
                .selected_text(if multi { "Six stereo pairs" } else { "Stereo" })
                .show_ui(ui, |ui| {
                    let setup = if multi { "Set up missing drum channels" } else { "Create six drum channels" };
                    if ui
                        .button(setup)
                        .on_hover_text("Kick 1/2, Snare 3/4, Hats 5/6, Overheads 7/8, Room 9/10, Toms 11/12")
                        .clicked()
                    {
                        if let Err(e) = studio::setup_drum_outputs(st, track.id, ins.uid) {
                            self.error = Some(e);
                        }
                        ui.close_menu();
                    }
                    if multi
                        && ui
                            .button("Restore stereo output")
                            .on_hover_text("Silence the six receiving strips. Enabling six outputs again reconnects them.")
                            .clicked()
                    {
                        if let Err(e) = studio::restore_stereo_output(st, track.id, ins.uid) {
                            self.error = Some(e);
                        }
                        ui.close_menu();
                    }
                });
        })
        .response
        .on_disabled_hover_text("Stop the transport and unfreeze the instrument to change its output layout.");
    }
}

/// The source stays as an editable MIDI lane when its audio is mixed on destination strips.
pub(super) fn split_destination(ui: &mut egui::Ui) {
    ui.label(RichText::new("Output channels").size(10.5).color(DIM));
}
