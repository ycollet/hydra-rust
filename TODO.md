# Hydra development ideas and tasks

Potential additions inspired by [HydraPy](https://github.com/JosiahAlanLee/hydrapy),
compared with standard browser-based [Hydra](https://github.com/hydra-synth/hydra-synth).
This is an inspiration list, not an audit of which features hydra-rust already supports
or a committed implementation roadmap.

## Highest-interest candidates

- [x] **Per-pixel parameters:** textures can drive ordinary float parameters through their red channel.
  Example: use `osc(noise(2) * 40)` in Rhai or `osc(noise(2).mul(40))` in JavaScript.
- [x] **Automatic multipass effects:** support blur, sharpen, Sobel edges, emboss, dilation, and erosion.
  Example: `osc(10).blur(1).out()` uses intermediate native rendering passes.
- [x] **Multi-frame delays:** allocate output history on demand, with eight frames maximum per output.
  Example: `history(o0,4).blend(osc(10),0.1).out()` creates delayed feedback.
- [x] **Image-region controls:** sample normalized regions and optionally send their intensity through Open Sound Control (OSC).
  Example: `sendRegion(region(o0),"127.0.0.1:9000","/brightness",30)` sends a JavaScript region signal.
- [ ] **GPU pixel sorting:** add a separately bounded multipass sorting effect.
- [ ] **Image-to-audio feedback:** convert image strips into audio waveforms.
- [ ] **Direct control-voltage output:** connect region signals to suitable hardware through an explicit native device backend.

These extensions preserve ordinary Hydra sketches but require hydra-rust when used.
See [native rendering extensions](DOCUMENTATION.md#native-rendering-extensions) for limits and examples.

## Remaining performance work

The first five performance priorities are implemented.
These tasks cover remaining audit findings and follow-up optimizations.
Preserve ordinary Hydra visuals, feedback behavior, and input timing.
See [runtime and resource limits](DOCUMENTATION.md#runtime-and-resource-limits) for the completed protections.

### Higher-priority improvements

- [x] **Shader work budgets:** estimate repeated shader work and reject excessive nesting before graphics compilation.
  Limit each pass to 256 estimated source evaluations without introducing precision-changing intermediate textures.
  Example: bound the cost of `noise(2).tileable(0.15).tileable(0.15).out()`.
- [x] **Background evaluation:** move processor-side script evaluation and preprocessing off the interface thread.
  Cancel superseded requests, reject stale results, and keep graphics operations on a valid context.
  Example: editing a slow sketch should not block keyboard input or replace a newer successful graph.
- [x] **Broadcast workers:** isolate blocking encoder writes and connection handshakes from asynchronous runtime workers.
  Bound each viewer queue to 256 packets and disconnect slow viewers instead of dropping encoded packets.
  Limit handshakes to four concurrent workers with ten-second deadlines.
  Example: a slow viewer should not delay other viewers or new connections.
- [x] **Asynchronous region readback:** queue graphics readbacks without explicit completion waits.
  Three pending buffers bound work, and controls retain the latest completed sample.
  Asynchronous mode remains opt-in because it adds frame latency.
  Example: `setRegionSampling(0,true)` samples every frame without waiting for unfinished transfers.
- [x] **Region sampling frequency:** configure sampling independently of rendering and Open Sound Control transmission.
  Example: `setRegionSampling(10,false)` samples ten times per second while rendering continues.
- [x] **Effect pass compaction:** remove copy-only passes between consecutive effects.
  Preserve existing color rounding, feedback, and output ordering.
  Example: four chained `.blur(1)` calls should avoid copying each intermediate result into another identical texture.

### Smaller optimizations

- [x] **Audio analysis buffers:** reuse frequency-analysis workspace and buffers for converting samples into intensity values.
  Reuse unchanged analysis results while preserving smoothing, settings changes, and sample-based beat timing.
  Example: polling an idle audio buffer should not allocate temporary analysis arrays.
- [x] **Filtered MIDI polling:** cache stable Musical Instrument Digital Interface (MIDI) binding matches instead of repeatedly scanning every channel.
  Invalidate cached matches when bindings or input metadata change.
  Example: compare polling costs for sixty-four wildcard bindings across one and eight inputs.
- [x] **Rhai preprocessing:** add fast paths for unchanged syntax and reduce temporary strings.
  Example: preprocess a 22-kilobyte sketch without creating thousands of short-lived string copies.
- [x] **Animated frame handoff:** avoid cloning full decoded Graphics Interchange Format (GIF) frames whenever the animation advances.
  Keep existing source-loading interfaces and upload only changed frames.
  Example: reuse decoded pixel storage when uploading the next full-resolution animation frame.
- [x] **JavaScript frame bridge:** reduce temporary strings and arrays exchanged with the interpreter.
  Preserve callback errors, value validation, and existing frame behavior.
  Example: process 128 callbacks without repeatedly allocating serialization buffers.
- [x] **Syntax highlighting:** reuse regular-expression group names instead of creating strings for every token.
  Example: highlighting a thousand-line sketch should not rebuild the same group names for each match.

### Performance measurements

- [x] **Repeatable benchmarks:** record release-build timings and allocations for evaluation, graph replacement, analysis, and readback.
  Separate processor timings, forced graphics completion, and real application frame rates.
  Example: compare unchanged graph replacement with a change affecting only one intermediate pass.
  Run `cargo run --release --no-default-features --features fft,midi,javascript --example performance -- --gpu`.
  The graphics workloads currently require macOS; omit `--gpu` for portable processor measurements.
- [ ] **Representative hardware profiling:** measure plugin audio deadlines, interface stalls, camera capture, and simultaneous viewers.
  Include Linux display systems and real digital audio workstation hosts.
  Example: resize the plugin while processing audio and check for callback overruns.
  The profiling procedure is ready, but live host, camera, viewer, and Linux measurements remain pending.

See [performance measurements](DOCUMENTATION.md#performance-measurements) for commands, methodology, initial results, and the hardware checklist.

## Additional ideas

- [x] **Modulation toolkit:** native low-frequency oscillator waveforms, repeating attack/decay envelopes,
  seeded random sample-and-hold, smooth random drift, clocks and composable signal arithmetic.
  Rhai and JavaScript share shader implementations with seconds-or-beats timing.
  Example: `osc(modulation.lfo("sine",0.5).range(5,30)).out()` varies oscillator frequency.
  See [modulation toolkit](DOCUMENTATION.md#modulation-toolkit) for bounds and paired examples.
- [ ] **Feedback simulations:** Gray-Scott reaction-diffusion, Life-like cellular
  automata, Physarum/slime-mould agents and neural cellular automata that grow and
  repair learned textures.
- [ ] **Paint and print tools:** transparent-dye compositing, ink bleeding, brush
  dabs, charcoal, paper textures, mathematical marbling, halftone printing and
  image quilting.
- [ ] **Analog-video and film effects:** Rutt-Etra-style scan-line displacement,
  composite-video colour bleed, VHS tracking errors, tape dropouts, film-stock
  grading, projector weave, scratches and frame-rate holds.
- [ ] **Procedural 3D and materials:** texture mapping onto planes, spheres and
  cylinders; composable 3D signed-distance fields and ray marching; recursive
  fractal folds; normal maps, relighting, environment mapping and normal-driven
  refraction-like distortion.
- [ ] **Hyperbolic geometry:** hyperbolic kaleidoscopes and transformations for
  Poincare-disk or band-model tilings.
- [ ] **Vector output:** XY path synthesis for oscilloscope-style output and
  path export for plotters.
- [ ] **Hardware integration:** integrated CV input/output through DC-coupled
  interfaces, OSC input/output, MIDI controls and clock, Ableton Link, and
  JACK/PipeWire routing.
- [ ] **Audiovisual tracker:** sequence visual parameters and musical/CV lanes
  from one score, with VCV Rack integration and Program/Auxiliary displays,
  following HydraPy's Gorgon approach.
- [ ] **Offline production:** CPU and desktop GLSL rendering, headless rendering,
  frame-accurate file-audio analysis, optical flow and video
  export with hardware encoding.
- [x] **Live beat/onset detection:** shared desktop/plugin analysis exposes
  `a.onset`, estimated beat phase `a.beat` and estimated tempo `a.bpm`.
  This is a basic regular-onset tempo estimate, not musical downbeat detection.
- [ ] **Standalone WebGL export:** export supported extended operators without
  depending on the upstream Hydra runtime.
- [ ] **Performance workspace:** named parameter sliders, modulation controls,
  presets, output previews, export jobs and hot reload that preserves feedback
  history.
  Named sliders, scene parameter presets, and four output previews are implemented in the standalone app.
  Modulation controls, feedback-preserving file hot reload, and export jobs remain pending.
  Example: `osc(parameter("Frequency",12,1,40)).out()` creates a live frequency slider.
  See [performance workspace](DOCUMENTATION.md#performance-workspace) for controls and examples.
- [ ] **Timeline automation:** keyed parameter tracks in seconds or beats.

## Caveats

- HydraPy is not a drop-in superset of Hydra. Its compatibility guide lists
  missing upstream features such as `initScreen` and `setFunction`.
- Backend support varies. Some Python-computed sources need baking for HTML
  export, and live hardware connections do not carry into standalone HTML.
- Gorgon is in development. Physical hardware paths and end-to-end A/V latency
  still require workstation validation according to the project's README.
- These are additions provided by HydraPy itself; some can also be assembled
  in standard Hydra using JavaScript, external libraries or extensions.

## References

- [Compatibility](https://github.com/JosiahAlanLee/hydrapy/blob/main/docs/getting-started.md#whats-different-from-hydra)
- [Signals, feedback and multipass architecture](https://github.com/JosiahAlanLee/hydrapy/blob/main/docs/patching.md)
- [Operator reference](https://github.com/JosiahAlanLee/hydrapy/blob/main/docs/operators.md)
- [Simulations, vectors and analysis](https://github.com/JosiahAlanLee/hydrapy/blob/main/docs/ecosystem.md)
- [Film, print and drawn sound](https://github.com/JosiahAlanLee/hydrapy/blob/main/docs/film-and-sound.md)
- [3D and material tools](https://github.com/JosiahAlanLee/hydrapy/blob/main/docs/DEMOSCENE.md)
- [Hardware integration](https://github.com/JosiahAlanLee/hydrapy/blob/main/docs/live-io.md)
- [Rendering and export](https://github.com/JosiahAlanLee/hydrapy/blob/main/docs/rendering-and-export.md)
- [Studio](https://github.com/JosiahAlanLee/hydrapy/blob/main/docs/studio.md)
- [Gorgon overview](https://github.com/JosiahAlanLee/hydrapy#gorgon-a-cv-and-av-tracker)

## JavaScript support

These tasks improve the optional JavaScript backend while keeping native rendering and local library loading.
See the [Hyper-Hydra compatibility table](DOCUMENTATION.md#hyper-hydra-compatibility) for current blockers.
Remote loading and full browser emulation remain outside this task list.
JavaScript execution in the plugin also remains outside this scope.

### Hyper-Hydra compatibility priorities

- [x] **Shader identifiers:** accept underscore-prefixed names while generating safe shader identifiers.
  Example: register `_glsl_ext_NODE_0` from `hydra-glsl.js`.
- [x] **Shader parameter aliases:** avoid redeclarations of `st`, `c0`, and `c1` in extension snippets.
  Example: compile `.glslCoord("uv * 2.0")` after loading `hydra-glsl.js`.
- [x] **Large shader registries:** support more registered functions while preserving memory and compilation limits.
  Example: load `hydra-swizzle.js` without exceeding the current 256-definition limit.
- [x] **Unused shader definitions:** compile only custom functions needed by the current graphs.
  Example: an unused, incompatible `phoenix` shader should not block other `hydra-blend.js` modes.
- [x] **Texture sampler inputs:** bind `sampler2D` parameters to native output and source textures.
  Example: register a convolution from `hydra-convolutions.js` with `o0` as its texture input.
- [x] **Graph metadata adapters:** support extension helpers that inspect or copy browser Hydra graph metadata.
  Example: adapt `hydra-colorspaces.js` helpers that copy `transforms`.
- [x] **Compatibility checks:** exercise representative helpers and compile their generated shaders.
  Example: check `hydra-abbreviations.js` with `osc(10).bright(0.2).out()` and check vector helpers from `hydra-vec4.js`.
- [x] **Compatibility tracking:** record checked upstream revisions and update the documentation after each supported extension.
  Example: move `hydra-glsl.js` from blocked to verified examples only after its helpers execute and compile.

### Native feature parity

- [x] **Native shader helpers:** expose existing native helpers through JavaScript rather than duplicating their implementations.
  Example: support `osc(10).tileable(0.15).out()` and native `text("Hydra")`.
- [x] **Source initialization:** bridge existing source managers without introducing browser camera or canvas objects.
  Example: support `s0.initCam()` when the application includes the `webcam` feature.
- [x] **Device controls:** expose native audio setters, Musical Instrument Digital Interface controls, and Open Sound Control controls.
  Example: support `a.setBins(4)` when the application includes the `audio` feature.
- [x] **Native buffer operations:** adapt selected framebuffer helpers without exposing browser graphics internals.
  Example: provide native `o0.clear()` for an adapted subset of `hydra-outputs.js`.

### Runtime and editing improvements

- [x] **Interpreter recovery:** add an explicit reset action with clear consequences for JavaScript variables and libraries.
  Example: recover from heap exhaustion without restarting the application.
- [x] **Library diagnostics:** provide native console logging and errors containing library paths and line numbers.
  Example: report `libraries/helpers.js:12` when a library throws an error.
- [x] **Scene languages:** store the scripting language alongside each saved scene.
  Example: recall a Rhai scene while JavaScript mode is selected without interpreting it as JavaScript.
- [x] **Local modules:** support local module imports under the existing library-root restrictions.
  Example: load `import { pulse } from "./helpers.js";` without allowing network access.
- [x] **Runtime settings:** expose bounded execution, memory, and library-size settings without removing protective limits.
  Example: adjust the script timeout while retaining memory and pending-job limits.

## FizzyHydra-inspired standalone additions

These ideas come from the [FizzyHydra documentation](https://github.com/Xon77/FizzyHydra/blob/824ac2bd9f5809d1dfbe3c96bf13b5ef69601cb4/README.md).
They describe proposed native features, not verified compatibility with FizzyHydra.
Build on existing scene banks, parameter controls, four outputs, audio analysis, and device inputs.
These tasks extend the audiovisual tracker and timeline ideas without duplicating their parameter tracks.

### Highest-value additions

- [ ] **Scene playlists:** sequence existing bank slots with names, durations, repeat counts, and manual advance.
  Preserve each scene's language and parameter preset.
  Keep the current visual when a scene fails to evaluate.
  Example: alternate two saved scenes every eight beats.
- [ ] **Beat-aligned scheduling:** apply queued scene changes at beat or bar boundaries, or after specified seconds.
  Honor scheduled external events without resetting sketch time.
  Bound pending cues and define how late events behave.
  Example: queue bank 1, slot 3 for the next four-beat boundary.
- [ ] **Manual, automatic, and hybrid control:** combine playlist playback with manual triggers and external scene actions.
  Map TidalCycles tracks through existing Open Sound Control inputs.
  Define trigger priority and support skipping every chosen number of incoming events.
  Example: let track 1 recall a scene for every four incoming events.
- [ ] **Independent output sequencing:** give visual layers separate cue sequences and explicit targets among `o0` through `o3`.
  Keep existing four-output sketches working unchanged.
  Define shared-buffer and feedback behavior before allowing independent graph replacement.
  Example: change `o0` every four beats while a manually controlled `o1` continues running.
- [ ] **Scene selection rules:** add sequential, shuffled, ping-pong, weighted, and gradual random-walk selection.
  Offer bounded recent-scene exclusion and reproducible random seeds.
  These rules select scenes, unlike existing random sketch generation and signal modulation.
  Example: shuffle six saved scenes without repeating one until all six have played.

### Supporting performance tools

- [ ] **Optional scene transitions:** fade between outgoing and incoming scenes instead of cutting immediately.
  Bound concurrent graphs and keep immediate cuts as the default.
  Example: fade from an oscillator scene to noise over two beats.
- [ ] **Sequencer presets:** save playlist timing, selection rules, event routing, and output assignments together.
  Keep these separate from generator styles and individual scene parameter presets.
  Example: an ambient preset changes scenes every sixteen beats; an energetic preset changes them every two beats.
- [ ] **Unified stop and panic controls:** stop sequencing and cancel pending scene actions with one command.
  Offer a separate panic action that clears outputs and feedback using existing reset and `hush` behavior.
  Require explicit resume so automatic events cannot immediately undo the stop.
  Example: one button stops an automatic set and leaves every output black.
- [ ] **Per-channel audio levels:** measure smoothed input loudness separately for up to four selected channels.
  Preserve existing mixed-input frequency analysis and beat/onset signals.
  Make channel selection explicit and test channel isolation with synthetic audio.
  Example: input channel 1 controls `o0` brightness while channel 2 controls `o1`.
- [ ] **Sequencer diagnostics:** show active and next scenes, trigger sources, queue size, late events, and evaluation failures.
  Keep event history bounded and distinguish scheduled time from actual application time.
  Example: show that a late TidalCycles event skipped a scene change instead of silently losing it.
- [ ] **Optional performance profiles:** configure frame-rate caps and optional preview work without changing playback speed or shader precision.
  Reuse existing resource limits rather than introducing conflicting budgets.
  Make automatic reductions explicit and reversible.
  Example: a 24-frame-per-second profile preserves the sketch's real-time rotation speed.

### Advanced sequencing experiments

- [ ] **Euclidean trigger patterns:** distribute a chosen number of triggers evenly across a fixed number of steps.
  Support pattern rotation and separate patterns per output sequence.
  Example: trigger three scene changes across eight steps while another output follows five triggers.
- [ ] **Learned scene transitions:** use Markov selection to learn which scene usually follows another.
  Bound transition tables and expose learned weights for inspection and reset.
  Example: learn a preference for scene B after scene A from manual scene changes.
- [ ] **Chaotic scene selection:** offer Lorenz dynamics as an optional selector after basic sequencing works.
  Lorenz dynamics use three linked equations to produce deterministic, irregular changes.
  Save starting conditions for reproducible runs.
  Example: replay the same irregular scene sequence from a saved starting state.

### Community shader libraries

FizzyHydra also lists external libraries using the OpenGL Shading Language (GLSL), alongside JavaScript helpers.
NodeGL's package name is `hydra-nodegl`, not `hydra-node`.
Hydra-FCS means Functional Curves and Surfaces, according to its own documentation.
Each dependency has its own license, separate from FizzyHydra's license.

| Library | Existing standalone coverage |
|---------|------------------------------|
| [Hyper-Hydra](https://github.com/geikha/hyper-hydra) | Representative GLSL helpers, arrays, and fractal helpers already work; browser-dependent extensions remain unsupported. |
| [NodeGL](https://github.com/Uchida16104/NodeGL) | Documented shader generators and JavaScript helpers need compatibility checks. |
| [Extra shaders for Hydra](https://gitlab.com/metagrowing/extra-shaders-for-hydra) | Native ports already include turbulence, spirals, geometric patterns, and color reflection. |
| [rings.js](https://github.com/ncavazos/rings) | Native `rings` already exists; this does not verify loading the external library. |
| [Hydra-FCS](https://github.com/ymaltsman/Hydra-FCS) | Documented equation-based curves and surfaces need compatibility checks. |

- [ ] **NodeGL compatibility:** review `hydra-nodegl` for local JavaScript loading through existing library support.
  Classify shader generators, array/easing helpers, and output-switching helpers separately.
  Reuse custom-function registration rather than adding a Node.js runtime.
  Example: check whether `glslAxis("y")` can drive an oscillator's scale.
- [ ] **Extra shader coverage:** compare documented categories with existing native ports and record remaining functions.
  Prioritize dithering, graded color reduction, palette mapping, and spatial wave patterns.
  Dithering uses small pixel patterns to simulate intermediate tones.
  Reuse native multipass effects and keep pixel sorting under its existing task.
  Example: add a two-color ordered-dither filter that remains correct after resizing the window.
- [ ] **Functional curves and surfaces:** evaluate Hydra-FCS through existing custom-shader support.
  Prioritize equation-based curves and coordinate/color mappings rather than a new three-dimensional renderer.
  Track representative checks separately from full library compatibility.
  Example: combine a circle field with a spiral coordinate transform.

### Source and implementation approach

The reviewed revision is `824ac2bd9f5809d1dfbe3c96bf13b5ef69601cb4`.
FizzyHydra uses the [Creative Commons Attribution-NonCommercial-ShareAlike 4.0 license](https://github.com/Xon77/FizzyHydra/blob/824ac2bd9f5809d1dfbe3c96bf13b5ef69601cb4/LICENCE.md).
Implement these ideas independently rather than importing its browser or Pulsar implementation.
The review covered documentation, not upstream code execution or timing measurements.
