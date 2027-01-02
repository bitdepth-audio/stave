//! `process`: events in, audio through the plugin, gestures out.

use super::*;

pub(super) unsafe extern "C" fn plugin_process<P: ClapExport>(
    plugin: *const sys::ClapPlugin,
    process: *const sys::ClapProcess,
) -> sys::ClapProcessStatus {
    // SAFETY: host contract (see `host`): `plugin` came from
    // `create_plugin`, `process` is this call's.
    let (inst, process) = unsafe {
        (
            Instance::<P>::from_plugin_ptr(plugin),
            Process::new(process),
        )
    };
    let Some(process) = process else {
        inst.fault(ProcessFault::MissingProcessData, 1);
        return sys::CLAP_PROCESS_ERROR;
    };
    // The realtime guard: a panic here is recorded, and logged from
    // `on_main_thread`, which this asks the host for.
    let status = inst.guard.run_realtime(
        "process",
        || {
            process.silence_output();
            sys::CLAP_PROCESS_ERROR
        },
        || process_block(inst, &process),
    );
    if inst.guard.unreported() {
        if let Some(host) = inst.host {
            host.request_callback();
        }
    }
    status
}

fn process_block<P: ClapExport>(
    inst: &Instance<P>,
    process: &Process<'_>,
) -> sys::ClapProcessStatus {
    let frames = process.frames();

    // Serve the host-selected configuration.
    let cfg = inst.config.load(core::sync::atomic::Ordering::Acquire);
    let want = P::LAYOUTS[cfg.min(P::LAYOUTS.len() - 1)];

    // A plugin without inputs still gets a (zero-channel) input buffer.
    let input_ptrs = match want.input_channels() {
        0 => &[],
        _ => process.input(0).unwrap_or(&[]),
    };
    let Some(output_ptrs) = process.output() else {
        inst.fault(ProcessFault::MissingOutput, 1);
        return sys::CLAP_PROCESS_ERROR;
    };

    // Stack buffers: no heap traffic on the audio thread. Overflow is
    // dropped and counted.
    let mut events_buf: [Event; 256] = [Event {
        frame: 0,
        kind: EventKind::Note(NoteEvent {
            kind: NoteKind::Choke,
            key: -1,
            channel: -1,
            velocity: 0.0,
            note_id: -1,
            tuning: 0.0,
        }),
    }; 256];
    let mut param_buf = [stave_core::ParamChange {
        id: ParamId(0),
        frame: 0,
        value: 0.0,
        kind: stave_core::ParamChangeKind::Value,
    }; 256];
    let (mut param_count, mut params_dropped) = (0, 0);
    if let Some(events) = process.in_events() {
        (param_count, params_dropped) =
            apply_param_events(&events, inst.params.as_ref(), &mut param_buf);
        // In place: the standard stable sort may allocate.
        stave_core::runtime::sort_param_changes(&mut param_buf[..param_count]);
    }
    inst.fault(ProcessFault::ParamChangesDropped, params_dropped);

    // Robustness guards: zero-length succeeds silently;
    // beyond declared max_frames is refused (buffers are sized to the
    // host's own declaration).
    if frames == 0 {
        emit_gestures(&inst.gestures, process.out_events());
        return sys::CLAP_PROCESS_CONTINUE;
    }
    let max_frames = inst.shared.max_frames() as usize;
    if max_frames > 0 && frames > max_frames {
        inst.fault(ProcessFault::BlockTooLong, 1);
        return sys::CLAP_PROCESS_ERROR;
    }

    // FTZ/DAZ backstop for the whole block (manual flushes in
    // stave-dsp remain primary; see stave_core::runtime::ScopedFtz).
    let _ftz = stave_core::runtime::ScopedFtz::engage();

    // Exclusive processor access for the block. Held elsewhere — a
    // `state.save`/`load` on the main thread (legal while processing) or
    // an overlapping call (not) — the block is dropped, not raced:
    // silence, and the status an unprepared block gets while inactive.
    let Some(mut proc) = inst.plugin.claim_for_block() else {
        process.silence_output();
        if !inst.shared.activated() {
            inst.fault(ProcessFault::Unprepared, 1);
            return sys::CLAP_PROCESS_ERROR;
        }
        inst.fault(ProcessFault::ConcurrentProcess, 1);
        return sys::CLAP_PROCESS_CONTINUE;
    };

    // Notes and MIDI, through the instance's MIDI decoder (its state is
    // the processor's, so it is read only while the block holds it).
    let mut event_count = 0;
    if let Some(events) = process.in_events() {
        let mut out = EventWriter::new(&mut events_buf, P::NOTE_EXPRESSIONS);
        translate_input_events(&events, &mut proc.midi, &mut out);
        event_count = out.len();
        inst.fault(ProcessFault::EventsDropped, out.dropped);
        inst.fault(ProcessFault::UndeclaredExpression, out.undeclared);
        inst.fault(ProcessFault::UnplayableMidi, out.unplayable);
    }

    // Aux inputs: declared aux ports follow the main input in
    // declaration order. A missing port becomes a zero-channel buffer —
    // the `Aux` contract (plugin fully functional without).
    const MAX_AUX: usize = stave_core::runtime::MAX_AUX_PORTS;
    let n_aux = want.aux_in.len().min(MAX_AUX);
    let main_ports = usize::from(want.input_channels() > 0);
    let mut aux_ptrs: [&[*mut f32]; MAX_AUX] = [&[]; MAX_AUX];
    for (a, ptrs) in aux_ptrs.iter_mut().enumerate().take(n_aux) {
        *ptrs = process.input(main_ports + a).unwrap_or(&[]);
    }
    // Aux outputs follow the main output, declaration order, each cut to
    // its declared channels; a missing port is a zero-channel buffer
    // (what the plugin writes there is dropped).
    const MAX_AUX_OUT: usize = stave_core::runtime::MAX_AUX_OUT_PORTS;
    let n_aux_out = want.aux_out.len().min(MAX_AUX_OUT);
    let mut aux_out_ptrs: [&[*mut f32]; MAX_AUX_OUT] = [&[]; MAX_AUX_OUT];
    for ((a, ptrs), declared) in aux_out_ptrs.iter_mut().enumerate().zip(want.aux_out) {
        let list = process.aux_output(1 + a).unwrap_or(&[]);
        *ptrs = &list[..list.len().min(declared.channels.count())];
    }
    let aux_out_ptrs = &aux_out_ptrs[..n_aux_out];

    // Channel lists the buffers can take: in-place inputs staged through
    // preallocated scratch (the buffers' no-alias contract), null
    // channels replaced by zeroed scratch.
    // SAFETY: the host's channel pointers are valid for `frames` (clap.h).
    let Some(borrows) = (unsafe {
        proc.split_for_block(
            input_ptrs,
            output_ptrs,
            &aux_ptrs[..n_aux],
            aux_out_ptrs,
            frames,
        )
    }) else {
        // Not prepared (no activate): the plugin never runs unprepared.
        inst.fault(ProcessFault::Unprepared, 1);
        process.silence_output();
        return sys::CLAP_PROCESS_ERROR;
    };
    let (plugin, gate, rest, io) = (borrows.plugin, borrows.bypass, borrows.rest, borrows.io);
    if io.truncated {
        inst.fault(ProcessFault::BlockTruncated, 1);
    }
    let run = io.frames;

    // The bypass param from the table's cached index (no scan).
    let bypass = inst.bypass_id.and_then(|_| inst.params.bypass());
    let bypassed = bypass.is_some_and(|p| p.value() >= 0.5);
    if bypass.is_some() {
        // SAFETY: `split_for_block` lists are valid for `run` frames.
        unsafe { gate.feed(bypassed, io.input, run) };
    }

    // Skip the plugin when its output cannot be heard: fully bypassed
    // (the dry path is the output), or resting — a silent effect whose
    // output has died away (`stave_core::runtime::Rest`).
    // SAFETY: `split_for_block` lists are valid for `run` frames.
    let (input_peaks, silent) =
        unsafe { stave_core::runtime::input_peaks_and_silent(io.input, &io.aux_in[..n_aux], run) };
    // A param written outside the block (a face, a preset, a state
    // load) stirs it as a change in the block does; checked only while
    // the input is silent, the one case it could rest.
    let stirred = param_count > 0
        || event_count > 0
        || (silent && rest.params_moved(stave_core::runtime::fingerprint(inst.params.as_ref())));
    let skip = rest.skip(silent, stirred, plugin.tail()) | gate.settled(bypassed);

    // SAFETY: `split_for_block` lists have no nulls, are valid for `run`
    // frames, and staging removed any input/output aliasing.
    let (input, output) = unsafe {
        (
            InputBuffer::from_raw(io.input, run),
            OutputBuffer::from_raw(io.output, run),
        )
    };
    let mut aux_bufs = [const { InputBuffer::empty() }; MAX_AUX];
    for (aux, &ptrs) in aux_bufs.iter_mut().zip(&io.aux_in).take(n_aux) {
        // SAFETY: as above.
        *aux = unsafe { InputBuffer::from_raw(ptrs, run) };
    }
    let mut aux_out_bufs = [const { OutputBuffer::empty() }; MAX_AUX_OUT];
    for (aux, &ptrs) in aux_out_bufs.iter_mut().zip(&io.aux_out).take(n_aux_out) {
        // SAFETY: as above; aux outputs never alias each other or the
        // main output.
        *aux = unsafe { OutputBuffer::from_raw(ptrs, run) };
    }

    let transport = process.transport().map(|t| Transport {
        playing: t.flags & sys::CLAP_TRANSPORT_IS_PLAYING != 0,
        tempo_bpm: (t.flags & sys::CLAP_TRANSPORT_HAS_TEMPO != 0).then_some(t.tempo),
        ppq_position: (t.flags & sys::CLAP_TRANSPORT_HAS_BEATS_TIMELINE != 0)
            .then(|| t.song_pos_beats as f64 / sys::CLAP_SECTIME_UNIT),
        song_pos_seconds: (t.flags & sys::CLAP_TRANSPORT_HAS_SECONDS_TIMELINE != 0)
            .then(|| t.song_pos_seconds as f64 / sys::CLAP_SECTIME_UNIT),
    });

    let harmony = match inst
        .harmony_space
        .load(core::sync::atomic::Ordering::Relaxed)
    {
        u16::MAX => None,
        space => process.in_events().and_then(|e| e.harmony(space)),
    };

    let mut block = Block::new(inst.shared.sample_rate(), run, input, output)
        .with_aux_in(&aux_bufs[..n_aux])
        .with_aux_out(&mut aux_out_bufs[..n_aux_out])
        .with_transport(transport)
        .with_harmony(harmony)
        .with_params(stave_core::ParamBlock::with_dropped(
            &param_buf[..param_count],
            params_dropped,
        ))
        .with_events(&events_buf[..event_count]);

    let block_id = inst.telemetry.tick_block();
    // The plugin's own work, timed (Instant: no alloc, no lock).
    let started = std::time::Instant::now();
    if skip {
        // SAFETY: the output lists are writable for `run` frames.
        unsafe { stave_core::runtime::zero_tail(io.output, 0, run) };
    } else {
        plugin.process(&mut block);
    }
    let cpu =
        started.elapsed().as_secs_f64() / (frames as f64 / f64::from(inst.shared.sample_rate()));
    if bypass.is_some() {
        // SAFETY: the output channels are writable for `run` (clap.h).
        unsafe { gate.mix(bypassed, output_ptrs, aux_out_ptrs, run) };
    }
    // SAFETY: the host's output channels are writable for `frames`.
    unsafe { stave_core::runtime::zero_tail(output_ptrs, run, frames) };
    // SAFETY: the host's output channels are valid for `frames`.
    let output_peaks = unsafe { stave_core::runtime::peaks(output_ptrs, frames) };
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
    // Capture first, so the inspector sees what the plugin produced;
    // then a breakpoint's pause mutes what the host hears (the plugin
    // ran, so its state stays observable).
    publish_capture(&inst.telemetry, output_ptrs, frames, block_id);
    // SAFETY: the host's output channels are writable for `frames`
    // (clap.h); the plugin's borrows of them ended with `process`.
    let muted = unsafe {
        stave_core::runtime::mute_if_paused(&inst.telemetry, output_ptrs, aux_out_ptrs, frames)
    };
    process.mark_output_constant(muted || (skip && !bypassed));
    // Outbound: pending GUI gestures go to the host this block.
    emit_gestures(&inst.gestures, process.out_events());
    sys::CLAP_PROCESS_CONTINUE
}

/// The block's output as the telemetry's capture (for a face's scope),
/// unless the plugin writes its own.
fn publish_capture(telemetry: &Telemetry, output: &[*mut f32], frames: usize, block_id: u64) {
    if telemetry.plugin_owns_capture() {
        return;
    }
    let chans = output.len().min(stave_core::telemetry::CAPTURE_CHANNELS);
    let mut capture: [&[f32]; stave_core::telemetry::CAPTURE_CHANNELS] =
        [&[]; stave_core::telemetry::CAPTURE_CHANNELS];
    for (c, &ptr) in capture.iter_mut().zip(output).take(chans) {
        if !ptr.is_null() {
            // SAFETY: the host's output channels are valid for `frames`
            // (clap.h); the plugin's borrows of them ended with `process`.
            *c = unsafe { core::slice::from_raw_parts(ptr, frames) };
        }
    }
    if chans > 0 {
        telemetry.write_capture(&capture[..chans], block_id);
    }
}

/// Note and expression events into `out`, in the host's order: CLAP
/// notes and note expressions, and MIDI 1.0 and 2.0 (MPE included)
/// through the instance's decoder `midi`.
pub(super) fn translate_input_events(
    events: &InputEvents<'_>,
    midi: &mut Decoder,
    out: &mut EventWriter<'_>,
) {
    for event in events.iter() {
        match event {
            CoreEvent::Note(kind, note) => out.push(Event {
                frame: note.header.time as usize,
                kind: EventKind::Note(NoteEvent {
                    kind,
                    key: note.key,
                    channel: note.channel,
                    velocity: note.velocity,
                    note_id: note.note_id,
                    tuning: 0.0,
                }),
            }),
            CoreEvent::NoteExpression(x) => match note_expression_kind(x.expression_id) {
                Some(kind) => {
                    let note = NoteRef {
                        note_id: x.note_id,
                        channel: x.channel,
                        key: x.key,
                    };
                    out.push(Event::note_expression(
                        x.header.time as usize,
                        note,
                        kind,
                        x.value as f32,
                    ));
                }
                None => out.undeclared = out.undeclared.saturating_add(1),
            },
            CoreEvent::Midi(m) => out.midi1(midi, m.header.time as usize, m.data),
            CoreEvent::Midi2(m) => {
                let words = stave_core::ump::packet_words(m.data[0]).min(4);
                out.ump(midi, m.header.time as usize, &m.data[..words]);
            }
            CoreEvent::Param(..) => {}
        }
    }
}

/// A CLAP note expression id as stave's (the same seven: tuning is
/// Pitch, brightness Timbre).
pub(super) fn note_expression_kind(id: i32) -> Option<NoteExpressionKind> {
    Some(match id {
        sys::CLAP_NOTE_EXPRESSION_VOLUME => NoteExpressionKind::Volume,
        sys::CLAP_NOTE_EXPRESSION_PAN => NoteExpressionKind::Pan,
        sys::CLAP_NOTE_EXPRESSION_TUNING => NoteExpressionKind::Pitch,
        sys::CLAP_NOTE_EXPRESSION_VIBRATO => NoteExpressionKind::Vibrato,
        sys::CLAP_NOTE_EXPRESSION_EXPRESSION => NoteExpressionKind::Expression,
        sys::CLAP_NOTE_EXPRESSION_BRIGHTNESS => NoteExpressionKind::Timbre,
        sys::CLAP_NOTE_EXPRESSION_PRESSURE => NoteExpressionKind::Pressure,
        _ => return None,
    })
}
