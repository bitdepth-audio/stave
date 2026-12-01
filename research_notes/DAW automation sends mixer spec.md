# Bitdepth DAW: automation, sends/returns, mixer view (spec)

The reference is Ableton Live 12. Logic Pro, Pro Tools, Bitwig Studio and Studio One (now Fender Studio Pro) are included only where they add something Bitdepth should take or deliberately leave out. "Live:" marks documented Ableton behaviour. "Spec:" marks a Bitdepth decision.

---

## 1. Automation

### 1.1 Data model
- **Live:** an automated control's value over time is stored as a *breakpoint envelope*. The vertical axis is the control's value and the horizontal axis is time. Switches and radio buttons take only discrete values. Segments can be straight or curved: Alt/Option-drag a segment to bend it, and Alt/Option-double-click to straighten it. "Simplify Envelope" reduces the number of breakpoints by fitting straight and curved segments. Tempo automation lives on the Main track ("Mixer" > "Song Tempo"), and two value boxes set its displayed BPM min and max.
- **Live:** Arrangement envelopes move with their clips by default. **Lock Envelopes** pins them to song position instead. Session clips carry their own clip envelopes, which become track automation when the clip is recorded or copied into the Arrangement.
- **Bitwig** adds a distinction: track automation is stored as absolute values per point, and "Automation Follow" (on by default) decides whether it moves with clips.
- **Spec:**
  - `Envelope { param_id, points: Vec<Point> }`, sorted by time.
  - `Point { pos: Beats (f64, PPQ-independent), value: f32 normalized 0..1, curve: f32 -1..1 }`. `curve` shapes the segment *leaving* this point: 0 means linear, and ± bends it with a power or exponential curve. A segment's curve is the same at any zoom level.
  - Positions are in **beats**, so tempo changes move automation with the music, as Live does. The tempo envelope is the one exception: it is integrated to give the beat-to-seconds map, so it is evaluated in beats and drives time.
  - Each parameter declares a **ParamKind** that sets both display and interpolation:
    - `Continuous{min,max,taper,unit}`: dB faders use a dB taper and Hz uses a log taper. Values are stored normalized and shown in units.
    - `Stepped{n}` and `Toggle`: held as steps with no interpolation, matching Live's discrete switches.
    - `Enum{labels}`: also stepped.
  - The engine evaluates every envelope **per block, with sample-accurate ramps**. Plugin parameters are passed through the plugin's sample-accurate event API where the format offers one.

### 1.2 Editing gestures
Live behaviour:
- **Draw Mode** is toggled with B, and holding B toggles it temporarily. Dragging draws steps one grid cell wide. Shift-drag gives fine vertical resolution. With the grid off (Cmd-4) drawing is freehand, and Alt/Cmd-drag draws freehand temporarily while the grid is on.
- **With Draw Mode off:**
  - Click a segment, or double-click empty space, to add a breakpoint. Click a breakpoint to delete it.
  - Drag a breakpoint or a segment to move it. Dragging the background marquee-selects breakpoints, and selected breakpoints move together.
  - Shift constrains movement to one axis, and Shift-drag vertically is fine adjustment.
  - Breakpoints snap to grid lines. Alt/Cmd-drag bypasses snapping.
  - Breakpoints snap to a neighbour's time, and dragging past a neighbour deletes it.
  - Dragging a segment inside a time selection inserts breakpoints at the selection edges and moves that span as one block.
  - The context menu offers "Edit Value" (type a value) and "Add Value" (insert a breakpoint at a typed value).
- **Time-selection handles:** the top and bottom handles stretch the selection vertically, clipping at the range limits. The side handles stretch it in time. The corner handles skew it. Alt mirrors the movement onto the opposite handle.
- **Shapes:** right-click a time selection to insert a sine, triangle, saw, inverse saw or square, fitted to the selection or to one grid cell. Ramps and ADSR shapes anchor to the neighbouring values.
- **Cut, Copy, Duplicate and Delete** inside a lane affect only that envelope. Pasting onto a different parameter is allowed.
- **Grid:** Cmd-1 narrows it, Cmd-2 widens it, Cmd-3 toggles triplets, Cmd-4 toggles snap, and Cmd-5 switches between adaptive and fixed. Holding the modifier bypasses snap, or enables it temporarily when the grid is off.

Spec: implement all of the above. Pro Tools shows what to avoid: it cannot select individual breakpoints and works only on ranges.

### 1.3 Lanes UI
- **Live:**
  - The Automation Mode toggle (A) shows envelopes. Clicking any control shows its envelope in the track's **main lane**, overlaid on the clips.
  - Each lane has two choosers: a **Device chooser** (Mixer, each device, or None) and a **Control chooser**. Both mark automated items with LEDs, and "Show Automated Parameters Only" filters the lists.
  - The lane button moves the envelope into its own lane, and Alt-click moves every automated envelope into lanes. The hide button hides a lane without deactivating its envelope.
  - The left and right arrow keys fold and unfold a track's lanes. Lane heights are resized like tracks: drag the split line, or use Alt +/−. Alt while resizing resizes all lanes, and H/W optimise height and width.
- **Bitwig** adds:
  - a "joker" primary lane that follows the last-touched parameter unless it is **pinned**;
  - a chooser ordered in signal-flow order (MIDI, then devices, then mixer);
  - a per-lane **Delete Automation** button that deletes the data and the lane together.
- **Pro Tools** adds one automation playlist per parameter, picked with a view selector.
- **Spec:**
  - Each track has one main lane (the joker, pinnable) plus any number of **extra lanes, one per parameter**.
  - The lane header holds the Device and Parameter choosers (LED on automated items), a value readout, a hide button and a delete-automation item in the context menu.
  - Lane height is drag-resizable, with a minimum of one text row.
  - Lanes are folded and unfolded per track.

### 1.4 Recording
- **Live:**
  - In the Arrangement, **Automation Arm** plus Arrangement Record writes manual changes as automation.
  - In the Session, Automation Arm plus armed tracks plus Session Record writes into clips. **Session Automation Recording** overdubs automation into every playing clip, armed or not.
  - How long writing lasts depends on the input. A mouse gives **touch** behaviour (writing stops on mouse-up). A hardware control gives **latch** behaviour: writing continues, then punches out at the end of the clip loop.
  - Live has no user-selectable mode.
- **Logic** has per-track modes:
  - **Off:** data is kept but not played.
  - **Read**.
  - **Touch:** writes while held, then returns to the curve over the "Ramp Time" preference.
  - **Latch:** like Touch, but the last value replaces existing automation until stop.
  - **Write:** overwrites from play to stop, then switches to the mode set by "Write Mode Changes To".
  - **Trim:** offsets existing Volume, Pan and Send automation, combined with Touch or Latch.
- **Pro Tools** has the same set, plus:
  - **AutoMatch:** the glide-back time.
  - **Touch/Latch:** volume behaves like Touch and everything else like Latch.
  - **Trim:** shows deltas.
  - **Write to Selection / Start / End** and **Write On Stop**.
  - **Glide:** a ramp to the current value.
  - Automatable parameters include **Send Volume, Send Pan and Send Mute**.
- **Bitwig** sets Latch, Touch or Write globally in the transport. Write is "the most destructive". The automation-write button disarms after stop, and the written curve is optimised.
- **Studio One** sets its modes **per device**. Its Trim mode adds a secondary volume curve, shown with a yellow fader cap, which is merged on pass end or deactivation.
- **Spec:**
  - **One global Automation Arm** button in the Live style, plus a **global write-mode selector: Touch (default), Latch, Write**.
  - Touch writes while a control is grabbed and glides back to the existing curve over a `return_ms` preference (default 250 ms, the AutoMatch/Ramp Time equivalent).
  - Latch writes from the first grab until transport stop.
  - Write overwrites every *armed-and-touched* parameter from play to stop. Spec: Write overwrites only touched parameters, not the whole mixer. This is safer than Pro Tools.
  - After a Write pass the mode reverts to Touch, as Logic does.
  - Toggles and enums in Touch mode latch until release.
  - When a pass ends, the recorded points are thinned with the same simplifier as "Simplify Envelope", within a value tolerance.
  - The whole pass is **one undo step**.

### 1.5 Override and Re-Enable
- **Live:**
  - Moving an automated control while not recording **overrides** it: the LED goes off, and the manual value holds without the envelope being overwritten.
  - The Control Bar's **Re-Enable Automation** button lights up while anything is overridden, and clicking it restores all automation. The context menu re-enables one parameter at a time.
  - Relaunching a Session clip re-enables that clip's automation.
  - Launching a Session clip suspends that track's Arrangement playback until **Back to Arrangement** is clicked, and the button lights up to warn that playback differs from the Arrangement.
  - Delete Automation (context menu or Cmd-Backspace) removes the envelope and the value becomes static.
- **Bitwig** works the same way: the indicator turns from blue to green, and a "Restore Automation" button clears overrides.
- **Spec:**
  - Each automated parameter has `state: Playing | Overridden`.
  - A manual change while not writing sets the parameter to Overridden. The envelope is kept, and the LED dims to outline.
  - A transport-bar Re-Enable button is lit while any parameter is Overridden. Re-enabling one parameter is available from the context menu.
  - An override **persists across stop and start**, as in Live. Only Re-Enable clears it.

### 1.6 Playback start and stop
- **Live behaviour:** automated controls follow the envelope at the play position. Because Live re-evaluates as soon as playback runs, starting playback mid-song jumps each automated control to its envelope value.
- **Spec:**
  - **Chase on locate and start.** On locate or start, every Playing parameter jumps to its envelope value at the new position. A short de-click ramp, at most 5 ms and gain parameters only, keeps the jump from clicking.
  - **Stop.** Values hold where they are. Latch and Write passes end and commit at the stop position.
  - **While stopped.** Moving a parameter makes it Overridden. Nothing is written, even when armed. This also covers Pro Tools' "Latch Prime in Stop": it is not offered.
  - **Loop wrap.** Touch and Latch keep writing across the wrap, and a Write pass ends at the first wrap.

Sources: https://www.ableton.com/en/manual/automation-and-editing-envelopes/ · https://www.ableton.com/en/manual/arrangement-view/ · https://www.ableton.com/en/manual/session-view/ · https://support.apple.com/guide/logicpro/choose-automation-modes-lgcp6b1b7a5d/mac · https://help.apple.com/logicpro/mac/10.2.1/en.lproj/lgcpb1a6ab26.html · https://ptaccess.github.io/chapter19 (Pro Tools Reference Guide, automation chapter) · https://www.soundonsound.com/techniques/pro-tools-automation · https://www.bitwig.com/userguide/latest/automation/ · https://fenderstudiopromanual.fender.com/en/Content/Automation_Topics/Automation_Modes.htm

---

## 2. Sends and returns

### 2.1 Live's model
- **Return tracks:**
  - Created with Create > Insert Return Track, up to **12**, lettered **A–L**. The default Set ships with two, *A Reverb* and *B Delay*.
  - They host effects shared by many tracks.
  - Shown or hidden with View > Mixer Controls > Return Tracks.
- **Sends:**
  - Each clip track and Group track has **one Send knob per return**.
  - A send ranges from −inf to 0 dB and **defaults to −inf**.
  - In the Session mixer, sends sit above the pan, volume and activator section. In the Arrangement they appear among the track controls.
- **Pre/Post:**
  - A **per-return** toggle on the return strip applies to every send feeding that return.
  - Pre taps the signal *before* pan, volume and the Track Activator. Post taps it after.
- **Returns sending to returns:**
  - A return strip has Send knobs too, but they are **disabled by default**. Enable them with "Enable Send" or "Enable All Sends".
  - A return can even feed its own input, for intentional feedback.
- **Solo:**
  - Default solo mutes the other tracks.
  - Soloing a return mutes the other tracks' main outputs but **keeps their sends to that return audible**.
  - **Solo in Place** keeps returns audible when a clip track is soloed. It is set from the Solo button's context menu, and the default lives in Options.
  - Exclusive Solo is the default, and Cmd adds tracks to the solo.
  - In Cue mode, solo buttons become headphone cue buttons.
- **Main track:**
  - Formerly Master; there is exactly one.
  - It is the default destination for every track, and it receives returns.
- **Automation:** sends are ordinary mixer parameters, chosen in the lane chooser under Device = "Mixer". They support override and Re-Enable like any other parameter.

### 2.2 What the others add
- **Logic:** each send chooses **Pre Fader, Post Fader or Post Pan**. **Independent Pan** gives a send its own pan. Trim mode applies to send levels.
- **Pro Tools:** **Send Pan and Send Mute** are first-class automatable parameters, and on grouped tracks send level and send mute writes go to every group member.
- **Bitwig:** each send has a source of **Auto, Pre or Post**. Auto follows the FX track's preference: post by default, or pre when that track's "Pre-fader (Cue)" is on. Post sends show yellow rings and Pre sends blue rings. FX tracks can send to FX tracks. "Disable All Unused Sends" exists, and sends start disabled in projects made with v4.3 or later.

### 2.3 Spec
- **Returns:**
  - From 0 up to an explicit maximum of 12, as in Live (`MAX_RETURNS` is a named constant).
  - Auto-lettered A–L and renamable. The letter stays as a badge.
  - New Sets start with **two empty returns**.
- **Sends:**
  - Each track has one send per return, from −inf to +0 dB, default −inf. Double-click resets the send to −inf.
  - The send knob shows its letter. A ring around it shows send level, coloured by tap: post in one accent, pre in another, as Bitwig does.
- **Pre/Post:**
  - **Per return**, as in Live. The toggle sits on the return strip.
  - Per-send override is deferred (§4).
  - Pre = after the device chain, before pan, volume and mute. Post = after the volume fader.
- **Return strips:**
  - The same strip as a track, minus arm and clip slots.
  - Their sends to other returns are **disabled by default** and enabled per send.
  - A cycle (A→B→A, or A→A) is allowed only through an explicit one-block-delay feedback edge. The graph scheduler marks that edge, the strip shows a feedback badge, and the edge is never created silently.
- **Solo:**
  - Exclusive solo by default; Cmd adds tracks.
  - **Solo in Place is the default**, with a per-Set toggle: soloing a track keeps the returns it feeds audible.
  - Soloing a return keeps every send into it audible.
- **Main:** a single main track. Every track and return routes to it by default.
- **Automation:** every send level is a lane parameter under Mixer > "Send A…L", and the per-return Pre/Post toggle is automatable as a Toggle. Send pan and send mute do not exist in v1 (§4).

Sources: https://www.ableton.com/en/manual/mixing/ · https://www.ableton.com/en/live-manual/12/mixing/ · https://www.ableton.com/en/manual/routing-and-i-o/ · https://forum.ableton.com/viewtopic.php?p=1493042 (12-return limit, A–L) · https://support.apple.com/en-gb/101897 · https://support.apple.com/en-kg/guide/logicpro/lgcp434ffa19/10.7.3/mac · https://ptaccess.github.io/chapter19 · https://bitwig.com/userguide/latest/the_mix_view · https://www.bitwig.com/userguide/latest/other_mixing_interfaces/

---

## 3. Mixer view

### 3.1 Sections and order (Live)
- **Session View:** each column runs from top to bottom as clip slots, then Track Status, then the mixer sections:
  - **I/O** (input type and channel, monitor In/Auto/Off, output type and channel);
  - **Sends**;
  - the **Mixer** proper: meter, volume, pan, Track Activator, Solo/Cue, Arm;
  - **Track Delay**;
  - **Crossfader**.
- **Performance Impact** is a six-segment CPU meter per track.
- Returns, then Main, sit at the right.
- The Mixer View drop-down (bottom-right toggle, also View > Mixer Controls) shows or hides **Inputs/Output, Sends, Volume, Track Options (Track Delay), Crossfader, Performance Impact and Return Tracks**. Each view keeps its own mixer visibility.
- **Arrangement View:** Live 12 has a horizontal **mixer at the bottom** of the window (View > Mixer, Cmd-Opt-M, or the bottom-right toggle) and also **Arrangement track controls** on the right of each track header. Both edit the same values. Performance Impact, Track Delay and the crossfader appear only in the mixer.

### 3.2 Resizing
- **Live:** drag the top edge of the mixer to resize it. Taller meters gain tick marks, a numeric volume field and resettable peak-hold readouts. Widening a strip while the meters are tall adds a dB scale.
- **Live:** Session tracks are resized by dragging their edges, and Alt resizes all of them. Arrangement tracks are resized by height.
- **Bitwig:** the mixer panel is resized by dragging its border, and the UI warns when the enabled sections don't fit.
- **Spec:**
  - The window is split between arrangement and mixer by one **draggable splitter**. The mixer height is saved per Set.
  - The mixer has a section-toggle menu (I/O, Sends, Mixer, Track Delay, Returns, Performance) and remembers its state per view.
  - When the space is too short, sections collapse **from the top down** (I/O first), and a "sections hidden" chevron appears. No section is ever clipped halfway.

### 3.3 Strips
- **Width:**
  - Narrow strips show the name, meter and fader only.
  - Default width shows sends as knobs.
  - Wide strips show sends as horizontal sliders and add a dB scale.
  - Dragging a strip edge resizes it, and Alt resizes all strips.
- **Meter:** peak and RMS, as Live shows (§4 covers LUFS).
- **Volume:** −inf to +6 dB, default 0 dB. **Pan:** stereo pan, with a reset triangle and double-click to reset.
- **Crossfader:** Live has one (A/B assign per track, seven curves). **Skipped.**
- **Main strip:** at the far right after the returns. It has no send section; it shows the output chooser, meter, volume, pan and a Cue selector placeholder.
- **Track Delay column:** a per-track ± offset in ms or samples (unit toggle), applied after the device chain. It is disabled when delay compensation is off, as in Live. Live warns that changing it can click during playback, and Bitdepth should apply the change with a crossfade.

Sources: https://www.ableton.com/en/manual/mixing/ · https://www.ableton.com/en/manual/arrangement-view/ · https://www.ableton.com/en/manual/session-view/ · https://help.ableton.com/hc/en-us/articles/12243771208092 (Live 12 Mixer View options) · https://bitwig.com/userguide/latest/the_mix_view

---

## 4. Recommended v1 scope

The principle is that each subsystem ships as a closed loop. Whatever v1 can draw it can also record, play back, override, re-enable, undo and save.

**Automation**
- The beat-positioned breakpoint data model with curvature and ParamKind ranges.
- Sample-accurate evaluation.
- Every Live gesture in §1.2: Draw mode with grid, freehand, marquee, Shift fine and axis-lock, snap and bypass, segment-drag inside a selection, Edit/Add Value, curve bend and straighten, copy/cut/paste/duplicate/delete, and Simplify.
- Lanes: a pinnable main lane, one lane per parameter, choosers with LEDs, "automated only" filter, hide, fold, resize, and delete-automation.
- Recording: Automation Arm, Touch (default), Latch and Write, glide-back, thinning on pass end, and a whole pass as one undo step.
- Override, the Re-Enable button and per-parameter re-enable.
- Chase on locate.
- **Arrangement only.**

**Sends and returns**
- Up to 12 returns lettered A–L, two by default.
- Sends from −inf to 0 dB, defaulting to −inf.
- Per-return Pre/Post.
- Return→return sends off by default, with an explicit feedback edge.
- Solo in Place by default, plus solo of a return.
- One Main track.
- Send level and Pre/Post automatable.

**Mixer view**
- A bottom mixer in Arrangement with a draggable splitter.
- Section toggles in the order I/O → Sends → Mixer → Track Delay, with Returns and Main on the right.
- Strip widths of narrow, default and wide.
- Tall-meter mode with dB scale and peak readouts.
- The Track Delay column.

**Deferred, and why**
- **Session View and clip envelopes.** Separate Session clip envelopes, and the Back to Arrangement logic that goes with them, double the automation state machine. They come after the Session View itself exists.
- **Trim mode.** Pro Tools, Logic and Studio One all implement it as a second curve plus merge rules. It needs a composed-envelope model that should be designed once, together with modulation. Bitwig's relative automation belongs to the same work.
- **Per-send Pre/Post override, Post-Pan, send pan, send mute** (Logic, Pro Tools, Bitwig). Live's per-return toggle covers most mixing needs. Per-send state multiplies the UI and the lanes, and should come later as a deliberate superset.
- **Lock Envelopes / Automation Follow toggle.** v1 always moves envelopes with clips, which is Live's default. The toggle comes later.
- **Write to Selection, Glide, Write On Stop, Touch/Latch hybrid** (Pro Tools). These are power-user conveniences built on top of the core modes.
- **Automation shapes and stretch/skew handles.** These are pure editing sugar and can be added without touching the model.
- **Crossfader, Cue output, Performance Impact meters, LUFS metering.** None of these matter for production mixing, and Performance Impact needs per-track CPU accounting in the engine first.
- **Tempo automation.** It changes the beat→time map under every other subsystem, so it waits until playback and timing are stable.
- **Group tracks and VCAs.** They need routing groups and an aggregated solo display. These are the next mixer milestone.
