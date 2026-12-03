//! Buses: the input and output elements, the formats the host sets on
//! them, which of the plugin's [`Layout`](stave_core::Layout)s those
//! select, and `Initialize`/`Uninitialize`, which prepare the plugin for
//! them.
//!
//! The elements: input element 0 is the main input (absent when no
//! layout has one), then one per sidechain (`Layout::aux_in`, in order);
//! output element 0 is the main output, then one per aux output
//! (`Layout::aux_out`, in order). Every format is the canonical
//! one — 32-bit float, non-interleaved — at one sample rate for all;
//! channel counts are what the host negotiates, and `Initialize` refuses
//! counts no layout declares (`kAudioUnitErr_FormatNotSupported`).

use core::ffi::c_void;

use stave_core::runtime::{MAX_AUX_OUT_PORTS, MAX_AUX_PORTS};
use stave_core::Environment;

use super::*;

/// What a fresh instance runs at until the host says otherwise
/// (AudioToolbox's defaults).
pub(crate) const DEFAULT_RATE: f64 = 44_100.0;
pub(crate) const DEFAULT_MAX_FRAMES: u32 = 1156;
/// The most channels one element carries.
pub(crate) const MAX_CHANNELS: usize = 8;

/// A property listener the host registered.
#[derive(Copy, Clone)]
pub(crate) struct Listener {
    pub(crate) id: sys::AudioUnitPropertyID,
    pub(crate) proc_: sys::AudioUnitPropertyListenerProc,
    pub(crate) refcon: *mut c_void,
}

/// The host's configuration.
pub(crate) struct Props {
    pub(crate) sample_rate: f64,
    pub(crate) max_frames: u32,
    /// Channels of each input element.
    pub(crate) inputs: Vec<u32>,
    /// Channels of each output element.
    pub(crate) outputs: Vec<u32>,
    pub(crate) initialized: bool,
    pub(crate) listeners: Vec<Listener>,
    pub(crate) offline: u32,
}

impl Props {
    pub(crate) fn new<P: AuExport>() -> Self {
        let first = P::LAYOUTS[0];
        let mut inputs = Vec::new();
        if has_main_input::<P>() {
            inputs.push(first.input_channels().max(1) as u32);
        }
        for a in 0..aux_count::<P>() {
            inputs.push(first.aux_in.get(a).map_or(1, |x| x.channels.count()) as u32);
        }
        let mut outputs = vec![first.output_channels() as u32];
        for a in 0..aux_out_count::<P>() {
            outputs.push(first.aux_out.get(a).map_or(1, |x| x.channels.count()) as u32);
        }
        Props {
            sample_rate: DEFAULT_RATE,
            max_frames: DEFAULT_MAX_FRAMES,
            inputs,
            outputs,
            initialized: false,
            listeners: Vec::new(),
            offline: 0,
        }
    }
}

/// Where an input element's audio comes from.
#[derive(Copy, Clone)]
pub(crate) enum Source {
    None,
    Callback(sys::AURenderCallbackStruct),
    Connection(sys::AudioUnitConnection),
}

/// What the audio callback works with: the host's sources and
/// callbacks, and buffers sized at `Initialize` (no allocation while
/// processing).
pub(crate) struct Io {
    pub(crate) sources: Vec<Source>,
    pub(crate) host: Option<sys::HostCallbackInfo>,
    pub(crate) notifies: Vec<(sys::AURenderCallback, *mut c_void)>,
    /// Per input element, its channels' samples end to end.
    pub(crate) input: Vec<Vec<f32>>,
    /// Per output element, likewise: the main output's stands in for
    /// buffers a host leaves out; with aux outputs, every element's
    /// block is held here until the host pulls it.
    pub(crate) output: Vec<Vec<f32>>,
    /// Frames each channel of the buffers holds.
    pub(crate) frames: usize,
    /// The formats the buffers were made for.
    pub(crate) inputs: Vec<u32>,
    pub(crate) outputs: Vec<u32>,
    /// The index into `LAYOUTS` the formats selected.
    pub(crate) layout: usize,
    /// With aux outputs: the sample time of the block `output` holds
    /// (when the host gave one), and whether a pause muted it (a host
    /// pulls each output element in turn for one time stamp; the plugin
    /// runs once).
    pub(crate) held: Option<(Option<f64>, bool)>,
}

impl Io {
    pub(crate) fn new<P: AuExport>() -> Self {
        Io {
            sources: vec![Source::None; input_elements::<P>()],
            host: None,
            notifies: Vec::new(),
            input: Vec::new(),
            output: Vec::new(),
            frames: 0,
            inputs: Vec::new(),
            outputs: Vec::new(),
            layout: 0,
            held: None,
        }
    }

    fn allocate(&mut self, props: &Props, layout: usize) {
        let frames = props.max_frames as usize;
        self.input = props
            .inputs
            .iter()
            .map(|&c| vec![0.0; c as usize * frames])
            .collect();
        self.output = props
            .outputs
            .iter()
            .map(|&c| vec![0.0; c as usize * frames])
            .collect();
        self.frames = frames;
        self.inputs = props.inputs.clone();
        self.outputs = props.outputs.clone();
        self.layout = layout;
        self.held = None;
    }
}

/// Some layout has a main input.
pub(crate) fn has_main_input<P: AuExport>() -> bool {
    P::LAYOUTS.iter().any(|l| l.input.is_some())
}

/// The most sidechains any layout declares.
pub(crate) fn aux_count<P: AuExport>() -> usize {
    P::LAYOUTS
        .iter()
        .map(|l| l.aux_in.len())
        .max()
        .unwrap_or(0)
        .min(MAX_AUX_PORTS)
}

/// The most aux outputs any layout declares.
pub(crate) fn aux_out_count<P: AuExport>() -> usize {
    P::LAYOUTS
        .iter()
        .map(|l| l.aux_out.len())
        .max()
        .unwrap_or(0)
        .min(MAX_AUX_OUT_PORTS)
}

pub(crate) fn input_elements<P: AuExport>() -> usize {
    usize::from(has_main_input::<P>()) + aux_count::<P>()
}

/// The main output and one per aux output.
pub(crate) fn output_elements<P: AuExport>() -> usize {
    1 + aux_out_count::<P>()
}

/// The widest main input any layout declares (the bypass gate and the
/// scratch are sized for it).
pub(crate) fn max_in_channels<P: AuExport>() -> usize {
    P::LAYOUTS
        .iter()
        .map(|c| c.input_channels())
        .max()
        .unwrap_or(0)
}

/// `kAudioUnitProperty_SupportedNumChannels`: each layout's main
/// (input, output), once each, in preference order.
pub(crate) fn supported<P: AuExport>() -> Vec<sys::AUChannelInfo> {
    let mut out: Vec<sys::AUChannelInfo> = Vec::new();
    for l in P::LAYOUTS {
        let info = sys::AUChannelInfo {
            inChannels: l.input_channels() as i16,
            outChannels: l.output_channels() as i16,
        };
        if !out.contains(&info) {
            out.push(info);
        }
    }
    out
}

/// The first layout the formats match: main input and output, and each
/// sidechain and aux output the layout declares.
pub(crate) fn select<P: AuExport>(inputs: &[u32], outputs: &[u32]) -> Option<usize> {
    let main = usize::from(has_main_input::<P>());
    P::LAYOUTS.iter().position(|l| {
        let main_ok = main == 0 || inputs.first().copied() == Some(l.input_channels() as u32);
        let aux_ok = l
            .aux_in
            .iter()
            .take(MAX_AUX_PORTS)
            .enumerate()
            .all(|(a, x)| inputs.get(main + a).copied() == Some(x.channels.count() as u32));
        let aux_out_ok = l
            .aux_out
            .iter()
            .take(MAX_AUX_OUT_PORTS)
            .enumerate()
            .all(|(a, x)| outputs.get(1 + a).copied() == Some(x.channels.count() as u32));
        l.input.is_some() == (main == 1)
            && main_ok
            && aux_ok
            && aux_out_ok
            && outputs.first().copied() == Some(l.output_channels() as u32)
    })
}

/// Whether `channels` is a count element `element` of `scope` takes in
/// some layout.
pub(crate) fn channels_allowed<P: AuExport>(
    scope: sys::AudioUnitScope,
    element: u32,
    channels: u32,
) -> bool {
    let main = usize::from(has_main_input::<P>());
    P::LAYOUTS.iter().any(|l| match scope {
        sys::kAudioUnitScope_Output if element == 0 => l.output_channels() as u32 == channels,
        sys::kAudioUnitScope_Output => l
            .aux_out
            .get(element as usize - 1)
            .is_some_and(|x| x.channels.count() as u32 == channels),
        _ if (element as usize) < main => l.input_channels() as u32 == channels,
        _ => l
            .aux_in
            .get(element as usize - main)
            .is_some_and(|x| x.channels.count() as u32 == channels),
    })
}

/// The canonical format with `channels` at `rate`.
pub(crate) fn canonical(rate: f64, channels: u32) -> sys::AudioStreamBasicDescription {
    sys::AudioStreamBasicDescription {
        mSampleRate: rate,
        mFormatID: sys::kAudioFormatLinearPCM,
        mFormatFlags: sys::kAudioFormatFlagIsFloat
            | sys::kAudioFormatFlagIsPacked
            | sys::kAudioFormatFlagIsNonInterleaved,
        mBytesPerPacket: 4,
        mFramesPerPacket: 1,
        mBytesPerFrame: 4,
        mChannelsPerFrame: channels,
        mBitsPerChannel: 32,
        mReserved: 0,
    }
}

/// `f` is the canonical format (any rate, 1 to [`MAX_CHANNELS`]
/// channels); the packed flag is optional, as AudioToolbox treats it.
pub(crate) fn is_canonical(f: &sys::AudioStreamBasicDescription) -> bool {
    let flags = f.mFormatFlags & !sys::kAudioFormatFlagIsPacked;
    f.mFormatID == sys::kAudioFormatLinearPCM
        && flags == sys::kAudioFormatFlagIsFloat | sys::kAudioFormatFlagIsNonInterleaved
        && f.mBitsPerChannel == 32
        && f.mBytesPerFrame == 4
        && f.mBytesPerPacket == 4
        && f.mFramesPerPacket == 1
        && (1..=MAX_CHANNELS as u32).contains(&f.mChannelsPerFrame)
        && f.mSampleRate > 0.0
        && f.mSampleRate.is_finite()
}

/// Prepare the plugin for `props` (the layout they select, the rate,
/// the largest block) and size the buffers. [not audio]
pub(crate) fn prepare<P: AuExport>(inst: &Instance<P>, props: &mut Props) -> OSStatus {
    let Some(layout) = select::<P>(&props.inputs, &props.outputs) else {
        return sys::kAudioUnitErr_FormatNotSupported;
    };
    let Some(mut proc) = inst.plugin.claim() else {
        inst.report("Initialize", &CallError::ProcessorBusy);
        return sys::kAudioUnitErr_CannotDoInCurrentContext;
    };
    let rate = props.sample_rate as f32;
    let env = Environment::new(rate, props.max_frames as usize).with_layout(P::LAYOUTS[layout]);
    let latency = proc.prepare(&env, max_in_channels::<P>());
    inst.diagnostics
        .event(stave_core::telemetry::Event::Prepare {
            sample_rate: rate,
            max_block: props.max_frames,
        });
    inst.shared.set_sample_rate(rate);
    inst.shared.set_max_frames(props.max_frames);
    inst.shared.set_latency(latency);
    inst.tail.store(
        stave_core::runtime::tail_wire(proc.plugin.tail()),
        Ordering::Release,
    );
    drop(proc);
    lock(&inst.io).allocate(props, layout);
    props.initialized = true;
    inst.shared.set_activated(true);
    sys::noErr
}

/// # Safety
/// AudioToolbox's contract: `this` came from `factory`.
pub(crate) unsafe extern "C" fn initialize<P: AuExport>(this: *mut c_void) -> OSStatus {
    // SAFETY: this function's contract.
    let inst = unsafe { Instance::<P>::from_this(this) };
    let status = inst.guarded(
        "Initialize",
        || sys::kAudioUnitErr_FailedInitialization,
        || {
            let mut props = lock(&inst.props);
            if props.initialized {
                return sys::noErr;
            }
            prepare(inst, &mut props)
        },
    );
    if status == sys::noErr {
        inst.changed(
            sys::kAudioUnitProperty_Latency,
            sys::kAudioUnitScope_Global,
            0,
        );
        inst.changed(
            sys::kAudioUnitProperty_TailTime,
            sys::kAudioUnitScope_Global,
            0,
        );
    }
    status
}

/// # Safety
/// AudioToolbox's contract: `this` came from `factory`.
pub(crate) unsafe extern "C" fn uninitialize<P: AuExport>(this: *mut c_void) -> OSStatus {
    // SAFETY: this function's contract.
    let inst = unsafe { Instance::<P>::from_this(this) };
    inst.diagnostics.report_faults();
    inst.guarded(
        "Uninitialize",
        || sys::noErr,
        || {
            let mut props = lock(&inst.props);
            if !props.initialized {
                return sys::noErr;
            }
            match inst.plugin.claim() {
                Some(mut proc) => proc.release(),
                None => inst.report("Uninitialize", &CallError::ProcessorBusy),
            }
            inst.diagnostics
                .event(stave_core::telemetry::Event::Release);
            inst.shared.set_activated(false);
            props.initialized = false;
            sys::noErr
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use stave_core::{Aux, Block, Channels, Info, Layout, Telemetry};

    /// Two stereo pad outs beside the main output, or the main alone.
    struct Pads;
    impl stave_core::runtime::Erased for Pads {
        const INFO: Info = Info {
            id: "com.stave.test.au-pads",
            name: "Pads",
            vendor: "stave tests",
            ..Info::INSTRUMENT
        };
        const LAYOUTS: &'static [Layout] = &[
            Layout {
                aux_out: &[
                    Aux {
                        name: "Kick",
                        channels: Channels::Stereo,
                    },
                    Aux {
                        name: "Snare",
                        channels: Channels::Stereo,
                    },
                ],
                ..Layout::INSTRUMENT
            },
            Layout::INSTRUMENT,
        ];
        fn new(_: &Telemetry) -> Self {
            Pads
        }
        fn process(&mut self, _: &mut Block<'_>) {}
    }
    impl AuExport for Pads {}

    /// An output element per aux output after the main one; the formats
    /// select the layout whose every output they match.
    #[test]
    fn aux_outputs_are_output_elements_the_formats_select_on() {
        assert_eq!(output_elements::<Pads>(), 3);
        assert_eq!(Props::new::<Pads>().outputs, [2, 2, 2]);
        assert_eq!(select::<Pads>(&[], &[2, 2, 2]), Some(0));
        assert_eq!(select::<Pads>(&[], &[2, 1, 2]), Some(1), "the main alone");
        assert_eq!(select::<Pads>(&[], &[1, 2, 2]), None);
        let out = sys::kAudioUnitScope_Output;
        assert!(channels_allowed::<Pads>(out, 2, 2));
        assert!(!channels_allowed::<Pads>(out, 2, 1));
        assert!(!channels_allowed::<Pads>(out, 3, 2), "no third pad");
    }
}
