//! The audio callback (`AudioUnitRender`'s selector): notes in, input
//! pulled from the host, audio through the plugin, the host's notifications
//! around it; and the calls that feed it — MIDI, reset, notifications.
//!
//! As in the CLAP and VST3 wrappers: no allocation, locks only tried
//! (a block that finds the configuration held is dropped and counted),
//! the plugin claimed for the block, in-place and null buffers staged
//! through the runtime's scratch, the bypass gate, the I/O taps.

use core::ffi::c_void;
use core::ptr;

use stave_core::diagnostics::ProcessFault;
use stave_core::event::NoteKind;
use stave_core::runtime::{MidiQueue, MAX_AUX_OUT_PORTS, MAX_AUX_PORTS};
use stave_core::{
    Block, Event, EventKind, InputBuffer, NoteEvent, OutputBuffer, ParamChange, Transport,
};

use super::schedule::{CHANGE_CAP, NO_CHANGE};

use super::formats::{Source, MAX_CHANNELS};
use super::*;

/// Notes a block can carry; more are dropped and counted.
const NOTE_CAP: usize = 256;

const NO_EVENT: Event = Event {
    frame: 0,
    kind: EventKind::Note(NoteEvent {
        kind: NoteKind::Choke,
        key: -1,
        channel: -1,
        velocity: 0.0,
        note_id: -1,
        tuning: 0.0,
    }),
};

/// Notes and expression queued by `MusicDeviceMIDIEvent` for the next
/// block, MIDI (MPE included) read through the instance's decoder.
pub(crate) type Notes = MidiQueue<NOTE_CAP>;

/// # Safety
/// AudioToolbox's contract: `this` came from `factory`.
pub(crate) unsafe extern "C" fn midi_event<P: AuExport>(
    this: *mut c_void,
    status: u32,
    data1: u32,
    data2: u32,
    offset: u32,
) -> OSStatus {
    // SAFETY: this function's contract.
    let inst = unsafe { Instance::<P>::from_this(this) };
    // Notes, expression (control changes, pitch bend, pressure) and MPE,
    // at their offsets; anything else MIDI carries is not for a plugin.
    match inst.notes.try_lock() {
        Ok(mut notes) => notes.midi1(
            offset as usize,
            [status as u8, data1 as u8, data2 as u8],
            P::NOTE_EXPRESSIONS,
        ),
        Err(_) => inst.fault(ProcessFault::EventsDropped, 1),
    }
    sys::noErr
}

/// `MusicDeviceMIDIEventList`: Universal MIDI Packets (MIDI 1.0 in
/// packets, or MIDI 2.0), each packet at `offset` plus its timestamp,
/// through the same decoder as [`midi_event`].
///
/// # Safety
/// AudioToolbox's contract: `this` came from `factory`; `list` is null or
/// a live `MIDIEventList` of `numPackets` packets.
pub(crate) unsafe extern "C" fn midi_event_list<P: AuExport>(
    this: *mut c_void,
    offset: u32,
    list: *const sys::MIDIEventList,
) -> OSStatus {
    // SAFETY: this function's contract.
    let inst = unsafe { Instance::<P>::from_this(this) };
    if list.is_null() {
        return sys::kAudio_ParamError;
    }
    let Ok(mut notes) = inst.notes.try_lock() else {
        inst.fault(ProcessFault::EventsDropped, 1);
        return sys::noErr;
    };
    // SAFETY: the contract: a live list; packets are read through raw
    // pointers (the struct is packed and variable-length), each one's
    // words at a 4-byte-aligned offset inside it.
    unsafe {
        let count = ptr::addr_of!((*list).numPackets).read_unaligned();
        let mut packet = ptr::addr_of!((*list).packet).cast::<sys::MIDIEventPacket>();
        for _ in 0..count {
            let time = ptr::addr_of!((*packet).timeStamp).read_unaligned();
            let words = ptr::addr_of!((*packet).wordCount).read_unaligned() as usize;
            if words > 64 {
                // Not a packet CoreMIDI makes: the rest of the list
                // cannot be found.
                inst.fault(ProcessFault::UnplayableMidi, 1);
                return sys::kAudio_ParamError;
            }
            let first = ptr::addr_of!((*packet).words).cast::<u32>();
            let frame = (u64::from(offset) + time).min(u32::MAX as u64) as usize;
            notes.ump(
                frame,
                core::slice::from_raw_parts(first, words),
                P::NOTE_EXPRESSIONS,
            );
            packet = first.add(words).cast();
        }
    }
    sys::noErr
}

/// System exclusive is not a note: accepted and ignored.
///
/// # Safety
/// AudioToolbox's contract.
pub(crate) unsafe extern "C" fn sysex(_this: *mut c_void, _data: *const u8, _len: u32) -> OSStatus {
    sys::noErr
}

/// # Safety
/// AudioToolbox's contract: `this` came from `factory`.
pub(crate) unsafe extern "C" fn reset<P: AuExport>(
    this: *mut c_void,
    _scope: sys::AudioUnitScope,
    _element: sys::AudioUnitElement,
) -> OSStatus {
    // SAFETY: this function's contract.
    let inst = unsafe { Instance::<P>::from_this(this) };
    inst.guarded(
        "Reset",
        || sys::noErr,
        || {
            if let Ok(mut notes) = inst.notes.lock() {
                notes.reset();
            }
            if let Ok(mut schedule) = inst.schedule.lock() {
                schedule.clear();
            }
            if let Ok(mut io) = inst.io.lock() {
                io.held = None;
            }
            match inst.plugin.claim_for_block() {
                Some(mut proc) => proc.plugin.reset(),
                None => inst.report("Reset", &CallError::ProcessorBusy),
            }
            sys::noErr
        },
    )
}

/// # Safety
/// AudioToolbox's contract: `this` came from `factory`.
pub(crate) unsafe extern "C" fn add_notify<P: AuExport>(
    this: *mut c_void,
    proc_: Option<sys::AURenderCallback>,
    refcon: *mut c_void,
) -> OSStatus {
    // SAFETY: this function's contract.
    let inst = unsafe { Instance::<P>::from_this(this) };
    let Some(proc_) = proc_ else {
        return sys::kAudio_ParamError;
    };
    let mut io = lock(&inst.io);
    if !io
        .notifies
        .iter()
        .any(|&(p, r)| p as usize == proc_ as usize && r == refcon)
    {
        io.notifies.push((proc_, refcon));
    }
    sys::noErr
}

/// # Safety
/// AudioToolbox's contract: `this` came from `factory`.
pub(crate) unsafe extern "C" fn remove_notify<P: AuExport>(
    this: *mut c_void,
    proc_: Option<sys::AURenderCallback>,
    refcon: *mut c_void,
) -> OSStatus {
    // SAFETY: this function's contract.
    let inst = unsafe { Instance::<P>::from_this(this) };
    if let Some(proc_) = proc_ {
        lock(&inst.io)
            .notifies
            .retain(|&(p, r)| !(p as usize == proc_ as usize && r == refcon));
    }
    sys::noErr
}

impl<P: AuExport> Instance<P> {
    /// Realtime-safe: counted, reported from the next main-thread call.
    pub(crate) fn fault(&self, fault: ProcessFault, count: u32) {
        self.diagnostics.faults.record(fault, count);
    }
}

/// A buffer list with room for an element's channels (the C type's
/// layout, its one-element array spelled out).
#[repr(C)]
struct List {
    count: u32,
    buffers: [sys::AuBuffer; MAX_CHANNELS],
}

impl List {
    /// `channels` buffers of `frames` over `data` (one channel after
    /// another, each `stride` long).
    fn over(data: &mut [f32], channels: usize, stride: usize, frames: usize) -> Self {
        let mut list = List {
            count: channels as u32,
            buffers: [sys::AuBuffer {
                mNumberChannels: 1,
                mDataByteSize: 0,
                mData: ptr::null_mut(),
            }; MAX_CHANNELS],
        };
        for (c, b) in list.buffers.iter_mut().enumerate().take(channels) {
            b.mDataByteSize = (frames * 4) as u32;
            b.mData = data[c * stride..].as_mut_ptr().cast();
        }
        list
    }

    fn as_raw(&mut self) -> *mut sys::AudioBufferList {
        (self as *mut List).cast()
    }
}

/// Zero every buffer the host passed.
///
/// # Safety
/// `data` is a live buffer list whose non-null buffers are writable for
/// their stated size.
unsafe fn silence(data: *mut sys::AudioBufferList) {
    // SAFETY: the contract; the list holds `mNumberBuffers` buffers.
    unsafe {
        let n = (*data).mNumberBuffers as usize;
        let buffers = core::slice::from_raw_parts((*data).mBuffers.as_ptr(), n);
        for b in buffers.iter().filter(|b| !b.mData.is_null()) {
            ptr::write_bytes(b.mData.cast::<u8>(), 0, b.mDataByteSize as usize);
        }
    }
}

/// # Safety
/// AudioToolbox's contract: `this` came from `factory`; `time` and
/// `data` are this call's (the list's buffers writable for `frames`, or
/// null for the unit to supply).
pub(crate) unsafe extern "C" fn process<P: AuExport>(
    this: *mut c_void,
    flags: *mut u32,
    time: *const sys::AudioTimeStamp,
    bus: u32,
    frames: u32,
    data: *mut sys::AudioBufferList,
) -> OSStatus {
    // SAFETY: this function's contract.
    let inst = unsafe { Instance::<P>::from_this(this) };
    if data.is_null() || time.is_null() {
        return sys::kAudio_ParamError;
    }
    if bus as usize >= formats::output_elements::<P>() {
        return sys::kAudioUnitErr_InvalidElement;
    }
    let status = inst.guard.run_realtime(
        "Render",
        // SAFETY: the list is this call's (the contract).
        || unsafe {
            silence(data);
            sys::noErr
        },
        // SAFETY: as above.
        || unsafe { process_block(inst, flags, time, bus as usize, frames as usize, data) },
    );
    inst.last_error.store(status, Ordering::Relaxed);
    status
}

/// One pull of output element `bus`. With the main output alone, the
/// plugin writes the host's buffers. With aux outputs, a host pulls
/// every element in turn for one time stamp: the first pull runs the
/// block into the unit's own buffers, and each pull copies its element
/// out.
///
/// # Safety
/// As [`process()`].
unsafe fn process_block<P: AuExport>(
    inst: &Instance<P>,
    flags: *mut u32,
    time: *const sys::AudioTimeStamp,
    bus: usize,
    frames: usize,
    data: *mut sys::AudioBufferList,
) -> OSStatus {
    if !inst.shared.activated() {
        return sys::kAudioUnitErr_Uninitialized;
    }
    if frames > inst.shared.max_frames() as usize {
        return sys::kAudioUnitErr_TooManyFramesToProcess;
    }
    let Ok(mut io) = inst.io.try_lock() else {
        inst.fault(ProcessFault::ConcurrentProcess, 1);
        // SAFETY: the contract.
        unsafe { silence(data) };
        return sys::noErr;
    };
    // SAFETY: the list holds `mNumberBuffers` buffers (the contract).
    let host_buffers = unsafe {
        core::slice::from_raw_parts_mut(
            (*data).mBuffers.as_mut_ptr(),
            (*data).mNumberBuffers as usize,
        )
    };
    if io.outputs.get(bus).copied() != Some(host_buffers.len() as u32) {
        return sys::kAudio_ParamError;
    }
    let base_flags = if flags.is_null() {
        0
    } else {
        // SAFETY: non-null, this call's.
        unsafe { *flags }
    };
    let notify = |io: &formats::Io, phase: u32| {
        let mut f = base_flags | phase;
        for &(proc_, refcon) in &io.notifies {
            // SAFETY: a notification the host registered, called with this
            // call's own time stamp, element and buffer list.
            unsafe { proc_(refcon, &mut f, time, bus as u32, frames as u32, data) };
        }
    };
    notify(&io, sys::kAudioUnitRenderAction_PreRender);

    let stride = io.frames;
    let muted = if io.outputs.len() == 1 {
        // Output: the host's buffers, or ours where it passed none.
        let mut outputs = [ptr::null_mut::<f32>(); MAX_CHANNELS];
        for (c, b) in host_buffers.iter_mut().enumerate().take(MAX_CHANNELS) {
            if b.mData.is_null() {
                b.mData = io.output[0][c * stride..].as_mut_ptr().cast();
            }
            b.mDataByteSize = (frames * 4) as u32;
            outputs[c] = b.mData.cast();
        }
        let outputs = &outputs[..host_buffers.len().min(MAX_CHANNELS)];
        // SAFETY: the contract; `outputs` are writable for `frames`.
        match unsafe { pull_and_run(inst, &mut io, time, frames, outputs, &[]) } {
            Ok(muted) => muted,
            Err(status) => return status,
        }
    } else {
        // SAFETY: the contract.
        let stamp = unsafe {
            ((*time).mFlags & sys::kAudioTimeStampSampleTimeValid != 0)
                .then_some((*time).mSampleTime)
        };
        // A new time stamp runs the block; without one, a pull of the
        // main output does (and the aux pulls after it serve that block).
        let held = io.held.filter(|&(at, _)| match stamp {
            Some(now) => at == Some(now),
            None => bus != 0,
        });
        let muted = match held {
            Some((_, muted)) => muted,
            None => {
                // Every element's channels in the unit's own buffers.
                let mut lists = [[ptr::null_mut::<f32>(); MAX_CHANNELS]; 1 + MAX_AUX_OUT_PORTS];
                let elements = io.outputs.len().min(1 + MAX_AUX_OUT_PORTS);
                for (e, list) in lists.iter_mut().enumerate().take(elements) {
                    let channels = (io.outputs[e] as usize).min(MAX_CHANNELS);
                    let base = io.output[e].as_mut_ptr();
                    for (c, p) in list.iter_mut().enumerate().take(channels) {
                        // SAFETY: element `e`'s buffer holds `channels`
                        // channels of `stride` samples.
                        *p = unsafe { base.add(c * stride) };
                    }
                }
                let width = |e: usize| (io.outputs[e] as usize).min(MAX_CHANNELS);
                let mut aux_out: [&[*mut f32]; MAX_AUX_OUT_PORTS] = [&[]; MAX_AUX_OUT_PORTS];
                for (a, list) in aux_out.iter_mut().enumerate().take(elements - 1) {
                    *list = &lists[1 + a][..width(1 + a)];
                }
                let main = &lists[0][..width(0)];
                let aux_out = &aux_out[..elements - 1];
                // SAFETY: the contract; the lists are the unit's own
                // buffers, `stride >= frames` samples each.
                let muted =
                    match unsafe { pull_and_run(inst, &mut io, time, frames, main, aux_out) } {
                        Ok(muted) => muted,
                        Err(status) => return status,
                    };
                io.held = Some((stamp, muted));
                muted
            }
        };
        // This element, out of the unit's buffers.
        let ours = io.output[bus].as_mut_ptr();
        for (c, b) in host_buffers.iter_mut().enumerate().take(MAX_CHANNELS) {
            // SAFETY: element `bus`'s buffer holds a channel `c` of
            // `stride` samples.
            let src = unsafe { ours.add(c * stride) };
            if b.mData.is_null() {
                b.mData = src.cast();
            } else {
                // SAFETY: the host's buffer is writable for `frames`, and
                // ours is our own allocation (no overlap).
                unsafe { ptr::copy_nonoverlapping(src, b.mData.cast::<f32>(), frames) };
            }
            b.mDataByteSize = (frames * 4) as u32;
        }
        muted
    };
    if muted && !flags.is_null() {
        // SAFETY: non-null, this call's.
        unsafe { *flags |= sys::kAudioUnitRenderAction_OutputIsSilence };
    }
    notify(&io, sys::kAudioUnitRenderAction_PostRender);
    sys::noErr
}

/// Pull every input element from its source, into our buffers or the
/// provider's own, then run one block into `output` and `aux_out`;
/// returns whether a pause muted it, or the status of a pull that
/// failed.
///
/// # Safety
/// As [`process()`]; `output` and `aux_out` are writable for `frames`.
unsafe fn pull_and_run<P: AuExport>(
    inst: &Instance<P>,
    io: &mut formats::Io,
    time: *const sys::AudioTimeStamp,
    frames: usize,
    output: &[*mut f32],
    aux_out: &[&[*mut f32]],
) -> Result<bool, OSStatus> {
    let main = usize::from(formats::has_main_input::<P>());
    let stride = io.frames;
    let mut inputs = [[ptr::null_mut::<f32>(); MAX_CHANNELS]; 1 + MAX_AUX_PORTS];
    for e in 0..io.inputs.len().min(1 + MAX_AUX_PORTS) {
        let channels = io.inputs[e] as usize;
        let source = io.sources[e];
        let mut list = List::over(&mut io.input[e], channels, stride, frames);
        let mut f = 0u32;
        let status = match source {
            Source::None if e < main => sys::kAudioUnitErr_NoConnection,
            Source::None => {
                io.input[e].fill(0.0);
                sys::noErr
            }
            Source::Callback(cb) => match cb.inputProc {
                // SAFETY: the host's input callback, with a list of
                // `channels` buffers of `frames` it may fill or replace.
                Some(pull) => unsafe {
                    pull(
                        cb.inputProcRefCon,
                        &mut f,
                        time,
                        e as u32,
                        frames as u32,
                        list.as_raw(),
                    )
                },
                None => sys::kAudioUnitErr_NoConnection,
            },
            // SAFETY: the unit the host connected, asked for `frames`
            // into the same list.
            Source::Connection(c) => unsafe {
                sys::AudioUnitRender(
                    c.sourceAudioUnit,
                    &mut f,
                    time,
                    c.sourceOutputNumber,
                    frames as u32,
                    list.as_raw(),
                )
            },
        };
        if status != sys::noErr {
            return Err(status);
        }
        for (dst, b) in inputs[e].iter_mut().zip(&list.buffers).take(channels) {
            *dst = b.mData.cast();
        }
    }
    let main_in: &[*mut f32] = if main == 1 {
        &inputs[0][..io.inputs[0] as usize]
    } else {
        &[]
    };
    let aux_count = io.inputs.len().saturating_sub(main).min(MAX_AUX_PORTS);
    let mut aux: [&[*mut f32]; MAX_AUX_PORTS] = [&[]; MAX_AUX_PORTS];
    for (a, list) in aux.iter_mut().enumerate().take(aux_count) {
        *list = &inputs[main + a][..io.inputs[main + a] as usize];
    }

    let mut events = [NO_EVENT; NOTE_CAP];
    let count = take_notes(inst, &mut events, frames);
    let mut changes = [NO_CHANGE; CHANGE_CAP];
    let changed = take_changes(inst, &mut changes, frames);
    let transport = transport(io.host.as_ref(), inst.shared.sample_rate());
    let timeline = Timeline {
        events: &events[..count],
        changes: &changes[..changed],
        transport,
    };
    let buses = Buses {
        input: main_in,
        output,
        aux_in: &aux[..aux_count],
        aux_out,
    };
    Ok(run(inst, buses, frames, timeline))
}

/// The queued notes due in this block into `dst`, ordered by frame;
/// returns how many.
fn take_notes<P: AuExport>(inst: &Instance<P>, dst: &mut [Event], frames: usize) -> usize {
    let Ok(mut notes) = inst.notes.try_lock() else {
        return 0;
    };
    let n = notes.take(dst, frames);
    let counts = [
        (
            ProcessFault::EventsDropped,
            core::mem::take(&mut notes.dropped),
        ),
        (
            ProcessFault::UndeclaredExpression,
            core::mem::take(&mut notes.undeclared),
        ),
        (
            ProcessFault::UnplayableMidi,
            core::mem::take(&mut notes.unplayable),
        ),
    ];
    drop(notes);
    for (fault, count) in counts {
        inst.fault(fault, count);
    }
    n
}

/// The scheduled parameter events as this block's change points into
/// `dst` (see `schedule.rs`); returns how many.
fn take_changes<P: AuExport>(inst: &Instance<P>, dst: &mut [ParamChange], frames: usize) -> usize {
    let Ok(mut schedule) = inst.schedule.try_lock() else {
        return 0;
    };
    let (n, dropped) = schedule.drain(inst.params.as_ref(), frames, dst);
    drop(schedule);
    inst.fault(ProcessFault::ParamChangesDropped, dropped);
    n
}

/// The host's transport, through its callbacks.
fn transport(host: Option<&sys::HostCallbackInfo>, rate: f32) -> Option<Transport> {
    let host = host?;
    let (mut beat, mut tempo) = (0.0f64, 0.0f64);
    let tempo_ok = host
        .beatAndTempoProc
        // SAFETY: the host's callback with its own user data and two
        // f64 out-pointers.
        .is_some_and(|f| unsafe { f(host.hostUserData, &mut beat, &mut tempo) } == sys::noErr);
    let (mut playing, mut recording, mut changed, mut cycling) = (0u8, 0u8, 0u8, 0u8);
    let (mut sample, mut start, mut end) = (0.0f64, 0.0f64, 0.0f64);
    let status = match (host.transportStateProc2, host.transportStateProc) {
        // SAFETY: the host's callback with its user data and out-pointers
        // of the types it names.
        (Some(f), _) => Some(unsafe {
            f(
                host.hostUserData,
                &mut playing,
                &mut recording,
                &mut changed,
                &mut sample,
                &mut cycling,
                &mut start,
                &mut end,
            )
        }),
        // SAFETY: as above.
        (None, Some(f)) => Some(unsafe {
            f(
                host.hostUserData,
                &mut playing,
                &mut changed,
                &mut sample,
                &mut cycling,
                &mut start,
                &mut end,
            )
        }),
        (None, None) => None,
    };
    let state_ok = status == Some(sys::noErr);
    Some(Transport {
        playing: state_ok && playing != 0,
        tempo_bpm: (tempo_ok && tempo > 0.0).then_some(tempo),
        ppq_position: tempo_ok.then_some(beat),
        song_pos_seconds: (state_ok && rate > 0.0).then(|| sample / f64::from(rate)),
    })
}

/// What happens in a block besides its audio: notes and expression,
/// scheduled parameter changes, and the host's transport.
struct Timeline<'a> {
    events: &'a [Event],
    changes: &'a [ParamChange],
    transport: Option<Transport>,
}

/// A block's channel lists: the main input and output, the sidechains
/// and the aux outputs.
struct Buses<'a> {
    input: &'a [*mut f32],
    output: &'a [*mut f32],
    aux_in: &'a [&'a [*mut f32]],
    aux_out: &'a [&'a [*mut f32]],
}

/// One block through the plugin; returns whether the output is muted
/// (a breakpoint's pause).
fn run<P: AuExport>(
    inst: &Instance<P>,
    buses: Buses<'_>,
    frames: usize,
    timeline: Timeline<'_>,
) -> bool {
    let Buses {
        input,
        output,
        aux_in: aux,
        aux_out,
    } = buses;
    let Timeline {
        events,
        changes,
        transport,
    } = timeline;
    let _ftz = stave_core::runtime::ScopedFtz::engage();
    let Some(mut proc) = inst.plugin.claim_for_block() else {
        // SAFETY: the output channels are writable for `frames`.
        unsafe {
            stave_core::runtime::zero_tail(output, 0, frames);
            stave_core::runtime::silence_buses(aux_out, frames);
        }
        inst.fault(ProcessFault::ConcurrentProcess, 1);
        return false;
    };
    // SAFETY: every pointer is valid for `frames` (the host's, ours, or
    // the input provider's for this call).
    let Some(borrows) = (unsafe { proc.split_for_block(input, output, aux, aux_out, frames) })
    else {
        inst.fault(ProcessFault::Unprepared, 1);
        // SAFETY: as above.
        unsafe {
            stave_core::runtime::zero_tail(output, 0, frames);
            stave_core::runtime::silence_buses(aux_out, frames);
        }
        return false;
    };
    let (plugin, gate, rest, io) = (borrows.plugin, borrows.bypass, borrows.rest, borrows.io);
    if io.truncated {
        inst.fault(ProcessFault::BlockTruncated, 1);
    }
    let run = io.frames;
    // The host's bypass (an effect's BypassEffect) or the plugin's own
    // param, through the same click-free, latency-matched gate.
    let param_bypass = inst.bypass_id.and_then(|_| inst.params.bypass());
    let bypassed = inst.effect_bypass.load(Ordering::Relaxed)
        || param_bypass.is_some_and(|p| p.value() >= 0.5);
    let gated = param_bypass.is_some() || !input.is_empty();
    if gated {
        // SAFETY: `split_for_block` lists are valid for `run` frames.
        unsafe { gate.feed(bypassed, io.input, run) };
    }
    // Skip the plugin when its output cannot be heard: fully bypassed
    // (the dry path is the output), or resting — a silent effect whose
    // output has died away (`stave_core::runtime::Rest`). Parameter
    // writes reach an Audio Unit outside the block (`SetParameter`, a
    // face), so a moved table stirs it as events and scheduled changes do.
    // SAFETY: `split_for_block` lists are valid for `run` frames.
    let (input_peaks, silent) = unsafe {
        stave_core::runtime::input_peaks_and_silent(
            io.input,
            &io.aux_in[..aux.len().min(MAX_AUX_PORTS)],
            run,
        )
    };
    let stirred = !events.is_empty()
        || !changes.is_empty()
        || (silent && rest.params_moved(stave_core::runtime::fingerprint(inst.params.as_ref())));
    let skip = rest.skip(silent, stirred, plugin.tail()) | (gated && gate.settled(bypassed));
    // SAFETY: `split_for_block` lists have no nulls, are valid for `run`
    // frames, and staging removed any input/output aliasing.
    let (input_buf, output_buf) = unsafe {
        (
            InputBuffer::from_raw(io.input, run),
            OutputBuffer::from_raw(io.output, run),
        )
    };
    let mut aux_bufs = [const { InputBuffer::empty() }; MAX_AUX_PORTS];
    for (a, &ptrs) in aux_bufs.iter_mut().zip(&io.aux_in).take(aux.len()) {
        // SAFETY: as above.
        *a = unsafe { InputBuffer::from_raw(ptrs, run) };
    }
    let n_aux_out = aux_out.len().min(MAX_AUX_OUT_PORTS);
    let mut aux_out_bufs = [const { OutputBuffer::empty() }; MAX_AUX_OUT_PORTS];
    for (a, &ptrs) in aux_out_bufs.iter_mut().zip(&io.aux_out).take(n_aux_out) {
        // SAFETY: as above; aux outputs never alias each other or the
        // main output.
        *a = unsafe { OutputBuffer::from_raw(ptrs, run) };
    }
    let mut block = Block::new(inst.shared.sample_rate(), run, input_buf, output_buf)
        .with_aux_in(&aux_bufs[..aux.len()])
        .with_aux_out(&mut aux_out_bufs[..n_aux_out])
        .with_transport(transport)
        .with_params(stave_core::ParamBlock::new(changes))
        .with_events(events);
    let block_id = inst.telemetry.tick_block();
    let started = std::time::Instant::now();
    if skip {
        // SAFETY: the output lists are writable for `run` frames.
        unsafe { stave_core::runtime::zero_tail(io.output, 0, run) };
    } else {
        plugin.process(&mut block);
    }
    let cpu =
        started.elapsed().as_secs_f64() / (frames as f64 / f64::from(inst.shared.sample_rate()));
    if gated {
        // SAFETY: the output channels are writable for `run`.
        unsafe { gate.mix(bypassed, output, aux_out, run) };
    }
    // SAFETY: the output channels are writable for `frames`.
    unsafe { stave_core::runtime::zero_tail(output, run, frames) };
    // SAFETY: the output channels are valid for `frames`.
    let output_peaks = unsafe { stave_core::runtime::peaks(output, frames) };
    if !skip {
        rest.ran(
            silent,
            run,
            output_peaks[0],
            plugin.tail(),
            inst.shared.latency(),
        );
    }
    drop(proc);
    inst.taps.publish_peaks(input_peaks, output_peaks);
    inst.taps.cpu.set(cpu);
    publish_capture(&inst.telemetry, output, frames, block_id);
    // SAFETY: the output channels are writable for `frames`; the
    // plugin's borrows of them ended with `process`.
    unsafe { stave_core::runtime::mute_if_paused(&inst.telemetry, output, aux_out, frames) }
}

/// The block's output as the telemetry's capture (for a face's scope),
/// unless the plugin writes its own.
fn publish_capture(telemetry: &Telemetry, output: &[*mut f32], frames: usize, block_id: u64) {
    use stave_core::telemetry::CAPTURE_CHANNELS;
    if telemetry.plugin_owns_capture() {
        return;
    }
    let chans = output.len().min(CAPTURE_CHANNELS);
    let mut capture: [&[f32]; CAPTURE_CHANNELS] = [&[]; CAPTURE_CHANNELS];
    for (c, &p) in capture.iter_mut().zip(output).take(chans) {
        if !p.is_null() {
            // SAFETY: the output channels are valid for `frames`; the
            // plugin's borrows of them have ended.
            *c = unsafe { core::slice::from_raw_parts(p, frames) };
        }
    }
    if chans > 0 {
        telemetry.write_capture(&capture[..chans], block_id);
    }
}
