//! A `.vstpreset`'s `Cont` chunk through a plugin shaped like most
//! commercial VST3s: the component and the edit controller are separate
//! objects, and the controller keeps state of its own (view settings,
//! say) that only `IEditController::getState/setState` carry.
//!
//! The fixture is Tilt's component behind a shim that hides its
//! `IEditController` and names a controller class of the fixture's own,
//! which keeps a chunk the component never sees.
#![allow(clippy::undocumented_unsafe_blocks)]

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use stave_host::config::HostConfig;
use stave_host::instance::{Instance, StateError};
use stave_host::plugin::{ControllerKind, EntryPoints, LoadedPlugin};
use stave_host::preset::PresetIoError;
use stave_vst3_sys::*;

/// The fixture controller's class id (not Tilt's).
const CONTROLLER_CID: Tuid = make_tuid(0x5EBA_2A7E, 0xC047_4011, 0x8E00_0000, 0x0000_0001);
/// The controller's chunk starts with this; anything else is refused.
const MAGIC: &[u8] = b"CONT\x01";

// --- the plugin factory: Tilt's, creating the shim and the controller ---

#[repr(C)]
struct Factory {
    vtbl: *const IPluginFactoryVtbl,
    inner: *mut FUnknown,
    refs: AtomicU32,
}

unsafe fn inner_factory(this: *mut FUnknown) -> (*mut FUnknown, &'static IPluginFactoryVtbl) {
    let inner = unsafe { (*this.cast::<Factory>()).inner };
    (inner, unsafe {
        &*(*inner).vtbl.cast::<IPluginFactoryVtbl>()
    })
}

unsafe extern "C" fn factory_query(
    this: *mut FUnknown,
    iid: *const Tuid,
    obj: *mut *mut c_void,
) -> Tresult {
    let iid = unsafe { *iid };
    if [
        IID_FUNKNOWN,
        IID_IPLUGIN_FACTORY,
        IID_IPLUGIN_FACTORY2,
        IID_IPLUGIN_FACTORY3,
    ]
    .contains(&iid)
    {
        unsafe { factory_add_ref(this) };
        unsafe { *obj = this.cast() };
        K_RESULT_OK
    } else {
        unsafe { *obj = std::ptr::null_mut() };
        K_NO_INTERFACE
    }
}

unsafe extern "C" fn factory_add_ref(this: *mut FUnknown) -> u32 {
    unsafe {
        (*this.cast::<Factory>())
            .refs
            .fetch_add(1, Ordering::AcqRel)
            + 1
    }
}

unsafe extern "C" fn factory_release(this: *mut FUnknown) -> u32 {
    let left = unsafe {
        (*this.cast::<Factory>())
            .refs
            .fetch_sub(1, Ordering::AcqRel)
            - 1
    };
    if left == 0 {
        let (inner, vtbl) = unsafe { inner_factory(this) };
        unsafe { (vtbl.release)(inner) };
        drop(unsafe { Box::from_raw(this.cast::<Factory>()) });
    }
    left
}

unsafe extern "C" fn factory_info(this: *mut FUnknown, info: *mut PFactoryInfo) -> Tresult {
    let (inner, vtbl) = unsafe { inner_factory(this) };
    unsafe { (vtbl.get_factory_info)(inner, info) }
}

unsafe extern "C" fn factory_count(this: *mut FUnknown) -> i32 {
    let (inner, vtbl) = unsafe { inner_factory(this) };
    unsafe { (vtbl.count_classes)(inner) }
}

unsafe extern "C" fn factory_class(this: *mut FUnknown, i: i32, info: *mut PClassInfo) -> Tresult {
    let (inner, vtbl) = unsafe { inner_factory(this) };
    unsafe { (vtbl.get_class_info)(inner, i, info) }
}

unsafe extern "C" fn factory_class_2(
    this: *mut FUnknown,
    i: i32,
    info: *mut PClassInfo2,
) -> Tresult {
    let (inner, vtbl) = unsafe { inner_factory(this) };
    unsafe { (vtbl.get_class_info_2)(inner, i, info) }
}

unsafe extern "C" fn factory_class_w(
    this: *mut FUnknown,
    i: i32,
    info: *mut PClassInfoW,
) -> Tresult {
    let (inner, vtbl) = unsafe { inner_factory(this) };
    unsafe { (vtbl.get_class_info_unicode)(inner, i, info) }
}

unsafe extern "C" fn factory_context(this: *mut FUnknown, context: *mut FUnknown) -> Tresult {
    let (inner, vtbl) = unsafe { inner_factory(this) };
    unsafe { (vtbl.set_host_context)(inner, context) }
}

unsafe extern "C" fn factory_create(
    this: *mut FUnknown,
    cid: FidString,
    iid: FidString,
    obj: *mut *mut c_void,
) -> Tresult {
    let (cid_v, iid_v) = unsafe { (*cid.cast::<Tuid>(), *iid.cast::<Tuid>()) };
    if cid_v == CONTROLLER_CID {
        let ctrl = Box::into_raw(Box::new(Controller {
            vtbl: &CONTROLLER_VTBL,
            refs: AtomicU32::new(1),
            chunk: Mutex::new([MAGIC, b"zoom=100"].concat()),
        }))
        .cast::<FUnknown>();
        let r = unsafe { controller_query(ctrl, &iid_v, obj) };
        unsafe { controller_release(ctrl) };
        return r;
    }
    let (inner, vtbl) = unsafe { inner_factory(this) };
    let r = unsafe { (vtbl.create_instance)(inner, cid, iid, obj) };
    if r == K_RESULT_OK && iid_v == IID_ICOMPONENT {
        let shim = Box::new(Component {
            vtbl: &COMPONENT_VTBL,
            inner: unsafe { *obj }.cast(),
            refs: AtomicU32::new(1),
        });
        unsafe { *obj = Box::into_raw(shim).cast() };
    }
    r
}

static FACTORY_VTBL: IPluginFactoryVtbl = IPluginFactoryVtbl {
    query_interface: factory_query,
    add_ref: factory_add_ref,
    release: factory_release,
    get_factory_info: factory_info,
    count_classes: factory_count,
    get_class_info: factory_class,
    create_instance: factory_create,
    get_class_info_2: factory_class_2,
    get_class_info_unicode: factory_class_w,
    set_host_context: factory_context,
};

unsafe extern "C" fn get_factory() -> *mut FUnknown {
    let inner = stave_tilt_vst3::GetPluginFactory();
    Box::into_raw(Box::new(Factory {
        vtbl: &FACTORY_VTBL,
        inner,
        refs: AtomicU32::new(1),
    }))
    .cast()
}

// --- the component: Tilt's, minus its IEditController ---

#[repr(C)]
struct Component {
    vtbl: *const IComponentVtbl,
    inner: *mut FUnknown,
    refs: AtomicU32,
}

unsafe fn inner_component(this: *mut FUnknown) -> (*mut FUnknown, &'static IComponentVtbl) {
    let inner = unsafe { (*this.cast::<Component>()).inner };
    (inner, unsafe { &*(*inner).vtbl.cast::<IComponentVtbl>() })
}

unsafe extern "C" fn component_query(
    this: *mut FUnknown,
    iid: *const Tuid,
    obj: *mut *mut c_void,
) -> Tresult {
    let id = unsafe { *iid };
    if [IID_FUNKNOWN, IID_IPLUGIN_BASE, IID_ICOMPONENT].contains(&id) {
        unsafe { component_add_ref(this) };
        unsafe { *obj = this.cast() };
        return K_RESULT_OK;
    }
    if [IID_IEDIT_CONTROLLER, IID_ICONNECTION_POINT].contains(&id) {
        unsafe { *obj = std::ptr::null_mut() };
        return K_NO_INTERFACE;
    }
    // The processor side (IAudioProcessor and friends) is Tilt's own.
    let (inner, vtbl) = unsafe { inner_component(this) };
    unsafe { (vtbl.query_interface)(inner, iid, obj) }
}

unsafe extern "C" fn component_add_ref(this: *mut FUnknown) -> u32 {
    unsafe {
        (*this.cast::<Component>())
            .refs
            .fetch_add(1, Ordering::AcqRel)
            + 1
    }
}

unsafe extern "C" fn component_release(this: *mut FUnknown) -> u32 {
    let left = unsafe {
        (*this.cast::<Component>())
            .refs
            .fetch_sub(1, Ordering::AcqRel)
            - 1
    };
    if left == 0 {
        let (inner, vtbl) = unsafe { inner_component(this) };
        unsafe { (vtbl.release)(inner) };
        drop(unsafe { Box::from_raw(this.cast::<Component>()) });
    }
    left
}

unsafe extern "C" fn component_controller_cid(_: *mut FUnknown, cid: *mut Tuid) -> Tresult {
    unsafe { *cid = CONTROLLER_CID };
    K_RESULT_OK
}

/// The rest of IComponent, passed to Tilt's.
macro_rules! forward {
    ($name:ident, $method:ident, ($($arg:ident: $ty:ty),*) -> $ret:ty) => {
        unsafe extern "C" fn $name(this: *mut FUnknown, $($arg: $ty),*) -> $ret {
            let (inner, vtbl) = unsafe { inner_component(this) };
            unsafe { (vtbl.$method)(inner, $($arg),*) }
        }
    };
}
forward!(component_initialize, initialize, (context: *mut FUnknown) -> Tresult);
forward!(component_terminate, terminate, () -> Tresult);
forward!(component_io_mode, set_io_mode, (mode: i32) -> Tresult);
forward!(component_bus_count, get_bus_count, (media: i32, dir: i32) -> i32);
forward!(component_bus_info, get_bus_info, (media: i32, dir: i32, index: i32, bus: *mut BusInfo) -> Tresult);
forward!(component_routing, get_routing_info, (i: *mut RoutingInfo, o: *mut RoutingInfo) -> Tresult);
forward!(component_activate_bus, activate_bus, (media: i32, dir: i32, index: i32, state: TBool) -> Tresult);
forward!(component_active, set_active, (state: TBool) -> Tresult);
forward!(component_set_state, set_state, (state: *mut FUnknown) -> Tresult);
forward!(component_get_state, get_state, (state: *mut FUnknown) -> Tresult);

static COMPONENT_VTBL: IComponentVtbl = IComponentVtbl {
    query_interface: component_query,
    add_ref: component_add_ref,
    release: component_release,
    initialize: component_initialize,
    terminate: component_terminate,
    get_controller_class_id: component_controller_cid,
    set_io_mode: component_io_mode,
    get_bus_count: component_bus_count,
    get_bus_info: component_bus_info,
    get_routing_info: component_routing,
    activate_bus: component_activate_bus,
    set_active: component_active,
    set_state: component_set_state,
    get_state: component_get_state,
};

// --- the separate controller: no parameters, a chunk of its own ---

#[repr(C)]
struct Controller {
    vtbl: *const IEditControllerVtbl,
    refs: AtomicU32,
    chunk: Mutex<Vec<u8>>,
}

unsafe fn controller<'a>(this: *mut FUnknown) -> &'a Controller {
    unsafe { &*this.cast::<Controller>() }
}

unsafe extern "C" fn controller_query(
    this: *mut FUnknown,
    iid: *const Tuid,
    obj: *mut *mut c_void,
) -> Tresult {
    if [IID_FUNKNOWN, IID_IPLUGIN_BASE, IID_IEDIT_CONTROLLER].contains(unsafe { &*iid }) {
        unsafe { controller_add_ref(this) };
        unsafe { *obj = this.cast() };
        K_RESULT_OK
    } else {
        unsafe { *obj = std::ptr::null_mut() };
        K_NO_INTERFACE
    }
}

unsafe extern "C" fn controller_add_ref(this: *mut FUnknown) -> u32 {
    unsafe { controller(this) }
        .refs
        .fetch_add(1, Ordering::AcqRel)
        + 1
}

unsafe extern "C" fn controller_release(this: *mut FUnknown) -> u32 {
    let left = unsafe { controller(this) }
        .refs
        .fetch_sub(1, Ordering::AcqRel)
        - 1;
    if left == 0 {
        drop(unsafe { Box::from_raw(this.cast::<Controller>()) });
    }
    left
}

unsafe extern "C" fn controller_ok(_: *mut FUnknown) -> Tresult {
    K_RESULT_OK
}

unsafe extern "C" fn controller_ok_with(_: *mut FUnknown, _: *mut FUnknown) -> Tresult {
    K_RESULT_OK
}

/// `setState`: the whole stream, refused unless it starts with `MAGIC`.
unsafe extern "C" fn controller_set_state(this: *mut FUnknown, state: *mut FUnknown) -> Tresult {
    let stream = state.cast::<IBStream>();
    let mut bytes = Vec::new();
    loop {
        let mut buf = [0u8; 64];
        let mut got = 0;
        let r = unsafe { ((*(*stream).vtbl).read)(stream, buf.as_mut_ptr().cast(), 64, &mut got) };
        if r != K_RESULT_OK || got <= 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..got as usize]);
    }
    if !bytes.starts_with(MAGIC) {
        return K_RESULT_FALSE;
    }
    *unsafe { controller(this) }.chunk.lock().unwrap() = bytes;
    K_RESULT_OK
}

unsafe extern "C" fn controller_get_state(this: *mut FUnknown, state: *mut FUnknown) -> Tresult {
    let stream = state.cast::<IBStream>();
    let mut bytes = unsafe { controller(this) }.chunk.lock().unwrap().clone();
    let mut wrote = 0;
    let n = bytes.len() as i32;
    let r = unsafe { ((*(*stream).vtbl).write)(stream, bytes.as_mut_ptr().cast(), n, &mut wrote) };
    if r == K_RESULT_OK && wrote == n {
        K_RESULT_OK
    } else {
        K_RESULT_FALSE
    }
}

unsafe extern "C" fn controller_param_count(_: *mut FUnknown) -> i32 {
    0
}

unsafe extern "C" fn controller_param_info(
    _: *mut FUnknown,
    _: i32,
    _: *mut ParameterInfo,
) -> Tresult {
    K_INVALID_ARGUMENT
}

unsafe extern "C" fn controller_string(
    _: *mut FUnknown,
    _: ParamId,
    _: ParamValue,
    _: *mut TChar,
) -> Tresult {
    K_INVALID_ARGUMENT
}

unsafe extern "C" fn controller_value(
    _: *mut FUnknown,
    _: ParamId,
    _: *mut TChar,
    _: *mut ParamValue,
) -> Tresult {
    K_INVALID_ARGUMENT
}

unsafe extern "C" fn controller_convert(_: *mut FUnknown, _: ParamId, v: ParamValue) -> ParamValue {
    v
}

unsafe extern "C" fn controller_get(_: *mut FUnknown, _: ParamId) -> ParamValue {
    0.0
}

unsafe extern "C" fn controller_set(_: *mut FUnknown, _: ParamId, _: ParamValue) -> Tresult {
    K_INVALID_ARGUMENT
}

unsafe extern "C" fn controller_view(_: *mut FUnknown, _: FidString) -> *mut FUnknown {
    std::ptr::null_mut()
}

static CONTROLLER_VTBL: IEditControllerVtbl = IEditControllerVtbl {
    query_interface: controller_query,
    add_ref: controller_add_ref,
    release: controller_release,
    initialize: controller_ok_with,
    terminate: controller_ok,
    set_component_state: controller_ok_with,
    set_state: controller_set_state,
    get_state: controller_get_state,
    get_parameter_count: controller_param_count,
    get_parameter_info: controller_param_info,
    get_param_string_by_value: controller_string,
    get_param_value_by_string: controller_value,
    normalized_param_to_plain: controller_convert,
    plain_param_to_normalized: controller_convert,
    get_param_normalized: controller_get,
    set_param_normalized: controller_set,
    set_component_handler: controller_ok_with,
    create_view: controller_view,
};

// --- the tests ---

fn open() -> LoadedPlugin {
    let entry = EntryPoints {
        bundle_entry: stave_tilt_vst3::bundleEntry,
        bundle_exit: stave_tilt_vst3::bundleExit,
        get_factory,
        telemetry_for: None,
    };
    LoadedPlugin::from_entry_points(entry, HostConfig::default()).expect("the fixture loads")
}

/// A component state that isn't the default: Tilt's, with the tilt moved.
fn moved_state() -> Vec<u8> {
    let mut tilt = LoadedPlugin::from_entry_points(
        stave_host::entry_points!(stave_tilt_vst3),
        HostConfig::default(),
    )
    .unwrap();
    tilt.set_param("tilt", -4.0).unwrap();
    tilt.save_state().unwrap()
}

fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("stave-{name}-{}.vstpreset", std::process::id()))
}

#[test]
fn the_cont_chunk_of_a_separate_controller_round_trips() {
    let path = temp("separate-controller");
    let mut source = open();
    assert_eq!(source.info().controller, ControllerKind::Separate);
    source.load_state(&moved_state()).unwrap();
    let cont = [MAGIC, b"zoom=150"].concat();
    source.load_controller_state(&cont).unwrap();
    source.save_preset(&path).unwrap();

    let file = stave_preset::VstPreset::parse(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(file.controller(), Some(cont.as_slice()));
    assert_eq!(
        file.component(),
        Some(source.save_state().unwrap().as_slice())
    );

    let mut restored = open();
    assert_eq!(
        restored.save_controller_state().unwrap(),
        [MAGIC, b"zoom=100"].concat()
    );
    restored.load_preset(&path).unwrap();
    assert_eq!(restored.save_controller_state().unwrap(), cont);
    assert_eq!(restored.save_state().unwrap(), source.save_state().unwrap());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_cont_chunk_the_controller_refuses_leaves_the_instance_as_it_was() {
    let path = temp("refused-cont");
    let mut plugin = open();
    let class_id = plugin.preset_class().unwrap();
    let preset = stave_preset::VstPreset::new(
        class_id,
        moved_state(),
        Some(b"not this controller's".to_vec()),
        &stave_preset::MetaInfo::default(),
    );
    std::fs::write(&path, preset.to_bytes().unwrap()).unwrap();
    let (comp, cont) = (
        plugin.save_state().unwrap(),
        plugin.save_controller_state().unwrap(),
    );
    assert!(matches!(
        plugin.load_preset(&path),
        Err(PresetIoError::State(StateError::Refused {
            call: "IEditController::setState",
            ..
        }))
    ));
    assert_eq!(plugin.save_state().unwrap(), comp);
    assert_eq!(plugin.save_controller_state().unwrap(), cont);
    std::fs::remove_file(path).unwrap();
}
