# How commercial DAWs get low latency with large sessions (REAPER, Studio One / Fender Studio Pro, Cubase/Nuendo, Logic Pro, Bitwig, Ableton Live, Pro Tools)

Research date: 2026-11-29. Fetch problems: the Cockos forums need a JS check, the Ableton KB returned 403, the REAPER user guide PDF is over 10 MB, and Apple's Logic guide pages render through JS, so their body text could not be fetched. Some primary claims therefore rest on secondary sources (Sound On Sound, vendor KB snippets, forum posts). Each one is marked with its source. Anything taken from model background knowledge rather than a fetched source is marked "(unverified background)".

Cross-cutting pattern: every high-plugin-count commercial DAW except Ableton Live, Bitwig and Sonar uses a **two-path engine**:
- a small-buffer real-time path for "live" tracks: record-armed, input-monitored, or the played software instrument;
- a large-buffer path, rendered ahead or prefetched, for everything else.

The vendors' names for it are REAPER "anticipative FX", Cubase "ASIO-Guard", Studio One "Dropout Protection"/"Process Buffer Size", and Logic "Process Buffer Range" + live track. Pro Tools does the equivalent with hardware (HDX DSP mode). Live and Bitwig run everything at the hardware buffer.

## 1. REAPER: anticipative FX processing

### Takeaway
REAPER renders the FX of non-live tracks ahead of time, out of order and at irregular intervals, on worker threads. The look-ahead is the "render-ahead" setting under Preferences > Audio > Buffering, commonly 200 ms. With so little synchronisation, REAPER can load nearly every core. Record-armed or monitored tracks drop back to synchronous real-time processing. The FX chain on a single track runs serially, so there is no parallelism inside one track. The cost is that state changes (solo, parameter tweaks, live MIDI preview) are heard up to one render-ahead window late.

### Cited Findings
- REAPER's "Anticipatory FX processing" "runs at irregular intervals, often out of order, and slightly ahead of time", which lets cores run with little synchronisation. With default settings on 8+ core CPUs it typically reaches "over 95 percent utilisation of all cores" (SOS, Martin Walker, July 2011, so an old source). — [Sound On Sound: Running multiple plug-ins](https://www.soundonsound.com/techniques/running-multiple-plug-ins)
- The exceptions, which prefer classic "Synchronous FX multi-processing": low-latency input monitoring during recording, and UAD-1 DSP cards. There is a separate option, "Apply anticipative FX processing when rendering". — [SOS 2011](https://www.soundonsound.com/techniques/running-multiple-plug-ins); [SOS](https://www.soundonsound.com/node/4905211)
- SOS credits the scheme with letting REAPER use "almost all the available CPU power, resulting in a higher maximum plug-in count than most other DAWs". — [SOS](https://www.soundonsound.com/node/4905211)
- The setting lives in Preferences > Audio > Buffering. Users report it is on by default with a 200 ms render-ahead. Users run anywhere from 50 to 800 ms, and larger values help stability on heavy projects. — [KVR thread](https://www.kvraudio.com/forum/viewtopic.php?t=559214&start=15); [integraudio guide](https://integraudio.com/how-reduce-latency-reaper/); [Cockos forum](https://forums.cockos.com/showthread.php?t=258701)
- Users describe it as pre-rendering N blocks ahead on tracks that are not armed. One user says it "doesn't have an effect on the round trip latency, as it merely starts processing everything in advance that isn't armed". — [KVR 2020 DAW shootout](https://www.kvraudio.com/forum/viewtopic.php?t=542406&start=30) (as summarised in search results)
- Parameter-change latency: a Cockos forum user reports that every state change (solo, plugin parameter) reached playback about 1.5 s late on a heavy project. The suggested fix was to lower render-ahead. — [Cockos forum: Latency in heavy projects?](https://forums.cockos.com/showthread.php?p=2894825)
- Enabling anticipative FX "will increase midi preview latency (live input)". — [Fathom Synth REAPER setup guide](https://www.fathomsynth.com/reaper)
- The feature can be turned off per track (Track Performance Options > "Allow anticipative FX"). Arming a track switches that track off anticipative processing. — [Cockos forum: Anticipative FX processing trick](https://forums.cockos.com/showthread.php?p=1387507); [Fathom Synth](https://www.fathomsynth.com/reaper); [KVR](https://www.kvraudio.com/forum/viewtopic.php?t=559214&start=15)
- Anticipative FX works at track level: the FX on a given track are "serialized (or synchronized even if multithreaded), providing no parallelism on any individual track's FX". — [Cockos forum: How does anticipative FX work?](https://forum-amz.cockos.com/showthread.php?p=1839809) (search snippet; the page itself was blocked)
- Tracks that are "record-armed, input-monitored, or otherwise constrained to 'live' operation force more work back into the real-time path." The serial paths that remain include live input monitoring, serial plugin chains, master bus processing and some routing structures. The RT audio thread "effectively runs on a single core". Feb 2026 article. — [Tim Inglis: Understanding REAPER CPU performance](https://timinglis.com.au/understanding-reaper-cpu-performance/)
- DAWbench, Sept 2025, Snapdragon X Elite running Windows on Arm, REAPER 7. With 124 RXC plugins at **32 samples** it showed "near perfect load balancing across the 12 cores". MIX-EXT: "Thread management and MP scaling is as close to perfect and as expected". The SerialLoad test also spread across cores. — [Vin Curigliano, DAWbench Substack](https://dawbench.substack.com/p/windows-and-daws)
- Users report REAPER loads cores until the GUI becomes unresponsive, while Cubase and Pro Tools hold resources back for the GUI. REAPER, DP and Cubase use Apple-silicon efficiency cores; Live, Bitwig, Logic and Studio One reportedly do not (Nov 2024, anecdotal). — [KVR: DAW benchmarks on new Mac M4](https://www.kvraudio.com/forum/viewtopic.php?p=9003150)
- One user found REAPER beat Cubase on ReaXcomp instance count at 128+ samples but lost at 64/32 ("unscientific"). — [Steinberg forum: Reaper significantly outperforms Cubase in DAWBench](https://forums.steinberg.net/t/reaper-significantly-outperforms-cubase-in-dawbench-why/94737?page=2)

### Inferences
- The design is a pull-ahead scheduler. Each non-live track is an independent job that renders into a per-track FIFO, bounded by the render-ahead time. The RT callback only mixes the FIFOs plus the live tracks. Tracks are independent within the window, so workers need almost no per-block barriers. That explains near-100% core use and the weaker lead at very small buffers, where more tracks turn live or the RT-path share grows.
- Live parameter and automation changes must either be heard late (the observed 1.5 s lag) or invalidate and re-render the queued blocks. The forum report suggests REAPER does not, or does not always, flush the prefetched audio on a GUI tweak.
- (unverified background) REAPER also has an "Allow live FX multiprocessing on N CPUs" option that parallelises live tracks synchronously per block, and per-track performance options such as "Prevent anticipative FX", buffering media, and so on. Verify these against the current user guide.

### Gaps
- No primary Justin Frankel or schwa post on the internals could be retrieved (Cockos forum blocked automated fetches). Unanswered: how REAPER handles feedback/sends between anticipative and live tracks (a live track that feeds a bus forces the bus live?), whether it invalidates the prefetch buffer on parameter change, and the exact current default render-ahead in v7.x.

## 2. Studio One / Fender Studio Pro: Dropout Protection, dual buffer, native low-latency monitoring

Note: Studio One is now sold as **Fender Studio Pro (v8)**, and its current manual is hosted by Fender.

### Takeaway
Since v3.5 (2017), Studio One has run a dual buffer:
- **Device Buffer/Block Size**: the hardware buffer. Monitored inputs and instruments run at this size.
- **Process Buffer/Block Size**: the playback and plug-in buffer, set by the Dropout Protection level.

Native low-latency monitoring needs Process size > Device size. On a monitored channel, any plug-in with more than 3 ms of latency is silenced (excluded from the monitoring path) while the channel is armed. External FX, analyzers and FX Chains with Splitters are not supported on such channels.

### Cited Findings
- "Studio One now implements a dual-buffer system, controlled by the new Dropout Protection parameter" (v3.5). "The Dropout Protection setting determines the size of the Process Block Size buffer", which handles track playback and plug-in processing. Device Block Size is the buffer for recording and monitoring (the author records at 32 samples, or 64 for big sessions). Before this, he used one buffer of 512/1024 for mixing. SOS, March 2018. — [SOS: Studio One Buffers & Low-latency](https://www.soundonsound.com/techniques/studio-one-buffers-low-latency)
- Native low-latency monitoring requires Process Block Size > Device Block Size. Studio One offers it only if the interface is fast enough, since it "requires data to be moved quickly between Studio One and the interface". A green "Z" shows it is available. — [SOS 2018](https://www.soundonsound.com/techniques/studio-one-buffers-low-latency)
- On the record channel, plug-ins "must not introduce more than 3ms latency". Plug-ins over the limit are disabled. The workaround is to put high-latency FX on a send/bus and accept the latency. — [SOS 2018](https://www.soundonsound.com/techniques/studio-one-buffers-low-latency)
- Fender Studio Pro manual (current): "Playback and monitoring of inputs and virtual instruments run as separate processes", so playback uses a large buffer and monitoring a small one. Plug-ins adding "3 ms or less" stay audible in the monitoring path (green power button). Plug-ins over the limit are inaudible while armed and resume when monitoring is disengaged. Not supported on such channels: External Effect plug-ins, Analyzer plug-ins, FX Chains with Splitter devices. Dropout Protection "Off" gives the lowest latency but risks dropouts. There is an "Enable low latency monitoring for instruments" option. Process Precision is Single (32-bit, default) or Double (64-bit). An Apple-silicon "Use efficiency cores" option overrides macOS so E-cores process audio. If a third-party plug-in's own multiprocessing causes problems, disable it so the host manages scheduling. — [Fender Studio Pro manual: Set Up Your Audio Device](https://fenderstudiopromanual.fender.com/en/Content/Setup_Topics/Set_Up_Your_Audio_Device.htm)
- PreSonus KB: higher Dropout Protection slows meters and real-time displays, but audio timing is unaffected. — [PreSonus KB: Studio One 5 Dropout Protection & Low-Latency Monitoring FAQ](https://support.presonus.com/hc/en-us/articles/360045431251-Studio-One-5-Audio-Dropout-Protection-and-Low-Latency-Monitoring-FAQ) (via search summary; direct fetch returned 403)
- A v8 forum anecdote: high Dropout Protection plus low-latency monitoring showed about 16.7 ms with amp sims. — [studiooneforum.com](https://studiooneforum.com/threads/fender-studio-pro-8-0-1-discussion-thread.1925/page-9)
- DAWbench, Sept 2025 (Studio One 7, Windows on Arm): at 64 samples the engine was "exhausted earlier than both Reaper and Cubase". SerialLoad split mostly across about 2 cores. MIX-EXT failed at 512. — [DAWbench Substack](https://dawbench.substack.com/p/windows-and-daws)
- Anecdote: one user measured S1 using 29% less CPU than REAPER at 64 samples and 11% less at 256. — [KVR: Studio One 4.1.4 vs Reason 10.3](https://kvraudio.com/forum/viewtopic.php?p=7379434) (search snippet)

### Inferences
- The 3 ms cap is a design choice for the live path. A live chain's total plugin latency adds directly to monitoring latency, so the host refuses (mutes) high-latency plugins instead of compensating them on the live path. That is a clean rule to copy.
- Meters lagging at high Dropout Protection while "audio timing is unaffected" shows the process path runs ahead of the hardware clock. UI feedback follows the processed time, not the heard time, unless the host re-times it.

### Gaps
- The block sizes for each Dropout Protection level (Minimum…Maximum) were not found in a fetchable source. (unverified background: often quoted as roughly 128 to 2048 samples)
- Whether a monitored instrument's downstream buses also switch to the small buffer is not documented in the sources fetched.

## 3. Cubase / Nuendo: ASIO-Guard

### Takeaway
Since Cubase 7, the engine has had two paths:
- **Real-time path**: record-enabled VSTi/MIDI tracks, monitored tracks, and external FX/instruments, all at the hardware buffer with high priority.
- **ASIO-Guard path**: everything else, processed with a larger buffer into a prefetch queue.

Enabling monitoring moves a track to the real-time path "instantly". Some plug-ins are incompatible and can be excluded per plug-in in the VST Plug-in Manager. Higher levels mean more stability but more latency and memory, and parameter changes such as fader moves are heard with a delay. Cubase 16 replaced Low/Normal/High with levels 1–5 plus Off.

### Cited Findings
- The real-time path uses the interface buffer (64–256 samples), runs at high scheduling priority and "must complete calculations within each buffer cycle". The ASIO-Guard path uses a buffer "often several times bigger than the real-time buffer", pre-calculates into a prefetch queue, and Cubase/Nuendo "simply streams the pre-rendered audio". Introduced in Cubase 7. Exclusions: record-enabled VSTi/MIDI tracks, any monitored tracks, external FX/instruments, and certain plug-ins (check the VST Plug-in Manager). Enabling monitoring switches a track to the real-time path "instantly"; the same goes for record-enabling a VSTi. Levels: Low = "minimal latency impact, less pre-processing", Normal = balanced, High = max stability with more latency and memory. Tools include the Audio Performance Monitor (real-time vs ASIO-Guard vs peak load) and Dropout Analysis. — [Steinberg: Details on ASIO-Guard in Cubase and Nuendo](https://www.steinberg.help/r/details-on-asio-guard-in-cubase-and-nuendo)
- Cubase 16 moves to levels 1–5 plus Off and suggests level 2 as a starting point. A help page notes that when you adjust a volume fader "you will hear the parameter changes with a slight delay". — [Steinberg help (search summary)](https://steinberg.help/nuendo/v13/en/cubase_nuendo/topics/optimizing/optimizing_asio_guard_c.html); [Cubase 10 ASIO-Guard page](https://steinberg.help/cubase_pro_artist/v10/en/cubase_nuendo/topics/optimizing/asio_guard_c.html)
- ASIO-Guard can be enabled or disabled per plugin in the Plug-in Manager. — [Steinberg forum: ASIO Guard per Plugin in the Plugin Manager](https://forums.steinberg.net/t/asio-guard-per-plugin-in-the-plugin-manager-what-is-the-purpose/719276) (title/snippet only)
- A user says ASIO-Guard latency is added only to playback pre-processing, not to audible round-trip latency. Sources disagree on how much latency each level adds. — [Steinberg forum: A little guidance on how ASIO Guard works](https://forums.steinberg.net/t/a-little-guidance-please-on-how-asio-guard-works/783806/4)
- A user test: Diva handles a 12-note patch per M1 core with or without ASIO-Guard, and "almost" 16 notes with it. When a track is record-enabled Cubase processes it in real time; otherwise it uses ASIO-Guard with larger buffers. — [KVR M4 thread](https://www.kvraudio.com/forum/viewtopic.php?p=9003150)
- DAWbench, Sept 2025 (Cubase 14, WoA): good multiprocessor scaling at 64, "tho it didn't match Reaper". One core may be reserved for the GUI. "Cubase would stutter at each instance as the PDC routines were calculated in the back end" when activating plugins during playback. SerialLoad at 512 peaked one core, unlike earlier Cubase versions. MIX "failed to playback at any buffer setting", which the author ties to ASIO-Guard "collapsed prematurely" and says is consistent on x86. Steinberg keeps "shifting the dots" on thread management. — [DAWbench Substack](https://dawbench.substack.com/p/windows-and-daws)
- Steinberg on audio workgroups (Arne Scheffler, VST3 SDK forum, May 2023): "We won't expose the os workgroup via an API". The issue is cross-platform. A plug-in is not a good scheduler for real-time threads; the host should decide how many parallel tasks to give a plug-in, based on the graph and hardware. Steinberg plans a cross-platform way to run tasks inside the process block. — [Steinberg forum: OSWorkGroup on Apple Silicon](https://forums.steinberg.net/t/how-to-get-osworkgroup-on-macs-with-apple-silicon/778770/7)

### Inferences
- ASIO-Guard is a block-size multiplier on the prefetch path, not a free-running look-ahead like REAPER's. The ASIO-Guard path still runs on a clock tied to the device, just in bigger chunks a few periods ahead. REAPER's ahead-of-time window is far larger (200 ms), which fits REAPER's bigger lead at moderate buffers.
- A plug-in that misbehaves at large or variable block sizes, or that needs real-time wall-clock timing, has to be pinned to the RT path. A per-plugin "allow prefetch" flag is necessary.

### Gaps
- The exact multiplier for each level and the scheduler details (thread pool size, Steinberg "Audio Power Scheduler") were not retrieved. Whether a bus fed by a live track also goes live is not stated in the fetched docs (it presumably must).

## 4. Logic Pro: Process Buffer Range, live tracks, multithreading, Audio Workgroups

### Takeaway
Logic separates the **I/O Buffer Size**, used for the live/selected track and monitoring, from the **Process Buffer Range** (Small/Medium/Large), used for mixing and effects on non-live tracks. Apple documents two multithreading modes:
- "Playback Tracks": all live-input DSP on one thread.
- "Playback & Live Tracks" (10.2.1+): each live channel strip can go to its own core.

According to user reports (not Apple), the selected software-instrument track runs at the I/O buffer on one core, and the rest renders ahead at the process buffer size. Apple's Audio Workgroups API is the macOS mechanism for host and plug-in RT threads to share a deadline. I found no Logic-specific documentation of how Logic uses it.

### Cited Findings
- Multithreading (Logic Pro 10.2.1+): "Playback Tracks" matches earlier Logic: "all of the DSP required for input is handled by one processing thread". "Playback & Live Tracks" applies when a track stack of several software-instrument channel strips is selected for live input, or when more than one audio track records, and "each live channel strip can be processed by a different core". It "might place slightly more overall load on the system". — [Apple: About the Multithreading setting in Logic Pro](https://support.apple.com/HT205975)
- Process Buffer Range: "Determines the size of the buffer used to compute mixes and effects. You can choose between Small, Medium, and Large… Larger buffer sizes increase latency". Apple's overload advice: set it to Large and keep the I/O buffer small. — [Apple: Avoid system overloads](https://support.apple.com/en-us/HT203930); [Logic Pro X manual mirror](https://www.manualsdir.com/manuals/547422/apple-logic-pro-x.html?page=852)
- A third-party guide (Devices preferences) says Process Buffer Range covers non-Live tracks, with Small (512), Medium (1024) and Large (2048). These numbers come from a mirror or third party, not confirmed on apple.com. — [logicpro.skydocu.com Devices preferences](https://logicpro.skydocu.com/en/preferences-project-settings-and-key-commands/logic-pro-preferences/audio-preferences/devices-preferences/)
- A 2006 coreaudio-api post by a plug-in developer: "In Logic's 'live' mode, the process calls are made with the hardware I/O setting, rather than the Process Buffer Range value." Plug-ins therefore see different block sizes depending on live state. Old. — [coreaudio-api list, June 2006](https://lists.apple.com/archives/coreaudio-api/2006/Jun/msg00054.html) (search snippet; page 502'd)
- Gearspace users describe a live software instrument as "locked to the last core" at the hardware buffer while the rest is mixed at the process buffer. A benchmark recommends a small Process Buffer Range because it "forces Logic to handle all processing on a single core". — [Gearspace: Logic Pro Benchmark Test: Live Instrument](https://gearspace.com/threads/logic-pro-benchmark-test-live-instrument.666938/page-3); [Gearspace: Logic's ludicrous bottleneck](https://gearspace.com/board/music-computers/849065-logics-ludicrous-bottleneck.html)
- Logic Pro 11 user: Logic "does NOT distribute the cpu load across all cores equally" (anecdote). — [Apple Discussions](https://discussions.apple.com/thread/256130689)
- Apple Audio Workgroups (WWDC 2020 session 10224, Doug Wyatt): the system observes RT thread CPU use through workgroups. Only RT threads can join. Each Core Audio device provides a workgroup that other RT threads join via `os_workgroup_join_self`. An AU that creates its own RT render threads should join the host's workgroup, retrieved through a render-context observer. Threads on an independent schedule should create their own workgroup with `AudioWorkIntervalCreate`. — [WWDC20 10224](https://developer.apple.com/videos/play/wwdc2020/10224/); [Apple: Understanding audio workgroups](https://developer.apple.com/documentation/audiotoolbox/understanding-audio-workgroups.md); [Apple: Porting audio code to Apple silicon](https://developer.apple.com/documentation/apple-silicon/porting-your-audio-code-to-apple-silicon.md)
- User benchmark (Mac Studio Ultra, Diva to failure, buffer not stated): Logic about 105 instances, Live/Bitwig about 80–90, REAPER/DP about 140. Logic reportedly does not use E-cores. — [KVR M4 thread, Nov 2024](https://www.kvraudio.com/forum/viewtopic.php?p=9003150)

### Inferences
- Logic's model matches Cubase and Studio One: a big-block mix engine for playback tracks plus a hardware-block live path. Its live path, by default, also serialises all live strips onto one thread unless "Playback & Live Tracks" is set.
- On macOS, every host worker thread that renders inside the I/O deadline should join the device's workgroup. Prefetch workers on their own cadence should form a separate workgroup with `AudioWorkIntervalCreate`, or run as ordinary high-QoS threads. Otherwise Apple silicon may schedule them on E-cores or at low clock speed.

### Gaps
- Apple's guide pages could not be rendered, so the official "live mode" definition and how Logic handles Audio Workgroups internally are undocumented here. Logic's PDC modes (All / Audio & Instrument tracks / Off, Low Latency Mode) could not be fetched. (unverified background: Low Latency Mode bypasses plug-ins above a user-set latency limit on the live path, similar to Studio One's 3 ms rule.)

## 5. Bitwig Studio: sandboxing, hosting modes, engine

### Takeaway
Bitwig keeps the app, the audio engine and plug-ins in separate threads or processes. It offers five plug-in hosting modes: Within Bitwig, Together (the default), By manufacturer, By plug-in, and Individually, plus per-plugin "always Individually" overrides. Bitwig publishes no latency or CPU cost for sandboxing. User tests found no measurable latency change (about 1 ms) and a large CPU/RAM jump only in Individually mode. Bitwig appears not to use a secondary render-ahead buffer, so arming tracks matters little, but its instance counts trail REAPER and Logic in user tests.

### Cited Findings
- Hosting modes, from least RAM to most isolation:
  - **Within Bitwig**: in the engine process, fewest resources; "one plug-in crashing would also crash the audio engine".
  - **Together**: all plug-ins in one separate process; the engine "should continue running".
  - **By manufacturer**: for vendors whose plug-ins communicate with each other.
  - **By plug-in**: all instances of one plug-in share a process.
  - **Individually**: "ensures full isolation for each plug-in process".
  
  A per-plugin list can force "Individually". Changing the mode does not reload a running project; reopen it or reload the engine. Crashed plug-ins can be reloaded individually ("Reload All Plug-ins") while audio continues. — [Bitwig User Guide: Plug-in Handling and Options](https://bitwig.com/userguide/latest/vst_plug-in_handling_and_options)
- Bitwig keeps "its application, audio engine, and plug-ins in separate threads". The engine can be reloaded after a crash. Device/DSP code "compiles in parallel" and is cached (5.3). Unified modulation (LFOs, envelopes and so on) can drive plug-in parameters. "Audio-rate modulation signals to any device, track, or plug-in". Supports VST2.4, VST3 and CLAP; CLAP brings per-note modulation and "better performance from modern CPUs". — [Bitwig: Modern Foundations](https://www.bitwig.com/modern-foundations/)
- Sandboxing arrived in Bitwig 2.5 (2019). — [MusicRadar](https://musicradar.com/news/with-bitwig-studio-25-plugins-will-no-longer-crash-your-entire-projects)
- User measurement: no measurable latency difference between modes (about 1 ms). CPU about 38% / 2.5 GB RAM in Within Bitwig, similar for Together and By manufacturer, and about 62% / 3.7 GB in Individually. — [Steinberg forum: Sandboxing (crash protection)](https://forums.steinberg.net/t/solution-to-crashes-by-plugins-sandboxing-crash-protection/786463?page=3) (anecdotal)
- Other users report CPU spikes and crackles that disappear in Within Bitwig mode, and more spikes in Individually than in Together. — [KVR](https://www.kvraudio.com/forum/viewtopic.php?p=7628490) (anecdotal)
- Bitwig Support reportedly confirmed it does not use M4 efficiency cores (6 of 10). — [KVR thread](https://www.kvraudio.com/forum/viewtopic.php?p=9150920)
- Users say Live and Bitwig avoid a secondary buffer, so record-arm status barely affects them. REAPER, DP, Cubase and Studio One use pre-rendered state that depends heavily on arm status. — [KVR M4 thread](https://www.kvraudio.com/forum/viewtopic.php?p=9003150)
- Users say Bitwig is "more involved than just 1 track = 1 core". No developer statement on scheduling was found. — [KVR: Bitwig's cpu core allocation per track?](https://www.kvraudio.com/forum/viewtopic.php?p=7714054)
- A 2021 DAWbench podcast with lead developer Claes Johanson exists (content not retrieved). — [DAWbench podcast ep. 10](https://dawbench.libsyn.com/episode-10-daw-evolution-iii-bitwig-studio-past-present-future)

### Inferences
- Out-of-process hosting at real-time buffer sizes needs a shared-memory audio buffer plus a low-latency cross-process wake-up per block per sandbox process. That cost grows with the number of processes, which matches the overhead appearing mainly in Individually mode. Grouping plugins per process (Together/By-plugin) amortises the IPC.
- Bitwig shows a full sandbox is compatible with hardware-buffer processing. The price is per-block IPC jitter rather than added buffer latency.

### Gaps
- No official numbers on IPC mechanism, added latency or thread scheduling. The Grid's internal block size and per-sample modulation implementation are not documented publicly in the sources found.

## 6. Ableton Live: threading and limits

### Takeaway
Live processes each independent signal path on one thread at a time. Tracks connected by routing are processed in series as one dependent path. Rack chains may get their own threads. Live uses Performance cores only. A heavy chain on one track can blow the deadline even when other cores are idle. There is no separate prefetch buffer.

### Cited Findings
- Ableton FAQ: the mapping is not "one thread per track". Routing one track into another forces those tracks "to be processed in series (rather than in parallel)", but sharing a destination does not put everything on one core. Live "processes audio exclusively on Performance cores, if available". Adding a chain of heavy effects to one track can make Live "miss the audio deadline and experience dropouts". — [Ableton: Multi-core performance in Live FAQ](https://help.ableton.com/hc/en-us/articles/209067649) (via search summary; direct fetch 403)
- Forum (staff-style answer): one thread per signal path. In racks, Live "may use one thread per chain depending on how CPU-intensive each chain may be". Routed tracks are dependent and count as one signal path. — [Ableton forum](https://forum.ableton.com/viewtopic.php?p=1828649) (search snippet)
- The usual workaround is splitting heavy Drum Racks across tracks. Older posts (2015–17) describe "a single core used per track". — [Ableton forum: Multicore support needs a big overhaul](https://forum.ableton.com/viewtopic.php?p=1434035)
- Instance counts trail REAPER and Logic in user Diva tests (about 80–90 vs 105 vs 140 on an M2 Ultra). — [KVR M4 thread](https://www.kvraudio.com/forum/viewtopic.php?p=9003150)

### Inferences
- Live's engine is a classic dependency-graph scheduler at the hardware buffer. Its parallelism comes from independent paths and rack chains, which are treated as parallel subgraphs. This is the baseline any new engine must beat.

### Gaps
- No public word on whether Live 12 added any render-ahead. No official chain-thread heuristics.

## 7. Pro Tools (briefly): Hybrid Engine

### Takeaway
Pro Tools HDX solves live monitoring with hardware. Under the Hybrid Engine (June 2021), any track can be switched to DSP mode for guaranteed low-latency monitoring; the rest runs native. DSP mode propagates along the routing path. Native plug-ins without DSP equivalents are bypassed on DSP-mode tracks.

### Cited Findings
- The Hybrid Engine "decouples the DSP hardware from the native mixing engine". Toggling a track to DSP mode swaps its AAX Native plug-ins for DSP versions and bypasses those without one. "all the tracks through which that audio path is routed are switched to DSP mode too", preserving a low-latency path input→output, with opt-outs (e.g. a reverb return). HDX latency is "lower, and guaranteed". Up to 2,048 voices. Each round-trip between the DSP mixer and native plug-ins adds latency. SOS, July 2021. — [SOS: Pro Tools Hybrid Engine Explained](https://www.soundonsound.com/techniques/pro-tools-hybrid-engine-explained)
- Avid: leverage host processing by default, with on-demand low latency through DSP Mode. Active Native plug-ins on a DSP track mean you are "guaranteed to not have a low latency monitoring on that track". — [Avid DUC](https://duc.avid.com/showthread.php?p=2604137) (search snippet)

### Inferences
- The "propagate live-ness along the routing path" rule is the important design lesson. It applies just as much to a native two-path engine: a live track's downstream buses must also join the real-time path. Pro Tools states this explicitly.

### Gaps
- Pro Tools native-engine threading (Dynamic Plug-in Processing, H/W buffer vs host engine) was not covered by any fetched source.

## 8. PDC and parallelism inside a chain vs across tracks

### Takeaway
No vendor documents parallelism inside a single serial plugin chain. REAPER explicitly serialises a track's FX, Live serialises a signal path, and Cubase and Studio One concentrate serial load on 1–2 cores in DAWbench. Parallelism comes from independent tracks, rack/split chains, and (REAPER) pipelining in time through render-ahead. On live paths, vendors limit or bypass high-latency plugins rather than compensate them (Studio One 3 ms; Pro Tools DSP mode bypass). PDC recomputation can glitch playback when plugins are inserted (Cubase stutter).

### Cited Findings
- REAPER: per-track FX serialised, so no intra-track parallelism. — [Cockos forum](https://forum-amz.cockos.com/showthread.php?p=1839809)
- Live: routed tracks processed in series. — [Ableton FAQ](https://help.ableton.com/hc/en-us/articles/209067649)
- DAWbench SerialLoad (2025): REAPER spread serial load across cores (about 1.0 core total at 64, 2 cores at 512). Studio One and Sonar used mostly 2 cores. Cubase 14 peaked one core at 512. — [DAWbench Substack](https://dawbench.substack.com/p/windows-and-daws)
- Cubase 14 stuttered on each plugin instantiation "as the PDC routines were calculated". — [DAWbench Substack](https://dawbench.substack.com/p/windows-and-daws)
- Studio One: more than 3 ms of plugin latency on a monitored channel means the plugin is muted while armed. — [Fender manual](https://fenderstudiopromanual.fender.com/en/Content/Setup_Topics/Set_Up_Your_Audio_Device.htm)
- Bitwig advertises built-in PDC without details. — [Bitwig Modern Foundations](https://www.bitwig.com/modern-foundations/)

### Inferences
- REAPER's serial-load spreading suggests pipelining: block N of a track can be processed while block N+1 of another track runs. With look-ahead, different tracks in different time windows can run concurrently. A single chain's consecutive blocks still need to run in order, because of plugin state.
- For a new engine, PDC changes should be computed off the RT thread and swapped in atomically, to avoid the Cubase-style stutter.

### Gaps
- Logic's PDC modes and Live's PDC specifics could not be fetched.

## 9. Published performance comparisons

### Takeaway
Controlled, current, cross-DAW data at 32/64/128 samples is scarce. The Scan Pro Audio and DAWbench x86 suites rely on SGA1566, which has no Apple-silicon build, so Mac comparisons are mostly user "to failure" tests. DAWbench's 2025 Windows-on-Arm write-up gives the best recent qualitative ranking: REAPER beats Cubase, which beats Studio One at 64, and REAPER is the only one that scales well at 32. Buffer settings are not equivalent across DAWs because of their second buffers.

### Cited Findings
- DAWbench (Vin Curigliano, 29 Sep 2025, Snapdragon X Elite 12-core, mostly x64 plugins under Prism emulation):
  - REAPER 7: 124 RXC plugins at 32 samples, solid.
  - Cubase 14: good scaling at 64 but below REAPER; MIX failed at all buffers.
  - Studio One 7: exhausted earlier than both at 64; MIX-EXT failed at 512.
  - Sonar: fewer plugins, "does not use a hybrid playback engine".
  
  — [DAWbench Substack: CPU Architecture Wars Part 1](https://dawbench.substack.com/p/windows-and-daws)
- SGA1566 is not available for Apple silicon, so the previous DAWbench cannot be run on Mac. Kontakt-based VI sessions behaved oddly on M4. — [KVR M4 thread](https://www.kvraudio.com/forum/viewtopic.php?p=9003150)
- Users note REAPER's default 200 ms is "way bigger than what you can set in Studio One or Cubase with buffer size of 128", so like-for-like buffer comparisons are misleading. A June 2026 KVR thread asks why recent DAWbench graphs show REAPER far ahead of Cubase and Studio One, unlike older CPUs. — [KVR DAW Performance Testing](https://www.kvraudio.com/forum/viewtopic.php?p=9173344) (search snippets)
- A third-party Mac mini M4 test found Cubase 14 "can maximize all the cores on Apple Silicon chips just like REAPER". — [lilys.ai note](https://lilys.ai/notes/741121) (weak source)
- A Steinberg-forum CPU test, Cubase 14: Apple M-series score consistently low on Kontakt-type tests, and high-end Windows still leads. — [Steinberg forum](https://forums.steinberg.net/t/we-tested-a-bunch-of-cpus-performance-with-varieties-of-plugins-in-cubase-14-here-are-the-results/1007113/1)

### Inferences
- The two-path engines win most at medium buffers (128+) and on playback-heavy sessions. At 32/64 the live and RT share dominates, and the gap narrows or reverses (the ReaXcomp anecdote). The engine design should be benchmarked on both "all playback" and "N live tracks" scenarios.

### Gaps
- No Scan Pro Audio 2025–26 tables with plugin counts at 32/64/128 on M4 could be retrieved. No controlled measurement of Bitwig's sandbox overhead exists.

## Design implications for a Rust/macOS engine (synthesis, inferred)
- Use two paths: a hardware-buffer RT graph for live tracks plus their downstream buses (propagate live-ness along routing, as Pro Tools does), and an ahead-of-time render path into per-track ring buffers (REAPER/ASIO-Guard).
- Make render-ahead depth configurable, and invalidate or re-render the queued audio on parameter or automation edits. Otherwise users get REAPER's audible lag.
- Give each plugin a capability flag, "prefetch-safe" vs "RT-only" (Cubase Plug-in Manager), and enforce a latency cap on live paths (Studio One 3 ms).
- Have RT workers join the CoreAudio device `os_workgroup`. Prefetch workers should use their own work interval. Decide the E-core policy deliberately; REAPER, Cubase and Studio One expose it.
- Out-of-process sandboxing is viable at RT buffers if plugins are grouped per process (Bitwig Together/By-plugin). Per-instance isolation roughly costs 1.5x CPU in one user test.
- Compute PDC off-thread and swap it atomically.
