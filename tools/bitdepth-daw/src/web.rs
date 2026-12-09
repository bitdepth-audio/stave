//! WebAssembly entry point for Bloom (`bitdepth-daw`).
//!
//! Bridges:
//! - Built-in `stave` plugins -> `bitdepth_plugins::register_web_plugin`
//! - `bitdepth_engine::AudioEngine` -> Web Audio `ScriptProcessorNode`
//! - `eframe::WebRunner` -> HTML5 `<canvas>`

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

static WEB_MEDIA: Mutex<Option<HashMap<String, crate::media::Media>>> = Mutex::new(None);

#[wasm_bindgen]
pub fn register_web_stem(name: String, rate: u32, left: &[f32], right: &[f32]) {
    let len = left.len().min(right.len());
    let m =
        crate::media::Media::from_resident(vec![left[..len].to_vec(), right[..len].to_vec()], rate);
    let mut guard = WEB_MEDIA.lock().unwrap();
    guard.get_or_insert_with(HashMap::new).insert(name, m);
}

pub(crate) fn take_web_media() -> HashMap<String, crate::media::Media> {
    WEB_MEDIA.lock().unwrap().take().unwrap_or_default()
}

use bitdepth_engine::{AudioEngine, ProcessContext};
use bitdepth_plugins::{
    register_web_plugin, Format, Kind, ParamInfo, PluginId, PluginInfo, WebDsp, WebPluginEntry,
    WebUi,
};
use stave::__export::Shell;
use stave_core::params::{ParamFlags, Params as ParamTable};
use stave_core::runtime::Erased;
use stave_core::{
    Block, Environment, Event as StaveEvent, InputBuffer, Layout, NoteEvent, OutputBuffer, Preset,
    Telemetry,
};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

struct StaveDsp<P: stave::Plugin + stave::Exported> {
    shell: Shell<P>,
    table: Arc<dyn ParamTable>,
    sample_rate: f32,
}

impl<P: stave::Plugin + stave::Exported> WebDsp for StaveDsp<P> {
    fn prepare(&mut self, sample_rate: f64, max_block: usize) {
        self.sample_rate = sample_rate as f32;
        let layout = P::LAYOUTS.first().copied().unwrap_or(Layout::STEREO);
        let env = Environment {
            sample_rate: self.sample_rate,
            max_block,
            layout,
        };
        self.shell.prepare(&env);
        self.shell.reset();
    }

    fn latency(&self) -> u32 {
        self.shell.latency()
    }

    fn process(&mut self, ctx: &mut ProcessContext<'_>, _sets: &[(u32, f64)]) {
        let frames = ctx.frames;
        let in_l = ctx.inputs.first().copied().unwrap_or(&[]);
        let in_r = ctx.inputs.get(1).copied().unwrap_or(in_l);
        if ctx.outputs.len() < 2 {
            return;
        }
        let (left, right) = ctx.outputs.split_at_mut(1);
        let mut in_ptrs = [core::ptr::null_mut(); 2];
        let mut out_ptrs = [core::ptr::null_mut(); 2];
        let silence = [0.0f32; 512];
        let il = if in_l.len() >= frames {
            &in_l[..frames]
        } else {
            &silence[..frames.min(512)]
        };
        let ir = if in_r.len() >= frames {
            &in_r[..frames]
        } else {
            il
        };
        let input = InputBuffer::from_slices(&mut in_ptrs, [il, ir], frames);
        let output = OutputBuffer::from_slices(
            &mut out_ptrs,
            [&mut left[0][..frames], &mut right[0][..frames]],
            frames,
        );
        let mut evs: Vec<StaveEvent> = Vec::with_capacity(ctx.events.len());
        for ev in ctx.events {
            match ev.kind {
                bitdepth_engine::EventKind::NoteOn { key, velocity, .. } => {
                    evs.push(StaveEvent::note(
                        ev.frame as usize,
                        NoteEvent::on(key as i16, velocity as f64),
                    ));
                }
                bitdepth_engine::EventKind::NoteOff { key, velocity, .. } => {
                    evs.push(StaveEvent::note(
                        ev.frame as usize,
                        NoteEvent::off(key as i16, velocity as f64),
                    ));
                }
                _ => {}
            }
        }
        let block_base = Block::new(self.sample_rate, frames, input, output);
        let mut block = block_base.with_events(&evs);
        self.shell.process(&mut block);
    }

    fn set_param(&mut self, index: u32, normalized: f64) {
        if let Some(p) = self.table.by_index(index as usize) {
            p.set_normalized(normalized.clamp(0.0, 1.0));
        }
    }
}

struct StaveUi<P: stave::Plugin + stave::Exported> {
    table: Arc<dyn ParamTable>,
    presets: Arc<[Preset]>,
    preset_names: Vec<String>,
    param_infos: Vec<ParamInfo>,
    is_inst: bool,
    _marker: core::marker::PhantomData<P>,
}

impl<P: stave::Plugin + stave::Exported> WebUi for StaveUi<P> {
    fn name(&self) -> &str {
        P::INFO.name
    }
    fn is_instrument(&self) -> bool {
        self.is_inst
    }
    fn channels(&self) -> (usize, usize) {
        (2, 2)
    }
    fn params(&self) -> &[ParamInfo] {
        &self.param_infos
    }
    fn default_value(&mut self, index: u32) -> Option<f64> {
        self.table
            .by_index(index as usize)
            .map(|p| p.default_normalized())
    }
    fn display(&mut self, index: u32, normalized: f64) -> Option<String> {
        self.table
            .by_index(index as usize)
            .map(|p| p.format(normalized).to_string())
    }
    fn plain_value(&mut self, index: u32, normalized: f64) -> Option<f64> {
        self.table.by_index(index as usize).map(|_| normalized)
    }
    fn value(&mut self, index: u32) -> Option<f64> {
        self.table.by_index(index as usize).map(|p| p.normalized())
    }
    fn set_value(&mut self, index: u32, normalized: f64) {
        if let Some(p) = self.table.by_index(index as usize) {
            p.set_normalized(normalized.clamp(0.0, 1.0));
        }
    }
    fn presets(&self) -> &[String] {
        &self.preset_names
    }
    fn apply_preset(&mut self, index: usize) -> Vec<(u32, f64)> {
        let Some(pr) = self.presets.get(index) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (id, norm) in &pr.values {
            if let Some(p) = self.table.by_id(*id) {
                p.set_normalized((*norm).into());
                for i in 0..self.table.count() {
                    if self.table.by_index(i).is_some_and(|x| x.meta().id == *id) {
                        out.push((i as u32, (*norm).into()));
                        break;
                    }
                }
            }
        }
        out
    }
    fn save_state(&mut self) -> Result<Vec<u8>, String> {
        Ok(Vec::new())
    }
    fn load_state(&mut self, _bytes: &[u8]) -> Result<(), String> {
        Ok(())
    }
}

fn reg<P: stave::Plugin + stave::Exported + 'static, const INST: bool>(slug: &str) {
    let info = PluginInfo {
        id: PluginId::Bundle(PathBuf::from(format!("web:{slug}"))),
        name: P::INFO.name.to_string(),
        vendor: "Bitdepth Audio".to_string(),
        format: Format::Vst3,
        kind: if INST { Kind::Instrument } else { Kind::Effect },
    };
    register_web_plugin(WebPluginEntry {
        info,
        open: |_sr, _max_block| {
            let tel = Telemetry::new();
            let shell = Shell::<P>::new(&tel);
            let table: Arc<dyn ParamTable> = shell.params().clone();
            let presets: Arc<[Preset]> = P::presets(shell.params()).into();
            let preset_names = presets.iter().map(|p| p.name.to_string()).collect();
            let mut param_infos = Vec::with_capacity(table.count());
            for i in 0..table.count() {
                if let Some(p) = table.by_index(i) {
                    let m = p.meta();
                    param_infos.push(ParamInfo {
                        id: m.id,
                        name: m.name.to_string(),
                        group: String::new(),
                        unit: m.unit.label().to_string(),
                        min: 0.0,
                        max: 1.0,
                        default: p.default_normalized(),
                        step_count: 0,
                        step_names: Vec::new(),
                        flags: ParamFlags::default(),
                        read_only: false,
                        program: false,
                    });
                }
            }
            (
                Box::new(StaveDsp::<P> {
                    shell,
                    table: table.clone(),
                    sample_rate: 48_000.0,
                }),
                Box::new(StaveUi::<P> {
                    table,
                    presets,
                    preset_names,
                    param_infos,
                    is_inst: INST,
                    _marker: core::marker::PhantomData,
                }),
            )
        },
    });
}

fn register_all() {
    reg::<stave_alnico_vst3::Alnico, true>("alnico");
    reg::<stave_opal_vst3::Opal, true>("opal");
    reg::<stave_chime_vst3::Chime, true>("chime");
    reg::<stave_halo_vst3::Halo, false>("halo");
    reg::<stave_anvil_vst3::Anvil, false>("anvil");
    reg::<stave_ballast_vst3::Ballast, false>("ballast");
    reg::<stave_engram_vst3::Engram, false>("engram");
    reg::<stave_tolex_vst3::Tolex, false>("tolex");
    reg::<stave_ribbon_vst3::Ribbon, false>("ribbon");
    reg::<stave_saga_vst3::Saga, false>("saga");
    reg::<stave_vault_vst3::Vault, false>("vault");
    reg::<stave_worldline_vst3::Worldline, false>("worldline");
    reg::<stave_revenant_vst3::Revenant, false>("revenant");
    reg::<stave_contour_vst3::Contour, false>("contour");
    reg::<stave_undertow_vst3::Undertow, false>("undertow");
    reg::<stave_heirloom_vst3::Heirloom, false>("heirloom");
    reg::<stave_meridian_vst3::Meridian, false>("meridian");
    reg::<stave_smear_vst3::Smear, false>("smear");
    reg::<stave_shiver_vst3::Shiver, false>("shiver");
    reg::<stave_forge_vst3::Forge, false>("forge");
    reg::<stave_eddy_vst3::Eddy, false>("eddy");
}

fn attach_web_audio(engine_slot: Arc<Mutex<Option<Box<AudioEngine>>>>) {
    let Ok(ctx) = web_sys::AudioContext::new() else {
        return;
    };
    let Ok(proc) = ctx.create_script_processor_with_buffer_size_and_number_of_input_channels_and_number_of_output_channels(2048, 0, 2) else { return };
    let mut out_l = vec![0.0f32; 2048];
    let mut out_r = vec![0.0f32; 2048];
    let cb = Closure::wrap(Box::new(move |ev: web_sys::AudioProcessingEvent| {
        let Ok(buf) = ev.output_buffer() else { return };
        let frames = (buf.length() as usize).min(2048);
        out_l[..frames].fill(0.0);
        out_r[..frames].fill(0.0);
        if let Ok(mut guard) = engine_slot.try_lock() {
            if let Some(eng) = guard.as_mut() {
                eng.process(
                    &[],
                    &mut [&mut out_l[..frames], &mut out_r[..frames]],
                    frames,
                );
            }
        }
        let _ = buf.copy_to_channel(&out_l[..frames], 0);
        let _ = buf.copy_to_channel(&out_r[..frames], 1);
    }) as Box<dyn FnMut(web_sys::AudioProcessingEvent)>);
    proc.set_onaudioprocess(Some(cb.as_ref().unchecked_ref()));
    cb.forget();
    let _ = proc.connect_with_audio_node(&ctx.destination());
    std::mem::forget(proc);
    if let Some(win) = web_sys::window() {
        let resume = Closure::wrap(Box::new(move || {
            let _ = ctx.resume();
        }) as Box<dyn FnMut()>);
        let _ =
            win.add_event_listener_with_callback("pointerdown", resume.as_ref().unchecked_ref());
        resume.forget();
    }
}

#[wasm_bindgen]
pub async fn start_bloom(canvas_id: String, session_json: Option<String>) -> Result<(), JsValue> {
    std::panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&JsValue::from_str(&format!("BLOOM PANIC: {info}")));
    }));
    register_all();
    let file: crate::session::SessionFile = match session_json {
        Some(raw) => serde_json::from_str(&raw).map_err(|e| JsValue::from_str(&e.to_string()))?,
        None => crate::session::SessionFile::default(),
    };
    let (st, engine) = crate::studio::load_web(file).map_err(|e| JsValue::from_str(&e))?;
    if let Some(slot) = engine {
        attach_web_audio(slot);
    }
    crate::app::start_web(&canvas_id, st).await
}
