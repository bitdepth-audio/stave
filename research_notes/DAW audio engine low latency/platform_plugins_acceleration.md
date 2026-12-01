# Platform, plugin-API and hardware-acceleration facts for a low-latency Rust DAW engine (macOS / Apple Silicon first)

Research date: 2026-11-29. Some primary sources (Apple mailing-list posts from 2004–2013, GPU Audio press from 2022–2024) are old and are flagged where used. Items marked "training knowledge" were not re-verified with a fetched source this session; treat them as leads to confirm.

## 1. macOS realtime audio threading (Audio Workgroups, Mach time-constraint, P/E cores, HAL I/O cycle)

### Takeaway
On Apple Silicon a host must do two things. It must give its realtime worker threads a Mach time-constraint policy, and it must **join them to the device's `os_workgroup`** (or to its own `AudioWorkIntervalCreate` workgroup for asynchronous threads). Without the workgroup join, the scheduler does not know those threads serve the I/O deadline, and they can be under-clocked or placed on E-cores, which causes overloads. Core placement is load-dependent and is not guaranteed even with workgroups.

### Cited Findings
**Audio Workgroups (WWDC20 "Meet Audio Workgroups", session 10224)**
- The device's workgroup (`os_workgroup`) comes from the HAL API on macOS, or from the I/O audio unit (AUHAL / AURemoteIO) via properties. Each realtime worker calls `os_workgroup_join` **once** and `os_workgroup_leave` before it exits. — [WWDC20 10224](https://developer.apple.com/videos/play/wwdc2020/10224/)
- For threads that are asynchronous to the device I/O thread (with different deadlines), create an app-owned workgroup with `AudioWorkIntervalCreate`. Join its threads, then on the master thread call `os_workgroup_interval_start(wg, start, deadline)` at the start of each cycle and `os_workgroup_interval_finish` at the end. Deadlines are in `mach_absolute_time` units: convert with `mach_timebase_info`, never assume nanoseconds. The deadline must be later than the start time. — [WWDC20 10224](https://developer.apple.com/videos/play/wwdc2020/10224/)
- `os_workgroup_max_parallel_threads` recommends a worker count, but it can be queried only once the workgroup is known. Apple's suggested pattern is to create as many threads as there are cores at init, then use only the recommended count at render time. — [WWDC20 10224](https://developer.apple.com/videos/play/wwdc2020/10224/)
- Inside an Audio Unit, the system (not the host) calls the `AURenderContextObserver` block before each render. The block carries the current `os_workgroup`, and the workgroup **may change between render calls**, so the AU must re-join when it changes. — [WWDC20 10224](https://developer.apple.com/videos/play/wwdc2020/10224/)
- Threads that are not joined are "unknown to the scheduler", and this can cause overloads (audible glitches). Apple's guidance is not to create your own realtime threads unless measurement shows you need them. — [WWDC20 10224](https://developer.apple.com/videos/play/wwdc2020/10224/)
- Apple documents a "Workgroup management" page in AudioToolbox, and an `osWorkgroup` property on `AUAudioUnit`. — [Apple docs: workgroup management](https://developer.apple.com/documentation/audiotoolbox/workgroup-management.md); [AUAudioUnit.osWorkgroup](https://developer.apple.com/documentation/audiotoolbox/auaudiounit/osworkgroup.md)
- A common failure mode is `os_workgroup_join` returning `EINVAL`. Developers on the Core Audio list reported that the join only worked once the thread waited for a signal from the I/O thread, meaning the device had to be running. — [Apple forums 697874](https://developer.apple.com/forums/thread/697874); [coreaudio-api 2021/Jun](https://lists.apple.com/archives/coreaudio-api/2021/Jun/msg00003.html); [JUCE forum EINVAL thread](https://forum.juce.com/t/os-workgroup-join-consistently-returns-einval-cant-join-audio-workgroup/54240/17)
- On iOS, an `os_workgroup` read from `kAudioOutputUnitProperty_OSWorkgroup` appeared invalid in one report. — [Apple forums 735944](https://developer.apple.com/forums/thread/735944)

**P-cores vs E-cores**
- A developer used System Trace to observe that time-constraint worker threads joined to workgroups ran on **P-cores at buffers ≤256 frames @48 kHz but on E-cores at ≥512 frames**. A community reply (not Apple) said the scheduler promotes to P-cores only when the load warrants it. — [Apple forums 726096](https://developer.apple.com/forums/thread/726096)
- `kAudioDevicePropertyIOCycleUsage` is hard to reason about on asymmetric cores (open developer question). — [Apple forums 651617](https://developer.apple.com/forums/thread/651617)

**Mach time-constraint policy (what common code does)**
- Mozilla's `audio_thread_priority` crate (v0.35.x, `rt_mach.rs`) computes `cb_duration = buffer_frames / sr * 1000` ms. It sets **period = cb_duration, computation = cb_duration/2, constraint = cb_duration**, with `preemptible = 1`, and clamps computation to a 50 ms maximum (`MAX_RT_QUANTUM`, citing the XNU thread_policy_set limit). It falls back to `sr/20` frames if 0 is passed. — [audio_thread_priority rt_mach.rs 0.35.1](https://docs.rs/crate/audio_thread_priority/0.35.1/source/src/rt_mach.rs); [0.35.0 source](https://docs.rs/crate/audio_thread_priority/0.35.0/source/src/rt_mach.rs)

**HAL I/O cycle, latency, safety offset (old sources, 2004–2013)**
- An Apple engineer (2009) gave this output timing formula, with all terms in frames at the nominal rate: `scheduled IOProc time + safety offset + buffer frame size + device latency = DAC output time`. — [coreaudio-api 2009/Jul](https://lists.apple.com/archives/coreaudio-api/2009/Jul/msg00135.html); [2010 latency thread](https://lists.apple.com/archives/coreaudio-api/2010/Jan/msg00046.html)
- Per an Apple engineer, the safety offset is not scheduling slack for the IO thread. It guards against the HAL's clock estimate drifting from the hardware's true rate. — [coreaudio-api 2004/Oct "Safety Offset"](https://lists.apple.com/archives/coreaudio-api/2004/Oct/msg00166.html)
- Conflict: a 2013 developer found that adding the safety offset overstated measured delay through AUHAL, and said the advice applies to direct HAL code. — [coreaudio-api 2013/May](https://lists.apple.com/archives/coreaudio-api/2013/May/msg00040.html)

### Inferences
- Engine design: open the device via the HAL (an IOProc via `AudioDeviceCreateIOProcID`) rather than through a cross-platform wrapper. Read `kAudioDevicePropertyIOThreadOSWorkgroup` after start. Have every graph worker join it once the I/O thread has signalled that it is running. Size the pool by `os_workgroup_max_parallel_threads`, not by `num_cpus`.
- Any non-I/O-synchronous realtime thread (a disk prefetcher with deadlines, or an anticipative pre-render thread) should get its own `AudioWorkIntervalCreate` workgroup with explicit start and deadline calls each cycle.
- Expect E-core placement and low clocks at large buffers or light load. That is acceptable at large buffers. At 32–64 frames the workgroup plus a correct deadline is what moves threads to P-cores.
- For latency reporting to the user, and for record-offset compensation, compute input latency and output latency per stream: device latency + stream latency + safety offset + buffer. Then validate with a loopback measurement, because the sources disagree about the safety offset.

### Gaps
- I did not fetch an Apple doc page that names `kAudioDevicePropertyIOThreadOSWorkgroup` (the WWDC transcript does not name it). Its existence comes from the forum and mailing-list titles above and from training knowledge.
- Apple publishes no official numbers for P/E-core placement thresholds or for how "computation" in the time-constraint policy maps to core selection.
- Training knowledge, unverified here: Apple's HAL uses a timer-driven I/O cycle rather than per-buffer interrupts, and supports `kAudioDevicePropertyBufferFrameSize` / `BufferFrameSizeRange` and `kAudioDevicePropertyIOCycleUsage` for late wake-ups. Dropouts from other processes come from thread migration, priority inversion through shared locks, and `IOCycleUsage` < 1. Confirm all of this against current AudioHardware.h.
- Windows and Linux equivalents (training knowledge, brief): MMCSS (`AvSetMmThreadCharacteristics("Pro Audio")`) plus ASIO or WASAPI exclusive mode on Windows. JACK or PipeWire (a quantum-driven graph) with SCHED_FIFO/rtkit on Linux. `audio_thread_priority` covers all three for thread priority. — [audio_thread_priority crate](https://docs.rs/crate/audio_thread_priority/latest/source)

## 2. Plugin-API threading contracts (CLAP, VST3, AUv2/AUv3), out-of-process costs, latency and tail reporting

### Takeaway
CLAP is the only format with a host-provided parallelism hook (`clap.thread-pool`), and it defines the "audio-thread" as a role, not a fixed OS thread. That lets a host schedule `process()` on any worker in its pool. VST3 splits work between the UI thread and the processing thread (`process`/`setProcessing`). AUv3 is out-of-process by default and in-process only as an opt-in on macOS. Sandboxing every plugin is incompatible with large sessions at 64-frame buffers.

### Cited Findings
**CLAP**
- `clap_host_thread_pool.request_exec(host, num_tasks)` is `[audio-thread]`. It schedules `num_tasks` jobs on the host pool and **blocks until all tasks are processed**. It must not be called concurrently or from inside the pool, it may only be used during `process()`, and the host should reject calls made outside `process`. It returns false if the host rejected the request. The plugin implements `clap_plugin_thread_pool.exec(plugin, task_index)`, which pool threads call. — [clap ext/thread-pool.h](https://github.com/free-audio/clap/blob/main/include/clap/ext/thread-pool.h)
- The CLAP header warns that the thread pool "may break hard real-time rules due to the thread synchronization involved". Plugins must fall back to single-threaded processing if the call is missing or returns false. — [clap ext/thread-pool.h](https://github.com/free-audio/clap/blob/main/include/clap/ext/thread-pool.h)
- Threading model: the main-thread is the same OS thread for the plugin's lifetime and, on macOS and Windows, must be the GUI/timer thread. The audio-thread "is symbolic". A host "may opt to have a thread pool and the plugin.process() call may be scheduled on different OS threads over time", but it must guarantee one instance is never on two audio threads at once. `[audio-thread]` functions are not concurrent with each other. — [clap ext/thread-check.h](https://github.com/free-audio/clap/blob/main/include/clap/ext/thread-check.h)
- `clap_host_thread_check` provides `is_main_thread()` and `is_audio_thread()` (both thread-safe). The host must answer these correctly for every pool worker. — [clap ext/thread-check.h](https://github.com/free-audio/clap/blob/main/include/clap/ext/thread-check.h)
- Hosts that provide `[audio-thread]` functions must implement them to realtime standards, or must not process plugins that advertise a hard realtime requirement (this ties in with the render extension). — [clap ext/thread-check.h](https://github.com/free-audio/clap/blob/main/include/clap/ext/thread-check.h)

**VST3**
- `IAudioProcessor::process` and `setProcessing` may be called on the audio (processing) thread and must avoid allocation. **All other plugin functions, and all initialization and teardown, are called on the UI thread.** The plugin calls all host functions on the UI thread. `IComponentHandler::beginEdit`/`performEdit`/`endEdit` must be called in order and from the UI thread. — [VST3 Developer Portal, API docs](https://steinbergmedia.github.io/vst3_dev_portal/pages/Technical+Documentation/API+Documentation/Index.html)
- Parameter changes reach the processor inside `process()` through `IParameterChanges` / `IParamValueQueue` (sample-offset queues). Processor→controller messages must not be sent during `process`. Bus and arrangement configuration is only allowed while the processor is inactive. — [VST3 Developer Portal, API docs](https://steinbergmedia.github.io/vst3_dev_portal/pages/Technical+Documentation/API+Documentation/Index.html)

**AUv2 / AUv3**
- AUv2 loads in the host process. **AUv3 loads out-of-process by default.** On macOS only, a host can request `loadInProcess` (if the AU supports it) and check `isLoadedInProcess`. — [Apple: Migrating your AU host to the AUv3 API](https://developer.apple.com/documentation/audiotoolbox/migrating-your-audio-unit-host-to-the-auv3-api.md)
- Multiple instances of the same AUv3 extension share **one** extension process, and there is no supported way to force one process per instance. — [Apple forums 65909](https://developer.apple.com/forums/thread/65909)
- Reports say Logic Pro loads AUv3 only out-of-process, and that the render-context observer was never called for an out-of-process AUv3 (which matters for workgroup joining). — [Apple forums 726199](https://developer.apple.com/forums/thread/726199); [Apple forums audiounit tag](https://developer.apple.com/forums/tags/audiounit)
- With an out-of-process AU, a render that misses its time budget shows up as a failed render (the out-of-process render is "managed by macOS"). — [coreaudio-api 2021/Jun msg00009](https://lists.apple.com/archives/coreaudio-api/2021/Jun/msg00009.html)

**Out-of-process and sandboxed hosting costs**
- Ardour's analysis: each sandboxed dispatch costs at least 2 context switches. The fixed cost is about 3 µs, but the real audio-workload cost is 10–300 µs (30 µs assumed average) once cache and TLB effects are included. For 128 tracks and 384 plugins, that is 256–768 switches per buffer, or about 7.7–23 ms of overhead, against a 1.3 ms budget at 64 frames and 48 kHz. Their conclusion is that sandboxing is only workable at roughly 700–2000-frame buffers. — [Ardour: Why no plugin crash protection](https://ardour.org/plugins-in-process.html)
- Bitwig hosting modes: Within Bitwig, Together (one shared sandbox, the default), By Manufacturer, By Plug-in, and Individually. — [Bitwig user guide: plug-in handling](https://bitwig.com/userguide/latest/vst_plug-in_handling_and_options); [MusicRadar on Bitwig 2.5](https://musicradar.com/news/with-bitwig-studio-25-plugins-will-no-longer-crash-your-entire-projects)
- Anecdotal user reports: no latency change between Bitwig modes at the same buffer size. Linux users reported xruns with "Individually" that went away with "Within Bitwig". Bitwig publishes no per-mode cost figures. — [Steinberg forum sandboxing thread](https://forums.steinberg.net/t/solution-to-crashes-by-plugins-sandboxing-crash-protection/786463?page=3); [KVR xruns thread](https://www.kvraudio.com/forum/viewtopic.php?p=8264088)

### Inferences
- The Ardour numbers assume one round trip per plugin. Bitwig's "Together" mode batches all plugins in one sandbox, which plausibly explains why users see little cost. A Rust engine that wants crash isolation should batch whole subgraphs per sandbox process and keep the worker threads in that process in the same workgroup. It should use shared memory for buffers and a futex/semaphore (or a spin-then-wait) for the handoff.
- A CLAP host with a work-stealing graph scheduler can run any CLAP `process()` on any worker and implement `request_exec` by pushing tasks onto the same pool. The calling worker must participate in the work to avoid deadlock, because the call blocks.
- For VST3 the host must marshal `IComponentHandler` callbacks to the main thread, and it must translate automation into `IParameterChanges` sample-offset queues per block.

### Gaps
- No fetched source gave measured per-buffer IPC latency for shared-memory and semaphore handoff on Apple Silicon (for example a Mach semaphore round trip). Training knowledge puts a cross-process wake-up in the low tens of µs, but this is unverified. Measure it.
- Latency and tail reporting, from training knowledge and not fetched this session:
  - CLAP: `clap.latency` (`get()`, host `changed()` callable only while deactivated) and `clap.tail` (`get()`, with `UINT32_MAX` meaning infinite).
  - VST3: `IAudioProcessor::getLatencySamples()` / `getTailSamples()` (`kInfiniteTail`), and `IComponentHandler::restartComponent(kLatencyChanged)`.
  - AU: `kAudioUnitProperty_Latency` / `kAudioUnitProperty_TailTime` (seconds) on AUv2, and `AUAudioUnit.latency` / `tailTime` (KVO) on AUv3.
  - Confirm each against the headers: [CLAP ext dir](https://github.com/free-audio/clap/tree/main/include/clap/ext); [VST3 call sequence](https://steinbergmedia.github.io/vst3_dev_portal/pages/Technical+Documentation/Workflow+Diagrams/Audio+Processor+Call+Sequence.html).
- The specific threads that other DAWs (Cubase, Reaper) use to run many VST3s in parallel are not documented publicly in anything I fetched. The JUCE forum discusses it: [JUCE forum: how DAWs thread many synth instances](https://forum.juce.com/t/how-do-daws-like-cubase-handle-threading-when-there-are-numerous-instances-of-a-synth/62758).

## 3. Hardware acceleration: SIMD, GPU, DSP offload

### Takeaway
At 64–128 frames, CPU SIMD (NEON) is the main lever. GPU dispatch on Apple Silicon costs about 0.13–0.17 ms per empty kernel (median to p95), and Anukari got Metal scheduling and wait overhead under 50 µs only with Apple's help. GPU offload is feasible for heavy, parallel workloads (modal synthesis, big convolutions, physics) at small buffers on unified memory, but jitter and GPU clock states are the risks. Dedicated DSP (Pro Tools HDX) buys determinism at the cost of hard voice and track caps.

### Cited Findings
**Rust SIMD**
- `std::simd` (portable_simd, tracking issue #86656) is still **nightly-only**. Open items include mask semantics. A DEV.to post claiming stabilization in Rust 1.89 contradicts the official docs and is unreliable. — [std::simd docs](https://doc.rust-lang.org/std/simd/index.html); [tracking issue #86656](https://github.com/rust-lang/rust/issues/86656); contradicted by [DEV.to post](https://dev.to/johalputt/deep-dive-rust-189s-new-simd-support-for-high-performance-computing-4aff)
- Stable alternatives exist, for example the `rten-simd` crate. The `wide` crate (fixed-width types with NEON/SSE backends) and `pulp` (runtime-dispatched SIMD) are well known (training knowledge). — [rten-simd](https://docs.rs/crate/rten-simd/0.26.0)

**GPU audio: measured numbers (DAFx24, Skare / CCRMA, "General-Purpose GPU Audio Benchmark Framework")**
- Empty-kernel launch time, median / p95: **M2 Pro (Metal) 0.13 / 0.17 ms**; RTX 4070 (CUDA) 0.01 / 0.03 ms; RX 5700XT (Metal) 0.11 / 0.17 ms. — [DAFx24 paper 56](https://dafx.de/paper-archive/2024/papers/DAFx24_paper_56.pdf)
- 100 MiB of transfers on Apple Silicon took about 7.7–9.2 ms (p50) with copies, but **0.13–0.16 ms when unified memory is used in place**. Avoiding copies cut tail latencies by 90% or more. — [DAFx24 paper 56](https://dafx.de/paper-archive/2024/papers/DAFx24_paper_56.pdf)
- Modal filter bank (transfer + kernel, 512 frames): with 1,000 modes, M2 Pro 0.172 / 0.203 ms and RTX 4070 0.050 / 0.183 ms (p50 / p95). With 100k modes, 0.611 / 0.671 ms and 0.315 / 0.447 ms. — [DAFx24 paper 56](https://dafx.de/paper-archive/2024/papers/DAFx24_paper_56.pdf)
- In "DAW-sim" mode (periodic calls, as a host would make them), latency rose. On the PC at 1M modes, p50 went from 2.87 to 7.37 ms when sleeping between calls, and p95 went from 3.73 to 8.07 ms even when spinning. The kernel-invocation benchmark ran about 2.7–2.9× slower under DAW-sim on both platforms. — [DAFx24 paper 56](https://dafx.de/paper-archive/2024/papers/DAFx24_paper_56.pdf)
- The paper notes that it did not use macOS Audio Workgroups ("future exploration"). — [DAFx24 paper 56](https://dafx.de/paper-archive/2024/papers/DAFx24_paper_56.pdf)

**Anukari (GPU physics synth, Metal / CUDA / OpenCL)**
- macOS did not raise GPU clocks for small, periodic (about 3 ms) command buffers. The developer used a spin-loop kernel to keep the GPU clocked up, and later Apple engineers helped resolve the performance-state problem. Apple's forum advice was to use audio workgroups rather than GPU spinning. — [Apple forums 768160](https://developer.apple.com/forums/thread/768160); [Anukari "Apple performance progress"](https://anukari.com/blog/devlog/apple-performance-progress)
- Following Apple's advice, `MTLSharedEvent` is used both to trigger the kernel and to signal completion. `waitUntilSignaledValue` has much lower latency than `MTLCommandBuffer.waitUntilCompleted`. Late-bound parameters (about 64 bytes) go into buffers written before the event is signalled, and command buffers are double-buffered. Encoding a command buffer takes about 50 µs, so it is overlapped with GPU work. The result is "< 50 µs of scheduling/waiting overhead" and a stable kernel runtime. — [Anukari "Huge macOS performance improvements"](https://anukari.com/blog/devlog/huge-macos-performance-improvements)
- Moving the same parameters into `__constant__` memory slowed the CUDA kernel by 20–30%, so the CUDA backend passes them as kernel arguments. About 90% of the GPU code is shared across backends. — [Anukari "Huge macOS performance improvements"](https://anukari.com/blog/devlog/huge-macos-performance-improvements)
- Users of early releases reported needing 512-frame buffers (forum, anecdotal). — [KVR Anukari beta thread](https://www.kvraudio.com/forum/viewtopic.php?p=9081480)

**GPU Audio Inc. (sources from 2022–2024; current status unknown)**
- Their core technology is a "Scheduler" for running DSP on the GPU at realtime latency. Their first product was an early-access FIR convolution reverb (NVIDIA, Windows), followed by a VST3 "Beta Suite"/Modulation Bundle (Chorus, Flanger, Phaser) for NVIDIA on Windows, and then announced Mac support. — [MusicRadar NAMM 2022](https://musicradar.com/news/gpu-audio-vst-plugins); [Sound On Sound beta suite](https://www.soundonsound.com/news/gpu-audio-beta-suite-modulation-bundle); [Synthtopia Mac support](https://synthtopia.com/?p=133762); [Synthtopia 2022](https://www.synthtopia.com/content/2022/03/22/new-company-gpu-audio-wants-to-turn-your-graphic-card-into-a-powerful-audio-dsp/)
- Claims of "1 ms buffer regardless of instance count" and 64 to about 200 FIR convolver instances without added latency come from press and user forums and are **unverified**. — [Attack Magazine](https://www.attackmagazine.com/features/long-read/gpu-audio-is-powering-plugins-with-your-graphics-card-is-it-time-to-finally-say-goodbye-to-latency/); [KVR GPU-powered audio thread](https://www.kvraudio.com/forum/viewtopic.php?p=8046409)

**DSP offload: Pro Tools HDX**
- Each HDX card has 18 × 350 MHz TI floating-point DSPs plus 2 FPGAs. Apart from native plugins, the whole session (mixer and DSP plugins) runs on them. — [Avid HDX product page](https://www.avid.com/products/Pro-Tools-HDX); [Avid Hybrid Engine article 2021](https://www.avid.com/resource-center/hdx-hybrid-engine)
- The design philosophy is determinism: track counts, DSP power and latency are all fixed, with "sub-1 ms" recording latency (0.7 ms at 96 kHz / 64 frames) and a hard voice cap. Each hop from the DSP mixer out to a native plugin and back costs voices and latency. In Hybrid Engine, setting a track to DSP mode forces every track on its signal path to DSP to keep the low-latency path intact. — [Sound On Sound: Hybrid Engine explained](https://www.soundonsound.com/techniques/pro-tools-hybrid-engine-explained); [Avid Hybrid Engine](https://www.avid.com/resource-center/hdx-hybrid-engine)

### Inferences
- **What a GPU round trip realistically costs at 64–128 frames (1.33–2.67 ms at 48 kHz):** about 0.13–0.17 ms of fixed dispatch on M2 (DAFx24), or under 50 µs of scheduling overhead with the `MTLSharedEvent` techniques (Anukari), plus kernel time. That fits within 1.3 ms only if the GPU is already clocked up, the data is used in place in unified memory (no copies), and the work is issued once per graph cycle rather than once per plugin. With per-plugin round trips, or with sleep-based waits, the 2–3× DAW-sim inflation kills it. Treat the GPU as one batched "co-processor node" in the graph with its own workgroup-joined waiting thread. Alternatively, run it one buffer ahead (pipelined, adding one buffer of latency, which PDC reports).
- The best GPU targets are massively parallel, latency-tolerant workloads: long-IR partitioned convolution tails (the head on the CPU), modal and physical synthesis, and many-voice granular synthesis. CPU NEON should own everything at the head of the latency chain.
- HDX's lesson for a native engine is that a deterministic, statically planned graph with fixed costs per node is what makes sub-millisecond paths reliable. "Low-latency monitoring" paths should be scheduled as a strict subset.

### Gaps
- Apple Accelerate/vDSP: I fetched no source this session. Training knowledge says vDSP and vForce are NEON- and AMX-backed and realtime-safe for most calls (FFT setup must happen off-thread), and that the Rust bindings are thin (`accelerate-src` and similar). Verify which calls allocate.
- `wide` and `pulp` crate status and NEON coverage were not verified with fetched sources.
- I found no published per-dispatch latency for Vulkan or Metal compute convolution at 64 frames beyond the DAFx24 numbers. GPU Audio Inc. has published no independently verified latency data. UAD's design (SHARC DSPs; UAD-2 adds a host round trip of one or more buffers, while Apollo "Unison"/console paths stay on DSP) is training knowledge only.

## 4. Rust realtime audio ecosystem

### Takeaway
No mainstream Rust audio I/O crate exposes CoreAudio workgroups. cpal only reads the buffer size in its macOS stream code, and `audio_thread_priority` sets only the Mach time-constraint policy. A serious engine should own its HAL layer (via coreaudio-sys/objc2 bindings) and call `os_workgroup_*` itself. For plugin hosting, clack (CLAP) is the mature option. Realtime-safety tooling exists: assert_no_alloc, plus RTSan via the `rtsan-standalone` crate on macOS and Linux.

### Cited Findings
- **cpal** (0.17.x) macOS backend: the stream code uses `coreaudio::audio_unit::AudioUnit` (the default output AU) and only reads the buffer size through `get_device_buffer_frame_size`. The file contains no `os_workgroup` or `kAudioDevicePropertyIOThreadOSWorkgroup` references. — [cpal coreaudio/macos/mod.rs](https://docs.rs/crate/cpal/latest/source/src/host/coreaudio/macos/mod.rs)
- **audio_thread_priority** (Mozilla, 0.35.x): its Mach code uses only `thread_policy_set(THREAD_TIME_CONSTRAINT_POLICY)` (period = constraint = buffer duration, computation = half, preemptible) and does not reference workgroups. — [rt_mach.rs](https://docs.rs/crate/audio_thread_priority/0.35.1/source/src/rt_mach.rs)
- **clack** (prokopyl): `clack-host` and `clack-plugin` are safe, low-level wrappers over `clap-sys`, and `clack-extensions` implements the standard extensions. Hosts implement a `Host` trait with sub-types per thread spec (main-thread vs audio-thread), so CLAP's threading contract is encoded in Rust types. The repo includes a cpal-based host example. The author says no higher-level Rust host alternative is functional yet. Other options are `truce-rack-clap` (pure Rust on clap-sys) and the `rack` crate (CLAP listed as planned). — [clack GitHub](https://www.github.com/prokopyl/clack); [clack-host docs](https://docs.rs/clack-host); [truce-rack-clap](https://docs.rs/crate/truce-rack-clap/1.1.2); [rack](https://docs.rs/crate/rack/latest)
- **AU hosting from Rust**: the `truce-au` / `truce-rack-au3` crates exist in the truce framework. — [truce-au](https://docs.rs/truce-au/latest/src/truce_au/lib.rs.html); [truce-rack-au3](https://docs.rs/truce-rack-au3)
- **basedrop**: memory-management tools for realtime audio. `Shared`/`Owned` pointers defer deallocation to whichever thread owns the `Collector`. `rtrb-basedrop` is an SPSC ring buffer fork of rtrb that uses basedrop `Shared` so that the backing Vec is never freed on the RT thread. — [basedrop](https://docs.rs/crate/basedrop/latest); [rtrb-basedrop](https://docs.rs/rtrb-basedrop)
- **assert_no_alloc**: a custom global allocator that aborts or warns on (de)allocation inside an `assert_no_alloc` closure, with `permit_alloc` as an escape hatch. **By default it does nothing in --release builds.** A fork, `nice-assert-no-alloc`, exists for nih-plug. — [assert_no_alloc docs](https://docs.rs/assert_no_alloc); [GitHub Windfisch](https://github.com/Windfisch/rust-assert-no-alloc); [nice-assert-no-alloc](https://docs.rs/nice-assert-no-alloc/)
- **RTSan from Rust**: yes, it is usable via `rtsan-standalone` (a `#[nonblocking]` attribute macro that enters a realtime context, where RTSan interceptors flag malloc, locks, syscalls and so on). It works **only on Linux and macOS**. `rtsan-standalone-sys` downloads prebuilt RTSan libraries (requires curl) or uses `RTSAN_LIBRARY_PATH`. Crate maturity is low (an early or unstable release). — [rtsan-standalone docs](https://docs.rs/rtsan-standalone/latest/rtsan_standalone/); [rtsan-standalone-sys](https://lib.rs/crates/rtsan-standalone-sys); [build.rs](https://docs.rs/crate/rtsan-standalone-sys/latest/source/build.rs)
- RealtimeSanitizer is documented as an LLVM/Clang sanitizer (`-fsanitize=realtime`, `[[clang::nonblocking]]`). — [Clang RealtimeSanitizer docs (ROCm mirror)](https://rocm.docs.amd.com/projects/llvm-project/en/docs-7.2.2/LLVM/clang/html/RealtimeSanitizer.html)
- There is work on native rustc integration (a `luca3s/rust` PR). It is not merged into the official unstable-book sanitizer list as far as I could find. — [luca3s/rust PR #1](https://github.com/luca3s/rust/pull/1); [rustc sanitizer flags](https://doc.rust-lang.org/nightly/unstable-book/compiler-flags/sanitizer.html)

### Inferences
- Recommended stack:
  - Own the CoreAudio HAL layer (an IOProc on the device plus a workgroup join for every graph worker). Keep cpal only for prototyping and for Windows/Linux, or replace it there with direct ASIO/WASAPI and JACK/PipeWire backends.
  - Use the time-constraint policy values from `audio_thread_priority` as the baseline for worker threads, and add the `os_workgroup_join` FFI yourself.
  - Host CLAP via clack.
  - Use rtrb for UI→engine command queues and basedrop (or an epoch/arena scheme) for graph swaps.
  - In CI, run RTSan (`rtsan-standalone`) on macOS and Linux test builds. Use assert_no_alloc as a cheap debug-build guard.
- VST3 hosting from Rust needs COM bindings: the `vst3-sys` crate (RustAudio, older) or the newer `vst3` crate (micahrj, generated from the SDK headers). Neither was verified this session, so note the GPLv3/proprietary dual licensing of the VST3 SDK headers, which changed to MIT in late 2025 according to training knowledge (unverified).

### Gaps
- I did not verify whether cpal now exposes `BufferSize::Fixed` on macOS (training knowledge says yes, via `kAudioDevicePropertyBufferFrameSize` in `device.rs`), or whether any cpal PR adds workgroups. I found no cpal issue about workgroups.
- I did not fetch `rtrb` or `ringbuf` docs directly. Training knowledge: rtrb is a wait-free SPSC with chunk APIs, and ringbuf offers SPSC with static or heap storage.
- I did not verify the `vst3-sys` / `vst3` crate status or the VST3 SDK licence change.
- Whether `rtsan-standalone` works with Rust code that calls Apple's `os_workgroup` and Mach APIs (false positives from the interceptors) is untested.
