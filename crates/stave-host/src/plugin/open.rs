//! The load sequence: module → factory → audio-module class →
//! component (+ controller) → setup → buses → activate. Every step is
//! traced, and every acquired object is a guard, so a failure at any
//! step unwinds whatever came before it.

use std::path::{Path, PathBuf};

use stave_vst3_sys::{
    IComponentVtbl, IEditControllerVtbl, ProcessSetup, Tuid, IID_IAUDIO_PROCESSOR, IID_ICOMPONENT,
    IID_IEDIT_CONTROLLER, K_RESULT_OK, PROCESS_MODE_REALTIME, SAMPLE_SIZE_32,
};

use super::ara::BindHook;
use super::com::connection::Connection;
use super::com::event_list::EventList;
use super::com::host_app::host_context;
use super::com::param_changes::ParamChanges;
use super::com::stream::StreamHandle;
use super::com::{Com, Initialized};
use super::controller::{Controller, Ownership};
use super::core::Vst3Core;
use super::factory::{choose_audio_module, Factory};
use super::loaded::{ControllerKind, HostStats, Io, LoadedPlugin, PluginInfo};
use super::module::{EntryPoints, Module};
use super::trace::LoadTrace;
use super::transport::Transport;
use super::HostError;
use crate::config::HostConfig;
use crate::instance::Layout;

impl LoadedPlugin {
    /// Load a `.vst3` bundle from disk.
    pub fn open(bundle: &Path, config: HostConfig) -> Result<Self, HostError> {
        Self::open_outputs(bundle, config, None, None)
    }

    /// Load a specific Audio Module class (by 16-byte VST3 class ID) from a `.vst3` bundle.
    pub fn open_class(bundle: &Path, config: HostConfig, cid: Tuid) -> Result<Self, HostError> {
        Self::open_outputs(bundle, config, None, Some(cid))
    }

    /// Open the first `buses` VST3 audio outputs as independent stereo pairs.
    pub fn open_stereo_outputs(
        bundle: &Path,
        config: HostConfig,
        buses: usize,
    ) -> Result<Self, HostError> {
        Self::open_outputs(bundle, config, Some(buses), None)
    }

    /// Open the first `buses` VST3 audio outputs for a specific class ID.
    pub fn open_class_stereo_outputs(
        bundle: &Path,
        config: HostConfig,
        buses: usize,
        cid: Tuid,
    ) -> Result<Self, HostError> {
        Self::open_outputs(bundle, config, Some(buses), Some(cid))
    }

    /// Open `bundle` (one class of it by `cid`, the first `buses` outputs
    /// as stereo pairs) offering the component to `bind` if it speaks
    /// ARA 2: the hook binds it to a document before it is activated.
    pub fn open_ara(
        bundle: &Path,
        config: HostConfig,
        buses: Option<usize>,
        cid: Option<Tuid>,
        bind: BindHook<'_>,
    ) -> Result<Self, HostError> {
        Self::open_with(bundle, config, buses, cid, Some(bind))
    }

    fn open_outputs(
        bundle: &Path,
        config: HostConfig,
        buses: Option<usize>,
        cid: Option<Tuid>,
    ) -> Result<Self, HostError> {
        Self::open_with(bundle, config, buses, cid, None)
    }

    fn open_with(
        bundle: &Path,
        config: HostConfig,
        buses: Option<usize>,
        cid: Option<Tuid>,
        bind: Option<BindHook<'_>>,
    ) -> Result<Self, HostError> {
        let mut trace = LoadTrace::new();
        let module = trace.step(
            "module",
            || Module::load(bundle),
            |_| bundle.display().to_string(),
        )?;
        build(
            module,
            Some(bundle.to_path_buf()),
            config,
            buses,
            cid,
            bind,
            trace,
        )
    }

    /// Host statically linked entry points (tests, embedders).
    pub fn from_entry_points(entry: EntryPoints, config: HostConfig) -> Result<Self, HostError> {
        let mut trace = LoadTrace::new();
        let module = trace.step(
            "module",
            || Module::from_entry_points(entry),
            |_| "static entry points".into(),
        )?;
        build(module, None, config, None, None, None, trace)
    }
}

fn build(
    module: Module,
    bundle: Option<PathBuf>,
    config: HostConfig,
    output_count: Option<usize>,
    class_cid: Option<Tuid>,
    bind: Option<BindHook<'_>>,
    mut trace: LoadTrace,
) -> Result<LoadedPlugin, HostError> {
    let factory = trace.step(
        "factory",
        || Factory::new(module.entry()),
        |_| String::new(),
    )?;
    let factory_vendor = factory.vendor();
    let classes = factory.classes();
    let class = trace.step(
        "class",
        || {
            let picked = match class_cid {
                Some(cid) => classes
                    .iter()
                    .find(|c| c.category == super::factory::AUDIO_MODULE_CLASS && c.cid == cid),
                None => choose_audio_module(&classes),
            };
            picked.cloned().ok_or_else(|| HostError::NoAudioModule {
                classes: classes
                    .iter()
                    .map(|c| format!("{} ({})", c.name, c.category))
                    .collect(),
            })
        },
        |c| format!("#{} \"{}\" of {}", c.index, c.name, classes.len()),
    )?;

    let component: Com<IComponentVtbl> = trace.step(
        "create component",
        || {
            // SAFETY: the vtable type matches the iid (here and in the
            // queries below).
            unsafe { factory.create(&class.cid, &IID_ICOMPONENT) }
                .map_err(HostError::call("createInstance"))
        },
        |_| String::new(),
    )?;
    let processor = trace.step(
        "audio processor",
        || {
            // SAFETY: as above.
            unsafe { component.query(&IID_IAUDIO_PROCESSOR) }.ok_or(HostError::call(
                "queryInterface(IAudioProcessor)",
            )(
                stave_vst3_sys::K_NO_INTERFACE,
            ))
        },
        |_| String::new(),
    )?;
    // SAFETY: as above.
    let single_object: Option<Com<IEditControllerVtbl>> =
        unsafe { component.query(&IID_IEDIT_CONTROLLER) };
    let component = trace.step(
        "initialize component",
        || {
            // SAFETY: IComponent's vtable starts with IPluginBase.
            unsafe { Initialized::new(component, host_context()) }
                .map_err(HostError::call("IComponent::initialize"))
        },
        |_| String::new(),
    )?;

    let buses = super::buses::activate(&component, &processor, output_count)?;
    let (inputs, outputs, event_inputs) = (buses.inputs, buses.output_channels, buses.event_inputs);
    trace.note(
        "buses",
        true,
        format!("audio {inputs} in / {outputs} out, events: {event_inputs}"),
    );

    trace.step(
        "setup processing",
        || setup(&processor, config),
        |_| {
            format!(
                "{} Hz, max block {}",
                config.sample_rate.hz(),
                config.max_block
            )
        },
    )?;

    // ARA binding: after setupProcessing (so the plug-in's analysis,
    // which may start at once, never overlaps it) and before setActive,
    // setState, the controller's component-state handshake (next), or an
    // editor (ARAVST3.h's call order).
    if let Some(hook) = bind {
        let offered = super::ara::offer(&component, hook)?;
        trace.note("ara", true, if offered { "bound" } else { "not offered" });
    }

    let (controller, connection) = match single_object {
        Some(c) => (Some(Controller::new(Ownership::Shared(c))), None),
        None => separate_controller(&factory, &component, &mut trace),
    };
    // A malformed IStaveControls payload fails the load, as CLAP's
    // extension does: the host never drops a broken declaration.
    if let Some(Err(e)) = controller.as_ref().map(|c| c.handle().controls()) {
        return Err(HostError::Controls(e.to_owned()));
    }
    let controller_kind = match &controller {
        None => ControllerKind::None,
        Some(c) if c.is_separate() => ControllerKind::Separate,
        Some(_) => ControllerKind::SingleObject,
    };

    let telemetry = module.entry().telemetry_for.map_or(std::ptr::null(), |f| {
        // SAFETY: stave's exported lookup takes any interface pointer
        // of a live instance; `component` is one.
        unsafe { f(component.as_ptr().cast()) }
    });
    // SAFETY: `abi_version` is the block's first field in every layout;
    // a block from another layout is not read past it.
    let telemetry = match unsafe { telemetry.as_ref() } {
        Some(t) if t.abi_version() != stave_telemetry::ABI_VERSION => {
            trace.note(
                "telemetry",
                false,
                format!(
                    "ABI {} (host speaks {})",
                    t.abi_version(),
                    stave_telemetry::ABI_VERSION
                ),
            );
            std::ptr::null()
        }
        _ => telemetry,
    };
    let param_count = controller.as_ref().map_or(0, |c| c.handle().params().len());
    let layout = Layout {
        inputs,
        outputs,
        sample_rate: config.sample_rate.hz(),
        max_block: config.max_block.get(),
    };
    let mut events = EventList::new();
    // SAFETY: the live edit controller, on the opening (main) thread.
    events.declare(controller.as_ref().map_or_else(Vec::new, |c| unsafe {
        super::com::event_list::declared_note_expressions(c.com())
    }));
    let points_per_param =
        (config.max_block.get() / 16 + 4).max(super::com::param_changes::MAX_POINTS);
    let mut plugin = LoadedPlugin {
        io: Io::new(&layout, buses.active_outputs),
        layout,
        info: PluginInfo {
            bundle,
            class,
            factory_vendor,
            controller: controller_kind,
            connected: connection.is_some(),
            event_inputs,
            stereo_output_buses: buses.stereo_outputs,
            stave_telemetry: !telemetry.is_null(),
            load: LoadTrace::default(),
        },
        events,
        changes: ParamChanges::with_point_capacity(param_count.max(16), points_per_param),
        transport: Transport::new(config.transport, config.sample_rate.hz()),
        chunk_events: Vec::with_capacity(super::com::event_list::CAPACITY),
        stats: HostStats::default(),
        telemetry,
        core: Vst3Core {
            active: false.into(),
            processing: false.into(),
            _connection: connection,
            controller,
            handler: None,
            processor,
            component,
            _factory: factory,
            _module: module,
        },
    };
    trace.step("activate", || plugin.activate(), |_| String::new())?;
    plugin.info.load = trace;
    Ok(plugin)
}

/// Split-architecture plugins: create the controller class the
/// component names, initialize it, wire the connection points, and hand
/// it the component's state. Failure is not fatal — the plugin still
/// processes, it just has no parameters.
fn separate_controller(
    factory: &Factory,
    component: &Initialized<IComponentVtbl>,
    trace: &mut LoadTrace,
) -> (Option<Controller>, Option<Connection>) {
    let mut cid: Tuid = [0; 16];
    // SAFETY: the object's own method, called on the live object `Com` holds.
    let r = unsafe { (component.vtbl().get_controller_class_id)(component.as_ptr(), &mut cid) };
    if r != K_RESULT_OK {
        trace.note("controller", true, "none (no controller class id)");
        return (None, None);
    }
    let created = trace.step(
        "create controller",
        || -> Result<_, HostError> {
            // SAFETY: the vtable type matches the iid.
            let com: Com<IEditControllerVtbl> =
                unsafe { factory.create(&cid, &IID_IEDIT_CONTROLLER) }
                    .map_err(HostError::call("createInstance(controller)"))?;
            // SAFETY: IEditController's vtable starts with IPluginBase.
            unsafe { Initialized::new(com, host_context()) }
                .map_err(HostError::call("IEditController::initialize"))
        },
        |_| "separate controller".into(),
    );
    let Ok(ctrl) = created else {
        return (None, None);
    };
    let connection = Connection::wire(component.com(), ctrl.com());
    trace.note(
        "connect",
        connection.is_some(),
        if connection.is_some() {
            "wired"
        } else {
            "not offered"
        },
    );

    // Component state → controller, so the controller's values reflect
    // the DSP's (the spec's setComponentState handshake).
    let mut s = StreamHandle::new(Vec::new());
    // SAFETY: the object's own method, called on the live object `Com` holds.
    let got = unsafe { (component.vtbl().get_state)(component.as_ptr(), s.as_funknown()) };
    let synced = got == K_RESULT_OK && !s.overflowed() && {
        s.rewind();
        // SAFETY: the object's own method, called on the live object `Com` holds.
        unsafe { (ctrl.vtbl().set_component_state)(ctrl.as_ptr(), s.as_funknown()) == K_RESULT_OK }
    };
    trace.note(
        "component state",
        synced,
        format!("{} bytes", s.bytes().len()),
    );
    (Some(Controller::new(Ownership::Separate(ctrl))), connection)
}

fn setup(
    processor: &Com<stave_vst3_sys::IAudioProcessorVtbl>,
    config: HostConfig,
) -> Result<(), HostError> {
    let mut setup = ProcessSetup {
        process_mode: PROCESS_MODE_REALTIME,
        symbolic_sample_size: SAMPLE_SIZE_32,
        max_samples_per_block: i32::try_from(config.max_block.get())
            .map_err(|_| HostError::BlockTooLarge(config.max_block.get()))?,
        sample_rate: config.sample_rate.hz(),
    };
    // SAFETY: the object's own method, called on the live object `Com` holds.
    match unsafe { (processor.vtbl().setup_processing)(processor.as_ptr(), &mut setup) } {
        K_RESULT_OK => Ok(()),
        r => Err(HostError::call("setupProcessing")(r)),
    }
}
