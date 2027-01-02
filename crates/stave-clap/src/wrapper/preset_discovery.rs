//! `clap.preset-discovery-factory/2`: one provider per plugin, with two
//! locations, declared in the provider's `init`:
//!
//! - the factory presets, a `PLUGIN` location (inside the binary, no
//!   path): one preset per program, load key = the program index;
//! - when the plugin has a VST3 build and the folder exists, the user
//!   VST3 preset folder for it, a `FILE` location of `.vstpreset` files:
//!   a file is listed only when it carries this plugin's VST3 class id,
//!   named from its `Info` chunk (or its file name). A missing folder is
//!   not declared: hosts crawl every location and fail on a missing one,
//!   and they re-init providers when they rescan.
//!
//! Discovery runs in the host's indexer, off any audio thread.

use std::ffi::CString;

use super::*;

pub(crate) fn preset_discovery_factory<P: ClapExport>() -> &'static sys::ClapPresetDiscoveryFactory
{
    const {
        &sys::ClapPresetDiscoveryFactory {
            count: Some(factory_count),
            get_descriptor: Some(factory_descriptor::<P>),
            create: Some(factory_create::<P>),
        }
    }
}

const fn provider_descriptor<P: ClapExport>() -> &'static sys::ClapPresetDiscoveryProviderDescriptor
{
    const {
        &sys::ClapPresetDiscoveryProviderDescriptor {
            clap_version: sys::CLAP_VERSION,
            id: const { &CText::<256>::new(P::INFO.id) }.as_ptr(),
            name: const { &CText::<256>::new(P::INFO.name) }.as_ptr(),
            vendor: const { &CText::<256>::new(P::INFO.vendor) }.as_ptr(),
        }
    }
}

/// A provider the host created: the vtable first (`repr(C)`), so the
/// pointer the host holds is also this.
#[repr(C)]
struct Provider {
    raw: sys::ClapPresetDiscoveryProvider,
    indexer: *const sys::ClapPresetDiscoveryIndexer,
}

unsafe extern "C" fn factory_count(_: *const sys::ClapPresetDiscoveryFactory) -> u32 {
    1
}

unsafe extern "C" fn factory_descriptor<P: ClapExport>(
    _: *const sys::ClapPresetDiscoveryFactory,
    index: u32,
) -> *const sys::ClapPresetDiscoveryProviderDescriptor {
    if index == 0 {
        provider_descriptor::<P>()
    } else {
        ptr::null()
    }
}

unsafe extern "C" fn factory_create<P: ClapExport>(
    _: *const sys::ClapPresetDiscoveryFactory,
    indexer: *const sys::ClapPresetDiscoveryIndexer,
    provider_id: *const c_char,
) -> *const sys::ClapPresetDiscoveryProvider {
    // SAFETY: clap.h gives a nul-terminated provider id.
    let id = unsafe { in_text(provider_id, "provider_id") };
    if indexer.is_null() || !id.is_ok_and(|id| id.to_bytes() == P::INFO.id.as_bytes()) {
        return ptr::null();
    }
    let provider = Box::new(Provider {
        raw: sys::ClapPresetDiscoveryProvider {
            desc: provider_descriptor::<P>(),
            provider_data: ptr::null_mut(),
            init: Some(provider_init::<P>),
            destroy: Some(provider_destroy),
            get_metadata: Some(provider_metadata::<P>),
            get_extension: Some(provider_extension),
        },
        indexer,
    });
    Box::into_raw(provider).cast()
}

/// Where the user's `.vstpreset` files for this plugin live: the
/// platform's VST3 preset root, then vendor and plugin, as VST3 hosts
/// save them and `stave-cli presets export` writes them.
fn user_folder<P: ClapExport>() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    let root = std::path::PathBuf::from(std::env::var_os("HOME")?).join("Library/Audio/Presets");
    #[cfg(windows)]
    let root =
        std::path::PathBuf::from(std::env::var_os("USERPROFILE")?).join("Documents/VST3 Presets");
    #[cfg(all(unix, not(target_os = "macos")))]
    let root = std::path::PathBuf::from(std::env::var_os("HOME")?).join(".vst3/presets");
    Some(root.join(P::INFO.vendor).join(P::INFO.name))
}

unsafe extern "C" fn provider_init<P: ClapExport>(
    provider: *const sys::ClapPresetDiscoveryProvider,
) -> bool {
    // SAFETY: the host passes back the provider `factory_create` made,
    // and the indexer it gave there outlives the provider (clap.h).
    let indexer = unsafe { &*(*provider.cast::<Provider>()).indexer };
    let Some(declare_location) = indexer.declare_location else {
        return false;
    };
    let factory = sys::ClapPresetDiscoveryLocation {
        flags: sys::CLAP_PRESET_DISCOVERY_IS_FACTORY_CONTENT,
        name: const { &CText::<256>::new(P::INFO.name) }.as_ptr(),
        kind: sys::CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN,
        location: ptr::null(),
    };
    // SAFETY: the indexer copies what is declared during the call.
    if !unsafe { declare_location(indexer, &factory) } {
        return false;
    }
    let (Some(_), Some(declare_filetype)) = (P::VST3_CLASS_ID, indexer.declare_filetype) else {
        return true;
    };
    let filetype = sys::ClapPresetDiscoveryFiletype {
        name: c"VST3 preset".as_ptr(),
        description: ptr::null(),
        file_extension: c"vstpreset".as_ptr(),
    };
    // SAFETY: as above.
    if !unsafe { declare_filetype(indexer, &filetype) } {
        return false;
    }
    let Some(folder) = user_folder::<P>()
        .filter(|f| f.is_dir())
        .and_then(|f| CString::new(f.into_os_string().into_encoded_bytes()).ok())
    else {
        return true;
    };
    let user = sys::ClapPresetDiscoveryLocation {
        flags: sys::CLAP_PRESET_DISCOVERY_IS_USER_CONTENT,
        name: c"VST3 user presets".as_ptr(),
        kind: sys::CLAP_PRESET_DISCOVERY_LOCATION_FILE,
        location: folder.as_ptr(),
    };
    // SAFETY: as above.
    unsafe { declare_location(indexer, &user) }
}

unsafe extern "C" fn provider_destroy(provider: *const sys::ClapPresetDiscoveryProvider) {
    if !provider.is_null() {
        // SAFETY: made by `factory_create` with `Box::into_raw`; the
        // host destroys a provider once.
        drop(unsafe { Box::from_raw(provider.cast::<Provider>().cast_mut()) });
    }
}

unsafe extern "C" fn provider_extension(
    _: *const sys::ClapPresetDiscoveryProvider,
    _: *const c_char,
) -> *const c_void {
    ptr::null()
}

/// The receiver's callbacks, each optional in the struct.
struct Receiver<'a>(&'a sys::ClapPresetDiscoveryMetadataReceiver);

impl Receiver<'_> {
    fn begin(&self, name: &CStr, key: Option<&CStr>) -> bool {
        let key = key.map_or(ptr::null(), CStr::as_ptr);
        // SAFETY: the receiver is live for the metadata call; the
        // strings outlive this call.
        self.0
            .begin_preset
            .is_some_and(|f| unsafe { f(self.0, name.as_ptr(), key) })
    }

    fn plugin(&self, abi: &CStr, id: &CStr) {
        let id = sys::ClapUniversalPluginId {
            abi: abi.as_ptr(),
            id: id.as_ptr(),
        };
        if let Some(f) = self.0.add_plugin_id {
            // SAFETY: as `begin`.
            unsafe { f(self.0, &id) };
        }
    }

    fn flags(&self, flags: u32) {
        if let Some(f) = self.0.set_flags {
            // SAFETY: as `begin`.
            unsafe { f(self.0, flags) };
        }
    }

    fn error(&self, message: &str) {
        let message = CString::new(message.replace('\0', " ")).unwrap_or_default();
        if let Some(f) = self.0.on_error {
            // SAFETY: as `begin`.
            unsafe { f(self.0, 0, message.as_ptr()) };
        }
    }
}

unsafe extern "C" fn provider_metadata<P: ClapExport>(
    _: *const sys::ClapPresetDiscoveryProvider,
    kind: u32,
    location: *const c_char,
    receiver: *const sys::ClapPresetDiscoveryMetadataReceiver,
) -> bool {
    // SAFETY: clap.h: a live receiver for the call, or null.
    let Some(receiver) = (unsafe { receiver.as_ref() }).map(Receiver) else {
        return false;
    };
    let clap_id = const { &CText::<256>::new(P::INFO.id) }.as_cstr();
    match kind {
        sys::CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN => {
            let plugin = P::new(&stave_core::Telemetry::new());
            for (index, preset) in plugin.presets().iter().enumerate() {
                let (Ok(name), Ok(key)) =
                    (CString::new(preset.name), CString::new(index.to_string()))
                else {
                    continue;
                };
                if !receiver.begin(&name, Some(&key)) {
                    break;
                }
                receiver.plugin(c"clap", clap_id);
                receiver.flags(sys::CLAP_PRESET_DISCOVERY_IS_FACTORY_CONTENT);
            }
            true
        }
        sys::CLAP_PRESET_DISCOVERY_LOCATION_FILE => {
            // SAFETY: clap.h: a nul-terminated path for a FILE location.
            let Ok(path) = (unsafe { in_text(location, "preset location") }) else {
                return false;
            };
            let Some(class_id) = P::VST3_CLASS_ID.map(stave_preset::ClassId::from_tuid) else {
                return true;
            };
            let shown = path.to_string_lossy();
            let bytes = match std::fs::read(&*shown) {
                Ok(bytes) => bytes,
                Err(e) => {
                    receiver.error(&format!("{shown}: {e}"));
                    return false;
                }
            };
            let preset = match stave_preset::VstPreset::parse(&bytes) {
                Ok(preset) => preset,
                Err(e) => {
                    receiver.error(&format!("{shown}: {e}"));
                    return false;
                }
            };
            // Another plugin's preset: not an error, just not ours.
            if !preset.class_id.same(&class_id) {
                return true;
            }
            let name = preset
                .info()
                .and_then(Result::ok)
                .and_then(|info| info.name)
                .or_else(|| {
                    let stem = std::path::Path::new(&*shown).file_stem()?;
                    Some(stem.to_string_lossy().into_owned())
                })
                .and_then(|name| CString::new(name).ok());
            let Some(name) = name else {
                return true;
            };
            // One preset per file: no load key.
            if receiver.begin(&name, None) {
                receiver.plugin(c"clap", clap_id);
                let vst3_id = CString::new(class_id.to_string()).unwrap_or_default();
                receiver.plugin(c"vst3", &vst3_id);
                receiver.flags(sys::CLAP_PRESET_DISCOVERY_IS_USER_CONTENT);
            }
            true
        }
        _ => false,
    }
}
