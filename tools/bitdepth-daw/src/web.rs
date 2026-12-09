//! WebAssembly side of Bloom: the session's audio handed in from the page,
//! the engine driven by a Web Audio `ScriptProcessorNode`, and the app on a
//! `<canvas>`. Plugins are registered by the page's crate (`tools/bloom-web`)
//! before [`start`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use bitdepth_engine::AudioEngine;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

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

/// Load `session_json` (or an empty session) and run Bloom on the canvas.
pub async fn start(canvas_id: String, session_json: Option<String>) -> Result<(), JsValue> {
    std::panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&JsValue::from_str(&format!("BLOOM PANIC: {info}")));
    }));
    let file: crate::session::Session = match session_json {
        Some(raw) => {
            crate::session::Session::parse(raw.as_bytes()).map_err(|e| JsValue::from_str(&e))?
        }
        None => crate::session::Session::default(),
    };
    let (st, engine) = crate::studio::load_web(file).map_err(|e| JsValue::from_str(&e))?;
    if let Some(slot) = engine {
        attach_web_audio(slot);
    }
    crate::app::start_web(&canvas_id, st).await
}
