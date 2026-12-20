//! ARA 2 through VST3 (Celemony's companion API, `ARAVST3.h`): the
//! host-side pieces that touch the plug-in binary.
//!
//! - [`AraFactory`] loads a bundle on its own and takes the ARA factory
//!   from its `ARA Main Factory Class`, so a host's ARA document (the
//!   model graph: audio sources, modifications, playback regions) lives
//!   independently of any plug-in instance, as the API intends.
//! - [`AraBinding`] is handed to the open sequence's `bind` hook when an
//!   instance's component speaks `IPlugInEntryPoint2`: once initialized
//!   and before its first `setActive`/`setState`/editor (the spec's
//!   order), the host binds it to a document controller and assigns its
//!   playback regions through the returned [`AraExtension`].
//!
//! The document itself (and the host interfaces it calls back) belongs
//! to the host application, which knows its clips and files.

use std::ffi::CStr;
use std::path::Path;

pub use stave_ara_sys as sys;
use stave_ara_sys::{
    ARADocumentControllerRef, ARAFactory, ARAInterfaceConfiguration, ARAPlaybackRegionRef,
    ARAPlugInExtensionInstance, ARARegionSequenceRef, IMainFactoryVtbl, IPlugInEntryPoint2Vtbl,
    IPlugInEntryPointVtbl,
};
use stave_vst3_sys::IComponentVtbl;

use super::com::{Com, Initialized};
use super::factory::Factory;
use super::module::Module;
use super::HostError;

/// A string the plug-in owns, copied (empty for null).
fn text(p: *const std::ffi::c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: ARA strings are NUL-terminated UTF-8 owned by the factory,
    // valid as long as it is.
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

/// What an ARA factory says about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactoryInfo {
    pub factory_id: String,
    pub plug_in_name: String,
    pub manufacturer: String,
    pub version: String,
    /// The id the factory writes into its archives.
    pub document_archive_id: String,
    /// Older archive ids it can still read.
    pub compatible_archive_ids: Vec<String>,
    pub lowest_generation: i32,
    pub highest_generation: i32,
}

/// Read `f`'s description.
///
/// # Safety
/// `f` must point to a live `ARAFactory`.
pub unsafe fn factory_info(f: *const ARAFactory) -> FactoryInfo {
    // SAFETY: the caller's contract; the struct is copied out.
    let f = unsafe { *f };
    let compatible = if f.compatible_document_archive_ids.is_null() {
        Vec::new()
    } else {
        // SAFETY: the factory publishes `count` ids at that address.
        unsafe {
            std::slice::from_raw_parts(
                f.compatible_document_archive_ids,
                f.compatible_document_archive_ids_count,
            )
        }
        .iter()
        .map(|&p| text(p))
        .collect()
    };
    FactoryInfo {
        factory_id: text(f.factory_id),
        plug_in_name: text(f.plug_in_name),
        manufacturer: text(f.manufacturer_name),
        version: text(f.version),
        document_archive_id: text(f.document_archive_id),
        compatible_archive_ids: compatible,
        lowest_generation: f.lowest_supported_api_generation,
        highest_generation: f.highest_supported_api_generation,
    }
}

/// The API generation this host speaks: 2.0 Final up to 2.3 Final (its
/// model-update interface includes `notifyDocumentDataChanged`).
fn negotiate(info: &FactoryInfo) -> Result<i32, HostError> {
    let want = info.highest_generation.min(sys::API_GENERATION_2_3_FINAL);
    if want < sys::API_GENERATION_2_0_FINAL || want < info.lowest_generation {
        return Err(HostError::Ara(format!(
            "{} speaks ARA generations {}..={}; this host needs 2.0 Final or later",
            info.plug_in_name, info.lowest_generation, info.highest_generation
        )));
    }
    Ok(want)
}

/// A bundle's ARA factory, loaded independently of its instances and
/// initialized for this host's API generation. Keep it alive for as long
/// as any document controller it made (and any instance bound to one).
pub struct AraFactory {
    raw: *const ARAFactory,
    info: FactoryInfo,
    generation: i32,
    // Field order is drop order: the factory object, then the VST3
    // factory, then the module (bundleExit, unload).
    _main: Com<IMainFactoryVtbl>,
    _factory: Factory,
    _module: Module,
}

impl AraFactory {
    /// Load `bundle` and take its ARA factory; `None` when the bundle has
    /// no `ARA Main Factory Class` (a plug-in without ARA).
    pub fn load(bundle: &Path) -> Result<Option<Self>, HostError> {
        let module = Module::load(bundle)?;
        let factory = Factory::new(module.entry())?;
        let Some(class) = factory
            .classes()
            .into_iter()
            .find(|c| c.category == sys::MAIN_FACTORY_CLASS)
        else {
            return Ok(None);
        };
        // SAFETY: the vtable type matches the iid.
        let main: Com<IMainFactoryVtbl> =
            unsafe { factory.create(&class.cid, &sys::IID_IMAIN_FACTORY) }
                .map_err(HostError::call("createInstance(ARA::IMainFactory)"))?;
        // SAFETY: the object's own method; the factory it returns lives
        // as long as the object.
        let raw = unsafe { (main.vtbl().get_factory)(main.as_ptr()) };
        if raw.is_null() {
            return Err(HostError::Ara(
                "IMainFactory::getFactory returned null".into(),
            ));
        }
        // SAFETY: just checked non-null; owned by `main`.
        let info = unsafe { factory_info(raw) };
        let generation = negotiate(&info)?;
        let config = ARAInterfaceConfiguration {
            struct_size: std::mem::size_of::<ARAInterfaceConfiguration>(),
            desired_api_generation: generation,
            assert_function_address: std::ptr::null_mut(),
        };
        // SAFETY: the factory's own function, called once before any
        // document controller, with a configuration it may read during
        // the call only.
        let init = unsafe { (*raw).initialize_ara_with_configuration };
        let init =
            init.ok_or_else(|| HostError::Ara("no initializeARAWithConfiguration".into()))?;
        // SAFETY: as above.
        unsafe { init(&config) };
        Ok(Some(Self {
            raw,
            info,
            generation,
            _main: main,
            _factory: factory,
            _module: module,
        }))
    }

    pub fn raw(&self) -> *const ARAFactory {
        self.raw
    }

    pub fn info(&self) -> &FactoryInfo {
        &self.info
    }

    /// The API generation negotiated at load.
    pub fn generation(&self) -> i32 {
        self.generation
    }
}

impl Drop for AraFactory {
    fn drop(&mut self) {
        // SAFETY: initialized in `load`; every document controller made
        // from this factory is gone (the owner's contract).
        if let Some(uninit) = unsafe { (*self.raw).uninitialize_ara } {
            // SAFETY: as above.
            unsafe { uninit() };
        }
    }
}

/// A component that can be bound to an ARA document, offered to the
/// open sequence's hook before the instance is first activated.
pub struct AraBinding<'a> {
    entry: &'a Com<IPlugInEntryPoint2Vtbl>,
    info: FactoryInfo,
}

impl AraBinding<'_> {
    /// The instance's ARA factory, as its `IPlugInEntryPoint` describes it
    /// (equal to its bundle's main factory).
    pub fn factory(&self) -> &FactoryInfo {
        &self.info
    }

    /// Bind the instance to `controller` with `roles` (of `known`), once.
    ///
    /// # Safety
    /// `controller` must be a live document controller made by this
    /// instance's factory, and outlive the instance's use (playback,
    /// state, editor).
    pub unsafe fn bind(
        &self,
        controller: ARADocumentControllerRef,
        known: i32,
        roles: i32,
    ) -> Result<AraExtension, HostError> {
        // SAFETY: the object's own method; the caller's contract covers
        // the controller.
        let ext = unsafe {
            (self.entry.vtbl().bind_to_document_controller_with_roles)(
                self.entry.as_ptr(),
                controller,
                known,
                roles,
            )
        };
        if ext.is_null() {
            return Err(HostError::Ara(
                "bindToDocumentControllerWithRoles returned null".into(),
            ));
        }
        Ok(AraExtension { raw: ext })
    }
}

/// A bound instance's ARA extension: the regions it plays and edits.
/// Valid as long as the instance; its calls belong on the document
/// controller's thread, and playback-region changes only while the
/// instance is inactive.
pub struct AraExtension {
    raw: *const ARAPlugInExtensionInstance,
}

impl AraExtension {
    fn get(&self) -> ARAPlugInExtensionInstance {
        // SAFETY: the plug-in keeps the extension alive with the instance.
        unsafe { *self.raw }
    }

    /// Have the instance play `region` (the instance must be inactive).
    ///
    /// # Safety
    /// `region` must be a live region of the bound document.
    pub unsafe fn add_playback_region(&self, region: ARAPlaybackRegionRef) -> bool {
        let e = self.get();
        let end = sys::field_end!(ARAPlugInExtensionInstance, playback_renderer_interface);
        if !sys::implements(e.struct_size, end) || e.playback_renderer_interface.is_null() {
            return false;
        }
        // SAFETY: non-null, owned by the plug-in for the instance's life.
        match unsafe { (*e.playback_renderer_interface).add_playback_region } {
            // SAFETY: the plug-in's own function; the caller's contract.
            Some(f) => unsafe { f(e.playback_renderer_ref, region) },
            None => return false,
        }
        true
    }

    /// Audition edits of `region` (the editor's playback).
    ///
    /// # Safety
    /// As [`add_playback_region`](Self::add_playback_region).
    pub unsafe fn add_editor_region(&self, region: ARAPlaybackRegionRef) -> bool {
        let e = self.get();
        let end = sys::field_end!(ARAPlugInExtensionInstance, editor_renderer_interface);
        if !sys::implements(e.struct_size, end) || e.editor_renderer_interface.is_null() {
            return false;
        }
        // SAFETY: non-null, owned by the plug-in.
        match unsafe { (*e.editor_renderer_interface).add_playback_region } {
            // SAFETY: the plug-in's own function; the caller's contract.
            Some(f) => unsafe { f(e.editor_renderer_ref, region) },
            None => return false,
        }
        true
    }

    /// Audition edits anywhere in `sequence` (a track).
    ///
    /// # Safety
    /// `sequence` must be a live region sequence of the bound document.
    pub unsafe fn add_region_sequence(&self, sequence: ARARegionSequenceRef) -> bool {
        let e = self.get();
        let end = sys::field_end!(ARAPlugInExtensionInstance, editor_renderer_interface);
        if !sys::implements(e.struct_size, end) || e.editor_renderer_interface.is_null() {
            return false;
        }
        // SAFETY: non-null, owned by the plug-in.
        match unsafe { (*e.editor_renderer_interface).add_region_sequence } {
            // SAFETY: the plug-in's own function; the caller's contract.
            Some(f) => unsafe { f(e.editor_renderer_ref, sequence) },
            None => return false,
        }
        true
    }

    /// Tell the editor view what is selected (`regions` on `sequences`).
    ///
    /// # Safety
    /// Every reference must be live in the bound document.
    pub unsafe fn notify_selection(
        &self,
        regions: &[ARAPlaybackRegionRef],
        sequences: &[ARARegionSequenceRef],
    ) -> bool {
        let e = self.get();
        let end = sys::field_end!(ARAPlugInExtensionInstance, editor_view_interface);
        if !sys::implements(e.struct_size, end) || e.editor_view_interface.is_null() {
            return false;
        }
        let selection = sys::ARAViewSelection {
            struct_size: std::mem::size_of::<sys::ARAViewSelection>(),
            playback_region_refs_count: regions.len(),
            playback_region_refs: regions.as_ptr(),
            region_sequence_refs_count: sequences.len(),
            region_sequence_refs: sequences.as_ptr(),
            time_range: std::ptr::null(),
        };
        // SAFETY: non-null, owned by the plug-in.
        match unsafe { (*e.editor_view_interface).notify_selection } {
            // SAFETY: the plug-in's own function; it reads the selection
            // during the call only.
            Some(f) => unsafe { f(e.editor_view_ref, &selection) },
            None => return false,
        }
        true
    }
}

/// The open sequence's hook: called with the binding when the component
/// supports ARA 2; an error fails the load.
pub type BindHook<'a> = &'a mut dyn FnMut(AraBinding<'_>) -> Result<(), String>;

/// Offer `component` to `hook` if it speaks ARA 2 (`IPlugInEntryPoint2`).
/// Returns whether it was offered.
pub(super) fn offer(
    component: &Initialized<IComponentVtbl>,
    hook: BindHook<'_>,
) -> Result<bool, HostError> {
    // SAFETY: the vtable types match the iids.
    let entry: Option<Com<IPlugInEntryPointVtbl>> =
        unsafe { component.query(&sys::IID_IPLUGIN_ENTRY_POINT) };
    // SAFETY: as above.
    let entry2: Option<Com<IPlugInEntryPoint2Vtbl>> =
        unsafe { component.query(&sys::IID_IPLUGIN_ENTRY_POINT2) };
    let (Some(entry), Some(entry2)) = (entry, entry2) else {
        return Ok(false);
    };
    // SAFETY: the object's own method; the factory lives with the module.
    let raw = unsafe { (entry.vtbl().get_factory)(entry.as_ptr()) };
    if raw.is_null() {
        return Err(HostError::Ara(
            "IPlugInEntryPoint::getFactory returned null".into(),
        ));
    }
    // SAFETY: non-null, owned by the plug-in's module.
    let info = unsafe { factory_info(raw) };
    hook(AraBinding {
        entry: &entry2,
        info,
    })
    .map_err(HostError::Ara)?;
    Ok(true)
}
