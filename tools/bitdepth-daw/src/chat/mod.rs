//! The chat window (⌘K): talk to an LLM that can see and change the open
//! session. The default provider is the user's own Claude Code; the
//! Anthropic API and OpenAI-compatible APIs (OpenAI, Ollama, LM Studio,
//! OpenRouter) are added in the providers panel (the gear). Every model
//! works Bloom through its local HTTP API (api.rs). Replies run on a
//! worker thread (job.rs) and stream into the transcript; Stop kills them.
//! A message can also arrive from outside (POST /api/chat, Bitdepth
//! Voice): it opens the window and is sent as if typed (inbox.rs). Replies
//! can be spoken aloud as they stream in (speak/).

pub mod anthropic;
pub mod bloom_tool;
pub mod claude_code;
pub mod curl;
pub mod endpoint;
pub mod inbox;
pub mod job;
pub mod keychain;
pub mod openai;
pub mod providers;
pub mod speak;
pub mod stream;
pub mod transcript;

use std::path::PathBuf;
use std::time::Duration;

use crate::Instant;

use eframe::egui::{self, Key, Modifiers, RichText, Stroke};

use crate::studio::{self, Shared};
use crate::theme::*;
use inbox::Message;
use job::{Job, Request};
use providers::{ChatPrefs, Kind, Provider};
use transcript::{Item, Thread};

/// Settings typed into the providers panel are saved once typing pauses.
const SAVE_AFTER: Duration = Duration::from_millis(800);

#[derive(Default)]
pub struct Chat {
    pub open: bool,
    /// Put the cursor in the input next frame.
    focus: bool,
    input: String,
    items: Vec<Item>,
    thread: Thread,
    /// The provider `thread` belongs to: another one starts afresh.
    thread_provider: Option<String>,
    job: Option<Job>,
    providers: providers::Panel,
    /// Loaded from this Mac's prefs the first time the window shows.
    prefs: Option<ChatPrefs>,
    save_at: Option<Instant>,
    /// Where the window was last frame (Esc over it closes it).
    rect: Option<egui::Rect>,
    /// Whether a reply was running when the studio was last told (the API
    /// refuses a message while one is).
    told_running: bool,
    /// Says replies aloud (made on the first frame).
    speaker: Option<speak::Speaker>,
    /// The running reply, while it is being spoken.
    spoken: Option<speak::Reply>,
}

fn input_id() -> egui::Id {
    egui::Id::new("chat-input")
}

impl Chat {
    pub fn toggle(&mut self) {
        self.open = !self.open;
        self.focus = self.open;
    }

    /// Something of the chat's is on screen (native plugin views must hide).
    pub fn covers(&self) -> bool {
        self.open || self.providers.open
    }

    pub fn running(&self) -> bool {
        self.job.is_some()
    }

    /// Draw the window (and keep a reply streaming in while it is closed);
    /// returns an error to show in the main window.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        st: &Shared,
        folder: &str,
        api: &str,
    ) -> Option<String> {
        let speaker = self.speaker.get_or_insert_with(|| {
            speak::Speaker::new(studio::speech(st), Box::new(speak::engine::MacVoice))
        });
        if let Some(e) = speaker.take_problem() {
            self.items.push(Item::Note(format!("Speech: {e}")));
        }
        self.drain();
        let mut prefs = self.prefs.take().unwrap_or_else(|| studio::chat_prefs(st));
        if let Some(m) = studio::take_chat_message(st) {
            self.arrived(ctx, &prefs, folder, api, m);
        }
        if self.open {
            self.window(ctx, &mut prefs, folder, api);
        }
        if self.providers.open && self.providers.show(ctx, &mut prefs) {
            self.save_at = Some(Instant::now() + SAVE_AFTER);
        }
        let mut err = None;
        if let Some(t) = self.save_at {
            if Instant::now() >= t {
                self.save_at = None;
                err = studio::set_chat_prefs(st, prefs.clone())
                    .err()
                    .map(|e| format!("could not save the chat settings: {e}"));
            } else {
                ctx.request_repaint_after(t - Instant::now());
            }
        }
        self.prefs = Some(prefs);
        if self.told_running != self.running() {
            self.told_running = self.running();
            studio::set_chat_running(st, self.told_running);
        }
        err
    }

    /// A message from the API: shown and sent as if typed, leaving what is
    /// typed in the input as it is.
    fn arrived(
        &mut self,
        ctx: &egui::Context,
        prefs: &ChatPrefs,
        folder: &str,
        api: &str,
        m: Message,
    ) {
        self.open = true;
        if self.running() {
            // Typed and sent in the frame before the API was told.
            self.items.push(Item::Error(format!(
                "Not sent (a reply is running): {}",
                m.text
            )));
            return;
        }
        self.send_text(ctx, prefs, folder, api, m.text, m.voice);
    }

    /// Stop speaking, and say nothing more of the running reply.
    fn hush(&mut self) {
        self.spoken = None;
        if let Some(s) = &self.speaker {
            s.hush();
        }
    }

    /// Take in what the worker sent since last frame.
    fn drain(&mut self) {
        let Some(job) = &self.job else { return };
        let (events, done) = job.drain();
        for e in events {
            if let (Some(r), Some(s)) = (&mut self.spoken, &mut self.speaker) {
                r.hear(&e, s);
            }
            transcript::apply(&mut self.items, &mut self.thread, e);
        }
        if done {
            self.job = None;
            if let (Some(r), Some(s)) = (self.spoken.take(), &mut self.speaker) {
                r.end(s);
            }
        }
    }

    fn window(&mut self, ctx: &egui::Context, prefs: &mut ChatPrefs, folder: &str, api: &str) {
        // Keys the input would otherwise take: Enter sends (Shift+Enter is
        // a new line), Esc closes.
        let focused = ctx.memory(|m| m.has_focus(input_id()));
        let mut send = focused && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        let over = ctx
            .input(|i| i.pointer.hover_pos())
            .is_some_and(|p| self.rect.is_some_and(|r| r.contains(p)));
        if ctx.input(|i| i.key_pressed(Key::Escape))
            && (focused || over)
            && !ctx.memory(|m| m.any_popup_open())
        {
            self.open = false;
            return;
        }
        let mut open = true;
        let screen = ctx.screen_rect();
        let size = egui::vec2(prefs.size[0], prefs.size[1]);
        let shown = egui::Window::new("Chat")
            .id(egui::Id::new("chat-window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size(size)
            .default_pos(egui::pos2(
                screen.right() - size.x - 16.0,
                screen.top() + 56.0,
            ))
            .min_width(320.0)
            .min_height(240.0)
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0_f32, LINE))
                    .rounding(2.0),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                self.header(ui, prefs);
                ui.separator();
                let footer = 92.0;
                egui::ScrollArea::vertical()
                    .id_source("chat-transcript")
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .max_height((ui.available_height() - footer).max(60.0))
                    .show(ui, |ui| {
                        self.transcript(ui, prefs.current());
                    });
                ui.separator();
                let edit = egui::TextEdit::multiline(&mut self.input)
                    .id(input_id())
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .hint_text("Ask about your session, or tell Bloom what to do")
                    .frame(true);
                let r = ui.add(edit);
                if std::mem::take(&mut self.focus) {
                    r.request_focus();
                }
                ui.horizontal(|ui| {
                    if self.running() {
                        ui.add(egui::Spinner::new().size(BODY).color(TEAL));
                        ui.label(RichText::new("working…").small().color(DIM));
                    } else {
                        ui.label(
                            RichText::new("Enter sends · Shift+Enter new line · Esc closes")
                                .small()
                                .color(DIM),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let ready = !self.running() && !self.input.trim().is_empty();
                        if ui
                            .add_enabled(ready, egui::Button::new(RichText::new("Send").small()))
                            .clicked()
                        {
                            send = true;
                        }
                    });
                });
            });
        if let Some(w) = shown {
            let r = w.response.rect;
            self.rect = Some(r);
            // Remember a resize once the mouse lets go.
            let s = [r.width().round(), r.height().round()];
            if ((s[0] - prefs.size[0]).abs() > 1.0 || (s[1] - prefs.size[1]).abs() > 1.0)
                && !ctx.input(|i| i.pointer.any_down())
            {
                prefs.size = s;
                self.save_at = Some(Instant::now() + SAVE_AFTER);
            }
        }
        if !open {
            self.open = false;
        }
        if send {
            self.send(ctx, prefs, folder, api);
        }
    }

    /// The provider picker, then the gear, New chat and Stop.
    fn header(&mut self, ui: &mut egui::Ui, prefs: &mut ChatPrefs) {
        let mut stopped = false;
        ui.horizontal(|ui| {
            if providers::picker(ui, prefs) {
                self.save_at = Some(Instant::now());
            }
            if ui
                .add(egui::Button::new("⚙").small().selected(self.providers.open))
                .on_hover_text("Manage providers")
                .clicked()
            {
                self.providers.toggle();
            }
            if speak::menu::menu(ui, &mut prefs.speak) {
                self.save_at = Some(Instant::now() + SAVE_AFTER);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button("New chat")
                    .on_hover_text("Start a fresh conversation")
                    .clicked()
                {
                    self.new_chat();
                }
                if let Some(job) = &self.job {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Stop").small().color(GROUND))
                                .fill(RED),
                        )
                        .on_hover_text("Stop this reply")
                        .clicked()
                    {
                        job.stop.stop();
                        stopped = true;
                        self.items.push(Item::Note("Stopped.".into()));
                    }
                }
            });
        });
        if stopped {
            self.hush();
        }
    }

    fn transcript(&self, ui: &mut egui::Ui, provider: Option<&Provider>) {
        if self.items.is_empty() {
            let who = provider.map_or("no provider (add one with the gear)".to_string(), |p| {
                p.name.clone()
            });
            ui.add_space(6.0);
            ui.label(RichText::new(format!("Talking to {who}. It can read and change this session: try \"what's on track 2?\", \"mute the drums\" or \"set the tempo to 96\".")).color(DIM));
            return;
        }
        for (i, item) in self.items.iter().enumerate() {
            match item {
                Item::User(t) => {
                    ui.add_space(4.0);
                    egui::Frame::none()
                        .fill(RAISE)
                        .rounding(2.0)
                        .inner_margin(egui::Margin::symmetric(8.0, 5.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new(t).color(FG));
                        });
                }
                Item::Assistant(t) => {
                    ui.label(RichText::new(t).color(FG));
                }
                Item::Tool {
                    name,
                    args,
                    result,
                    error,
                    ..
                } => {
                    let ink = if *error {
                        RED
                    } else if result.is_none() {
                        AMBER
                    } else {
                        DIM
                    };
                    let title = RichText::new(format!("{name}  {}", transcript::clip(args, 90)))
                        .small()
                        .monospace()
                        .color(ink);
                    egui::CollapsingHeader::new(title)
                        .id_source(("chat-tool", i))
                        .default_open(false)
                        .show(ui, |ui| match result {
                            Some(r) => {
                                egui::ScrollArea::vertical()
                                    .id_source(("chat-tool-result", i))
                                    .max_height(180.0)
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(r).small().monospace().color(if *error {
                                                RED
                                            } else {
                                                DIM
                                            }),
                                        );
                                    });
                            }
                            None => {
                                ui.label(RichText::new("running…").small().color(DIM));
                            }
                        });
                }
                Item::Error(e) => {
                    ui.label(RichText::new(e).color(RED));
                }
                Item::Note(n) => {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                        ui.label(RichText::new(n).small().color(DIM));
                    });
                }
            }
        }
    }

    fn new_chat(&mut self) {
        if let Some(job) = self.job.take() {
            job.stop.stop();
        }
        self.hush();
        self.items.clear();
        self.thread = Thread::default();
        self.thread_provider = None;
        self.focus = true;
    }

    /// Send what is typed in the input.
    fn send(&mut self, ctx: &egui::Context, prefs: &ChatPrefs, folder: &str, api: &str) {
        let text = self.input.trim().to_string();
        if text.is_empty() || self.running() {
            return;
        }
        if self.send_text(ctx, prefs, folder, api, text, false) {
            self.input.clear();
        }
    }

    /// Send `text` as the user's next message (`voice`: asked by voice);
    /// false when there is no provider.
    fn send_text(
        &mut self,
        ctx: &egui::Context,
        prefs: &ChatPrefs,
        folder: &str,
        api: &str,
        text: String,
        voice: bool,
    ) -> bool {
        let Some(p) = prefs.current().cloned() else {
            self.items
                .push(Item::Error("No provider: add one with the gear.".into()));
            return false;
        };
        if self.thread_provider.as_ref() != Some(&p.id) {
            if self.thread_provider.is_some() {
                self.items.push(Item::Note(format!(
                    "Now talking to {}: a new conversation.",
                    p.name
                )));
            }
            self.thread = Thread::default();
            self.thread_provider = Some(p.id.clone());
        }
        self.items.push(Item::User(text.clone()));
        let req = Request {
            text,
            thread: self.thread.clone(),
            cwd: PathBuf::from(folder),
            api: api.to_string(),
        };
        self.job = Some(Job::spawn(Some(ctx.clone()), move |out, stop| {
            match p.kind {
                Kind::ClaudeCode {
                    binary,
                    model,
                    allowed_tools,
                } => claude_code::run(
                    &req,
                    &claude_code::Config {
                        binary,
                        model,
                        allowed_tools,
                    },
                    out,
                    stop,
                ),
                Kind::Anthropic { model } => anthropic::run(
                    &req,
                    &anthropic::Config {
                        model,
                        account: p.id,
                    },
                    out,
                    stop,
                ),
                Kind::OpenAi { base_url, model } => openai::run(
                    &req,
                    &openai::Config {
                        base_url,
                        model,
                        account: p.id,
                    },
                    out,
                    stop,
                ),
            }
        }));
        // A new message cuts off the last reply's speech.
        self.hush();
        self.spoken = self
            .speaker
            .as_ref()
            .filter(|_| prefs.speak.mode.speaks(voice))
            .map(|s| speak::Reply::new(prefs.speak.clone(), s.activity().hushes()));
        self.focus = true;
        true
    }
}
