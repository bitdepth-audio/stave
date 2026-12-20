//! One ARA document: a plug-in's document controller and the model
//! graph Bloom keeps in it, mirroring the tracks that use the plug-in.
//!
//! ```text
//! musical context   the project (tempo, meter)
//! region sequence   a track
//! audio source      a file the track's clips play, by name
//! modification      one per (track, file): the plug-in's edits of that
//!                   file on that track, so a split clip keeps them
//! playback region   a clip: modification time = file seconds, playback
//!                   time = song seconds
//! ```
//!
//! [`Document::apply`] brings the graph to a `Want` in one editing
//! cycle. Objects that leave it are not destroyed at once: an instance
//! that rendered them may still be retiring from the engine, so they
//! wait [`DEFER`] in a graveyard (and come back from it if an undo wants
//! them again before then).

use std::collections::HashMap;
use std::ffi::CString;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use stave_host::plugin::ara::{sys, AraFactory, FactoryInfo};

use super::callbacks::{host_instance, ArchiveIn, Shared, SourceHost};
use super::want::{WantClip, WantTrack};
use crate::Instant;

/// How long a removed object outlives its removal: longer than a removed
/// plugin lingers (`plugins::LINGER`), so no instance still renders it.
pub const DEFER: Duration = Duration::from_secs(6);

/// A versioned struct the plug-in owns, copied with every field past the
/// size it reports zeroed (so a function it does not have reads `None`).
///
/// # Safety
/// `p` must point to a live struct of at least `size` bytes whose first
/// `min(size, size_of::<T>())` bytes are a prefix of `T`'s layout, and
/// all-zero must be a valid `T` (null pointers, `None` functions).
unsafe fn versioned<T: Copy>(p: *const T, size: usize) -> T {
    // SAFETY: the caller's contract: zero is valid for T.
    let mut out: T = unsafe { std::mem::zeroed() };
    let n = size.min(std::mem::size_of::<T>());
    // SAFETY: n bytes are readable at p and writable in out.
    unsafe { std::ptr::copy_nonoverlapping(p.cast::<u8>(), (&raw mut out).cast::<u8>(), n) };
    out
}

fn cstring(s: &str) -> CString {
    CString::new(s.replace('\0', " ")).unwrap_or_default()
}

/// A modification's key: the track and the file it edits.
type ModKey = (u32, String);

struct Sequence {
    r: sys::ARARegionSequenceRef,
    name: CString,
    order: i32,
}

struct Source {
    r: sys::ARAAudioSourceRef,
    /// What its host reference points at (boxed: the address is fixed).
    host: Box<SourceHost>,
    _name: CString,
    _id: CString,
}

struct Modification {
    r: sys::ARAAudioModificationRef,
    _name: CString,
    _id: CString,
}

/// A clip's region and the properties last sent for it.
struct Region {
    r: sys::ARAPlaybackRegionRef,
    track: u32,
    modification: ModKey,
    name: CString,
    span: [f64; 3],
}

enum Dead {
    Region(u32, Region),
    Modification(ModKey, Modification),
    Source(String, Source),
    Sequence(u32, Sequence),
}

impl Dead {
    /// Destruction order: regions, then what they referred to.
    fn rank(&self) -> u8 {
        match self {
            Dead::Region(..) => 0,
            Dead::Modification(..) => 1,
            Dead::Sequence(..) => 2,
            Dead::Source(..) => 3,
        }
    }
}

pub struct Document {
    dc: sys::ARADocumentControllerRef,
    api: sys::ARADocumentControllerInterface,
    shared: Arc<Shared>,
    context: sys::ARAMusicalContextRef,
    context_name: CString,
    tempo: (f64, (u32, u32)),
    sequences: HashMap<u32, Sequence>,
    sources: HashMap<String, Source>,
    modifications: HashMap<ModKey, Modification>,
    regions: HashMap<u32, Region>,
    graveyard: Vec<(Instant, Dead)>,
    /// New sources whose samples are not readable yet (see [`settle`](Self::settle)).
    pending: Vec<String>,
    /// The host instance the controller was made with; it reads it until
    /// it is destroyed (fields drop after `Drop::drop`).
    _host: Box<sys::ARADocumentControllerHostInstance>,
    /// Dropped after the controller (see `Drop`).
    factory: Rc<AraFactory>,
}

// SAFETY: a document is used on the main thread only (it lives in the
// MainThread-guarded plugin host); its raw pointers are the plug-in's
// objects, never thread-local state.
unsafe impl Send for Document {}

macro_rules! call {
    ($self:ident . $f:ident ( $($arg:expr),* )) => {
        match $self.api.$f {
            // SAFETY: the controller's own function on the live
            // controller, on its model thread; arguments per the API.
            Some(f) => Some(unsafe { f($self.dc $(, $arg)*) }),
            None => None,
        }
    };
}

impl Document {
    /// Make a document controller from `factory` for a project called
    /// `name`.
    pub fn new(factory: Rc<AraFactory>, name: &str) -> Result<Self, String> {
        let shared = Arc::new(Shared::default());
        // The plug-in keeps this pointer for the controller's whole life
        // (not just the call): boxed, and kept with the document.
        let host = Box::new(host_instance(&shared));
        let doc_name = cstring(name);
        let props = sys::ARADocumentProperties {
            struct_size: std::mem::size_of::<sys::ARADocumentProperties>(),
            name: doc_name.as_ptr(),
        };
        // SAFETY: the factory is live; it reads `host` and `props` during
        // the call (the host instance's interfaces are statics, its
        // references point at `shared`, kept with the document).
        let create = unsafe { (*factory.raw()).create_document_controller_with_document };
        let create = create.ok_or("the factory cannot make a document controller")?;
        // SAFETY: as above.
        let inst = unsafe { create(&*host, &props) };
        if inst.is_null() {
            return Err("the plug-in made no document controller".into());
        }
        // SAFETY: non-null; the plug-in owns it for the controller's life.
        let inst = unsafe { versioned(inst, (*inst).struct_size) };
        if inst.document_controller_interface.is_null() {
            return Err("the document controller has no interface".into());
        }
        // SAFETY: non-null, owned by the plug-in.
        let api = unsafe {
            let p = inst.document_controller_interface;
            versioned(p, (*p).struct_size)
        };
        let context_name = cstring(name);
        let mut doc = Document {
            dc: inst.document_controller_ref,
            api,
            shared,
            context: std::ptr::null_mut(),
            context_name,
            tempo: (0.0, (0, 0)),
            sequences: HashMap::new(),
            sources: HashMap::new(),
            modifications: HashMap::new(),
            regions: HashMap::new(),
            graveyard: Vec::new(),
            pending: Vec::new(),
            _host: host,
            factory,
        };
        call!(doc.begin_editing());
        let props = doc.context_props();
        let host_ref: sys::HostRef = Arc::as_ptr(&doc.shared).cast_mut().cast();
        doc.context =
            call!(doc.create_musical_context(host_ref, &props)).unwrap_or(std::ptr::null_mut());
        call!(doc.end_editing());
        if doc.context.is_null() {
            return Err("the plug-in made no musical context".into());
        }
        Ok(doc)
    }

    pub fn info(&self) -> &FactoryInfo {
        self.factory.info()
    }

    /// The factory it was made from (shared by a new project's document).
    pub fn factory(&self) -> Rc<AraFactory> {
        Rc::clone(&self.factory)
    }

    pub fn controller(&self) -> sys::ARADocumentControllerRef {
        self.dc
    }

    pub fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    fn context_props(&self) -> sys::ARAMusicalContextProperties {
        sys::ARAMusicalContextProperties {
            struct_size: std::mem::size_of::<sys::ARAMusicalContextProperties>(),
            name: self.context_name.as_ptr(),
            order_index: 0,
            color: std::ptr::null(),
        }
    }

    /// Track `id`'s region sequence, and its regions' refs by clip id.
    pub fn track(
        &self,
        id: u32,
    ) -> Option<(
        sys::ARARegionSequenceRef,
        Vec<(u32, sys::ARAPlaybackRegionRef)>,
    )> {
        let seq = self.sequences.get(&id)?;
        let mut regions: Vec<_> = self
            .regions
            .iter()
            .filter(|(_, r)| r.track == id)
            .map(|(&clip, r)| (clip, r.r))
            .collect();
        regions.sort_by_key(|&(clip, _)| clip);
        Some((seq.r, regions))
    }

    /// The clips with regions on track `id`, sorted.
    pub fn clips(&self, id: u32) -> Vec<u32> {
        let mut v: Vec<u32> = self
            .regions
            .iter()
            .filter(|(_, r)| r.track == id)
            .map(|(&c, _)| c)
            .collect();
        v.sort_unstable();
        v
    }

    /// Bring the graph to `want` (tempo in BPM, meter as num/den) in one
    /// editing cycle; with `archive`, restore the plug-in's state from it
    /// in the same cycle, once the objects it names exist.
    pub fn apply(
        &mut self,
        want: &[WantTrack],
        tempo: f64,
        meter: (u32, u32),
        archive: Option<ArchiveIn>,
    ) {
        let now = Instant::now();
        // Objects wanted again come back from the graveyard first.
        self.revive(want);
        self.shared.set_tempo(tempo, meter);
        let mut enable = Vec::new();
        call!(self.begin_editing());
        if self.tempo != (tempo, meter) {
            if self.tempo.0 != 0.0 {
                call!(self.update_musical_context_content(
                    self.context,
                    std::ptr::null(),
                    sys::CONTENT_UPDATE_EVERYTHING_CHANGED
                ));
            }
            self.tempo = (tempo, meter);
        }
        // Region sequences: one a track.
        for t in want {
            self.sequence(t);
        }
        let tracks: Vec<u32> = want.iter().map(|t| t.id).collect();
        for id in self
            .sequences
            .keys()
            .copied()
            .filter(|id| !tracks.contains(id))
            .collect::<Vec<_>>()
        {
            if let Some(s) = self.sequences.remove(&id) {
                self.graveyard.push((now, Dead::Sequence(id, s)));
            }
        }
        // Sources, modifications, regions.
        let mut clips = Vec::new();
        for t in want {
            for c in &t.clips {
                if self.source(c) {
                    enable.push(c.file.clone());
                }
                self.modification(t.id, c);
                self.region(t.id, c);
                clips.push(c.id);
            }
        }
        for id in self
            .regions
            .keys()
            .copied()
            .filter(|c| !clips.contains(c))
            .collect::<Vec<_>>()
        {
            if let Some(r) = self.regions.remove(&id) {
                self.graveyard.push((now, Dead::Region(id, r)));
            }
        }
        let used: Vec<ModKey> = self
            .regions
            .values()
            .map(|r| r.modification.clone())
            .collect();
        for k in self
            .modifications
            .keys()
            .filter(|k| !used.contains(k))
            .cloned()
            .collect::<Vec<_>>()
        {
            if let Some(m) = self.modifications.remove(&k) {
                self.graveyard.push((now, Dead::Modification(k, m)));
            }
        }
        let files: Vec<&String> = self.modifications.keys().map(|(_, f)| f).collect();
        let unused: Vec<String> = self
            .sources
            .keys()
            .filter(|f| !files.contains(f))
            .cloned()
            .collect();
        for f in unused {
            if let Some(s) = self.sources.remove(&f) {
                self.graveyard.push((now, Dead::Source(f, s)));
            }
        }
        if let Some(a) = archive {
            let r: sys::HostRef = (&a as *const ArchiveIn).cast_mut().cast();
            let ok = call!(self.restore_objects_from_archive(r, std::ptr::null()));
            if ok != Some(sys::TRUE) {
                eprintln!(
                    "ara: {} could not restore its saved edits",
                    self.info().plug_in_name
                );
            }
        }
        call!(self.end_editing());
        self.pending.extend(enable);
        self.bury(false);
    }

    /// Let the plug-in read the new sources' samples (which starts its
    /// analysis). Called once no instance of it is being opened: Melodyne
    /// 5.4 crashes when its analysis runs while an instance bound to the
    /// document is still in setupProcessing/setActive.
    pub fn settle(&mut self) {
        for f in std::mem::take(&mut self.pending) {
            if let Some(s) = self.sources.get(&f) {
                call!(self.enable_audio_source_samples_access(s.r, sys::TRUE));
            }
        }
    }

    /// Pull wanted objects back out of the graveyard (an undo within
    /// [`DEFER`]): their refs are still live in the plug-in.
    fn revive(&mut self, want: &[WantTrack]) {
        let mut keep = Vec::new();
        for (at, dead) in self.graveyard.drain(..) {
            let wanted_clip = |id: u32| want.iter().flat_map(|t| &t.clips).any(|c| c.id == id);
            match dead {
                Dead::Sequence(id, s) if want.iter().any(|t| t.id == id) => {
                    self.sequences.insert(id, s);
                }
                Dead::Region(id, r) if wanted_clip(id) => {
                    self.regions.insert(id, r);
                }
                Dead::Modification(k, m)
                    if want
                        .iter()
                        .any(|t| t.id == k.0 && t.clips.iter().any(|c| c.file == k.1)) =>
                {
                    self.modifications.insert(k, m);
                }
                Dead::Source(f, s) if want.iter().flat_map(|t| &t.clips).any(|c| c.file == f) => {
                    self.sources.insert(f, s);
                }
                other => keep.push((at, other)),
            }
        }
        self.graveyard = keep;
    }

    fn sequence(&mut self, t: &WantTrack) {
        let name = cstring(&t.name);
        let props = |name: &CString| sys::ARARegionSequenceProperties {
            struct_size: std::mem::size_of::<sys::ARARegionSequenceProperties>(),
            name: name.as_ptr(),
            order_index: t.order,
            musical_context_ref: self.context,
            color: std::ptr::null(),
        };
        match self.sequences.get(&t.id) {
            Some(s) if s.name == name && s.order == t.order => {}
            Some(s) => {
                let p = props(&name);
                call!(self.update_region_sequence_properties(s.r, &p));
                if let Some(s) = self.sequences.get_mut(&t.id) {
                    s.name = name;
                    s.order = t.order;
                }
            }
            None => {
                let p = props(&name);
                let host_ref = t.id as usize as sys::HostRef;
                if let Some(r) =
                    call!(self.create_region_sequence(host_ref, &p)).filter(|r| !r.is_null())
                {
                    self.sequences.insert(
                        t.id,
                        Sequence {
                            r,
                            name,
                            order: t.order,
                        },
                    );
                }
            }
        }
    }

    /// Make `c`'s file a source if it is not one; true when it is new.
    fn source(&mut self, c: &WantClip) -> bool {
        if self.sources.contains_key(&c.file) {
            return false;
        }
        let host = Box::new(SourceHost {
            audio: Arc::clone(&c.audio),
            channels: c.audio.channels(),
            frames: c.audio.frames(),
        });
        let (name, id) = (cstring(&c.file), cstring(&c.file));
        let props = sys::ARAAudioSourceProperties {
            struct_size: std::mem::size_of::<sys::ARAAudioSourceProperties>(),
            name: name.as_ptr(),
            persistent_id: id.as_ptr(),
            sample_count: host.frames as i64,
            sample_rate: c.rate,
            channel_count: host.channels as i32,
            merits_64_bit_samples: sys::FALSE,
            channel_arrangement_data_type: sys::CHANNEL_ARRANGEMENT_UNDEFINED,
            channel_arrangement: std::ptr::null(),
        };
        let host_ref: sys::HostRef = (&*host as *const SourceHost).cast_mut().cast();
        match call!(self.create_audio_source(host_ref, &props)).filter(|r| !r.is_null()) {
            Some(r) => {
                self.sources.insert(
                    c.file.clone(),
                    Source {
                        r,
                        host,
                        _name: name,
                        _id: id,
                    },
                );
                true
            }
            None => false,
        }
    }

    fn modification(&mut self, track: u32, c: &WantClip) {
        let key = (track, c.file.clone());
        if self.modifications.contains_key(&key) {
            return;
        }
        let Some(source) = self.sources.get(&c.file).map(|s| s.r) else {
            return;
        };
        let name = cstring(&c.file);
        let id = cstring(&format!("{track}/{}", c.file));
        let props = sys::ARAAudioModificationProperties {
            struct_size: std::mem::size_of::<sys::ARAAudioModificationProperties>(),
            name: name.as_ptr(),
            persistent_id: id.as_ptr(),
        };
        if let Some(r) = call!(self.create_audio_modification(source, std::ptr::null_mut(), &props))
            .filter(|r| !r.is_null())
        {
            self.modifications.insert(
                key,
                Modification {
                    r,
                    _name: name,
                    _id: id,
                },
            );
        }
    }

    fn region(&mut self, track: u32, c: &WantClip) {
        let key: ModKey = (track, c.file.clone());
        let Some(m) = self.modifications.get(&key).map(|m| m.r) else {
            return;
        };
        let Some(seq) = self.sequences.get(&track).map(|s| s.r) else {
            return;
        };
        let span = [c.offset, c.length, c.start];
        let name = cstring(&c.name);
        let props = |name: &CString| sys::ARAPlaybackRegionProperties {
            struct_size: std::mem::size_of::<sys::ARAPlaybackRegionProperties>(),
            transformation_flags: sys::PLAYBACK_TRANSFORMATION_NO_CHANGES,
            start_in_modification_time: span[0],
            duration_in_modification_time: span[1],
            start_in_playback_time: span[2],
            duration_in_playback_time: span[1],
            musical_context_ref: self.context,
            region_sequence_ref: seq,
            name: name.as_ptr(),
            color: std::ptr::null(),
        };
        match self.regions.get(&c.id) {
            // A clip moved to another track (or file) is a new region.
            Some(r) if r.modification != key => {
                if let Some(old) = self.regions.remove(&c.id) {
                    self.graveyard
                        .push((Instant::now(), Dead::Region(c.id, old)));
                }
                self.region(track, c);
            }
            Some(r) if r.span == span && r.name == name => {}
            Some(r) => {
                let p = props(&name);
                call!(self.update_playback_region_properties(r.r, &p));
                if let Some(r) = self.regions.get_mut(&c.id) {
                    r.span = span;
                    r.name = name;
                }
            }
            None => {
                let p = props(&name);
                let host_ref = c.id as usize as sys::HostRef;
                if let Some(r) =
                    call!(self.create_playback_region(m, host_ref, &p)).filter(|r| !r.is_null())
                {
                    self.regions.insert(
                        c.id,
                        Region {
                            r,
                            track,
                            modification: key,
                            name,
                            span,
                        },
                    );
                }
            }
        }
    }

    /// Destroy what has waited out [`DEFER`] in the graveyard (all of it
    /// with `all`).
    pub fn bury(&mut self, all: bool) {
        let (mut due, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.graveyard)
            .into_iter()
            .partition(|(at, _)| all || at.elapsed() >= DEFER);
        self.graveyard = keep;
        if due.is_empty() {
            return;
        }
        due.sort_by_key(|(_, d)| d.rank());
        for (_, d) in &due {
            if let Dead::Source(_, s) = d {
                call!(self.enable_audio_source_samples_access(s.r, sys::FALSE));
            }
        }
        call!(self.begin_editing());
        for (_, d) in due {
            match d {
                Dead::Region(_, r) => {
                    call!(self.destroy_playback_region(r.r));
                }
                Dead::Modification(_, m) => {
                    call!(self.destroy_audio_modification(m.r));
                }
                Dead::Sequence(_, s) => {
                    call!(self.destroy_region_sequence(s.r));
                }
                Dead::Source(_, s) => {
                    call!(self.destroy_audio_source(s.r));
                    drop(s.host);
                }
            }
        }
        call!(self.end_editing());
    }

    /// The plug-in's whole state, as it archives it (outside editing).
    pub fn store(&mut self) -> Option<Vec<u8>> {
        let mut out: Vec<u8> = Vec::new();
        let w: sys::HostRef = (&mut out as *mut Vec<u8>).cast();
        match call!(self.store_objects_to_archive(w, std::ptr::null())) {
            Some(sys::TRUE) => Some(out),
            _ => None,
        }
    }

    /// Whether the plug-in reads archives written under `id`.
    pub fn reads(&self, id: &str) -> bool {
        let info = self.info();
        info.document_archive_id == id || info.compatible_archive_ids.iter().any(|c| c == id)
    }

    /// Analysis still running: (sources not done, mean progress).
    pub fn analysis(&self) -> (usize, f32) {
        self.shared.analysis()
    }

    /// Counts for status: (sequences, sources, modifications, regions).
    pub fn counts(&self) -> (usize, usize, usize, usize) {
        (
            self.sequences.len(),
            self.sources.len(),
            self.modifications.len(),
            self.regions.len(),
        )
    }
}

impl Drop for Document {
    fn drop(&mut self) {
        // Everything goes with the controller; sample access first.
        let mut live: Vec<_> = self.sources.values().map(|s| s.r).collect();
        live.extend(self.graveyard.iter().filter_map(|(_, d)| match d {
            Dead::Source(_, s) => Some(s.r),
            _ => None,
        }));
        for r in live {
            call!(self.enable_audio_source_samples_access(r, sys::FALSE));
        }
        call!(self.destroy_document_controller());
        // The fields drop after this body: the sources' samples (which a
        // reader may have used up to now), then `factory` last
        // (uninitializeARA, module exit).
    }
}
