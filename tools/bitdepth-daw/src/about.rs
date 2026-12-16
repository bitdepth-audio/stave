//! About Bloom (☰ → About Bloom): the version and how this copy was
//! built (`git describe` and the target, from build.rs), with a button to
//! copy them for a bug report.

use eframe::egui::{self, RichText};

use crate::theme::*;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GIT: &str = env!("BITDEPTH_GIT");
pub const TARGET: &str = env!("BITDEPTH_TARGET");

/// One line naming this build, for bug reports.
pub fn build_line(macos: &str) -> String {
    format!("Bloom {VERSION} ({GIT}, {TARGET}, macOS {macos})")
}

#[derive(Default)]
pub struct About {
    pub open: bool,
}

impl About {
    pub fn show(&mut self, ctx: &egui::Context) {
        let mut open = self.open;
        egui::Window::new("About Bloom")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(RichText::new("Bloom").size(WORDMARK).strong().color(FG));
                ui.label(RichText::new("Early access").color(TEAL));
                ui.add_space(8.0);
                #[cfg(not(target_arch = "wasm32"))]
                let macos = bitdepth_update::macos::version();
                #[cfg(target_arch = "wasm32")]
                let macos = "WebAssembly".to_string();
                egui::Grid::new("about")
                    .num_columns(2)
                    .spacing([12.0, 4.0])
                    .show(ui, |ui| {
                        for (k, v) in [
                            ("Version", VERSION),
                            ("Build", GIT),
                            ("Target", TARGET),
                            ("macOS", macos.as_str()),
                        ] {
                            ui.label(RichText::new(k).color(DIM));
                            ui.label(RichText::new(v).monospace());
                            ui.end_row();
                        }
                    });
                ui.add_space(8.0);
                if ui.button("Copy build info").clicked() {
                    ui.ctx().output_mut(|o| o.copied_text = build_line(&macos));
                }
            });
        self.open = open;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_build_line_names_version_build_target_and_macos() {
        let line = super::build_line("14.6.1");
        assert!(
            line.starts_with(&format!("Bloom {} (", env!("CARGO_PKG_VERSION"))),
            "{line}"
        );
        assert!(
            line.contains(super::GIT)
                && line.contains(super::TARGET)
                && line.ends_with("macOS 14.6.1)"),
            "{line}"
        );
        assert!(!super::GIT.is_empty());
    }
}
