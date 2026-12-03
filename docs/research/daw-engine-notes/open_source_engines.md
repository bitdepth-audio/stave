# Open-source DAW / audio-engine graph internals (prior art for a low-latency Rust DAW engine)

Snapshot pinned 2026-11-29. Source revisions read directly (raw files fetched and grepped):
- Tracktion Engine `develop` @ `691df2a8` (2026-11-26). Base: `https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/` (abbreviated below as **TE/**)
- Ardour `master` @ `004f3981` (2026-11-28). Base: `https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/` (**AR/**)
- Zrythm `master` @ `13b16ed3` (2026-11-21). Base: `https://github.com/zrythm/zrythm/blob/13b16ed351bd06dd1762252a1f0827e8cc1ff9d1/` (**ZR/**)
- JUCE `develop` @ `3306d6b1` (2026-11-27; latest release tag 9.0.6). Base: `https://github.com/juce-framework/JUCE/blob/3306d6b1c2336b560861ecacd4394e8364f35aca/` (**JU/**)
- Firewheel `main` @ `964455da` (2026-11-27, crate version 0.15.0). Base: `https://github.com/BillyDM/firewheel/blob/964455da1bcf067cd353f155dc628234ee7e8819/` (**FW/**)
- Dropseed `dev-(old)` @ `3aa9e882` (2022-12-31; the GitHub repo is archived). Base: `https://github.com/MeadowlarkDAW/dropseed/blob/3aa9e8822d49a791d0e549e481991494a8d4dc40/` (**DS/**)

## Q1. tracktion_graph: Node / NodePlayer / ThreadPool, pool strategies, and off-thread prepare plus hot-swap

### Takeaway
tracktion_graph separates graph structure from playback. You build a tree of `Node`s, `transform()` it until it stops changing (this is where latency nodes and send/return links are inserted), and flatten it into `orderedNodes`. All of that happens off the audio thread. The result is wrapped in a `PreparedNode` and published to the audio thread through a `LockFreeObject` that is lock-free on the reader side. At run time each node carries an atomic count of inputs still pending. Nodes whose count reaches zero go into an MPMC FIFO (`rigtorp::MPMCQueue`). The audio thread and the worker threads drain that FIFO, and how idle workers wait is chosen with `ThreadPoolStrategy` (six variants).

### Cited Findings
- **Original problems the rewrite set out to fix** (Rowland's design-doc series, April 2020):
  - The old PDC "shifted time forward" so latent paths read source material from the future. That broke for chains of sends into returns into sends, and it made the start of the timeline unreachable: with a 0.2 s plugin latency, playback starting at 0 first plays audio from 0.2 s.
  - Send/return in the multithreaded track graph needed double-buffering plus one block of latency, which forced fixed block sizes.
  - Multithreading was per track, so Racks ran single-threaded.
  - Stated aims: separate structure from processing, scale threads independently of graph complexity, allow any block size up to the prepared maximum, hand nodes empty buffers so they can "add in", and support a float or double pipeline.
  - Source: [TE/modules/tracktion_graph/docs/tracktion_graph_part_1_introduction.md](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_graph/docs/tracktion_graph_part_1_introduction.md)
- **Node API** ([TE/modules/tracktion_graph/tracktion_graph/tracktion_Node.h](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_graph/tracktion_graph/tracktion_Node.h)):
  - Virtuals: `transform(TransformOptions&) -> TransformResult`, `getDirectInputNodes()`, `getInternalNodes()`, `getNodeProperties()`, `isReadyToProcess()`, `prepareToPlay(const PlaybackInitialisationInfo&)`, `prefetchBlock(Range<int64_t>)`, `preProcess(...)` and `process(ProcessContext&)`.
  - `NodeProperties` is `{hasAudio, hasMidi, numberOfChannels, latencyNumSamples, nodeID}`.
  - `PlaybackInitialisationInfo` carries `nodeGraphToReplace` (the old graph, so state can be carried across) plus optional pooled `allocateAudioBuffer`/`deallocateAudioBuffer` callbacks.
  - Buffer hints: `NodeOptimisations{ClearBuffers, AllocateAudioBuffer}` and `ShareOutputBuffer`.
  - `VertexOrdering` supports pre-, post-, reverse-pre-, reverse-post-, BFS and reverse-BFS orderings.
  - Audio is a `choc::buffer::ChannelArrayView<float>`; MIDI is a `tracktion_engine::MidiMessageArray`.
- **Minimal NodePlayer** (design doc part 3):
  - `prepareToPlay` visits every node, calls `initialise`, then visits again, because initialise can change the topology.
  - `process` calls `prepareForNextBlock()` on all nodes, then sweeps repeatedly, processing any node that is `!hasProcessed() && isReadyToProcess()` until a sweep processes nothing.
  - Source: [tracktion_graph_part_3_nodeplayer.md](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_graph/docs/tracktion_graph_part_3_nodeplayer.md)
- **`LockFreeMultiThreadedNodePlayer`** ([.h](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_graph/tracktion_graph/tracktion_LockFreeMultiThreadedNodePlayer.h) / [.cpp](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_graph/tracktion_graph/tracktion_LockFreeMultiThreadedNodePlayer.cpp)):
  - The default worker count is `hardware_concurrency() - 1`.
  - The ready queue is `LockFreeFifo<Node*>`, a wrapper around `rigtorp::MPMCQueue`.
  - Each `PlaybackNode` holds `std::atomic<size_t> numInputsToBeProcessed`, `hasBeenQueued` and `hasBeenDequeued`, plus a list of `outputs`.
  - `resetProcessQueue` reloads every count from `numInputs` and enqueues the nodes whose count is zero.
  - After processing a node, `updateProcessQueueForNode` runs `fetch_sub(1, acq_rel)` on each output. An output that hits zero becomes ready. The last ready output is returned so the same thread processes it next (a cache-locality "chain" optimisation; `RETURN_MID_NODES_OPTIMISATION` is a variant). Other ready outputs are enqueued and `numNodesQueued` is incremented.
  - The audio thread also takes work: it loops `processNextFreeNode` until `rootNode->hasProcessed()`.
  - With 0 threads, or a graph of one node, it processes `orderedNodes` serially.
  - `process()` takes a `RealTimeSpinLock` with `try_to_lock` and bails out if the lock is held, so the audio thread never blocks.
- **Hot-swap:**
  - `setNode()` calls `node_player_utils::prepareToPlay(node, oldGraph, ...)` on the calling (non-RT) thread, which runs the transform and initialise passes. `postNewGraph` then stable-sorts so nodes that are already ready come first, builds the output lists and pre-reserves an optional `AudioBufferPool`. Finally it calls `preparedNodeObject.pushNonRealTime(std::move(newPreparedNode))`.
  - On the next callback the audio thread obtains the object through `getScopedAccess()`, which calls `retainRealTime`. That does a `try_lock` and swaps any pending object in with `pendingObject.exchange(nullptr)`.
  - A retired `PreparedNode` is handed back to the non-RT caller. The caller runs `threadPool->waitForThreadsToQuiesce()`, which watches `numActiveProcessCalls`, a seq_cst counter that brackets every pool-thread access, before destroying it.
  - Sources: same .cpp; [TE/modules/tracktion_graph/utilities/tracktion_LockFreeObject.h](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_graph/utilities/tracktion_LockFreeObject.h)
- **`LockFreeObject` contract** (header doc):
  - Lock-free for the RT reader. `pushNonRealTime` "may have to wait for the real time access to complete".
  - Objects are heap-allocated and stable once swapped in, never mutated again, and the retired object is returned to the caller of the next push for deferred destruction.
  - `RealTimeSpinLock`: "only try_lock should be called from a real-time thread"; its non-RT `lock()` spins with CPU pause. Source: [tracktion_RealTimeSpinLock.h](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_graph/utilities/tracktion_RealTimeSpinLock.h)
- **`ThreadPoolStrategy`** ([tracktion_NodePlayerThreadPools.h](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_graph/tracktion_graph/tracktion_NodePlayerThreadPools.h)) has six variants: `conditionVariable`, `realTime` ("pause, yield and sleeps"), `hybrid` ("avoiding CVs on the audio thread"), `semaphore`, `lightweightSemaphore` ("semaphore/spin") and `lightweightSemHybrid`.
- **How each strategy waits** ([tracktion_NodePlayerThreadPools.cpp](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_graph/tracktion_graph/tracktion_NodePlayerThreadPools.cpp)):
  - `ThreadPoolRT::wait()` uses a `thread_local pauseCount`: fewer than 50 iterations does two CPU pauses each, fewer than 100 does `yield`, fewer than 150 does `sleep_for(1ms)`, fewer than 200 does `sleep_for(5ms)`, then the count resets.
  - `ThreadPoolHybrid` and `ThreadPoolSemHybrid` pause for 25 iterations, yield until 50, then block on a CV or semaphore with a timed wait.
  - On the audio thread, `waitForFinalNode()` only pauses.
  - Every pool calls `createThreads(numThreads, juce::AudioWorkgroup)`. Each worker calls `tryToUpgradeCurrentThreadToRealtime(juce::Thread::RealtimeOptions)` and `workgroup.join(token)`, so on macOS the workers join the device's Audio Workgroup.
- **Rowland's ADC 2020 slides ("Introducing Tracktion Graph")**:
  - A "fully real-time implementation means no system calls (locks, CVs, events etc.)", which "requires worker threads spinning on the FIFO". Brief yields or sleeps are "very difficult to get them to wake up at the right time". CV-based sleeping is "NOT REAL-TIME SAFE!".
  - Thread count is a "trade-off between CPU use and throughput".
  - The new graph "fixes PDC in complex situations" and gave "improved CPU performance (20% faster)".
  - Continuity problem: latent nodes hold history, so "any history buffers will need to be persisted between graphs… each node must be uniquely identifiable and the same between graphs".
  - Sources: [slides PDF](https://github.com/drowaudio/presentations/blob/master/ADC%202020%20-%20Introducing%20Tracktion%20Graph/Introducing%20Tracktion%20Graph.pdf), [video](https://youtu.be/Mkz908eP_4g), [talk index](https://github.com/drowaudio/presentations)
- **Continuity in code:** `PluginNode::replaceLatencyProcessorIfPossible(nodeGraphToReplace)` finds the old node with the same `nodeID` and adopts its `latencyProcessor`, so delay-line contents survive a graph rebuild. Source: [TE/modules/tracktion_engine/playback/graph/tracktion_PluginNode.cpp](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_engine/playback/graph/tracktion_PluginNode.cpp)
- **Where the engine builds graphs:** `EditNodeBuilder.cpp` turns an Edit (the model) into Nodes, using `SendNode`/`ReturnNode`/`AuxSendNode`/`InsertNode`/`RackReturnNode`. Source: [TE/modules/tracktion_engine/playback/graph/tracktion_EditNodeBuilder.cpp](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_engine/playback/graph/tracktion_EditNodeBuilder.cpp)
- **Related Rowland talks (lessons, pitfalls):**
  - "Lock-free queues in the multiverse of madness": ADC 2025 ([video](https://youtu.be/zA6kcyze1hc)) and C++ Online 2026 ([video](https://youtu.be/eHmjkFdQl00)).
  - "Why you Shouldn't Write a DAW", ADC 2023 ([video](https://youtu.be/GMlnh6_9aTc)).
  - "Optimising a Real-time Audio Processing Library", ADC 2022 ([video](https://youtu.be/FpymA7NLNDs)).
  - Index: [drowaudio/presentations](https://github.com/drowaudio/presentations)

### Inferences
- The tracktion design is essentially "Ardour's refcount/trigger model plus a tunable wait policy". It differs from Ardour in two ways: the audio-callback thread itself processes nodes, and a spin/yield phase comes before any kernel wait. For a Rust engine, the `ThreadPoolStrategy` set is a ready-made benchmark matrix for spin, yield, hybrid and semaphore waiting.
- Returning one ready successor to the current thread instead of enqueuing it is a cheap locality win worth copying.
- Deferred destruction of retired graphs, done by quiescence counting instead of reference counting on the RT side, maps onto a Rust epoch or "collector" pattern.

### Gaps
- I could not watch the ADC 2020 or 2025 videos. The talk claims above come from the slide PDF only. The full body of `node_player_utils::prepareToPlay`, which lives outside the files I fetched, was not read; it presumably runs the transform-until-stable loop and the latency balancing.
- The repo contains no published benchmark numbers comparing the six ThreadPoolStrategies.

## Q2. Ardour: route graph sort, process threads (trigger/terminal model), Butler disk I/O, latency, macOS workgroups

### Takeaway
Ardour topologically sorts routes with Kahn's algorithm (`graph_edges.cc`). A cycle means "FeedbackDetected", and the old graph is kept. The sorted routes are wrapped in an immutable `GraphChain` that is published as a `shared_ptr`; the last release is deleted on the Butler thread via `rt_safe_delete`.

The process threads form a Robin Gareus / Paul Davis design:
- Initial-trigger nodes are pushed into an MPMC queue.
- Each node's atomic refcount, decremented by its upstream nodes, decides when it becomes ready.
- A terminal refcount detects the end of the cycle.
- Idle workers sleep on a semaphore. The waker signals at most min(idle+1, queued) of them.

Disk I/O runs on the Butler thread, which refills per-track playback ring buffers in chunks and flushes capture buffers. Latency compensation is computed per route by walking processors in reverse, setting delay lines in sends, internal returns and disk-reader playback offsets. On macOS, process threads get Mach time-constraint policy and join the CoreAudio AUHAL `os_workgroup`.

### Cited Findings
- **Graph sort:** `ARDOUR::topological_sort(GraphNodeList&, GraphEdges&)` is documented as "Do the sort: algorithm is Kahn's" and returns failure on cycles. Source: [AR/libs/ardour/graph_edges.cc](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/graph_edges.cc)
- **`Session::resort_routes_using` and `rechain_process_graph`** ([AR/libs/ardour/session.cc](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/session.cc) ~L2570–2715):
  - These run on the GUI thread or from the engine on connection changes.
  - On success with more than one DSP thread: `_graph_chain = std::shared_ptr<GraphChain>(new GraphChain(g, edges), std::bind(&rt_safe_delete<GraphChain>, this, _1))`. The code comments that "It was never rt-safe to re-chain the graph… the last reference [may] be held by the process-callback. So we delegate deletion to the butler thread."
  - On a sort failure the old graph is kept and `FeedbackDetected()` is emitted.
  - IOPlug pre and post chains are built separately (`_io_graph_chain[0/1]`).
- **`GraphChain` constructor** ([AR/libs/ardour/graph.cc](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/graph.cc) ~L604):
  - For each node it builds a per-chain activation set (the downstream nodes) and an `_init_refcount` (the number of direct feeders). Both are stored in `SerializedRCUManager` maps keyed by `GraphChain*` (`GraphActivision`), so old and new chains can coexist.
  - Nodes with no inputs go into `_init_trigger_list`, and nodes with no outputs are counted in `_n_terminal_nodes`.
  - The code comments that "the process graph chain does not require a topologically-sorted list". The sorted list is also used for single-threaded processing.
- **Run loop** ([graph.cc](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/graph.cc), [graph.h](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/ardour/graph.h), [graphnode.cc](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/graphnode.cc)):
  - State: `PBD::MPMCQueue<ProcessNode*> _trigger_queue`, `std::atomic<uint32_t> _trigger_queue_size`, `PBD::Semaphore _execution_sem`, `_callback_start_sem`, `_callback_done_sem`, `std::atomic<uint32_t> _idle_thread_cnt` and `_terminal_refcnt`.
  - `prep()` resets each node's `_refcount = init_refcount(chain)` and `_terminal_refcnt`, then pushes `_init_trigger_list`.
  - `GraphNode::run()` calls `process()` then `finish()`. `finish()` calls `trigger()` on each downstream node, or `reached_terminal_node()` if the node feeds nothing.
  - `GraphNode::trigger()` does `atomic_dec_and_test(_refcount)` and, at zero, `_graph->trigger(this)`, which pushes to the queue.
  - `run_one()` pops work, wakes `min(idle_cnt+1, work_avail) - 1` sleepers via `_execution_sem.signal()`, otherwise increments the idle count and waits on the semaphore. It also calls `Temporal::TempoMap::fetch()`, with the comment that this can let "each thread use a different tempo-map in a given cycle", a known wart.
  - The last terminal node signals `_callback_done_sem`, spins on `sched_yield()` until all workers are idle, then blocks on `_callback_start_sem` for the next cycle and runs `prep()` itself.
  - The engine's process callback signals start and waits on done. `main_thread()` then becomes a normal worker.
- **Threads:**
  - `reset_thread_list()` creates `how_many_dsp_threads()` threads via `AudioEngine::create_process_thread` (one `main_thread` and N-1 `helper_thread`s), under `process_lock`.
  - Each thread gets a per-thread `SessionEvent` pool (size 64) and its own `ProcessThread` buffers.
  - `suspend_rt_malloc_checks()` brackets allocation at thread start.
  - Source: [graph.cc L105–135, L350–432](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/graph.cc)
- **Butler** ([AR/libs/ardour/butler.cc](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/butler.cc), [butler.h](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/ardour/butler.h)):
  - On Linux the thread sets I/O priority to RT class (`SYS_ioprio_set`).
  - It receives requests (Run, Pause, Quit) over a `CrossThreadChannel` pipe.
  - Transport work (`butler_transport_work`, i.e. locate or stop) takes priority.
  - For each active track it pushes `tr->do_refill()` into an `IOTaskList`, a parallel I/O task pool, then calls `flush_tracks_to_disk_normal`. It restarts if transport work arrives mid-pass.
  - It also empties `pool_trash` (cross-thread event pools) and runs `_delegated_work` (an `MPMCQueue<sigc::slot<void>>`; `delegate()` pushes and `summon()`s). This is the general "defer to a non-RT thread" mechanism.
- **Disk buffers** ([AR/libs/ardour/ardour/disk_io.h](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/ardour/disk_io.h), [disk_reader.cc](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/disk_reader.cc), [disk_io.cc](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/disk_io.cc)):
  - Playback uses `PBD::PlaybackBuffer<Sample>`, capture uses `PBD::RingBufferNPT<Sample>` and MIDI uses `MidiRingBuffer`.
  - Playback buffer size is `max(_chunk_samples*2, butler->audio_playback_buffer_size())`.
  - The RT disk reader asks for the Butler when write space is at least half the buffer size (one case) or at least `_chunk_samples`.
  - Presets: Small has 65536-sample read/write chunks and 5 s buffers; Medium has 262144 read / 131072 write chunks and 10 s buffers; Large is also defined.
  - The disk reader applies declick fades on transport start, stop and loop (`_declick_amp`, `loop_declick_in/out`).
- **Latency computation** ([AR/libs/ardour/route.cc](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/route.cc) `Route::update_signal_latency` ~L4767):
  - Walks `_processors` in reverse, accumulating `l_out += effective_latency()`, and calls `set_output_latency(l_out)` on each processor.
  - Sets `LatentSend::set_delay_in(l_out + _output_latency)` and `Send::set_delay_out(target connected playback latency)`.
  - Sidechain port latencies are set as playback latency.
  - `InternalReturn`'s playback offset is `_signal_latency + _output_latency`.
  - Unconnected outputs are aligned "as if connected to master".
  - `DelayLine::set_delay` needs the process lock. When it is not held, the code only flags `delayline_update_needed`.
- **Session level** ([session.cc](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/session.cc) ~L7386–7680):
  - `update_route_latency(playback, ...)` iterates routes in graph order, reversed for playback, tracking `_worst_route_latency`. It repeats up to 5 times if `_send_latency_changes` (aux sends, or Mixbus's 3 levels).
  - `set_worst_input_latency()` takes the maximum of `input()->latency()` across tracks.
  - `update_latency_compensation` uses `_update_latency_lock` with TryLock, because it can be called concurrently. It is called from the backend latency callback (`AudioEngine::latency_callback`, matching JACK's latency API).
- **Gareus's design notes (Ardour 6):**
  - Full-graph latency compensation; aux sends contain delay lines on both send and thru paths.
  - Limitation: "Direct connections from one source to multiple destinations with different latencies cannot be compensated" because no backend supports a "delay in the wire".
  - Advice: "Prefer aux-sends over direct connections. Avoid one-to-many direct connections (many-to-one is fine)."
  - The thesis is referenced for read-ahead/write-behind.
  - Sources: [Ardour blog / discourse, R. Gareus, 2020-05-28](https://discourse.ardour.org/t/on-delay-compensation-recommendations-for-routing/104016); thesis: [Gareus, "Latency Compensation and Anywhere-to-Anywhere Signal Routing Systems" (2017-12)](https://gareus.org/misc/thesis-p8/2017-12-Gareus-Lat.pdf)
- **macOS realtime and workgroups:**
  - `CoreAudioBackend::create_process_thread` asks `_pcmio->workgroup(td->_workgroup)` (guarded by `MAC_OS_X_VERSION_MAX_ALLOWED >= 110000`). The new thread calls `os_workgroup_join` and handles the already-in-a-workgroup, invalid and failure cases, then calls `os_workgroup_leave` on exit.
  - The `ThreadData` passes the period in ns, `1e9 * samples_per_period / samplerate`.
  - Sources: [AR/libs/backends/coreaudio/coreaudio_backend.cc ~L780–830](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/backends/coreaudio/coreaudio_backend.cc)
- **Mach time-constraint policy:** `pbd/pthread_utils.cc` sets `THREAD_TIME_CONSTRAINT_POLICY` with `period = period_clk`, `computation = 0.9*period`, `constraint = 0.95*period`, `preemptible = true`. Source: [AR/libs/pbd/pthread_utils.cc ~L470–535](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/pbd/pthread_utils.cc)

### Inferences
- Ardour's model puts a kernel semaphore wake on the critical path whenever a worker sleeps. Tracktion avoids that by spinning first.
- Ardour avoids allocation in the swap by building the chain off-thread. Keying per-node activation data by chain pointer is how old and new chains coexist without mutating nodes in use; a Rust design gets the same effect by giving each compiled schedule its own counter arrays.
- Ardour treats the graph unit as a **route**, not a processor, so parallelism is per track or bus. Intra-route plugin chains are serial.

### Gaps
- `libs/ardour/route_graph.cc` returned empty at this revision; the sort now lives in `graph_edges.cc`. I did not read `disk_writer.cc` capture alignment or the exact `DiskReader::set_playback_offset` and preroll logic in detail.
- I did not read the thesis PDF itself, so page-level claims (for example the read-ahead/write-behind details) are unverified.

## Q3. Plugin delay compensation (PDC) across engines

### Takeaway
Three patterns appear:
- **Tracktion and JUCE:** insert delay nodes or delay ops on the shorter parallel inputs at every summing point, a local max-input-latency rule propagated through the graph.
- **Ardour and Zrythm:** compute route-level playback latency backwards from outputs and offset each track's disk read and timeline position (read early, "preroll"). Sends and returns carry explicit delay lines.
- **Dropseed (old):** generate delay-compensation tasks for audio, notes and automation in the compiled schedule.

### Cited Findings
- **Tracktion `SummingNode`** ([TE/.../nodes/tracktion_SummingNode.h](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_graph/tracktion_graph/nodes/tracktion_SummingNode.h)):
  - Reports `latencyNumSamples = max(input latencies)`.
  - In `transform()`, `createLatencyNodes()` wraps each input whose latency is below the maximum in `makeNode<LatencyNode>(input, maxLatency - nodeLatency)` and returns `TransformResult::connectionsMade`.
  - It can be disabled with `options.disableLatencyCompensation` (the player API is `setLatencyCompensationEnabled`).
- **Tracktion `LatencyNode`:** a delay node with `AllocateAudioBuffer::yes`. Source: [tracktion_LatencyNode.h](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_graph/tracktion_graph/nodes/tracktion_LatencyNode.h)
- **Tracktion sends and returns:**
  - In `ReturnNode::findSendNodes`, a return collects all `SendNode`s with matching `busID` from `options.postOrderedNodes` (cached in `TransformCache`). It drops sends that would feed back into itself, wraps each send in a `GainNode` with the send's gain function, and sums them, so latency balancing applies through the summing node.
  - This replaces the old double-buffered, one-block-latency send model.
  - Source: [TE/modules/tracktion_graph/tracktion_graph/tracktion_TestNodes.h ~L538–730](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_graph/tracktion_graph/tracktion_TestNodes.h)
  - The engine uses these through `EditNodeBuilder` (aux send/return by `busNumber`, sidechains by bus ID).
- **Tracktion `PluginNode`:**
  - Adds the plugin's latency to its input latency.
  - Shifts automation reads by `automationAdjustmentTime = -latency` so latent plugins read the correct automation.
  - When bypassed it runs a `LatencyProcessor` on audio and MIDI so the bypass path keeps the same latency. A code comment says "a slightly better approach would be to crossfade".
  - Source: [tracktion_PluginNode.cpp](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_engine/playback/graph/tracktion_PluginNode.cpp)
- **Rowland's "Why you Shouldn't Write a DAW" PDC slide** lists the hard parts: sync with live input recording, plugins reading the correct automation values and timeline timestamps, aux buses ("extra complicated") and bypassing ("extra extra complicated"). Source: [ADC 2023 slides](https://github.com/drowaudio/presentations/blob/master/ADC%202023%20-%20Why%20you%20Shouldn't%20Write%20a%20DAW/Why%20you%20Shouldn't%20Write%20a%20DAW.pdf)
- **JUCE `AudioProcessorGraph`** ([JU/modules/juce_audio_processors_headless/processors/juce_AudioProcessorGraph.cpp](https://github.com/juce-framework/JUCE/blob/3306d6b1c2336b560861ecacd4394e8364f35aca/modules/juce_audio_processors_headless/processors/juce_AudioProcessorGraph.cpp); the file moved to the new `juce_audio_processors_headless` module):
  - `RenderSequenceBuilder` computes `getNodeDelay(nodeID)` as the maximum over sources.
  - When inputs with different delays are mixed, it emits `DelayChannelOp(chan, maxLatency - nodeDelay)` ops into the flat `GraphRenderSequence`.
  - `totalLatency` becomes the graph's own `setLatencySamples`.
- **Ardour:** see Q2. It uses delay lines in `LatentSend` (`set_delay_in/out`), `InternalReturn` playback offsets, and a per-route `_signal_latency`. Track disk readers read ahead by the route's output latency. One-to-many direct connections cannot be compensated.
- **Zrythm** ([ZR/src/dsp/graph_node.h](https://github.com/zrythm/zrythm/blob/13b16ed351bd06dd1762252a1f0827e8cc1ff9d1/src/dsp/graph_node.h)):
  - Each node stores `playback_latency_`, `capture_latency_` and `route_playback_latency_`, with comments citing "Page 116 of 'The Ardour DAW - Latency Compensation and…'" (the Gareus thesis).
  - `set_route_playback_latency(dest_latency)` is recursive.
  - `compensate_latency(time_nfo, remaining_preroll_frames, ...)` "adjusts the time info based on the difference between route playback latency and remaining preroll frames".
  - The graph exposes `get_max_route_playback_latency()` over trigger nodes.
- **Dropseed (old)** schedules dedicated delay-compensation tasks: `src/processor_schedule/tasks/delay_comp_task/{audio_delay_comp.rs, note_delay_comp.rs, automation_delay_comp.rs}`, plus `graph/compiler/delay_comp_task.rs` and `shared_pools/delay_comp_node_pool.rs`. Notes and automation are delayed as well as audio. Source: [DS tree @ dev-(old)](https://github.com/MeadowlarkDAW/dropseed/tree/3aa9e8822d49a791d0e549e481991494a8d4dc40/src/processor_schedule/tasks/delay_comp_task)
- **MeadowlarkDAW/audio-graph README** (archived): "Delay compensation is automatically added to each needed input buffer inside the schedule"; "Multithreaded schedules are not yet implemented." Source: [audio-graph](https://github.com/MeadowlarkDAW/audio-graph)
- **Firewheel** has no automatic PDC. It ships a manual `delay_compensation` node ([FW/crates/firewheel-nodes/src/delay_compensation.rs](https://github.com/BillyDM/firewheel/blob/964455da1bcf067cd353f155dc628234ee7e8819/crates/firewheel-nodes/src/delay_compensation.rs)).

### Inferences
- Per-summing-point delay insertion (Tracktion, JUCE) handles arbitrary DAGs including sends, and it composes with bus-to-bus chains. Its cost is extra delay buffers on every short branch.
- Ardour's read-early approach keeps source paths delay-free, which suits disk-sourced tracks, but needs explicit handling for sends and fails for one-to-many direct connections.
- A new engine can combine them: offset sources (clips and automation are known in advance) and insert delays only where live or computed signals merge.
- Delay state must survive graph swaps. Tracktion does this by node ID.
- Automation and MIDI need delay compensation too (Tracktion's `automationAdjustmentTime`, Dropseed's note and automation delay tasks).

### Gaps
- I did not verify how JUCE handles MIDI delay in `DelayChannelOp` (whether the MIDI channel index is included) or how it treats feedback.

## Q4. Lock-free automation and parameter delivery, and sample accuracy

### Takeaway
Engines evaluate automation on the audio thread from immutable or RCU data and split blocks at events:
- **Ardour** splits each plugin's run at automation-event boundaries (except VST3 and fixed-block plugins), guarded by a TryLock.
- **Tracktion** uses fixed fine-grain sub-blocks of 128 samples at 44.1 kHz, scaled with sample rate.
- **Firewheel** sends grouped events over a ring buffer and processes nodes in sub-chunks at each scheduled event time.
- **nih-plug** (plugin side) optionally splits buffers at parameter changes.

### Cited Findings
- **Ardour `PluginInsert::automate_and_run`** ([AR/libs/ardour/plugin_insert.cc ~L1410–1490](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/plugin_insert.cc)):
  - Takes `control_lock()` with `PBD::Mutex::TryLock`. If it fails, it runs without automation.
  - If the plugin `requires_fixed_sized_buffers()` or is `ARDOUR::VST3`, it does not split.
  - Otherwise it loops over `find_next_event()` and calls `connect_and_run(..., cnt, offset)` for each segment, including handling for loop ranges and BeatTime events that land on the same sample (timeout 8).
- **Ardour MIDI injection:** `Plugin::connect_and_run` merges `_immediate_events` (a ring buffer) into the MIDI buffer and tracks notes to resolve stuck notes on transport stop (`_resolve_midi` is an atomic `compare_exchange`). Source: [AR/libs/ardour/plugin.cc ~L412](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/plugin.cc)
- **Tracktion `PluginNode`:** if `shouldUseFineGrainAutomation(plugin)` is true, `subBlockSizeToUse = max(128, 128 * round(sampleRate/44100))`. Each sub-block calls `plugin->applyToBufferWithAutomation` with a sub-range of edit time, and MIDI timestamps are re-based per sub-block. Source: [tracktion_PluginNode.cpp L17–30, L121, L194–262](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_engine/playback/graph/tracktion_PluginNode.cpp)
- **Firewheel events:**
  - `ContextToProcessorMsg::{EventGroup(Vec<NodeEvent>), NewSchedule(Box<ScheduleHeapData>), SetFlags, SetTransportState, ClearScheduledEvents}` go over `ringbuf::HeapRb`.
  - The processor returns allocations for non-RT drop via `ProcessorToContextMsg::{DropEventGroup, DropSchedule, ...}`.
  - `update()` flushes events "as a group… [so] events that are expected to happen on the same process cycle don't happen on different process cycles".
  - Sources: [FW/crates/firewheel-graph/src/processor.rs ~L242–262](https://github.com/BillyDM/firewheel/blob/964455da1bcf067cd353f155dc628234ee7e8819/crates/firewheel-graph/src/processor.rs), [DESIGN_DOC.md](https://github.com/BillyDM/firewheel/blob/964455da1bcf067cd353f155dc628234ee7e8819/DESIGN_DOC.md)
- **Firewheel scheduled events:**
  - `NodeEvent { time: Option<EventInstant>, ... }`. Time can be in seconds, samples or musical units (`EventDelay::DelayUntilSeconds(clock_now()+d)`).
  - The event scheduler's `process_node` will "process in sub-chunks for each new scheduled event".
  - Parameters are patched via `ParamData` (diff/patch macros).
  - Sources: [FW/crates/firewheel-core/src/event.rs](https://github.com/BillyDM/firewheel/blob/964455da1bcf067cd353f155dc628234ee7e8819/crates/firewheel-core/src/event.rs), [FW/crates/firewheel-graph/src/processor/event_scheduler.rs ~L583](https://github.com/BillyDM/firewheel/blob/964455da1bcf067cd353f155dc628234ee7e8819/crates/firewheel-graph/src/processor/event_scheduler.rs)
- **BillyDM on game vs DAW state sync:** in a DAW, "the state is tied to the state of the 'transport', and the host is allowed to discard any user-generated parameter update events that conflict with this transport state". This is why Firewheel lists a DAW engine as a non-goal. Source: [FW/DESIGN_DOC.md](https://github.com/BillyDM/firewheel/blob/964455da1bcf067cd353f155dc628234ee7e8819/DESIGN_DOC.md)
- **nih-plug:** `Plugin::SAMPLE_ACCURATE_AUTOMATION` defaults to false. When true the wrapper splits the buffer at parameter changes, and "blocks may be as small as a single sample. Bitwig Studio sends at most one parameter change every 64 samples." Source: [nih-plug src/plugin.rs ~L105–113](https://github.com/robbert-vdh/nih-plug/blob/master/src/plugin.rs)
- **JUCE graph:** each `ProcessOp` takes `processor.getCallbackLock()` (a `ScopedLock`) around `processBlock`. The JUCE graph has no automation subsystem; that is left to hosts and plugins. Source: [JU/.../juce_AudioProcessorGraph.cpp ~L905–925](https://github.com/juce-framework/JUCE/blob/3306d6b1c2336b560861ecacd4394e8364f35aca/modules/juce_audio_processors_headless/processors/juce_AudioProcessorGraph.cpp)

### Inferences
- Splitting at every automation event is exact but unbounded in cost. Fixed sub-blocks (Tracktion: 128 samples) bound the cost.
- The best fit for CLAP/VST3 hosting is to pass timestamped param events into a single `process()` call. That is what CLAP and VST3 natively support, and it is why Ardour does not split VST3.
- A Rust engine should treat automation as timestamped events in per-node queues filled before processing, with optional split for legacy formats.

### Gaps
- I did not read Ardour's `AutomationControl`/`ControlList` RT-read path (it is RCU/ `SerializedRCUManager`-based per other files, but unverified in this pass), nor Tracktion's `AutomatableParameter` RT path.

## Q5. Scheduling MIDI/note data within a buffer

### Takeaway
Every engine carries MIDI as per-block event lists with intra-block timestamps. Tracktion uses seconds relative to block start, JUCE `MidiBuffer` and Ardour `MidiBuffer` use sample offsets, and Firewheel has no graph-level MIDI. The hard problems are documented: stuck or missing notes on jumps, loops and edits, and latency-shifting note data.

### Cited Findings
- **Tracktion** `Node::AudioAndMidiBuffer { ChannelArrayView<float> audio; MidiMessageArray& midi; }`. `PluginNode` re-bases MIDI timestamps in seconds per sub-block (`timestamp - subBlockTimeRange.getStart().inSeconds()`). `isAllNotesOff` is raised on playhead jumps (`playHeadState.didPlayheadJump()`) or when the track was just muted. Sources: [tracktion_Node.h](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_graph/tracktion_graph/tracktion_Node.h), [tracktion_PluginNode.cpp L200–262](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_engine/playback/graph/tracktion_PluginNode.cpp), [utilities/tracktion_MidiMessageArray.h](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_graph/utilities/tracktion_MidiMessageArray.h)
- **Rowland's MIDI pitfalls:**
  - Starting playback mid-note, stuck notes "when the playhead jumps or the note is deleted", complicated by live inputs, multiple clips, sends and generators.
  - Recording uses "a MIDI thread separate to the audio thread", copying into a pre-allocated buffer.
  - Transport loops may land "in the middle of a block", so you "need to chunk appropriately", and tempo or time signature may change across the jump.
  - Audio recording: a pool of pre-allocated blocks in a lock-free queue goes to the file-writer thread. Failure modes include running out of blocks, buffer-size or channel changes, failed writes and a full disk.
  - Source: [ADC 2023 "Why you Shouldn't Write a DAW" slides](https://github.com/drowaudio/presentations/blob/master/ADC%202023%20-%20Why%20you%20Shouldn't%20Write%20a%20DAW/Why%20you%20Shouldn't%20Write%20a%20DAW.pdf)
- **Ardour:**
  - MIDI events are sample-offset within the cycle. `connect_and_run` tracks notes in `[offset, offset+nframes)`.
  - Pending note-offs are merged on transport stop.
  - Track MIDI is read through the disk reader's `MidiRingBuffer<samplepos_t>`.
  - Sources: [plugin.cc](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/plugin.cc), [disk_io.h](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/ardour/disk_io.h)
- **Zrythm** `GraphNode` "processes audio in chunks when loop points are encountered" (loop splitting at node level). Source: [ZR/src/dsp/graph_node.h](https://github.com/zrythm/zrythm/blob/13b16ed351bd06dd1762252a1f0827e8cc1ff9d1/src/dsp/graph_node.h)
- **Firewheel:** MIDI on the graph level is a non-goal; a similar effect is possible via `ProcStore`. Source: [DESIGN_DOC.md](https://github.com/BillyDM/firewheel/blob/964455da1bcf067cd353f155dc628234ee7e8819/DESIGN_DOC.md)

### Inferences
- Use integer sample offsets, not seconds, for intra-block MIDI. Tracktion's seconds-based timestamps force float re-basing on every split.
- Keep a per-voice active-note tracker at each MIDI source to emit note-offs on locate, loop, edit or mute.

### Gaps
- I did not inspect Tracktion's `LoopingMidiNode` (which has dedicated tests: `tracktion_MidiLoopEdges.test.cpp`) for its exact loop and stuck-note algorithm.

## Q6. Rust projects: graph compilation, scheduling, lock-free messaging, crates

### Takeaway
BillyDM's line of work went from audio-graph (2021–22, compiler with buffer allocation and delay compensation, multithreading never done) to Dropseed (CLAP host DAW engine, basedrop + rtrb, archived and moved to Codeberg) to Firewheel (active, v0.15.0, game-focused, single-threaded by design).

Firewheel compiles the graph with Kahn's topological sort into a `Schedule` that includes a buffer-reuse allocator and inserted sum nodes. It ships the schedule to the audio thread over `ringbuf`, sends the old schedule back for non-RT drop, and has its own RT garbage collector (`ArcGc`/`OwnedGc`) replacing basedrop. cpal (0.18.x) now has `realtime` thread promotion and duplex streams but no macOS workgroup API. nih-plug guards allocations with `assert_no_alloc`.

### Cited Findings
- **Firewheel compiler** ([FW/crates/firewheel-graph/src/graph/compiler.rs](https://github.com/BillyDM/firewheel/blob/964455da1bcf067cd353f155dc628234ee7e8819/crates/firewheel-graph/src/graph/compiler.rs), [compiler/schedule.rs](https://github.com/BillyDM/firewheel/blob/964455da1bcf067cd353f155dc628234ee7e8819/crates/firewheel-graph/src/graph/compiler/schedule.rs)):
  - `compile()` builds `GraphIR` and calls `.sort_topologically(true)` ("Kahn's algorithm"). If not all vertices are visited, it reports a cycle (`cycle_detected()`).
  - `BufferAllocator::new(64)` assigns and reuses abstract `BufferRef`s.
  - `InsertedSum` adds sum steps for many-to-one connections.
  - Edges and nodes use `thunderdome` generational arenas (`EdgeID(thunderdome::Index)`).
- **Firewheel lifecycle:**
  - On activation, "a realtime-safe message channel is created… the audio graph is 'compiled' into a schedule and sent to the executor".
  - `update()` (called per game frame) flushes events and recompiles on graph change.
  - Silence flags per buffer (`in_silence_mask`, `ProcessStatus`) let nodes skip work.
  - "Multi-threaded audio graph processing" is an explicit non-goal ("overkill for games").
  - Source: [FW/DESIGN_DOC.md](https://github.com/BillyDM/firewheel/blob/964455da1bcf067cd353f155dc628234ee7e8819/DESIGN_DOC.md)
- **Firewheel processor drop:** the processor itself is sent back via `drop_tx: ringbuf::HeapProd<FirewheelProcessorInner>`, with an `AtomicBool` drop flag, so a dying stream does not free on the RT thread. Source: [processor.rs L60–117](https://github.com/BillyDM/firewheel/blob/964455da1bcf067cd353f155dc628234ee7e8819/crates/firewheel-graph/src/processor.rs)
- **Firewheel collector:** "A simple garbage collector which collects resources dropped on a realtime thread and safely deallocates them on another thread"; `ArcGc`, `OwnedGc` and `OwnedGcUnsized` are read-equivalent to `Arc`, plus optional triple-buffer types. Source: [FW/crates/firewheel-core/src/collector.rs](https://github.com/BillyDM/firewheel/blob/964455da1bcf067cd353f155dc628234ee7e8819/crates/firewheel-core/src/collector.rs)
- **Firewheel dependencies** ([workspace Cargo.toml](https://github.com/BillyDM/firewheel/blob/964455da1bcf067cd353f155dc628234ee7e8819/Cargo.toml)):
  - Used: `ringbuf 0.5`, `triple_buffer 9`, `thunderdome 0.6`, `smallvec`, `arrayvec`, `portable-atomic`, `bitflags`, `audioadapter 5`, `fixed-resample 0.13`, optional `bevy_ecs/bevy_reflect 0.20`.
  - Backends: `firewheel-cpal` and `firewheel-rtaudio`.
  - Not used: `rtrb`, `basedrop`, `crossbeam` or `assert_no_alloc`.
- **Dropseed (old)** ([DS/Cargo.toml](https://github.com/MeadowlarkDAW/dropseed/blob/3aa9e8822d49a791d0e549e481991494a8d4dc40/Cargo.toml)):
  - Deps: `basedrop 0.1`, `rtrb 0.2`, `atomic_refcell`, `smallvec`, `thread-priority 0.9`, `clack-host`/`clack-extensions` (CLAP hosting, including the `latency` and `thread-check` extensions), and `audio-graph` (git).
  - `SharedProcessorSchedule` holds `basedrop::Shared<SharedCell<AtomicRefCell<ProcessorSchedule>>>`. The main thread calls `set_new_schedule` and the process thread `get()`s the latest. basedrop's collector frees the old one ([shared_schedule.rs](https://github.com/MeadowlarkDAW/dropseed/blob/3aa9e8822d49a791d0e549e481991494a8d4dc40/src/graph/shared_pools/shared_schedule.rs)).
- **Dropseed pitfall worth noting:** the old engine ran graph processing on a separate "process thread" decoupled from the cpal callback by an `rtrb` ring buffer. The cpal thread polled with `spin_sleep` at `AUDIO_THREAD_POLL_INTERVAL` = 100 µs (1.2 ms on Windows: "The best we can do on Windows is around 1ms") and a `COPY_OUT_TIME_WINDOW = 0.95` of the buffer period. Source: [DS/src/engine/audio_thread.rs L18–36](https://github.com/MeadowlarkDAW/dropseed/blob/3aa9e8822d49a791d0e549e481991494a8d4dc40/src/engine/audio_thread.rs)
- **Project status:**
  - Dropseed and Meadowlark moved to Codeberg; the GitHub dropseed repo is archived. Codeberg API: Dropseed `updated_at` 2025-11-10, Meadowlark 2025-09-22 (from `codeberg.org/api/v1/repos/Meadowlark/...`).
  - Meadowlark README: "(currently incomplete)"; old code is in the `old` and `dev-(old)` branches. Source: [MeadowlarkDAW/Meadowlark](https://github.com/MeadowlarkDAW/Meadowlark)
  - `MeadowlarkDAW/audio-graph` is archived ([repo](https://github.com/MeadowlarkDAW/audio-graph)). `creek` (realtime disk streaming) is not archived ([repo](https://github.com/MeadowlarkDAW/creek)).
- **nih-plug** ([Cargo.toml](https://github.com/robbert-vdh/nih-plug/blob/master/Cargo.toml); last push 2026-09-03):
  - The `assert_process_allocs` feature uses a fork of `assert_no_alloc` (branch `feature/nested-permit-forbid`, with backtrace and log).
  - The `standalone` feature pulls in `cpal 0.15`, `jack 0.11.4`, `midir` and `rtrb 0.2.2`.
  - Core deps include `crossbeam 0.8`, `atomic_refcell` and `atomic_float`.
- **cpal** ([CHANGELOG.md](https://github.com/RustAudio/cpal/blob/master/CHANGELOG.md); v0.18.0 2026-06-06, v0.18.2 2026-08-16):
  - The new `realtime` feature promotes threads without D-Bus. `audio_thread_priority` was renamed `realtime-dbus`.
  - There is a new native PipeWire host, and errors include `ErrorKind::RealtimeDenied` and `ErrorKind::Xrun` (CoreAudio).
  - Unreleased: `build_duplex_stream()` across backends.
  - Code search for "workgroup" in RustAudio/cpal returned no hits, so I found no macOS Audio Workgroup exposure.
- **JUCE graph threading:**
  - `RenderSequenceExchange` swaps `std::unique_ptr<RenderSequence>` under a `SpinLock`: `ScopedTryLockType` on the audio thread, "Swap pointers rather than assigning to avoid calling delete here".
  - A 500 ms `Timer` on the message thread frees the retired sequence.
  - The graph is single-threaded (a flat op list). Topology updates are sync or async via `LockingAsyncUpdater`.
  - Source: [JU/.../juce_AudioProcessorGraph.cpp L1663–1710, L1923–2008](https://github.com/juce-framework/JUCE/blob/3306d6b1c2336b560861ecacd4394e8364f35aca/modules/juce_audio_processors_headless/processors/juce_AudioProcessorGraph.cpp)
- **Zrythm (C++)** (included for its current Ardour-derived design):
  - `GraphScheduler` (header credits Robin Gareus 2017/2019) uses `rigtorp::MPMCQueue` and `moodycamel::LightweightSemaphore` (`callback_start_sem_`, `callback_done_sem_`, `trigger_sem_`; "not a std::counting_semaphore due to issues on MSVC/Windows").
  - It keeps `std::atomic<int> terminal_refcnt_` and `idle_thread_cnt_`, plus `rechain_pending_`, an atomic flag so woken workers don't touch the queue while it is replaced.
  - Threads are `juce::Thread` with `RealtimeOptions` and an optional `juce::AudioWorkgroup`.
  - A separate `ForkJoinExecutor` handles intra-node parallelism, "separate from the graph workers so that a graph worker blocked in exec() never consumes the threads its tasks run on".
  - A header TODO: "investigate work contracts as a replacement of task queues" (buildingcpp/work_contract).
  - Sources: [ZR/src/dsp/graph_scheduler.h](https://github.com/zrythm/zrythm/blob/13b16ed351bd06dd1762252a1f0827e8cc1ff9d1/src/dsp/graph_scheduler.h), [graph_thread.h](https://github.com/zrythm/zrythm/blob/13b16ed351bd06dd1762252a1f0827e8cc1ff9d1/src/dsp/graph_thread.h)
  - Zrythm also now has a separate `src/engine-process/` (`audio_engine_application.cpp`, `ipc_message.h`), which suggests an out-of-process engine ([tree](https://github.com/zrythm/zrythm/tree/13b16ed351bd06dd1762252a1f0827e8cc1ff9d1/src/engine-process)).

### Inferences
- No maintained Rust project offers a multithreaded DAW graph scheduler today. audio-graph never shipped one, Dropseed is archived, and Firewheel rejects multithreading. A new engine would port the Ardour/Tracktion refcount and MPMC model itself.
- Rust crate mapping for the Ardour/Tracktion model:
  - An MPMC bounded queue (e.g. a crossbeam `ArrayQueue`) for the ready queue.
  - `AtomicUsize` refcount arrays owned by each compiled schedule.
  - `rtrb` or `ringbuf` SPSC for control-to-RT messages.
  - Retire-to-GC (basedrop, Firewheel's `collector`, or SPSC "drop back" like Firewheel) for schedule swaps.
  - `assert_no_alloc` in debug builds.
- Since cpal lacks workgroup support, macOS worker threads would need direct `os_workgroup` FFI to the device's AUHAL workgroup, as Ardour's CoreAudio backend does.
- Avoid Dropseed's decoupled process thread with a polled ring buffer. It adds latency and depends on sleep granularity. Run the graph from inside the device callback, as Ardour, Tracktion and Firewheel do.

### Gaps
- I could not read the current Codeberg Dropseed source (only its API metadata), so its post-2022 architecture, including whether it gained multithreading, is unknown.
- I did not inspect the crates.io "audio-graph"-style third-party crates (e.g. `dasp_graph`, `knyst`, `fundsp`'s Net) in this pass.
- I did not verify nih-plug's host-side pieces beyond the standalone wrapper deps.

## Q7. Documented lessons and pitfalls

### Takeaway
Recurring lessons:
- Keep model, compile and process separate.
- Never free or allocate in the callback; retire to another thread.
- Persist delay or history state across graph swaps by stable node ID.
- Spin before sleeping, but cap the spin to protect CPU and battery.
- Feedback detection must keep the old graph.
- One-to-many direct connections defeat route-level PDC.
- Per-thread tempo-map snapshots can diverge within a cycle.
- Mid-block loops and jumps need chunking and note-off handling.

### Cited Findings
- **Continuity across graph rebuilds** requires uniquely identifiable nodes, otherwise glitches occur — [Rowland ADC 2020 slides](https://github.com/drowaudio/presentations/blob/master/ADC%202020%20-%20Introducing%20Tracktion%20Graph/Introducing%20Tracktion%20Graph.pdf)
- **Fully RT pools must spin;** CV wakeups are not RT-safe, and yields or sleeps wake at the wrong time — [same slides](https://github.com/drowaudio/presentations/blob/master/ADC%202020%20-%20Introducing%20Tracktion%20Graph/Introducing%20Tracktion%20Graph.pdf). Tracktion's code therefore escalates pause, then yield, then 1 ms, then 5 ms sleeps — [ThreadPools.cpp](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_graph/tracktion_graph/tracktion_NodePlayerThreadPools.cpp)
- **Graph swap memory safety:** a retired graph may still be read by pool threads, so wait for quiescence before deleting (Tracktion `waitForThreadsToQuiesce`, comment in `postNewGraph`). Ardour delegates `GraphChain` deletion to the Butler because "the last reference [may] be held by the process-callback" — [TE .cpp](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_graph/tracktion_graph/tracktion_LockFreeMultiThreadedNodePlayer.cpp), [AR session.cc](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/session.cc)
- **Rechain race:** Zrythm added `rechain_pending_` because "the idle-count wait in rechain alone cannot tell whether a woken worker is about to access the queue" — [ZR graph_scheduler.h](https://github.com/zrythm/zrythm/blob/13b16ed351bd06dd1762252a1f0827e8cc1ff9d1/src/dsp/graph_scheduler.h)
- **Tempo map per thread can diverge within a cycle** (Ardour `run_one` comment) — [AR graph.cc](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/graph.cc)
- **Feedback** is detected at sort time and the previous graph keeps running, so "what is played back will not quite reflect what is actually connected" — [AR session.cc](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/session.cc)
- **PDC limits:** one-to-many direct connections cannot be compensated without a "delay in the wire" — [Gareus 2020](https://discourse.ardour.org/t/on-delay-compensation-recommendations-for-routing/104016)
- **Latency updates need care:** `DelayLine::set_delay` requires the process lock, so latency recompute is two-phase (compute, then apply under lock) — [AR route.cc](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/route.cc)
- **Fixed-block and VST3 plugins** should not be split for automation (Ardour) — [plugin_insert.cc](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/plugin_insert.cc)
- **Bypass must preserve latency** (Tracktion `LatencyProcessor` on bypass; a crossfade is noted as better) — [PluginNode.cpp](https://github.com/Tracktion/tracktion_engine/blob/691df2a80294ac331a3e09c0a4b6db1d53ef8d72/modules/tracktion_engine/playback/graph/tracktion_PluginNode.cpp)
- **JUCE graph** cannot `delete` on the audio thread; it swaps pointers and a timer frees them later — [JU graph .cpp](https://github.com/juce-framework/JUCE/blob/3306d6b1c2336b560861ecacd4394e8364f35aca/modules/juce_audio_processors_headless/processors/juce_AudioProcessorGraph.cpp)
- **Game vs DAW state conflict** is why Firewheel avoids DAW-engine scope — [FW DESIGN_DOC.md](https://github.com/BillyDM/firewheel/blob/964455da1bcf067cd353f155dc628234ee7e8819/DESIGN_DOC.md)
- **Recording pitfalls:** running out of pre-allocated blocks, failed writes, a full disk. Ardour stops the transport on Butler write errors while recording (`_session.request_stop()`) — [Rowland ADC 2023](https://github.com/drowaudio/presentations/blob/master/ADC%202023%20-%20Why%20you%20Shouldn't%20Write%20a%20DAW/Why%20you%20Shouldn't%20Write%20a%20DAW.pdf); [AR butler.cc](https://github.com/Ardour/ardour/blob/004f398107321d5d8107c8f57a439f403b74812d/libs/ardour/butler.cc)

### Inferences
- In a Rust engine, the "quiescence before free" requirement falls out of an epoch or hazard scheme, or a drop-back channel. The audio thread must also publish "I have adopted schedule N" so the old schedule's workers can be counted out.
- The scheduler and the intra-node fork-join pool should use separate worker sets (Zrythm's lesson) if plugins or nodes can parallelise internally.

### Gaps
- I found no published head-to-head latency or jitter measurements of Ardour's semaphore wake versus Tracktion's spin pools. Benchmarks would have to be produced in-house.
- I did not search issue trackers (Ardour Mantis, Tracktion GitHub issues) for specific bug reports in this pass.
