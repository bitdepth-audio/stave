//! The chat's LLM providers: Claude Code (the user's own `claude` CLI,
//! the default), the Anthropic API, and any OpenAI-compatible API
//! (OpenAI, Ollama, LM Studio, OpenRouter). Their settings live in this
//! Mac's prefs (`Prefs::chat`); their API keys in the Keychain, never in
//! prefs. Here too: the header's picker and the panel (the gear) to add,
//! edit, remove and choose providers.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use eframe::egui::{self, RichText};
use serde::{Deserialize, Serialize};

use super::{anthropic, claude_code, keychain, openai};
use crate::theme::*;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Kind {
    ClaudeCode {
        /// The `claude` binary (empty: found automatically).
        #[serde(default)]
        binary: String,
        /// Empty: Claude Code's own default.
        #[serde(default)]
        model: String,
        /// Passed as `--allowedTools`.
        #[serde(default = "default_tools")]
        allowed_tools: String,
    },
    Anthropic {
        #[serde(default = "default_anthropic_model")]
        model: String,
    },
    #[serde(rename = "openai")]
    OpenAi { base_url: String, model: String },
}

fn default_tools() -> String {
    claude_code::DEFAULT_TOOLS.into()
}

fn default_anthropic_model() -> String {
    anthropic::DEFAULT_MODEL.into()
}

impl Kind {
    pub fn label(&self) -> &'static str {
        match self {
            Kind::ClaudeCode { .. } => "Claude Code",
            Kind::Anthropic { .. } => "Anthropic API",
            Kind::OpenAi { .. } => "OpenAI-compatible",
        }
    }

    /// Whether it takes an API key (kept in the Keychain).
    pub fn keyed(&self) -> bool {
        !matches!(self, Kind::ClaudeCode { .. })
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Provider {
    /// Stable; also the Keychain account for its key.
    pub id: String,
    pub name: String,
    #[serde(flatten)]
    pub kind: Kind,
}

impl Provider {
    pub fn claude_code() -> Provider {
        Provider {
            id: "claude-code".into(),
            name: "Claude Code".into(),
            kind: Kind::ClaudeCode {
                binary: String::new(),
                model: String::new(),
                allowed_tools: default_tools(),
            },
        }
    }
}

/// The chat's settings on this Mac.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct ChatPrefs {
    pub providers: Vec<Provider>,
    /// The chosen provider's id.
    pub selected: String,
    /// The window's size, kept between launches.
    pub size: [f32; 2],
    /// When replies are spoken, and in which voice.
    pub speak: super::speak::Prefs,
}

impl Default for ChatPrefs {
    fn default() -> Self {
        ChatPrefs {
            providers: vec![Provider::claude_code()],
            selected: "claude-code".into(),
            size: [460.0, 560.0],
            speak: Default::default(),
        }
    }
}

impl ChatPrefs {
    /// The chosen provider, else the first.
    pub fn current(&self) -> Option<&Provider> {
        self.providers
            .iter()
            .find(|p| p.id == self.selected)
            .or(self.providers.first())
    }
}

/// A new provider's id: unique enough, and safe as a Keychain account.
fn new_id() -> String {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("p-{t:x}")
}

/// The header's provider menu; true if the choice changed.
pub fn picker(ui: &mut egui::Ui, prefs: &mut ChatPrefs) -> bool {
    let current = prefs
        .current()
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "No provider".into());
    let mut pick = None;
    egui::ComboBox::from_id_source("chat-provider")
        .selected_text(RichText::new(current).small())
        .width(170.0)
        .show_ui(ui, |ui| {
            for p in &prefs.providers {
                if ui
                    .selectable_label(Some(&p.id) == prefs.current().map(|c| &c.id), &p.name)
                    .on_hover_text(p.kind.label())
                    .clicked()
                {
                    pick = Some(p.id.clone());
                }
            }
        });
    match pick {
        Some(id) if id != prefs.selected => {
            prefs.selected = id;
            true
        }
        _ => false,
    }
}

/// What the Keychain holds for a provider, as the panel shows it.
#[derive(Clone, Debug, PartialEq)]
enum KeyState {
    Checking,
    /// Masked.
    Saved(String),
    None,
    Failed(String),
}

/// The providers panel (the gear).
#[derive(Default)]
pub struct Panel {
    pub open: bool,
    /// The provider being edited.
    editing: Option<String>,
    /// A key being typed (never shown, never saved anywhere but the Keychain).
    key_input: String,
    keys: Arc<Mutex<HashMap<String, KeyState>>>,
}

impl Panel {
    pub fn toggle(&mut self) {
        self.open = !self.open;
        // Re-read what the Keychain holds each time it opens.
        self.keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// Look a provider's key up (in the background: Keychain may ask).
    fn check_key(&self, ctx: &egui::Context, id: &str) {
        let keys = self.keys.clone();
        keys.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.into(), KeyState::Checking);
        let (id, ctx) = (id.to_string(), ctx.clone());
        std::thread::spawn(move || {
            let state =
                keychain::load(&id).map_or(KeyState::None, |k| KeyState::Saved(keychain::mask(&k)));
            keys.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(id, state);
            ctx.request_repaint();
        });
    }

    /// Save or remove a key (in the background).
    fn write_key(&self, ctx: &egui::Context, id: &str, key: Option<String>) {
        let keys = self.keys.clone();
        keys.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.into(), KeyState::Checking);
        let (id, ctx) = (id.to_string(), ctx.clone());
        std::thread::spawn(move || {
            let state = match key {
                Some(k) => {
                    keychain::save(&id, &k).map(|_| KeyState::Saved(keychain::mask(k.trim())))
                }
                None => keychain::remove(&id).map(|_| KeyState::None),
            };
            keys.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(id, state.unwrap_or_else(KeyState::Failed));
            ctx.request_repaint();
        });
    }

    /// Draw it; true if the providers changed (to save).
    pub fn show(&mut self, ctx: &egui::Context, prefs: &mut ChatPrefs) -> bool {
        let mut open = self.open;
        let mut changed = false;
        egui::Window::new("Chat providers")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(380.0)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                let mut remove = None;
                let mut moved = None;
                for (i, p) in prefs.providers.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let chosen = prefs.current().is_some_and(|c| c.id == p.id);
                        if ui.radio(chosen, "").on_hover_text("Use this one").clicked() && !chosen {
                            moved = Some(("select", i));
                        }
                        ui.label(RichText::new(&p.name).color(FG));
                        ui.label(RichText::new(p.kind.label()).small().color(DIM));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Remove").clicked() {
                                remove = Some(i);
                            }
                            let editing = self.editing.as_ref() == Some(&p.id);
                            if ui
                                .selectable_label(editing, RichText::new("Edit").small())
                                .clicked()
                            {
                                moved = Some(("edit", i));
                            }
                        });
                    });
                }
                match moved {
                    Some(("select", i)) => {
                        prefs.selected = prefs.providers[i].id.clone();
                        changed = true;
                    }
                    Some(("edit", i)) => {
                        let id = prefs.providers[i].id.clone();
                        self.editing = if self.editing.as_ref() == Some(&id) {
                            None
                        } else {
                            Some(id)
                        };
                        self.key_input.clear();
                    }
                    _ => {}
                }
                if let Some(i) = remove {
                    let p = prefs.providers.remove(i);
                    if p.kind.keyed() {
                        self.write_key(ctx, &p.id, None);
                    }
                    if self.editing.as_ref() == Some(&p.id) {
                        self.editing = None;
                    }
                    changed = true;
                }
                if prefs.providers.is_empty() {
                    ui.label(RichText::new("No providers: add one below.").color(DIM));
                }
                if let Some(id) = self.editing.clone() {
                    if let Some(p) = prefs.providers.iter_mut().find(|p| p.id == id) {
                        ui.separator();
                        changed |= self.editor(ui, p);
                    }
                }
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Add").color(DIM));
                    let mut add = None;
                    if ui.small_button("Claude Code").clicked() {
                        add = Some(Provider {
                            id: new_id(),
                            ..Provider::claude_code()
                        });
                    }
                    if ui.small_button("Anthropic API").clicked() {
                        add = Some(Provider {
                            id: new_id(),
                            name: "Anthropic API".into(),
                            kind: Kind::Anthropic {
                                model: default_anthropic_model(),
                            },
                        });
                    }
                    for (label, url) in openai::PRESETS {
                        if ui
                            .small_button(*label)
                            .on_hover_text(format!("OpenAI-compatible at {url}"))
                            .clicked()
                        {
                            add = Some(Provider {
                                id: new_id(),
                                name: (*label).into(),
                                kind: Kind::OpenAi {
                                    base_url: (*url).into(),
                                    model: String::new(),
                                },
                            });
                        }
                    }
                    if let Some(p) = add {
                        self.editing = Some(p.id.clone());
                        self.key_input.clear();
                        prefs.providers.push(p);
                        changed = true;
                    }
                });
            });
        self.open = open;
        changed
    }

    /// One provider's settings; true if any changed.
    fn editor(&mut self, ui: &mut egui::Ui, p: &mut Provider) -> bool {
        let mut changed = false;
        let field = |ui: &mut egui::Ui, label: &str, v: &mut String, hint: &str| -> bool {
            ui.label(RichText::new(label).color(DIM));
            let r = ui.add(
                egui::TextEdit::singleline(v)
                    .hint_text(hint)
                    .desired_width(250.0),
            );
            ui.end_row();
            r.changed()
        };
        egui::Grid::new(("chat-provider-edit", &p.id))
            .num_columns(2)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                changed |= field(ui, "Name", &mut p.name, "");
                match &mut p.kind {
                    Kind::ClaudeCode {
                        binary,
                        model,
                        allowed_tools,
                    } => {
                        changed |= field(ui, "claude path", binary, "found automatically");
                        changed |= field(
                            ui,
                            "Model",
                            model,
                            "Claude Code's default (e.g. sonnet, opus)",
                        );
                        changed |= field(
                            ui,
                            "Allowed tools",
                            allowed_tools,
                            claude_code::DEFAULT_TOOLS,
                        );
                    }
                    Kind::Anthropic { model } => {
                        changed |= field(ui, "Model", model, anthropic::DEFAULT_MODEL);
                    }
                    Kind::OpenAi { base_url, model } => {
                        changed |= field(ui, "Base URL", base_url, "https://api.openai.com/v1");
                        changed |= field(ui, "Model", model, "e.g. gpt-5, llama3.1, qwen3");
                    }
                }
            });
        match &p.kind {
            Kind::ClaudeCode { .. } => {
                ui.label(RichText::new("Uses your own Claude Code: its sign-in, settings and memory. Runs in the project's folder; Bloom is driven through curl to the local API.").small().color(DIM));
            }
            k => self.key_row(ui, &p.id, matches!(k, Kind::OpenAi { .. })),
        }
        changed
    }

    /// The API key: what the Keychain holds (masked), a field to set it, Remove.
    fn key_row(&mut self, ui: &mut egui::Ui, id: &str, optional: bool) {
        let state = self
            .keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned();
        let Some(state) = state else {
            self.check_key(ui.ctx(), id);
            return;
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new("API key").color(DIM));
            match &state {
                KeyState::Checking => ui.label(RichText::new("…").color(DIM)),
                KeyState::Saved(m) => ui
                    .label(RichText::new(m).monospace().color(TEAL))
                    .on_hover_text("Saved in your Keychain (\"Bitdepth Bloom\")"),
                KeyState::None => ui.label(
                    RichText::new(if optional {
                        "none (local servers need none)"
                    } else {
                        "none saved"
                    })
                    .color(if optional { DIM } else { AMBER }),
                ),
                KeyState::Failed(e) => ui.label(RichText::new(e).color(RED)),
            };
        });
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.key_input)
                    .password(true)
                    .hint_text("paste a key")
                    .desired_width(200.0),
            );
            if ui
                .add_enabled(
                    !self.key_input.trim().is_empty(),
                    egui::Button::new("Save key"),
                )
                .clicked()
            {
                let k = std::mem::take(&mut self.key_input);
                self.write_key(ui.ctx(), id, Some(k));
            }
            if matches!(state, KeyState::Saved(_)) && ui.small_button("Remove key").clicked() {
                self.write_key(ui.ctx(), id, None);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn providers_round_trip_with_their_kind() {
        let prefs = ChatPrefs {
            providers: vec![
                Provider::claude_code(),
                Provider {
                    id: "p-1".into(),
                    name: "Ollama".into(),
                    kind: Kind::OpenAi {
                        base_url: "http://localhost:11434/v1".into(),
                        model: "qwen3".into(),
                    },
                },
                Provider {
                    id: "p-2".into(),
                    name: "API".into(),
                    kind: Kind::Anthropic {
                        model: "claude-opus-5-5".into(),
                    },
                },
            ],
            selected: "p-1".into(),
            size: [500.0, 600.0],
            speak: Default::default(),
        };
        let json = serde_json::to_string(&prefs).unwrap();
        assert!(
            json.contains(r#""kind":"openai""#) && json.contains(r#""kind":"claude_code""#),
            "{json}"
        );
        assert!(
            !json.to_lowercase().contains("key\":"),
            "no keys in prefs: {json}"
        );
        assert_eq!(serde_json::from_str::<ChatPrefs>(&json).unwrap(), prefs);
        assert_eq!(prefs.current().unwrap().name, "Ollama");
    }

    #[test]
    fn missing_fields_take_defaults_and_claude_code_comes_first() {
        let p: ChatPrefs = serde_json::from_str(r#"{"providers":[{"id":"x","name":"C","kind":"claude_code"},{"id":"a","name":"A","kind":"anthropic"}]}"#).unwrap();
        assert_eq!(
            p.providers[0].kind,
            Kind::ClaudeCode {
                binary: String::new(),
                model: String::new(),
                allowed_tools: claude_code::DEFAULT_TOOLS.into()
            }
        );
        assert_eq!(
            p.providers[1].kind,
            Kind::Anthropic {
                model: anthropic::DEFAULT_MODEL.into()
            }
        );
        // No selection (or a stale one): the first provider.
        assert_eq!(p.current().unwrap().id, "x");
        let d = ChatPrefs::default();
        assert_eq!(d.providers[0], Provider::claude_code());
        assert_eq!(d.current().unwrap().id, "claude-code");
    }
}
