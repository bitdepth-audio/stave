//! ARA 2 hosting (Celemony's Audio Random Access): plug-ins such as
//! Melodyne read a track's clips straight from their files, analyse
//! them, and play them back edited in place of the track's audio.
//!
//! ```text
//! mod.rs         AraHost: documents, binding instances, archives, requests
//! document.rs    one document controller and the model graph Bloom keeps in it
//! want.rs        the session → what a document should hold
//! callbacks.rs   the host interfaces the plug-in calls back
//! ```
//!
//! How it fits the plugin host (all on the main thread):
//! - An insert on an eligible audio track opens through
//!   `Insert::open_ara`; if its component speaks ARA 2, [`AraHost::bind`]
//!   makes (or reuses) the document for its factory, brings the graph up
//!   to date, binds the instance with every role, and hands it its
//!   track's regions — before the instance is first activated.
//! - Every graph rebuild calls [`AraHost::update`] first: the documents
//!   follow the session (clips moved, trimmed, tempo), and an instance
//!   whose track's set of clips changed is returned to be reopened (ARA
//!   lets an instance's regions change only while it is inactive; its
//!   edits live in the document, so nothing is lost).
//! - The plug-in's state (its edits) is the project's: [`AraHost::capture`]
//!   reads each document's archive into the session, and a document made
//!   for a loaded project restores it.

mod callbacks;
mod document;
mod want;

pub use callbacks::Request;
pub use want::eligible;

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use stave_host::plugin::ara::{sys, AraBinding, AraExtension, AraFactory};

use crate::media::Library;
use crate::session::{SharedVec, Track, Transport};
use crate::Instant;
use document::{Document, DEFER};

/// An instance bound to a document.
struct Bound {
    factory: String,
    track: u32,
    /// The clips whose regions it renders (fixed for its life).
    clips: Vec<u32>,
    _ext: AraExtension,
}

/// What the documents follow: the session as of the last update.
#[derive(Clone)]
struct Context {
    tracks: Vec<Track>,
    media: Arc<Library>,
    transport: Transport,
    name: String,
}

#[derive(Default)]
pub struct AraHost {
    /// Documents by ARA factory id.
    docs: HashMap<String, Document>,
    /// Which factory a plugin (by its session id) turned out to have.
    plugins: HashMap<String, String>,
    bound: HashMap<u32, Bound>,
    /// A closed project's documents, until its instances are surely gone.
    dying: Vec<(Instant, Document)>,
    context: Option<Context>,
    /// The project's saved archives, by archive id, not yet restored.
    archives: BTreeMap<String, SharedVec<u8>>,
}

/// Status for the API: a document's plug-in and graph.
#[derive(Debug, serde::Serialize)]
pub struct DocStatus {
    pub plug_in: String,
    pub factory_id: String,
    pub version: String,
    pub tracks: usize,
    pub sources: usize,
    pub modifications: usize,
    pub regions: usize,
    /// Sources whose analysis is still running, and its mean progress.
    pub analysing: usize,
    pub progress: f32,
    /// Bound instances: (insert uid, track id, regions).
    pub instances: Vec<(u32, u32, usize)>,
}

impl AraHost {
    /// Follow `tracks` (and the rest of the session); returns the inserts
    /// to reopen because their track's clips changed (or the track no
    /// longer suits ARA).
    pub fn update(
        &mut self,
        tracks: &[Track],
        media: &Arc<Library>,
        transport: &Transport,
        archives: &BTreeMap<String, SharedVec<u8>>,
        name: &str,
    ) -> Vec<u32> {
        // A project's archives are taken once, when its documents start.
        if self.context.is_none() {
            self.archives = archives.clone();
        }
        self.context = Some(Context {
            tracks: tracks.to_vec(),
            media: Arc::clone(media),
            transport: transport.clone(),
            name: name.to_string(),
        });
        let ids: Vec<String> = self.docs.keys().cloned().collect();
        for id in ids {
            self.apply(&id);
        }
        let mut stale = Vec::new();
        for (&uid, b) in &self.bound {
            let track = tracks.iter().find(|t| t.id == b.track);
            let still =
                track.is_some_and(|t| eligible(t) && t.inserts.iter().any(|i| i.uid == uid));
            let clips = self
                .docs
                .get(&b.factory)
                .map(|d| d.clips(b.track))
                .unwrap_or_default();
            if !still || clips != b.clips {
                stale.push(uid);
            }
        }
        stale
    }

    /// Bring document `factory` up to date with the context.
    fn apply(&mut self, factory: &str) {
        let Some(ctx) = self.context.clone() else {
            return;
        };
        let plugins = &self.plugins;
        let uses = |t: &Track| {
            t.inserts
                .iter()
                .any(|i| plugins.get(&i.plugin).is_some_and(|f| f == factory))
        };
        let want = want::tracks(&ctx.tracks, &ctx.media, &ctx.transport, uses);
        let Some(doc) = self.docs.get_mut(factory) else {
            return;
        };
        let archive = self
            .archives
            .iter()
            .find(|(id, _)| doc.reads(id))
            .map(|(id, bytes)| (id.clone(), bytes.clone()));
        let archive = archive.map(|(id, bytes)| {
            self.archives.remove(&id);
            callbacks::ArchiveIn {
                bytes: Arc::new(bytes.to_vec()),
                id: std::ffi::CString::new(id).unwrap_or_default(),
            }
        });
        let t = &ctx.transport;
        doc.apply(&want, t.tempo, (t.num, t.den), archive);
    }

    /// The open sequence's hook for insert `uid` (plugin `plugin`, from
    /// `bundle`) on track `track`: bind the instance and give it the
    /// track's regions.
    pub fn bind(
        &mut self,
        binding: AraBinding<'_>,
        uid: u32,
        track: u32,
        plugin: &str,
        bundle: &Path,
    ) -> Result<(), String> {
        let id = binding.factory().factory_id.clone();
        self.plugins.insert(plugin.to_string(), id.clone());
        if !self.docs.contains_key(&id) {
            let factory = self.factory(&id, bundle)?;
            let name = self
                .context
                .as_ref()
                .map_or("Bloom", |c| c.name.as_str())
                .to_string();
            let doc = Document::new(factory, &name)?;
            eprintln!(
                "ara: {} {} document started ({})",
                doc.info().plug_in_name,
                doc.info().version,
                doc.info().factory_id
            );
            self.docs.insert(id.clone(), doc);
        }
        self.apply(&id);
        let doc = self.docs.get(&id).ok_or("the document went away")?;
        let (sequence, regions) = doc
            .track(track)
            .ok_or("the track is not in the ARA document (an audio track that plays its clips)")?;
        // SAFETY: the controller is live and outlives the instance (a
        // document is dropped only after DEFER, longer than an unloaded
        // instance lingers).
        let ext = unsafe { binding.bind(doc.controller(), sys::ALL_ROLES, sys::ALL_ROLES) }
            .map_err(|e| e.to_string())?;
        for &(_, r) in &regions {
            // SAFETY: live regions of this document; the instance has not
            // been activated yet.
            if !unsafe { ext.add_playback_region(r) } {
                return Err("the plug-in refused a playback region".into());
            }
        }
        // SAFETY: a live sequence of this document.
        unsafe { ext.add_region_sequence(sequence) };
        // Its editor shows what is selected: this track's clips.
        let refs: Vec<_> = regions.iter().map(|&(_, r)| r).collect();
        // SAFETY: live regions and sequence of this document.
        unsafe { ext.notify_selection(&refs, &[sequence]) };
        let clips = regions.iter().map(|&(c, _)| c).collect::<Vec<_>>();
        eprintln!(
            "ara: insert {uid} bound on track {track} with {} regions",
            clips.len()
        );
        self.bound.insert(
            uid,
            Bound {
                factory: id,
                track,
                clips,
                _ext: ext,
            },
        );
        Ok(())
    }

    /// The loaded factory with `id` (shared with a dying document), or
    /// `bundle`'s, loaded now.
    fn factory(&self, id: &str, bundle: &Path) -> Result<Rc<AraFactory>, String> {
        if let Some(f) = self
            .dying
            .iter()
            .map(|(_, d)| d)
            .find(|d| d.info().factory_id == id)
            .map(Document::factory)
        {
            return Ok(f);
        }
        let f = AraFactory::load(bundle)
            .map_err(|e| e.to_string())?
            .ok_or("the plug-in has no ARA main factory")?;
        if f.info().factory_id != id {
            return Err(format!(
                "the bundle's ARA factory is {}, its instance's {id}",
                f.info().factory_id
            ));
        }
        Ok(Rc::new(f))
    }

    /// Every instance has finished opening: the plug-ins may now read the
    /// samples of sources added since (see `Document::settle`).
    pub fn settle(&mut self) {
        for d in self.docs.values_mut() {
            d.settle();
        }
    }

    /// Insert `uid` closed: it renders nothing from now on.
    pub fn unbind(&mut self, uid: u32) {
        self.bound.remove(&uid);
    }

    /// Each document's archive whose plug-in reported a change (every
    /// one with `all`): (archive id, bytes).
    pub fn capture(&mut self, all: bool) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        for doc in self.docs.values_mut() {
            let changed = doc.shared().take_changed();
            if !(all || changed) {
                continue;
            }
            match doc.store() {
                Some(bytes) => out.push((doc.info().document_archive_id.clone(), bytes)),
                None => eprintln!("ara: {} could not store its edits", doc.info().plug_in_name),
            }
        }
        out
    }

    /// Transport requests from the plug-ins' UIs since the last call.
    pub fn requests(&mut self) -> Vec<Request> {
        self.docs
            .values()
            .flat_map(|d| d.shared().take_requests())
            .collect()
    }

    /// The main thread's turn: destroy what has waited long enough. A
    /// closed project's documents go only once no removed plugin is
    /// still lingering (`no_lingering`): an instance must not outlive the
    /// factory and controller it was bound to.
    pub fn tick(&mut self, no_lingering: bool) {
        if no_lingering {
            for d in self.docs.values_mut() {
                d.bury(false);
            }
        }
        self.dying
            .retain(|(at, _)| at.elapsed() < DEFER || !no_lingering);
    }

    /// The project closed: its documents go once its instances have.
    pub fn close(&mut self) {
        let now = Instant::now();
        self.bound.clear();
        self.dying.extend(self.docs.drain().map(|(_, d)| (now, d)));
        self.context = None;
        self.archives.clear();
    }

    pub fn is_bound(&self, uid: u32) -> bool {
        self.bound.contains_key(&uid)
    }

    pub fn status(&self) -> Vec<DocStatus> {
        self.docs
            .iter()
            .map(|(id, d)| {
                let (tracks, sources, modifications, regions) = d.counts();
                let (analysing, progress) = d.analysis();
                let mut instances: Vec<_> = self
                    .bound
                    .iter()
                    .filter(|(_, b)| &b.factory == id)
                    .map(|(&u, b)| (u, b.track, b.clips.len()))
                    .collect();
                instances.sort_unstable();
                DocStatus {
                    plug_in: d.info().plug_in_name.clone(),
                    factory_id: id.clone(),
                    version: d.info().version.clone(),
                    tracks,
                    sources,
                    modifications,
                    regions,
                    analysing,
                    progress,
                    instances,
                }
            })
            .collect()
    }
}
