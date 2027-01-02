//! Bloom's side of Replica's host control: which installed plugin is
//! Replica, which inserts are, and the state chunk that tells one to load
//! a model and/or an impulse response from any path. The chunk is a
//! stave state chunk naming only the files to load ([`chunk`]); an
//! existing Replica gets it laid [`over`] its current state, so the chunk
//! it takes carries every knob's value and the knobs keep them (stave
//! gives a knob a chunk never mentions its default). The contract:
//! docs/replica-model-format.md, "Loading from a host"; Replica's
//! `host_chunk` builds the same bytes.

use std::path::Path;

use bitdepth_plugins::{Format, PluginInfo};

use crate::session::Insert;

/// Replica's plugin name (after the "Bitdepth" bundle prefix).
const NAME: &str = "Replica";

fn is_replica_info(p: &PluginInfo) -> bool {
    let name = p.name.strip_prefix("Bitdepth").unwrap_or(&p.name).trim();
    p.is_bitdepth() && name.eq_ignore_ascii_case(NAME) && p.format != Format::AudioUnit
}

/// The catalog id to insert Replica by: its VST3, else its CLAP.
pub fn plugin_id(catalog: &[PluginInfo]) -> Option<String> {
    let mut found: Vec<&PluginInfo> = catalog.iter().filter(|p| is_replica_info(p)).collect();
    found.sort_by_key(|p| p.format != Format::Vst3);
    found.first().map(|p| p.id.to_string())
}

/// Whether insert `ins` is a Replica (one Bloom can hand a chunk to).
pub fn is_replica(ins: &Insert, catalog: &[PluginInfo]) -> bool {
    catalog
        .iter()
        .any(|p| is_replica_info(p) && p.id.to_string() == ins.plugin)
}

/// What to load: a model, an impulse response, or both (`None`: leave
/// that slot as it is).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Load<'a> {
    pub model: Option<&'a Path>,
    pub ir: Option<&'a Path>,
}

/// File paths in Replica's extra state, when the chunk is a stave chunk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Paths {
    pub model: Option<std::path::PathBuf>,
    pub ir: Option<std::path::PathBuf>,
}

pub fn paths(bytes: &[u8]) -> Option<Paths> {
    let (_, entries) = sections(bytes)?;
    let text = std::str::from_utf8(entries.iter().find(|(tag, _)| *tag == 2)?.1).ok()?;
    let mut result = Paths::default();
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("model=") {
            result.model = Some(value.into());
        } else if let Some(value) = line.strip_prefix("ir=") {
            result.ir = Some(value.into());
        }
    }
    Some(result)
}

/// Rewrite just the file paths while preserving every other plugin section.
pub fn rewrite_paths(current: &[u8], model: Option<&Path>, ir: Option<&Path>) -> Vec<u8> {
    over(current, &chunk(&Load { model, ir }))
}

/// The state chunk that loads `load` into Replica and changes nothing else.
pub fn chunk(load: &Load) -> Vec<u8> {
    let mut text = String::from("replica-state 1\n");
    if let Some(m) = load.model {
        text.push_str(&format!("model={}\n", m.to_string_lossy()));
    }
    if let Some(i) = load.ir {
        text.push_str(&format!("ir={}\n", i.to_string_lossy()));
    }
    let mut out = b"STVE".to_vec();
    // Format 1, Replica's state version 1, then the EXTRA section.
    for word in [1u32, 1, 2, text.len() as u32] {
        out.extend_from_slice(&word.to_le_bytes());
    }
    out.extend_from_slice(text.as_bytes());
    // The end sentinel (tag 0, length 0).
    out.extend_from_slice(&[0; 8]);
    out
}

/// `chunk` laid over `current` (both stave state chunks): each section
/// `chunk` has replaces `current`'s section with the same tag, and every
/// other section of `current` (the knobs' PARAMS, anything newer) is kept
/// as it is, under `current`'s header (its state version is what the
/// kept values are written in). If either is not a stave chunk, `chunk`
/// alone.
pub fn over(current: &[u8], chunk: &[u8]) -> Vec<u8> {
    let (Some((header, mut sections)), Some((_, new))) = (sections(current), sections(chunk))
    else {
        return chunk.to_vec();
    };
    for (tag, payload) in new {
        match sections.iter_mut().find(|(t, _)| *t == tag) {
            Some(slot) => slot.1 = payload,
            None => sections.push((tag, payload)),
        }
    }
    let mut out = b"STVE".to_vec();
    out.extend_from_slice(header);
    for (tag, payload) in sections {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
    }
    out.extend_from_slice(&[0; 8]);
    out
}

/// A stave state chunk's header (format and state version, 8 bytes) and
/// its sections up to the end sentinel; `None` if it is not one.
type Sections<'a> = (&'a [u8], Vec<(u32, &'a [u8])>);
fn sections(bytes: &[u8]) -> Option<Sections<'_>> {
    let word = |at: usize| {
        bytes
            .get(at..at + 4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
    };
    if bytes.get(..4) != Some(b"STVE".as_slice()) {
        return None;
    }
    let header = bytes.get(4..12)?;
    let mut found = Vec::new();
    let mut at = 12;
    while at < bytes.len() {
        let (tag, len) = (word(at)?, word(at + 4)? as usize);
        if tag == 0 {
            break;
        }
        let start = at + 8;
        found.push((tag, bytes.get(start..start.checked_add(len)?)?));
        at = start + len;
    }
    Some((header, found))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bitdepth_plugins::{Kind, PluginId};

    fn info(path: &str, name: &str, format: Format) -> PluginInfo {
        PluginInfo {
            id: PluginId::Bundle(path.into()),
            name: name.into(),
            vendor: "Bitdepth Audio".into(),
            format,
            kind: Kind::Effect,
        }
    }

    #[test]
    fn replica_is_found_by_name_vst3_first() {
        let catalog = [
            info("/P/BitdepthReplica.clap", "BitdepthReplica", Format::Clap),
            info("/P/BitdepthReplica.vst3", "BitdepthReplica", Format::Vst3),
            info("/P/BitdepthTolex.vst3", "BitdepthTolex", Format::Vst3),
        ];
        assert_eq!(
            plugin_id(&catalog).as_deref(),
            Some("/P/BitdepthReplica.vst3")
        );
        let ins = |plugin: &str| Insert {
            uid: 1,
            plugin: plugin.into(),
            name: String::new(),
            vendor: String::new(),
            bypass: false,
            state: Default::default(),
            stereo_outputs: 1,
            values: Default::default(),
            automation: Default::default(),
            mpe_bend: crate::session::MPE_BEND,
        };
        assert!(is_replica(&ins("/P/BitdepthReplica.clap"), &catalog));
        assert!(!is_replica(&ins("/P/BitdepthTolex.vst3"), &catalog));
        assert_eq!(plugin_id(&catalog[2..]), None);
    }

    #[test]
    fn the_chunk_is_stave_extra_state_alone() {
        let c = chunk(&Load {
            model: Some(Path::new("/a b/Amp.nam")),
            ir: None,
        });
        assert_eq!(&c[..4], b"STVE");
        let text = "replica-state 1\nmodel=/a b/Amp.nam\n";
        assert_eq!(
            u32::from_le_bytes(c[16..20].try_into().unwrap()) as usize,
            text.len()
        );
        assert_eq!(&c[20..20 + text.len()], text.as_bytes());
        assert_eq!(&c[c.len() - 8..], &[0; 8]);
    }

    #[test]
    fn model_and_ir_paths_round_trip_and_rewrite_keeps_parameter_sections() {
        let current = chunk(&Load {
            model: Some(Path::new("/old/A.nam")),
            ir: Some(Path::new("/old/Room.wav")),
        });
        let parsed = paths(&current).unwrap();
        assert_eq!(parsed.model.as_deref(), Some(Path::new("/old/A.nam")));
        assert_eq!(parsed.ir.as_deref(), Some(Path::new("/old/Room.wav")));
        let changed = rewrite_paths(
            &current,
            Some(Path::new("/new/Models/A.nam")),
            parsed.ir.as_deref(),
        );
        let parsed = paths(&changed).unwrap();
        assert_eq!(
            parsed.model.as_deref(),
            Some(Path::new("/new/Models/A.nam"))
        );
        assert_eq!(parsed.ir.as_deref(), Some(Path::new("/old/Room.wav")));
    }

    /// Laid over an instance's state, the chunk keeps its knobs (the
    /// PARAMS section) and its header, and replaces only the extra state.
    #[test]
    fn the_chunk_over_a_state_keeps_its_knobs() {
        let section = |out: &mut Vec<u8>, tag: u32, payload: &[u8]| {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(payload);
        };
        // Format 1, state version 3; PARAMS (one entry: id 1 = 4.5);
        // the old extra state; a section from a newer Replica; end.
        let mut params = 1u32.to_le_bytes().to_vec();
        params.extend_from_slice(&1u32.to_le_bytes());
        params.extend_from_slice(&4.5f64.to_bits().to_le_bytes());
        let mut current = b"STVE".to_vec();
        current.extend_from_slice(&1u32.to_le_bytes());
        current.extend_from_slice(&3u32.to_le_bytes());
        section(&mut current, 1, &params);
        section(
            &mut current,
            2,
            b"replica-state 1\nmodel=/old.nam\nir=/cab.wav\n",
        );
        section(&mut current, 9, b"newer");
        current.extend_from_slice(&[0; 8]);

        let load = chunk(&Load {
            model: Some(Path::new("/new.nam")),
            ir: None,
        });
        let mut want = b"STVE".to_vec();
        want.extend_from_slice(&1u32.to_le_bytes());
        want.extend_from_slice(&3u32.to_le_bytes());
        section(&mut want, 1, &params);
        section(&mut want, 2, b"replica-state 1\nmodel=/new.nam\n");
        section(&mut want, 9, b"newer");
        want.extend_from_slice(&[0; 8]);
        assert_eq!(over(&current, &load), want);
        // Nothing to lay it over: the chunk alone.
        assert_eq!(over(&[], &load), load);
        assert_eq!(over(b"garbage", &load), load);
    }

    /// The installed Replica, opened as Bloom opens an insert with a model
    /// dropped on it: its state is the chunk naming the model, and what it
    /// plays differs from the dry input and is not silent.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_installed_replica_plays_the_model_its_chunk_names() {
        use bitdepth_engine::{InlinePool, ProcessContext, Processor, Transport};
        const RATE: f64 = 48_000.0;
        const BLOCK: usize = 256;
        let catalog = bitdepth_plugins::scan();
        let Some(info) = catalog
            .iter()
            .find(|p| is_replica_info(p) && p.format == Format::Vst3)
        else {
            eprintln!("Replica (VST3) is not installed: skipped");
            return;
        };
        let model = std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../stave-plugins/plugins/replica/tests/fixtures/tanh-amp-lite.replica.json"
        ));
        if !model.exists() {
            eprintln!("stave-plugins not beside stave: skipped");
            return;
        }
        // Somewhere no captures folder lists it.
        let dir = crate::projects::scratch("replica-plays");
        let at = dir.join("Elsewhere Amp.nam");
        std::fs::copy(&model, &at).unwrap();
        let (mut p, mut control) = bitdepth_plugins::Insert::open(info, RATE, BLOCK).unwrap();
        control
            .load_state(&chunk(&Load {
                model: Some(&at),
                ir: None,
            }))
            .unwrap();
        p.prepare(RATE, BLOCK);
        let sine: Vec<f32> = (0..BLOCK)
            .map(|i| 0.25 * (std::f32::consts::TAU * 220.0 * i as f32 / RATE as f32).sin())
            .collect();
        let mut out = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        let start = std::time::Instant::now();
        let mut differs = false;
        // The loader builds the model off the audio thread; play until it sounds.
        while !differs && start.elapsed() < std::time::Duration::from_secs(10) {
            for _ in 0..40 {
                let inputs: [&[f32]; 2] = [&sine, &sine];
                let mut outputs: [&mut [f32]; 2] = [&mut out.0, &mut out.1];
                let mut cx = ProcessContext {
                    inputs: &inputs,
                    outputs: &mut outputs,
                    frames: BLOCK,
                    events: &[],
                    transport: Transport::default(),
                    harmony: None,
                    pool: &InlinePool,
                };
                p.process(&mut cx);
            }
            let diff = out
                .0
                .iter()
                .zip(&sine)
                .map(|(y, x)| (y - x).abs())
                .fold(0.0, f32::max);
            let peak = out.0.iter().fold(0.0f32, |m, y| m.max(y.abs()));
            differs = diff > 0.01 && peak > 1e-3 && out.0.iter().all(|y| y.is_finite());
            let _ = control.poll();
        }
        assert!(differs, "the model never sounded: {:?}", &out.0[..8]);
        let saved = control.save_state().unwrap();
        let text = String::from_utf8_lossy(&saved);
        assert!(
            text.contains(&format!("model={}", at.display())),
            "the whole state names the model"
        );
        drop(p);
        drop(control);
    }
}
