//! Adapts a plugin (`stave_core::runtime::Erased`) to a VST3 component exposing three
//! interfaces (`IComponent`, `IAudioProcessor`, `IEditController`) on one
//! object. Implements the VST3 multi-interface convention by giving each
//! interface its own sub-struct (each starts with its own vtable pointer)
//! that share a common backing `Instance`.

use core::ffi::c_void;
use core::mem;
use core::ptr;
use core::sync::atomic::{AtomicU32, Ordering};

use std::sync::Arc;

use stave_core::diagnostics::{CallError, Diagnostics, ProcessFault, Severity, TelemetrySink};
use stave_core::params::Params;
use stave_core::runtime::state::{self as wrapper_state, MAX_STATE_BYTES};
use stave_core::runtime::{Erased, PanicGuard, PluginCell, SharedState, WrapperTaps};
use stave_core::state::StateStore;
use stave_core::{Block, Event as StaveEvent, EventKind, InputBuffer, OutputBuffer, Telemetry};

use crate::buses;
use crate::events;
use crate::host::{out_param, string128, tchar_str, ComponentHandler, Process, Stream};
pub(crate) use crate::host_context::{build_pcr_vtbl, translate_transport};
use crate::sys::*;
pub(crate) use crate::wire_strings::{write_cstr_into, write_subcategories, write_utf16_name};

mod component;
mod controller;
mod factory;
mod processor;
mod unit_info;
mod view;

use component::*;
use controller::*;
pub use factory::{build_factory_vtbl, FactoryObj};
use processor::*;
use unit_info::*;
pub use view::EditorBox;
use view::*;

// ===========================================================================
// Per-plugin-type glue
// ===========================================================================

/// What the VST3 wrapper needs beyond [`Erased`]: class ids, the version
/// string, and the face. `stave::export!` implements it; the vtables and
/// the factory are generic, so a plugin type needs no statics of its own.
pub trait Vst3Export: Erased {
    /// The IComponent class id: unique across every VST3 plugin on the
    /// system ([`derive_cid`](crate::ids::derive_cid) of `INFO.id`).
    const COMPONENT_CID: Tuid = crate::ids::derive_cid(Self::INFO.id, "component");
    /// The IEditController class id (`IComponent::getControllerClassId`).
    const CONTROLLER_CID: Tuid = crate::ids::derive_cid(Self::INFO.id, "controller");
    /// The version hosts show: `INFO.version`, or the exporting crate's.
    const VERSION: &'static str = Self::INFO.version;

    /// The plugin's face, if it has one.
    fn face(&self) -> Option<stave_face::Face> {
        None
    }
}

/// The component vtable for `P`, a promoted constant (one per type).
pub(crate) fn component_vtbl<P: Vst3Export>() -> *const IComponentVtbl {
    const { &build_component_vtbl::<P>() }
}

/// The audio-processor vtable for `P`.
pub(crate) fn processor_vtbl<P: Vst3Export>() -> *const IAudioProcessorVtbl {
    const { &build_processor_vtbl::<P>() }
}

/// The edit-controller vtable for `P`.
pub(crate) fn controller_vtbl<P: Vst3Export>() -> *const IEditControllerVtbl {
    const { &build_controller_vtbl::<P>() }
}

/// The note expression vtables for `P` (a plugin declaring note
/// expressions).
pub(crate) fn note_expression_vtbl<P: Vst3Export>() -> *const INoteExpressionControllerVtbl {
    const { &build_note_expression_vtbl::<P>() }
}

pub(crate) fn physical_ui_vtbl<P: Vst3Export>() -> *const INoteExpressionPhysicalUiMappingVtbl {
    const { &build_physical_ui_vtbl::<P>() }
}

/// The MIDI-mapping vtable for `P` (an instrument's controller).
pub(crate) fn midi_mapping_vtbl<P: Vst3Export>() -> *const IMidiMappingVtbl {
    const { &build_midi_mapping_vtbl::<P>() }
}

pub(crate) fn controls_vtbl<P: Vst3Export>() -> *const IStaveControlsVtbl {
    const {
        &IStaveControlsVtbl {
            query_interface: shared_query_interface::<P>,
            add_ref: shared_add_ref::<P>,
            release: shared_release::<P>,
            get: controls_get::<P>,
        }
    }
}

unsafe extern "C" fn controls_get<P: Vst3Export>(
    this: *mut FUnknown,
    buf: *mut u8,
    cap: u32,
) -> u32 {
    // SAFETY: this is a live IStaveControls interface.
    let inst = unsafe { parent_ref::<P>(this) };
    ffi_entry::<P, _>(
        || 0,
        || {
            let Ok(bytes) = stave_core::controls::encode(&inst.controls) else {
                return 0;
            };
            if !buf.is_null() && cap as usize >= bytes.len() {
                // SAFETY: the caller provided `cap` writable bytes.
                unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len()) };
            }
            u32::try_from(bytes.len()).unwrap_or(0)
        },
    )
}

// ===========================================================================
// Interface objects — one per VST3 interface, all sharing one backing Instance
// ===========================================================================

#[repr(C)]
pub struct ComponentObj<P: Vst3Export> {
    pub vtbl: *const IComponentVtbl,
    pub parent: *mut Instance<P>,
}

#[repr(C)]
pub struct ProcessorObj<P: Vst3Export> {
    pub vtbl: *const IAudioProcessorVtbl,
    pub parent: *mut Instance<P>,
}

#[repr(C)]
pub struct ControllerObj<P: Vst3Export> {
    pub vtbl: *const IEditControllerVtbl,
    pub parent: *mut Instance<P>,
}

#[repr(C)]
pub(crate) struct ControlsObj<P: Vst3Export> {
    pub vtbl: *const IStaveControlsVtbl,
    pub parent: *mut Instance<P>,
}

/// The edit controller's `IMidiMapping` (instruments only).
#[repr(C)]
pub struct MidiMappingObj<P: Vst3Export> {
    pub vtbl: *const IMidiMappingVtbl,
    pub parent: *mut Instance<P>,
}

/// The edit controller's `INoteExpressionController` (plugins declaring
/// note expressions only).
#[repr(C)]
pub struct NoteExpressionObj<P: Vst3Export> {
    pub vtbl: *const INoteExpressionControllerVtbl,
    pub parent: *mut Instance<P>,
}

/// The edit controller's `INoteExpressionPhysicalUIMapping`.
#[repr(C)]
pub struct PhysicalUiObj<P: Vst3Export> {
    pub vtbl: *const INoteExpressionPhysicalUiMappingVtbl,
    pub parent: *mut Instance<P>,
}

#[repr(C)]
pub struct PcrObj<P: Vst3Export> {
    pub vtbl: *const IProcessContextRequirementsVtbl,
    pub parent: *mut Instance<P>,
}

#[repr(C)]
pub struct UnitInfoObj<P: Vst3Export> {
    pub vtbl: *const IUnitInfoVtbl,
    pub parent: *mut Instance<P>,
}

/// Heap-allocated per-plugin-instance state. All three interface sub-objects
/// share this backing store; refcount tracks total host references plus
/// one per live editor view (`EditorBox`).
///
/// Thread contract: entry points materialize only `&Instance` from the
/// host's raw pointer — never `&mut`. Cross-thread fields live in
/// `shared` (atomics); the plugin sits in a `PluginCell` claimed
/// exclusively per call (audio thread during `process`, main thread
/// during activate).
#[repr(C)]
pub struct Instance<P: Vst3Export> {
    pub component: ComponentObj<P>,
    pub processor: ProcessorObj<P>,
    pub controller: ControllerObj<P>,
    pub midi_mapping: MidiMappingObj<P>,
    pub note_expression: NoteExpressionObj<P>,
    pub physical_ui: PhysicalUiObj<P>,
    pub pcr: PcrObj<P>,
    /// PCR vtable stored by value so the export macro needs no new
    /// per-type static.
    pub pcr_vtbl: IProcessContextRequirementsVtbl,
    pub unit_info: UnitInfoObj<P>,
    /// Stored by value for the same reason as `pcr_vtbl`.
    pub unit_info_vtbl: IUnitInfoVtbl,
    pub(crate) controls_iface: ControlsObj<P>,
    /// The `IPlugView` vtable every `EditorBox` of this instance points
    /// at; by value for the same reason as `pcr_vtbl`. A view holds an
    /// instance reference, so this outlives every view using it.
    pub view_vtbl: IPlugViewVtbl,
    pub ref_count: AtomicU32,
    pub shared: SharedState,
    pub plugin: PluginCell<P>,
    /// The typed parameter table, served with STABLE wire ids. Shared
    /// with the plugin via Arc — host threads read it without touching
    /// the claimed processor.
    pub params: Arc<dyn Params>,
    /// Factory presets (one list, shared with every face), exposed as the
    /// program-change parameter and the root unit's program list.
    pub(crate) programs: crate::programs::Programs,
    /// Controller pages/macros declared by the plugin at open.
    pub(crate) controls: Arc<stave_core::controls::Controls>,
    /// Parameter groups as VST3 units (folders).
    pub(crate) units: crate::units::Units,
    /// An instrument's hidden MIDI-controller params (`IMidiMapping`),
    /// after the program param; none for an effect.
    pub(crate) midi: crate::midi::MidiParams,
    /// The plugin's face; None = no editor view.
    pub face: Option<stave_face::Face>,
    /// Unknown-content retention across state load→save cycles
    /// Mutex: state calls are non-realtime
    /// host threads; the audio path never touches this.
    pub state_store: std::sync::Mutex<StateStore>,
    /// The host's IComponentHandler: GUI edits round-trip
    /// through beginEdit/performEdit/endEdit so the DAW records and
    /// undoes them. AddRef'd on store, released on replace/drop; shared
    /// with every open face's gesture sink.
    pub(crate) handler: Arc<ComponentHandler>,
    /// Id of the param flagged `bypass`, if any — drives the
    /// framework-owned click-free bypass gate.
    pub bypass_id: Option<stave_core::ParamId>,
    /// Tail mirror (like latency): hosts query from any thread.
    pub tail: AtomicU32,
    /// The instance's telemetry. Always allocated; the wrapper publishes
    /// its taps and capture frames here so a host can inspect output.
    pub telemetry: Arc<Telemetry>,
    /// The wrapper's own taps (I/O peaks for the editor's rails, CPU).
    pub taps: WrapperTaps,
    /// Index into CONFIGS of the host-accepted port configuration
    /// setBusArrangements selects a declared member; every bus
    /// query and the process aux path serve THAT member. Default 0 =
    /// the preferred config.
    pub config: core::sync::atomic::AtomicUsize,
    /// VST3 has no host log: messages go to the plugin's log file, and
    /// audio-thread faults are reported from the next lifecycle or
    /// state call.
    pub diagnostics: Diagnostics,
    pub(crate) guard: PanicGuard,
}

impl<P: Vst3Export> Instance<P> {
    /// `call()` inside the instance's panic guard; `failed()` once the
    /// instance is disabled.
    pub(crate) fn guarded<R>(
        &self,
        name: &str,
        failed: impl FnOnce() -> R,
        call: impl FnOnce() -> R,
    ) -> R {
        self.guard.run(&self.diagnostics, name, failed, call)
    }

    /// The call's result code, after logging a refusal.
    pub(crate) fn answer(&self, call: &str, result: Result<(), CallError>) -> Tresult {
        match result {
            Ok(()) => K_RESULT_OK,
            Err(error) => {
                self.diagnostics.report(call, &error);
                failure_code(&error)
            }
        }
    }
}

fn failure_code(error: &CallError) -> Tresult {
    match error {
        CallError::NullArgument(_)
        | CallError::UnknownParamId(_)
        | CallError::UnknownConfigId(_)
        | CallError::UnknownUnitId(_)
        | CallError::UnknownProgramListId(_)
        | CallError::IndexOutOfRange(_) => K_INVALID_ARGUMENT,
        CallError::ProcessorBusy => K_INTERNAL_ERROR,
        CallError::IncompleteStream
        | CallError::StreamWrite { .. }
        | CallError::StreamRead
        | CallError::StateTooLarge { .. }
        | CallError::State(_)
        | CallError::ExtraStateSkipped
        | CallError::WindowRefused(_) => K_RESULT_FALSE,
    }
}

/// The panic boundary for `extern "C"` entries: `call()`, or `failed()`
/// if it panics — an unwind never reaches the host. Entries with an
/// instance go through [`Instance::guarded`] (the same boundary plus
/// the instance's disable-on-panic latch); this is for the rest
/// (factory, instance construction, view lifetime). The panic itself is
/// logged by the `log_panics` hook installed here.
///
/// Entries whose whole body is a constant or a single atomic op cannot
/// panic and are not wrapped.
pub(crate) fn ffi_entry<P: Erased, R>(failed: impl FnOnce() -> R, call: impl FnOnce() -> R) -> R {
    stave_core::diagnostics::log_panics(const { &P::INFO });
    // AssertUnwindSafe: on a panic, whatever `call` built is dropped
    // during the unwind and `failed()` touches none of it.
    std::panic::catch_unwind(core::panic::AssertUnwindSafe(call)).unwrap_or_else(|_| failed())
}

/// The `GetPluginFactory` answer for `P`: its factory, a promoted
/// constant.
pub fn factory<P: Vst3Export>() -> *mut FUnknown {
    let factory: &'static FactoryObj = const {
        &FactoryObj {
            vtbl: &build_factory_vtbl::<P>(),
        }
    };
    (factory as *const FactoryObj).cast_mut().cast()
}

/// The `stave_telemetry_for` answer: the telemetry of the instance behind
/// `component` (any of its interfaces), or null. Owned by the instance —
/// read only, valid until the instance is released.
///
/// # Safety
/// `component` is null or an interface pointer `P`'s factory created,
/// still alive.
pub unsafe fn telemetry_for<P: Vst3Export>(component: *mut c_void) -> *const Telemetry {
    if component.is_null() {
        return ptr::null();
    }
    // SAFETY: the contract: every interface object starts
    // `{ vtbl, parent }` (`parent_of`).
    let parent = unsafe { parent_of::<P>(component.cast()) };
    if parent.is_null() {
        return ptr::null();
    }
    // SAFETY: a live interface's parent is its live instance.
    Arc::as_ptr(unsafe { &(*parent).telemetry })
}

// ===========================================================================
// Shared FUnknown logic
//
// All three sub-objects have layout { *const Vtbl; *mut Instance<P>; }, so we
// can read `parent` from any of them via the ComponentObj layout. The vtable
// pointer that arrives as `this` from the host could be pointing at any of
// the three sub-objects — we just need the parent.
// ===========================================================================

/// # Safety
/// `this` is an interface pointer of a live `Instance<P>`.
#[inline]
unsafe fn parent_of<P: Vst3Export>(this: *mut FUnknown) -> *mut Instance<P> {
    // SAFETY: every interface object is `{ vtbl, parent }` (`repr(C)`), so
    // `ComponentObj`'s layout reads `parent` from any of them.
    unsafe { (*(this as *mut ComponentObj<P>)).parent }
}

/// Scratch must fit the WIDEST declared member — the host can
/// renegotiate configs between activations.
fn max_in_channels<P: Erased>() -> usize {
    P::LAYOUTS
        .iter()
        .map(|c| c.input_channels())
        .max()
        .unwrap_or(0)
}

/// Shared view of the instance. This is the ONLY reference entry points
/// create — exclusive access goes through `Instance::plugin.claim()`.
///
/// # Safety
/// As [`parent_of`]; the host's reference through `this` keeps the
/// instance alive for the call. The VST3 host contract: every entry point
/// receives such a `this`.
#[inline]
pub(crate) unsafe fn parent_ref<'a, P: Vst3Export>(this: *mut FUnknown) -> &'a Instance<P> {
    // SAFETY: this function's contract.
    unsafe { &*parent_of::<P>(this) }
}

pub(crate) unsafe extern "C" fn shared_query_interface<P: Vst3Export>(
    this: *mut FUnknown,
    iid: *const Tuid,
    obj: *mut *mut c_void,
) -> Tresult {
    // SAFETY: host contract (see `crate::host`); `iid` and `obj` are null
    // or valid.
    let (parent, iid, obj) = unsafe { (parent_of::<P>(this), iid.as_ref(), out_param(obj, "obj")) };
    let (Some(&iid), Ok(obj)) = (iid, obj) else {
        return K_INVALID_ARGUMENT;
    };
    // Pointer comparisons and writes only: nothing here can panic.
    // SAFETY: the host's reference keeps `parent` alive; `addr_of_mut!`
    // makes sub-object pointers without a `&mut` (other threads hold
    // `&Instance` meanwhile).
    let interface: *mut c_void = unsafe {
        if iid == IID_FUNKNOWN || iid == IID_IPLUGIN_BASE || iid == IID_ICOMPONENT {
            ptr::addr_of_mut!((*parent).component).cast()
        } else if iid == IID_IAUDIO_PROCESSOR {
            ptr::addr_of_mut!((*parent).processor).cast()
        } else if iid == IID_IEDIT_CONTROLLER {
            ptr::addr_of_mut!((*parent).controller).cast()
        } else if iid == IID_IPROCESS_CONTEXT_REQUIREMENTS {
            ptr::addr_of_mut!((*parent).pcr).cast()
        } else if iid == IID_IUNIT_INFO {
            ptr::addr_of_mut!((*parent).unit_info).cast()
        } else if iid == IID_ISTAVE_CONTROLS {
            ptr::addr_of_mut!((*parent).controls_iface).cast()
        } else if iid == IID_IMIDI_MAPPING && crate::wire_strings::plugin_is_instrument::<P>() {
            ptr::addr_of_mut!((*parent).midi_mapping).cast()
        } else if iid == IID_INOTE_EXPRESSION_CONTROLLER && !P::NOTE_EXPRESSIONS.is_empty() {
            ptr::addr_of_mut!((*parent).note_expression).cast()
        } else if iid == IID_INOTE_EXPRESSION_PHYSICAL_UI_MAPPING && !P::NOTE_EXPRESSIONS.is_empty()
        {
            ptr::addr_of_mut!((*parent).physical_ui).cast()
        } else {
            *obj = ptr::null_mut();
            return K_NO_INTERFACE;
        }
    };
    *obj = interface;
    // SAFETY: as above.
    unsafe { shared_add_ref::<P>(this) };
    K_RESULT_OK
}

pub(crate) unsafe extern "C" fn shared_add_ref<P: Vst3Export>(this: *mut FUnknown) -> u32 {
    // SAFETY: host contract (see `crate::host`).
    let inst = unsafe { parent_ref::<P>(this) };
    inst.ref_count
        .fetch_add(1, Ordering::SeqCst)
        .wrapping_add(1)
}

pub(crate) unsafe extern "C" fn shared_release<P: Vst3Export>(this: *mut FUnknown) -> u32 {
    // SAFETY: host contract (see `crate::host`).
    let parent = unsafe { parent_of::<P>(this) };
    // SAFETY: the host's reference keeps `parent` alive until this
    // decrement.
    let now = unsafe { (*parent).ref_count.fetch_sub(1, Ordering::SeqCst) }.wrapping_sub(1);
    if now == 0 {
        // SAFETY: the last reference is gone; the factory made `parent`
        // with `Box::into_raw`.
        let instance = unsafe { Box::from_raw(parent) };
        // A destructor that panics (logged by the hook) must not unwind
        // into the host.
        ffi_entry::<P, _>(|| (), || drop(instance));
    }
    now
}

// ===========================================================================
// ===========================================================================
// Vtable builders — these are const fns so the macro can put their results
// into per-type statics.
// ===========================================================================

pub const fn build_component_vtbl<P: Vst3Export>() -> IComponentVtbl {
    IComponentVtbl {
        query_interface: shared_query_interface::<P>,
        add_ref: shared_add_ref::<P>,
        release: shared_release::<P>,
        initialize: comp_initialize,
        terminate: comp_terminate,
        get_controller_class_id: comp_get_controller_class_id::<P>,
        set_io_mode: comp_set_io_mode,
        get_bus_count: buses::comp_get_bus_count::<P>,
        get_bus_info: buses::comp_get_bus_info::<P>,
        get_routing_info: buses::comp_get_routing_info,
        activate_bus: buses::comp_activate_bus,
        set_active: comp_set_active::<P>,
        set_state: comp_set_state::<P>,
        get_state: comp_get_state::<P>,
    }
}

pub const fn build_processor_vtbl<P: Vst3Export>() -> IAudioProcessorVtbl {
    IAudioProcessorVtbl {
        query_interface: shared_query_interface::<P>,
        add_ref: shared_add_ref::<P>,
        release: shared_release::<P>,
        set_bus_arrangements: buses::ap_set_bus_arrangements::<P>,
        get_bus_arrangement: buses::ap_get_bus_arrangement::<P>,
        can_process_sample_size: ap_can_process_sample_size,
        get_latency_samples: ap_get_latency_samples::<P>,
        setup_processing: ap_setup_processing::<P>,
        set_processing: ap_set_processing,
        process: ap_process::<P>,
        get_tail_samples: ap_get_tail_samples::<P>,
    }
}

pub const fn build_controller_vtbl<P: Vst3Export>() -> IEditControllerVtbl {
    IEditControllerVtbl {
        query_interface: shared_query_interface::<P>,
        add_ref: shared_add_ref::<P>,
        release: shared_release::<P>,
        initialize: ec_initialize,
        terminate: ec_terminate,
        set_component_state: ec_set_component_state::<P>,
        set_state: ec_set_state,
        get_state: ec_get_state,
        get_parameter_count: ec_get_parameter_count::<P>,
        get_parameter_info: ec_get_parameter_info::<P>,
        get_param_string_by_value: ec_get_param_string_by_value::<P>,
        get_param_value_by_string: ec_get_param_value_by_string::<P>,
        normalized_param_to_plain: ec_normalized_param_to_plain::<P>,
        plain_param_to_normalized: ec_plain_param_to_normalized::<P>,
        get_param_normalized: ec_get_param_normalized::<P>,
        set_param_normalized: ec_set_param_normalized::<P>,
        set_component_handler: ec_set_component_handler::<P>,
        create_view: ec_create_view::<P>,
    }
}

pub const fn build_midi_mapping_vtbl<P: Vst3Export>() -> IMidiMappingVtbl {
    IMidiMappingVtbl {
        query_interface: shared_query_interface::<P>,
        add_ref: shared_add_ref::<P>,
        release: shared_release::<P>,
        get_midi_controller_assignment: ec_get_midi_controller_assignment::<P>,
    }
}

pub const fn build_note_expression_vtbl<P: Vst3Export>() -> INoteExpressionControllerVtbl {
    INoteExpressionControllerVtbl {
        query_interface: shared_query_interface::<P>,
        add_ref: shared_add_ref::<P>,
        release: shared_release::<P>,
        get_note_expression_count: ec_get_note_expression_count::<P>,
        get_note_expression_info: ec_get_note_expression_info::<P>,
        get_note_expression_string_by_value: ec_get_note_expression_string_by_value::<P>,
        get_note_expression_value_by_string: ec_get_note_expression_value_by_string::<P>,
    }
}

pub const fn build_physical_ui_vtbl<P: Vst3Export>() -> INoteExpressionPhysicalUiMappingVtbl {
    INoteExpressionPhysicalUiMappingVtbl {
        query_interface: shared_query_interface::<P>,
        add_ref: shared_add_ref::<P>,
        release: shared_release::<P>,
        get_physical_ui_mapping: ec_get_physical_ui_mapping::<P>,
    }
}

// ===========================================================================
// Factory
// ===========================================================================
// Helpers
// ===========================================================================
