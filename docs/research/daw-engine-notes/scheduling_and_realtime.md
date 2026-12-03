# Parallel Real-Time Audio Graph Scheduling and Real-Time-Safe Programming

Scope: scheduling a DAW processing graph (tracks, buses, plugin chains, sends) across cores at 32–128-sample buffers, plus rules for audio-thread code. Researched 2026-11-29.

Source-quality legend: **[read]** = I read the primary text in this session (PDF text extracted where possible). **[snippet]** = taken from search-result summaries or secondary pages. **[prior]** = from background knowledge, because the page could not be fetched this session (rossbencina.com refused connections and web.archive.org was blocked). Check [prior] items before quoting them.

---

## 1. Parallel audio graph scheduling: static vs dynamic/dependency-counting vs work-stealing, with measured speedups and overheads

### Takeaway
The dominant pattern for coarse-grained audio graphs is dynamic dataflow with per-node **activation (dependency) counters** and a lock-free ready queue. JACK2 introduced it in 2005–2008, and Supernova (2010/11), Faust's scheduler (2010) and Tracktion Graph (2020) all use it. Fine-grained nodes must be clustered first (Supernova merges sequential synths into one queue node), or scheduling overhead dominates. The measured speedups are modest: about 2–4x on 4 cores, and roughly 5x on 8 cores only for heavy graphs. At 128 samples, **busy-waiting workers beat sleeping workers and work-stealing on both average and tail latency**, at the cost of burned CPU. In a 2026 practitioner measurement, parallel execution at 128 samples gave almost no mean improvement while total CPU rose 2.7x, because a single heavy node dominated the critical path.

### Cited Findings

**JACK2 (Letz, Orlarey, Fober; ICMC 2005 "Jack audio server for multi-processor machines"; ICMC 2008 "Multicore technologies in Jack and Faust")**
- JACK2 replaced JACK1's sequential client activation with a **semi-dataflow model**. Each client has an **activation counter** equal to the number of input clients it depends on, and becomes runnable when the counter reaches zero. Graph access uses lock-free techniques, and parallel clients run simultaneously on SMP machines. [snippet] — [Orlarey/Letz/Fober ICMC 2008 listing](https://archive2010.grame.fr/publications3192.html?tgid=212); [jack2 repo](https://github.com/pim01/jack2)
- Blechmann describes JACK2's scheduler: "Each graph node is annotated with an activation count (initially, the number of predecessors it has) and a list of its successors. After a node has been evaluated, it decrements the activation count of its successors. If an activation count drops to zero, the corresponding node is ready." [read] — [Blechmann ICMC 2011](https://tim.klingt.org/publications/icmc2011_supernova.pdf)
- Jack2 also pipelines, but "to avoid the additional latency, Jack2 splits a single signal block into smaller blocks and runs its clients on these smaller block sizes." Blechmann notes this works only when the original block is reasonably large, since the smallest sensible sub-block is about a cache line, and the pipeline must fill and drain every block. [read] — [Blechmann ICMC 2011](https://tim.klingt.org/publications/icmc2011_supernova.pdf)

**SuperCollider Supernova (Tim Blechmann; SC Symposium 2010, ICMC 2011, TU Wien diploma thesis 2011)**
- Supernova extends SuperCollider's node tree with **parallel groups** (children may run concurrently) and **satellite nodes** (single dependency edges before or after a reference node). Parallelism is **explicit and user-specified**, not discovered automatically. Blechmann claims it was the first parallel synthesis engine for low-latency real-time use that adds no latency. [read/snippet] — [ICMC 2011 paper](https://tim.klingt.org/publications/icmc2011_supernova.pdf); [thesis, TU Wien repositum](https://repositum.tuwien.at/handle/20.500.12708/9407?mode=full)
- **Fine- vs coarse-grained graphs:** scheduling ugens individually is "not feasible". Sequential scheduling over a linearized, topologically sorted array is very efficient, so fine-grained nodes must be clustered. Blechmann calls Reiter & Partzsch's clustering algorithm impractical because it ignores shared resources. In Supernova, "sequential synths are combined into a single queue node to avoid the overhead of scheduling each synth as a single entity." [read] — [ICMC 2011](https://tim.klingt.org/publications/icmc2011_supernova.pdf)
- **Implicit dependencies:** buses read and written by unconnected nodes (Out.ar(53) / In.ar(53)) race when run in parallel, with blocks missed or played twice. Implicit dependencies from sequential order must be added to the dependency graph. Shared buses and buffers get **reader-writer spinlocks**, acquired in a global total order, and the node releases everything and retries on failure to avoid deadlock. [read] — same
- Rebuilding the dependency graph on topology change costs "tens of microseconds, depending on the size of the graph." [read] — same
- **Wake strategy:** "it is not feasible to use blocking primitives for synchronization of the main audio thread and the audio helper threads. Instead Supernova wakes all helper threads in the beginning of the main audio callback and all threads poll a lock-free stack containing those queue nodes that are ready for execution… a significant amount of CPU time could be spent in the busy waiting loops. Unless one uses highly tuned systems running the RT preemption patches… it seems to be the only way to dispatch threads quickly enough." [read] — same
- **Measurement setup:** Intel Core i7, Linux with RT-preempt, worst-case scheduling latency about **20 µs**, up to 4 threads. Callback execution times were collected in µs-granularity histograms, and worst-case speedup was treated as the key metric. In a test with one parallel group of 256 lightweight synths, sequential execution took up to about 700 µs. Histograms showed one main peak plus a small second peak about 20 µs later, attributed to hardware and scheduling latency, with nothing beyond it ("real-time safe"). Speedup charts (Figs. 5–6) cover five use cases at 1–4 threads, with a y-axis up to 4. The extracted text gives no exact per-case numbers. A secondary blog summary reports "nearly 4x for big synths." [read for setup; snippet for the 4x] — [ICMC 2011](https://tim.klingt.org/publications/icmc2011_supernova.pdf); [celesteh blog](https://www.celesteh.com/blog/?p=257)
- Status: Supernova is still described as more experimental than scsynth and unsupported on Windows. [snippet] — [SuperCollider architecture guide](https://capital-g.github.io/learn/intermediate/supercollider-architecture.html)

**Faust parallel code generation (Orlarey, Letz, Fober; LAC 2009 OpenMP; LAC 2010 Work-Stealing Scheduler)**
- Faust compiles a DSP into a DAG of loops (tasks). `--omp` emits OpenMP directives over a topological sort, which is **static scheduling**. The `-sch` option (Faust 0.9.10) emits a **dynamic work-stealing scheduler** with explicit worker threads. Each thread owns a work-stealing queue with local LIFO pop for cache locality and public FIFO steal. Activation counters drive readiness, and a thread follows a direct successor ("next task") without touching the queue when possible. [read] — [Letz/Orlarey/Fober, LAC 2010 PDF](https://archive2010.grame.fr/ressources/publications/FAUST_LAC2010.pdf); [HAL](https://hal.archives-ouvertes.fr/hal-02158924)
- **Measured:** Karplus32 (32 KS strings) gave **2.1x with OpenMP and 2.08x with work-stealing**. Sonik Cube with 8 threads gave **4.17x with OpenMP and 5.29x with work-stealing**. Throughput was measured in MB/s of samples over 600 compute() calls per run (ALSA-GTK/CoreAudio-GTK). "Simple applications… tend to perform usually better in scalar mode." [read] — same
- **Buffer size dependence:** "Vector sizes of 512 or 1024 samples usually give the best results." In other words, the gains were measured at buffers 4–16x larger than the 32–128 target. GCC 4.4.1's OpenMP was "unusable for real time audio," leaving work-stealing as the only choice. No thread-affinity strategy was used, and the authors flag degradation from oversubscription when parallel code is composed. [read] — same
- **Pipelining mode** (`-pipe n`: split each task into n sub-blocks of buffer/n frames, so recursive tasks become chains and non-recursive tasks become independent sub-tasks) "does not show a clear speedup in most cases"; a Mixer example benefited. [read] — same

**KIT case study: commercial DJ app (Kiefer, Molitorisz, Bieler, Tichy, KIT, ~2015)**
- The app is anonymized as "DJ Star": over 700k LOC, 128-sample buffer at 44.1 kHz, so a **2.9 ms deadline**. The task graph had 67 nodes, and 88% of runtime was in the audio processing cycle. [read] — [Kiefer et al. PDF](https://ps.ipd.kit.edu/downloads/ka_2015_parallelizing_realtime_audio_application.pdf)
- Simulated optimal schedule: **295 µs with unlimited processors (33 needed)** and **324 µs on 4 cores**, only 8% slower. [read] — same
- Three strategies on 4 threads, with average graph response in ms over 1/2/3/4 threads:
  - BUSY (busy-wait on dependencies): 1.0785 / 0.6371 / 0.5683 / **0.4516**
  - SLEEP (block until signaled): 1.1130 / 0.6447 / 0.6444 / 0.4657
  - WS (work-stealing): 1.1111 / 0.6394 / 0.5844 / 0.4690
  - About **2.4x speedup** on 4 cores; the sequential baseline took about 1.08 ms. [read] — same
- Measured 452 µs against the 327 µs simulated optimum. The gap comes from node assignment, thread management and dependency checking. Simulating BUSY including its overheads gave 327 µs, "within 8% of the optimal schedule." The abstract claims "327 µs per cycle on an eight-core machine… efficiency of 99%." [read] — same
- **Tail behavior:** "About five out of 10K APC executions exceed the deadline of 2.9 ms, although the average task graph execution time of ~0.45 ms on four cores is far below the threshold." BUSY has a strong early-finish peak. SLEEP starts late, "because of the thread wake-up overhead," yet finishes 80% under 0.5 ms. WS has "some unwanted high execution times near 0.8 ms." Verdict: busy-waiting is best, and "if wasting resources on waiting is not an option, work-stealing is a solid alternative." Nodes from the same deck were assigned to the same thread for data locality. [read] — same

**Practitioner data, 2026: magda-core (Tracktion-comparison DAW engine), issue #2786**
- At 128 samples, native engine on project.demo: mean / p99 / process CPU in µs per block:
  - serial: 444 / 1019 / 565
  - 1 worker: 430 / 984 / 847
  - 2 workers: 415 / 967 / 919
  - 3 workers: 485 / 968 / 1141
  - 9 workers: 472 / 984 / 1514
  - So parallelism gave **almost no mean gain while CPU rose about 2.7x**. Scheduling itself cost low single-digit µs. One poly-synth node took 232 µs, about half the block, which bounds the speedup through the critical path. [read] — [magda-core #2786](https://github.com/Conceptual-Machines/magda-core/issues/2786)
- The worker wait loop yielded on every spin iteration with a fixed 50 µs spin window that ignored block duration. The proposed fixes (coarser jobs, sizing workers from executable work, cheaper waiting, critical-path scheduling) were **deferred because they targeted µs-scale costs**. The wins came instead from skipping unchanged parameter writes and adding idle paths for silent synths and samplers: 43 silent pads cost 4.2 µs each, 182 µs of a 263 µs block. After the fixes, mean callback time was at or below Tracktion's (demo 378 vs 446 µs), but total CPU stayed higher (+8% to +25%). [read] — same

**Tracktion Graph (Dave Rowland, ADC 2020 "Introducing Tracktion Graph")**
- `tracktion::graph` provides Node base classes and `LockFreeMultiThreadedNodePlayer`. Setup and processing are lock-free, and the player "can be real-time safe as long as your provided ThreadPool doesn't do any non-real-time operations" in its wait and signal methods. Latency compensation is on by default. Building the graph inserts summing, send and latency-compensation nodes, so the edit model does not map 1:1 to the node graph. [snippet] — [LockFreeMultiThreadedNodePlayer docs](https://tracktion.github.io/tracktion_engine/classtracktion_1_1graph_1_1LockFreeMultiThreadedNodePlayer.html); [tracktion::graph namespace](https://tracktion.github.io/tracktion_engine/namespacetracktion_1_1graph.html); [ADC talk thread](https://forum.juce.com/t/adc-tracktion-graph-talk/43052); [TE 1.1 news](https://forum.juce.com/t/tracktion-engine-1-1-update-news/47544)

**Other**
- Jamoma Audio Graph (DAFx): a pull-based multichannel graph that runs branching subgraphs on separate threads. [snippet] — [Jamoma DAFx PDF](https://www.jamoma.org/publications/attachments/jamoma-audiograph-DAFx.pdf)
- DAFx 2019, "Optimization of audio graphs by resampling", notes that audio-graph parallelism is generally set up explicitly by the developer rather than found automatically. [snippet] — [DAFx 2019 paper 51](https://www.dafx.de/paper-archive/2019/DAFx2019_paper_51.pdf)
- Rust prior art: MeadowlarkDAW/audio-graph is a WIP audio graph compiler that handles delay compensation and buffer allocation. [snippet] — [GitHub](https://github.com/MeadowlarkDAW/audio-graph)
- General real-time DAG theory (response-time bounds, DAG task scheduling on identical multiprocessors) exists on arXiv but is not audio-specific. [snippet] — [arXiv 2410.17563](https://arxiv.org/pdf/2410.17563); [arXiv 2211.08800](https://arxiv.org/pdf/2211.08800)

### Inferences
- In a DAW, the graph is naturally coarse-grained: a track's whole plugin chain is a sequential cluster, and buses and sends are join points. Supernova's approach of clustering chains into one queue node and scheduling only at join points fits directly, and per-plugin scheduling should be avoided.
- The speedup bound is the critical path. The heaviest track chain plus the master bus chain sets a floor, which matches the magda finding that one 232 µs node fixes the minimum block time. Critical-path-first priority (HEFT/HLFET-style list scheduling using measured node costs from previous blocks) is the obvious refinement. None of the audio papers measured it, though KIT's simulator shows it is near-optimal for their graph.
- Every source that measured spin against sleep at 128 samples or below favors spinning, or a bounded spin then park, during the active part of the callback.
- Do not assume the 512–1024-sample Faust numbers carry over: at 32–64 samples, fixed per-block overheads (wake, dispatch, cache migration) are 4–32x larger relative to the work.

### Gaps
- I found no paper with a systematic speedup-versus-buffer-size curve at 32/64/128 samples for a DAW-shaped graph.
- Exact per-case Supernova speedup numbers sit in figures only; the text extraction did not yield bar values. The thesis PDF ([repositum](https://repositum.tuwien.at/bitstream/20.500.12708/9407/2/Blechmann%20Tim%20-%202011%20-%20Supernova%20-%20a%20multiprocessor%20aware%20real-time%20audio...pdf)) probably has more.
- Pure Data and Max parallelism: only the FTS and pd~ pipelining approach was found, described below. No quantitative Max/MSP multicore data was found (Max 8's MC and multithreaded poly~ are undocumented academically).
- No 2023–2026 DAFx/ICMC/SMC paper specifically on parallel DAW graph scheduling turned up. A DAFx 2026 paper ([paper 56](https://dafx.de/paper-archive/2026/papers/DAFx26_paper_56.pdf)) appeared in results but was not read.

---

## 2. Pipelining and render-ahead: throughput vs latency

### Takeaway
Pipelining (assigning subgraphs to cores with a one-block delay at each core boundary) is the oldest audio multiprocessing technique: FTS/ISPW (1991) and Pd's `pd~`. It raises throughput but adds one buffer of latency per stage. JACK2 avoids the latency by splitting the block into sub-blocks, which is only viable for large blocks. Faust's sub-block pipelining showed little gain. Commercial DAWs instead use **render-ahead of non-live tracks**: REAPER's Anticipative FX (default 200 ms), Cubase's ASIO-Guard, and Logic's live-track mode. This trades latency on edits and parameter changes for large throughput gains, keeping only live or armed paths in the small-buffer callback.

### Cited Findings
- Pipelining "usually increases the latency… It was used in FTS, where subpatches could be assigned to certain CPUs, and crossing CPU boundaries introduced a delay of a signal vector. The same approach has recently been reimplemented in Pure Data using the pd~ object, which creates a separate process for a subpatch." [read] — [Blechmann ICMC 2011](https://tim.klingt.org/publications/icmc2011_supernova.pdf) (citing Puckette, "FTS: A Real-time Monitor for Multiprocessor Music Synthesis," CMJ 15(3), 1991, and Puckette, "Thoughts on Parallel Computing for Music," ICMC 2008)
- Jack2's sub-block pipelining is limited to large blocks, with cache-line minimum sub-blocks and fill/drain each block. [read] — same
- Faust `-pipe n` sub-block pipelining shows no clear speedup in most cases. [read] — [LAC 2010](https://archive2010.grame.fr/ressources/publications/FAUST_LAC2010.pdf)
- **REAPER Anticipative FX** (called "render ahead" before v2, 2007): plugins are rendered ahead in background threads by a render-ahead amount. The Cockos wiki recommends "about 50ms or greater" with a **200 ms default**. Record-armed and monitored tracks cannot be rendered ahead because their input is unknown, so they run in real time. Users report that arming many tracks pushes their processing onto one core. [snippet] — [Cockos wiki, Preferences Audio Buffering](https://www.cockos.com/wiki/index.php/Preferences_Audio_Buffering); [gearspace thread](https://gearspace.com/threads/anticipative-effects-processing.567202/); [Cockos Track input FX](https://www.cockos.com/wiki/index.php/Track_input_FX)

### Inferences
- In a DAW, the only paths that strictly need sub-buffer latency are live input → monitored output and live MIDI → instrument → output. Everything else, including playback tracks with no armed input and buses fed only by them, can be pipelined or rendered ahead at any depth. Sections 1 and 6 combine: schedule the live subgraph at the hardware buffer and everything else in large chunks.
- Render-ahead costs responsiveness: parameter or automation changes and transport jumps are delayed by up to the render-ahead depth unless the prerendered buffer is invalidated and recomputed (see section 6).

### Gaps
- I found no measured throughput-versus-latency curves from REAPER, Cubase or Logic. Vendor documentation is qualitative.
- No academic paper quantifies render-ahead throughput gains.

---

## 3. Cost of waking threads and per-buffer synchronization (spin vs futex/semaphore; jitter; missed deadlines)

### Takeaway
At 1.3 ms (64 samples at 48 kHz), each OS wake costs a few µs at best but **tens of µs, up to 100+ µs, at worst** on non-RT kernels. That is 2–10% of the budget per wake, which is why Supernova and the KIT study chose spinning. A practical design: helper threads spin (with `pause`/`yield`-like hints) only while a block is in flight, then park on a futex or semaphore between blocks. The callback thread signals at block start, and workers' wake latency overlaps with the callback thread's own serial work. On macOS, helper threads must join the device's **audio workgroup** (os_workgroup, macOS 11 / iOS 14, 2020) or the scheduler and power manager may not run them on performance cores.

### Cited Findings
- Supernova measured a **~20 µs worst-case scheduling latency** on a tuned RT-preempt i7, and this shows up as a second histogram peak 20 µs after the main one. Blocking primitives were deemed infeasible, so busy-polling a lock-free stack was "the only way to dispatch threads quickly enough" without RT-preempt. [read] — [Blechmann ICMC 2011](https://tim.klingt.org/publications/icmc2011_supernova.pdf)
- KIT: the SLEEP strategy had longer total execution "because of the thread wake-up overhead." At 4 threads the gap was 0.4657 vs 0.4516 ms average (3%), larger at 3 threads (0.6444 vs 0.5683, 13%). There were about 5 deadline misses per 10k cycles at 2.9 ms on a stock OS, despite 0.45 ms average work: tail events come from the OS, not the scheduler. [read] — [Kiefer et al.](https://ps.ipd.kit.edu/downloads/ka_2015_parallelizing_realtime_audio_application.pdf)
- Doumler's measurements on 6-core 2.9 GHz i9, three OSes: one spin iteration about **5 ns**; one `_mm_pause` about **39 ns**; one `yield` **230–510 ns** depending on OS; under heavy load a yield occasionally took **10–30 ms** because the thread was rescheduled. [read] — [Doumler, "Using locks in real-time audio processing, safely" (2020)](https://timur.audio/using-locks-in-real-time-audio-processing-safely)
- Linux wake jitter (cyclictest, standard kernel under load): maximum about **26–129 µs** per CPU, minimum about 1 µs. Disabling PSI cut one system's maximum from 43 to 32 µs. Waking a CPU from deep idle states can add µs or more. [snippet] — [Ubuntu real-time: measure max latency](https://documentation.ubuntu.com/real-time/latest/how-to/measure-maximum-latency); [Ubuntu: reduce latency](https://ubuntu.com/real-time/docs/how-to/reduce-latency/)
- A 2024 arXiv paper on an interference-free Linux kernel reports an 8.7x worst-case latency reduction against vanilla Linux and 4.0x against RT-Linux. [snippet] — [arXiv 2412.18104](https://arxiv.org/pdf/2412.18104)
- magda-core found yield-every-spin plus a fixed 50 µs spin window (ignoring block length) wasteful in CPU terms, but scheduling overhead was still only single-digit µs per block. [read] — [magda-core #2786](https://github.com/Conceptual-Machines/magda-core/issues/2786)
- **Apple audio workgroups** (WWDC 2020 session 10224, "Meet Audio Workgroups", Doug Wyatt): a workgroup is a set of real-time threads working to a common deadline, potentially spanning processes. The system uses membership to balance power and performance. Auxiliary threads that run in sync with the I/O thread should join the device's workgroup (`os_workgroup_join`). Asynchronous real-time threads use custom workgroups (`AudioWorkIntervalCreate`, `os_workgroup_interval_start`/`update`). Apple calls adoption important for apps that create their own real-time threads. [snippet] — [WWDC20 10224](https://developer.apple.com/videos/play/wwdc2020/10224/); [Adding parallel real-time threads to audio workgroups](https://developer.apple.com/documentation/audiotoolbox/adding-parallel-real-time-threads-to-audio-workgroups.md); [Understanding audio workgroups](https://developer.apple.com/documentation/audiotoolbox/understanding-audio-workgroups.md)
- C++20 `atomic::wait/notify` is not guaranteed real-time safe because its implementation is left to the standard library. Whether `futex(FUTEX_WAKE)` from the RT thread is real-time safe was raised in the comments of Doumler's article and left unresolved. [read] — [Doumler 2020](https://timur.audio/using-locks-in-real-time-audio-processing-safely)

### Inferences
- Budget: at 64 samples and 48 kHz (1333 µs), a 20–100 µs wake tail is 1.5–7.5% per wake event. A design that wakes workers once per block, then spins within the block, pays that at most once and in parallel with the main thread's work. Waking at every dependency edge (KIT's SLEEP) multiplies the cost.
- The spin window should be derived from the block period, for example spin until the block is done or 0.5x the period has passed, rather than a fixed constant (the magda mistake).
- On Apple Silicon, workgroup membership determines P-core placement and clock behavior for helper threads, so it is not optional for parallel graphs.

### Gaps
- I found no direct measurement of futex wake-to-run latency or macOS semaphore signal latency under audio load. A microbenchmark on target hardware (M-series Macs, Linux RT and non-RT, Windows MMCSS) is needed.
- I found no published rates of worker deadline misses beyond KIT's 5/10k at 2.9 ms.

---

## 4. Real-time-safe programming rules and patterns

### Takeaway
The consensus rules for the audio thread: no locks that can block, no allocation or free, no system calls or I/O, no unbounded or amortized-cost algorithms, and nothing that can page-fault or wait on a lower-priority thread. Communicate through wait-free SPSC FIFOs and atomics. Hand large state across with pointer swaps, and reclaim it on a non-RT thread (RCU/epoch-style deferred reclamation or a GC queue). When sharing is unavoidable, the audio thread may only `try_lock` and must have a fallback; the non-RT side spins with exponential backoff (Doumler 2020). Tooling: LLVM RealtimeSanitizer (`-fsanitize=realtime`, `[[clang::nonblocking]]`) catches violations at runtime.

### Cited Findings

**Ross Bencina, "Real-time audio programming 101: time waits for nothing" (2011)** [prior; rossbencina.com refused connections this session] — [rossbencina.com](http://www.rossbencina.com/code/real-time-audio-programming-101-time-waits-for-nothing)
- Core rule: "If you don't know how long it will take, don't do it." On the audio callback thread, do not:
  - acquire a mutex (unbounded wait; priority inversion when a low-priority holder is preempted)
  - allocate or free memory (allocators take locks, may call the OS, and have unbounded time)
  - do file or network I/O, or other system calls that may block
  - call into GC or interpreted runtimes
  - use algorithms with amortized or worst-case-unbounded cost (for example, vector growth)
  - wait on any other thread
- Recommended alternatives: lock-free/wait-free ring buffers (SPSC FIFOs) between threads; preallocation; doing heavy work on other threads and passing results by message.

**Timur Doumler, "Using locks in real-time audio processing, safely" (timur.audio, 14 Apr 2020; also ADC/CppCon talks)** [read] — [timur.audio](https://timur.audio/using-locks-in-real-time-audio-processing-safely)
- Preferred approach: avoid shared mutable state, using immutable data and swaps.
- `std::mutex::try_lock` on the audio thread is still unsafe: `unlock()` may make a syscall to wake a waiter.
- Pattern: the audio thread calls only `try_lock()` (one atomic op) and falls back on failure, for example by bypassing or keeping old state. The non-RT thread uses a spinlock with three-stage exponential backoff: 5 plain spins (about 25 ns), then 10 × `_mm_pause` (about 400 ns), then up to 3000 batches of 10 × `_mm_pause` + `yield` (about 1 ms total). It is built on `std::atomic_flag` with acquire/release ordering, and the pauses are manually unrolled.
- The numbers are x86-specific and tuned per machine (ARM `WFE` not covered). Erik Rigtorp's comments argued for test-and-test-and-set and priority-inheriting futex mutexes on Linux; Doumler countered that syscall RT-safety is not portable.
- Port: ossia's `audio_spin_mutex` is adapted from this design with per-architecture pause instructions. [snippet] — [libossia audio_spin_mutex.hpp](https://ossia.io/libossia/html/audio__spin__mutex_8hpp_source.html)

**Fabian Renn-Giles & Dave Rowland, "Real-time 101" (ADC 2019, two parts)** [prior; search did not return the talk page]
- The talk covers the same rules, adds the "realtime/non-realtime mutation" patterns, and introduces the open-source **farbot** library. farbot provides `RealtimeObject<T, RealtimeObjectOptions::realtimeMutatable / nonRealtimeMutatable>` (one side mutates T, the other reads, with lock-free double-buffer or swap semantics) and FIFOs with configurable concurrency (single/multi producer/consumer) and full-queue policy (overwrite or fail). I could not confirm these details with a fetched source this session.

**Lock-free queues and reclamation**
- Supernova uses a lock-free stack as its ready queue and RW spinlocks for shared buses and buffers, with a global lock order. [read] — [ICMC 2011](https://tim.klingt.org/publications/icmc2011_supernova.pdf)
- JACK2 uses lock-free graph access, swapping the graph state so the RT thread never waits on graph edits. [snippet] — [jack2 repo](https://github.com/pim01/jack2)
- Tracktion Graph's lock-free player is real-time safe only if the supplied ThreadPool's wait and signal are real-time safe. [snippet] — [Tracktion docs](https://tracktion.github.io/tracktion_engine/classtracktion_1_1graph_1_1LockFreeMultiThreadedNodePlayer.html)
- Rust ecosystem [prior, not fetched]: `rtrb` (wait-free SPSC ring buffer), `ringbuf`, `crossbeam-epoch` (epoch-based reclamation), `basedrop` (deferred reclamation designed for audio: `Owned`/`Shared` smart pointers whose drop pushes onto a collector queue drained on a non-RT thread), `arc-swap`, `assert_no_alloc` (aborts or logs on allocation inside a marked scope).

**Priority inversion and allocation**
- Waiting on a mutex blocks the audio thread and leads to priority inversion. [read] — [Doumler 2020](https://timur.audio/using-locks-in-real-time-audio-processing-safely)
- On macOS, auxiliary real-time threads must join the audio workgroup. [snippet] — [Apple docs](https://developer.apple.com/documentation/audiotoolbox/adding-parallel-real-time-threads-to-audio-workgroups.md)

**Tooling: RealtimeSanitizer (LLVM; landed in Clang 20, 2024–25)**
- Mark RT entry points `[[clang::nonblocking]]` and compile with `-fsanitize=realtime`. At runtime it reports calls to malloc, free, pthread_mutex_lock "or anything else that could have a non-deterministic execution time." The docs describe its overhead as negligible. It shares the attribute with compile-time Function Effect Analysis (`-Wfunction-effects`). Violations can be suppressed with a scoped disabler or `RTSAN_OPTIONS` suppression files. [snippet] — [Clang RealtimeSanitizer docs](https://clang.llvm.org/docs/RealtimeSanitizer.html)
- Rust has an `rtsan-standalone` crate binding, but I did not verify it this session.

### Inferences
- For Rust: model "RT context" as a type or marker so audio-thread code cannot reach the allocator. Use `assert_no_alloc` in debug and rtsan in CI. Communicate through rtrb-style SPSC queues. Swap graph and plugin state via `arc-swap` or an epoch scheme, with drops deferred to a collector thread (basedrop pattern).
- Graph recompiles (topology changes, plugin insertions, PDC changes) should be built entirely off-thread and installed with one atomic pointer swap at a block boundary; the old graph is returned via a queue for destruction. This is the JACK2/Tracktion approach.

### Gaps
- I could not fetch Bencina's article text or the Renn-Giles/Rowland talk material in this session, so those bullets rest on prior knowledge.
- Doumler's other talks (CppCon 2015 "C++ in the Audio Industry"; ADC/CppCon "Thread synchronisation in real-time audio processing with RCU", 2022) were not fetched. They cover RCU for audio in more depth.

---

## 5. Plugin delay compensation (PDC) and sample-accurate automation/events

### Takeaway
Full-graph PDC computes, for each node, the maximum upstream latency over all paths, and inserts delay lines so every input to a summing point (buses, master, send returns) is aligned to the worst-case path. Ardour 6 (Robin Gareus, PhD thesis 2017) implements this and notes that the solution is unique: users cannot choose a shorter path. Sends need internal delay lines on both send and thru paths, and direct connections from paths of different latency into one port may be uncompensatable. Tracktion Graph inserts explicit latency nodes when the graph is built. Live-monitoring paths should be exempt or treated separately, since compensating them adds the full plugin latency to monitoring.

### Cited Findings
- Ardour 6 implemented full-graph latency compensation; Ardour 5 "[wrongly] always reports the worst-case latency." A track whose output is unconnected now lets its alignment "float" instead of compensating for the worst case. [snippet] — [Ardour discourse: On Delay Compensation & Routing](https://discourse.ardour.org/t/on-delay-compensation-recommendations-for-routing/104016); [jack-devel thread](https://jackaudio.org/mailing_list_archive/mail/1510961798.19908_0.ltw:2,/index.html); [Ardour commit](https://git.ardour.org/ardour/ardour/src/commit/a556e96ed06cf5d4555d02905c2357cdab0304a3)
- "Full graph latency compensation does not allow for options. There is a unique solution." Ardour aux-sends "include internal delay-lines, both for the send as well as the thru path." Two direct connections with different latencies into a common destination cannot be compensated. [snippet] — [Ardour discourse](https://discourse.ardour.org/t/on-delay-compensation-recommendations-for-routing/104016)
- Robin Gareus, PhD thesis (Université Paris 8, 2017): "Le 'Ardour DAW' : compensation de latence et systèmes ouverts de routage de signaux". [snippet] — [theses.fr 2017PA080116](https://theses.fr/2017PA080116)
- Ardour manual chapter on latency and latency compensation (capture/playback latency, port latency ranges). [snippet] — [Ardour manual](https://manual.ardour.org/synchronization/latency-and-latency-compensation/)
- JACK's port-latency API uses min/max latency ranges per port, propagated through the graph. [snippet] — [jack-devel "questions about latency ranges"](https://jackaudio.org/mailing_list_archive/mail/1510756424.5476_0.ltw:2,/index.html)
- Tracktion Graph: latency compensation is on by default, and building the graph adds latency nodes. Tracktion Engine 1.1 "fixes PDC in lots of tricky edge cases and reduces overall latency with sends and racks." [snippet] — [TE docs](https://tracktion.github.io/tracktion_engine/classtracktion_1_1graph_1_1LockFreeMultiThreadedNodePlayer.html); [TE 1.1 news](https://forum.juce.com/t/tracktion-engine-1-1-update-news/47544)
- REAPER's FX chain displays per-plugin latency and flags when it exceeds the buffer. [snippet] — [search summary of REAPER docs/forums](https://www.cockos.com/wiki/index.php/How_to_Compensate_for_Interface_Latency)

### Inferences
- Algorithm sketch (standard; consistent with Ardour and Tracktion):
  1. Topologically sort the graph.
  2. For each node, set `in_lat(n) = max over preds p of out_lat(p)`.
  3. For each input edge, insert a delay of `in_lat(n) - out_lat(p)`.
  4. Set `out_lat(n) = in_lat(n) + plugin_latency(n)`.
  5. Shift playback sources earlier by the delay of their path to the master: read ahead on the timeline, so recorded and played material stays aligned.
  - Automation and events for a node must be time-shifted by the same `in_lat` so parameter changes line up with the delayed audio.
- Sample-accurate automation: split each block at event timestamps, or pass timestamped events and parameter ramps to plugins as CLAP and VST3 do. Note that render-ahead (section 2) means automation must be evaluated on the render-ahead timeline, not wall-clock.

### Gaps
- I found no academic paper on sample-accurate automation scheduling algorithms. Practice is defined by plugin APIs (CLAP event lists, VST3 parameter queues with sample offsets, AU parameter ramping), which were not fetched this session.
- Handling of latency that changes at runtime (a plugin reporting new latency) was not covered by a fetched source beyond the JUCE forum title "AudioProcessorGraph PDC and changing latency".

---

## 6. Hybrid schemes: live paths at small buffer, pre-rendered paths at large buffer

### Takeaway
Yes. This is shipping practice in at least two major DAWs, though not in academic literature. **Cubase/Nuendo ASIO-Guard** explicitly runs two paths: a real-time path at the hardware buffer for monitored and record-enabled tracks and external FX, and an ASIO-Guard path that prefetches all other tracks with a buffer several times larger. Tracks move between paths instantly when monitoring or arm is toggled. **REAPER Anticipative FX** renders non-armed tracks ahead (default 200 ms) on worker threads, and armed or monitored tracks run in real time. Logic Pro's "live track" vs prefetched tracks behavior is the same idea, but I found no source for it here. I found no peer-reviewed paper formalizing or measuring dual-buffer or anticipative scheduling.

### Cited Findings
- Steinberg, "Details on ASIO-Guard in Cubase and Nuendo": the real-time path handles record-enabled and monitored tracks plus external instruments and effects. The ASIO-Guard path "processes tracks that are not receiving live input. Uses a larger buffer (often several times bigger than the real-time buffer). Pre-calculates audio data ahead of time and stores it in a prefetch queue." "If you enable monitoring on a track, Cubase/Nuendo instantly moves it from the ASIO-Guard path to the real-time path – the same applies to VSTi tracks when record-enabled." "High ASIO-Guard levels lead to an increased ASIO-Guard latency." [snippet] — [steinberg.help: Details on ASIO-Guard](https://www.steinberg.help/r/details-on-asio-guard-in-cubase-and-nuendo); [Cubase 10 manual: ASIO-Guard](https://steinberg.help/cubase_pro_artist/v10/en/cubase_nuendo/topics/optimizing/asio_guard_c.html)
- ASIO-Guard latency figures conflict in user reports: one claims High = 64x the buffer (64 → 4096 samples), another claims High adds 106 ms. Users report that the latency affects playback start and response to edits, not round-trip monitoring latency. [snippet, anecdotal] — [Steinberg forum](https://forums.steinberg.net/t/asio-guard-does-it-help-to-wait-for-it-to-pre-process-stuff/157983); [ASIO-Guard discussion](https://forums.steinberg.net/t/asio-guard-discussion/621542?page=2)
- Cubase 14's Audio Performance Monitor measures real-time and prefetch (ASIO-Guard) thread load separately. [snippet] — [steinberg.help: New Audio Performance Monitor in Cubase 14](https://www.steinberg.help/r/new-audio-performance-monitor-in-cubase-14/nuendo-14)
- REAPER render-ahead: default 200 ms, 50+ ms recommended. Armed or monitored tracks run in the RT callback, and many armed tracks concentrate onto one core. [snippet] — [Cockos wiki](https://www.cockos.com/wiki/index.php/Preferences_Audio_Buffering); [gearspace](https://gearspace.com/threads/anticipative-effects-processing.567202/)
- Pipelined multiprocessor designs (FTS, pd~) are a related academic lineage: they accept one-block delays across partitions. [read] — [Blechmann ICMC 2011](https://tim.klingt.org/publications/icmc2011_supernova.pdf)

### Inferences
- Design implications for a new engine:
  - Partition the graph each time topology or arm/monitor state changes. The **live set** is every node reachable from a live input (audio in, armed MIDI) plus everything downstream to the outputs: buses, master, and send returns they feed.
  - The **prefetch set** is everything else. Render it ahead in large chunks (for example 1024–8192 samples) on worker threads at lower real-time priority, into per-node ring buffers that the live graph reads at the hardware block rate.
  - Mixed nodes such as the master bus get prefetched inputs plus live inputs, and stay in the live set.
- Costs to manage:
  - Parameter and automation changes on prefetched nodes are delayed by the prefetch depth unless the buffered audio is invalidated, re-rendered from the change point, and crossfaded.
  - Moving a track into the live set when it is armed needs state handoff (plugin state is continuous, so you cannot run the same instance on both timelines) and a glitch-free splice.
  - Prefetched paths need PDC alignment across the boundary.
  - Plugins that are not reentrant or that depend on wall-clock time (hardware inserts, external FX) must stay live, as Cubase does.
- Throughput benefit: large prefetch blocks amortize per-block overheads (wakes, dispatch, cache warm-up) that dominate at 32–64 samples (sections 1 and 3). The prefetch set can also be scheduled with relaxed, throughput-oriented work-stealing, while the small live set uses the low-latency spin scheduler.

### Gaps
- I found no academic paper, DAFx/ICMC/AES or otherwise, that formalizes or measures dual-buffer, anticipative or hybrid live/prefetch scheduling. This looks like an unpublished industrial technique.
- I found no official Apple documentation for Logic's equivalent ("live mode" for the selected track) in this session.
- I found no measured data on CPU headroom gained by ASIO-Guard or Anticipative FX at specific buffer sizes, only qualitative vendor claims and anecdotes.
