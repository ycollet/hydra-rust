use std::borrow::Cow;
use std::sync::{Arc, Mutex};

use rhai::{Array, CustomType, Dynamic, Engine, ImmutableString, Map, Scope, TypeBuilder};

use crate::argtrunc;
use crate::arrow;
use crate::arrowfn;
use crate::asi;
#[cfg(feature = "fft")]
use crate::audio::{AudioSettings, BinProperty, NUM_FFT_BINS, OnsetProperty};
use crate::autolet;
use crate::closurefn;
use crate::commaexpr;
use crate::commastmt;
use crate::customfn;
use crate::destructure;
use crate::forloop;
use crate::ifstmt;
use crate::iife;
use crate::increment;
use crate::jsfunctions;
use crate::jskeywords;
use crate::kwargs;
use crate::mathjs;
#[cfg(feature = "midi")]
use crate::midi::{
    InputFilter, MidiBinding, MidiFilter, MidiValueKind, NUM_MIDI_CC, NUM_MIDI_ENVELOPES,
    NUM_MIDI_NOTES, NUM_MIDI_VALUES,
};
use crate::numlit;
use crate::objlit;
#[cfg(feature = "osc")]
use crate::osc::{DEFAULT_OSC_PORT, NUM_OSC_SLOTS};
use crate::patcall;
use crate::quotes;
use crate::ternary;
use crate::text::{self, TextData};
use crate::whitespace;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum RenderMode {
    #[default]
    Single0,
    Single(usize),
    All,
}

/// `o0-o3.setNearest()`/`.setLinear()`/`.setMode(...)` - a buffer's texture
/// sampling mode. Unlike `RenderMode` (which genuinely resets every
/// evaluation), this is meant to be sticky: real hydra.js's WebGL texture
/// object isn't recreated on a re-eval either, so not calling
/// `setNearest()`/etc. again on a later re-eval should leave whatever was
/// last set alone - see `PatchState::buffer_filter`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BufferFilter {
    Linear,
    Nearest,
}

#[cfg(any(
    feature = "screen",
    feature = "webcam",
    feature = "image_url",
    feature = "video",
    feature = "stream"
))]
#[derive(Debug, Clone)]
pub enum SourceRequest {
    #[cfg(feature = "screen")]
    InitScreen { slot: usize, screen_index: u32 },
    #[cfg(feature = "webcam")]
    InitCam { slot: usize, camera_index: u32 },
    #[cfg(feature = "image_url")]
    InitImage { slot: usize, url: String },
    #[cfg(feature = "image_url")]
    InitGif { slot: usize, url: String },
    #[cfg(feature = "video")]
    InitVideo { slot: usize, url: String },
    /// `addr` is a `"host:port"` to connect to directly - see `stream.rs`'s
    /// module doc comment for why this is hydra-rust-to-hydra-rust only,
    /// not real hydra.js's own (currently broken) `initStream`.
    #[cfg(feature = "stream")]
    InitStream { slot: usize, addr: String },
}

#[cfg(feature = "fft")]
#[derive(Debug, Clone, Copy)]
pub enum AudioRequest {
    SetBins(usize),
    SetCutoff(f32),
    SetScale(f32),
    SetSmooth(f32),
    SetOnset {
        property: OnsetProperty,
        value: f32,
    },
    SetBin {
        index: usize,
        property: BinProperty,
        value: f32,
    },
    /// `a.show()`/`a.hide()` - toggles the host's on-screen FFT-bins
    /// overlay (see `HydraApp::show_audio_overlay`). Real hydra.js's own
    /// debug graph is drawn on the same canvas the visuals render to;
    /// here it's a separate egui overlay instead, since nothing else
    /// draws directly into the GL output.
    Show,
    Hide,
}

#[cfg(feature = "midi")]
#[derive(Debug, Clone)]
pub enum MidiRequest {
    Start,
    Pause,
    SetCcSmooth {
        index: usize,
        factor: f32,
    },
    Bind {
        slot: usize,
        binding: MidiBinding,
    },
    FilteredAdsrSlot {
        slot: usize,
        note: i64,
        filter: MidiFilter,
        adsr: [f32; 4],
    },
    AdsrSlot {
        slot: usize,
        note: i64,
        a: f32,
        d: f32,
        s: f32,
        r: f32,
    },
    /// `midi.show()`/`midi.hide()` - toggles the host's on-screen MIDI
    /// monitor overlay (see `HydraApp::show_midi_overlay`). Shows the
    /// currently-held notes/velocities and non-zero CC values rather than
    /// real hydra-midi's own scrolling raw-message log - a "current
    /// state" snapshot is simpler to implement and just as useful for
    /// confirming a controller is connected and being read correctly.
    Show,
    Hide,
}

/// `_osc.show()`/`_osc.hide()` - toggles the host's on-screen OSC monitor
/// overlay (see `HydraApp::show_osc_overlay`), same "current state"
/// treatment `MidiRequest::Show`/`Hide` gives its own monitor.
#[cfg(feature = "osc")]
#[derive(Debug, Clone)]
pub enum OscRequest {
    Start(u16),
    Pause,
    Bind {
        slot: usize,
        address: String,
        arg_index: usize,
    },
    Show,
    Hide,
}

/// `broadcastStream(port)`/`stopBroadcast()` - see `BroadcastManager`
/// (`broadcast.rs`). Mirrors `MidiRequest::Start`/`Pause`'s shape.
#[cfg(feature = "stream")]
#[derive(Debug, Clone, Copy)]
pub enum BroadcastRequest {
    Start(u16),
    Stop,
}

pub struct EvalResult {
    pub speed: f64,
    pub parameters: Vec<crate::parameters::Parameter>,
    pub shaders: [Option<String>; 4],
    pub render_mode: RenderMode,
    pub text_data: Option<TextData>,
    /// Requests one screenshot after rendering. Evaluation itself never writes a file.
    pub screencap: bool,
    /// Set only if *this* evaluation's script called `setResolution` with
    /// two statically-known numeric arguments - `None` (including for a
    /// reactive-argument call like `setResolution(window.innerWidth,
    /// window.innerHeight)`) means "no override, track the window size."
    pub render_resolution: Option<(u32, u32)>,
    /// Set only for buffers *this* evaluation's script actually called
    /// `setNearest`/`setLinear`/`setMode` on - see `BufferFilter`'s own
    /// doc comment for why this doesn't reset like `render_mode` does.
    pub buffer_filter: [Option<BufferFilter>; 4],
    pub buffer_clear: [bool; 4],
    pub render_plan: crate::extended::RenderPlan,
    pub regions: Vec<crate::extended::Region>,
    pub region_outputs: Vec<crate::extended::RegionOutput>,
    pub region_sampling: crate::extended::RegionSampling,
    #[cfg(any(
        feature = "screen",
        feature = "webcam",
        feature = "image_url",
        feature = "video",
        feature = "stream"
    ))]
    pub source_requests: Vec<SourceRequest>,
    #[cfg(feature = "fft")]
    pub audio_requests: Vec<AudioRequest>,
    #[cfg(feature = "midi")]
    pub midi_requests: Vec<MidiRequest>,
    /// Set only if *this* evaluation's script called any `_osc` method -
    /// mirrors `midi_requests`' own per-evaluation, drained-not-sticky
    /// shape (the app-level `OscManager`'s bound slots/started state is
    /// what's actually sticky).
    #[cfg(feature = "osc")]
    pub osc_requests: Vec<OscRequest>,
    /// Set only if *this* evaluation's script called `broadcastStream`/
    /// `stopBroadcast` - `None` if it didn't call either this time (the
    /// app-level `BroadcastManager` itself is what's actually sticky, same
    /// split as `render_resolution`).
    #[cfg(feature = "stream")]
    pub broadcast_request: Option<BroadcastRequest>,
}

/// The `a` audio object (`a.fft[i]`, `a.setBins(...)`, ...).
#[cfg(feature = "fft")]
#[derive(Debug, Clone, Copy)]
struct Audio;

/// Returned by `a.fft`; indexing it yields a `GlslExpr` reading `iFft[i]`.
#[cfg(feature = "fft")]
#[derive(Debug, Clone, Copy)]
struct AudioFft;

#[cfg(feature = "fft")]
#[derive(Debug, Clone, Copy)]
struct AudioBins;

#[cfg(feature = "fft")]
#[derive(Debug, Clone, Copy)]
struct AudioBin(usize);

/// The `midi` object (`midi.start()`, `.pause()`, `.channel(n)`, ...).
#[cfg(feature = "midi")]
#[derive(Debug, Clone, Default)]
struct Midi {
    filter: Option<MidiFilter>,
}

/// The `_osc` object (`_osc.start()`, `.get(address)`, ...) - named with
/// the leading underscore real hydra-osc/atom-hydra both use for their own
/// OSC client instance (`_osc = new OSC()`), deliberately *not* `osc` -
/// real hydra.js's `osc(freq, sync, offset)` is already the sine-oscillator
/// source function, so a bare `osc` here would collide with it.
#[cfg(feature = "osc")]
#[derive(Debug, Clone, Copy)]
struct Osc;

/// Returned by `note(...)`: a chainable gate (1 while held, 0 otherwise).
/// Also accepted directly wherever a `GlslExpr` is (see `as_arg`), so a bare
/// `note(60)` is usable as any hydra numeric argument.
#[cfg(feature = "midi")]
#[derive(Debug, Clone)]
struct MidiSignal {
    binding: MidiBinding,
    expr: String,
}

/// The `mouse` object (`mouse.x`, `mouse.y`), matching real hydra.js.
#[derive(Debug, Clone, Copy)]
struct Mouse;

/// The `window` object (`window.innerWidth`, `window.innerHeight`), a
/// browser-DOM stand-in some sketches reference for canvas size instead of
/// (or alongside) the bare `width`/`height` globals - both map to the same
/// `iResolution` uniform here.
#[derive(Debug, Clone, Copy)]
struct Window;

/// `pb.setName("...")` (and occasionally `pb.list()`) appears, always as
/// one of the very first statements, in a large number of real sketches -
/// not a hydra.js API at all, but boilerplate some external platform
/// injects when a sketch is exported/shared (`setName`'s argument is
/// always a person's name/handle, never referenced again). No-op, purely
/// so the sketch's *actual* hydra content past this line still evaluates.
#[derive(Debug, Clone, Copy)]
struct Pb;

#[derive(Debug, Clone)]
pub(crate) enum Arg {
    Texture { node: Box<Node>, channel: usize },
    Lit(f64),
    Expr(String),
}

#[derive(Debug, Clone)]
pub(crate) struct GlslExpr(pub(crate) String);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Easing {
    #[default]
    Linear,
    In(u8),
    Out(u8),
    InOut(u8),
    Sin,
}

impl Easing {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "linear" => Self::Linear,
            "sin" => Self::Sin,
            "easeInQuad" => Self::In(2),
            "easeOutQuad" => Self::Out(2),
            "easeInOutQuad" => Self::InOut(2),
            "easeInCubic" => Self::In(3),
            "easeOutCubic" => Self::Out(3),
            "easeInOutCubic" => Self::InOut(3),
            "easeInQuart" => Self::In(4),
            "easeOutQuart" => Self::Out(4),
            "easeInOutQuart" => Self::InOut(4),
            "easeInQuint" => Self::In(5),
            "easeOutQuint" => Self::Out(5),
            "easeInOutQuint" => Self::InOut(5),
            _ => return None,
        })
    }

    fn to_glsl(self, t: &str) -> String {
        let power = |value: &str, degree: u8| {
            std::iter::repeat_n(format!("({value})"), degree as usize)
                .collect::<Vec<_>>()
                .join(" * ")
        };
        match self {
            Self::Linear => t.to_owned(),
            Self::In(degree) => format!("({})", power(t, degree)),
            Self::Out(degree) => format!("(1.0 - ({}))", power(&format!("1.0 - ({t})"), degree)),
            Self::InOut(degree) => format!(
                "(({t}) < 0.5 ? 0.5 * ({}) : 1.0 - 0.5 * ({}))",
                power(&format!("2.0 * ({t})"), degree),
                power(&format!("2.0 * (1.0 - ({t}))"), degree),
            ),
            Self::Sin => format!("((1.0 - cos(3.141592653589793 * ({t}))) / 2.0)"),
        }
    }
}

#[derive(Debug, Clone)]
struct Pattern {
    values: Vec<f64>,
    speed: f64,
    offset: f64,
    // 0.0 = no smoothing (stepped), matching real hydra.js's
    // `arr._smooth` (falsy/unset = 0). See array-utils.js's `getValue`.
    smooth: f64,
    easing: Easing,
}

impl Pattern {
    fn from_array(arr: Array) -> Self {
        let values = arr
            .iter()
            .map(|d| crate::numeric::as_number(d).unwrap_or(0.0))
            .collect();
        Self {
            values,
            speed: 1.0,
            offset: 0.0,
            smooth: 0.0,
            easing: Easing::Linear,
        }
    }

    /// `.fit(low, high)`: remaps each value from the array's own
    /// [min, max] range into [low, high]. Ported from real hydra.js's
    /// array-utils.js: `map(num, in_min, in_max, out_min, out_max) =
    /// (num - in_min) * (out_max - out_min) / (in_max - in_min) + out_min`.
    /// Real hydra.js preserves `_speed`/`_smooth`/`_ease` across `.fit()`
    /// but drops `_offset` - matched here for fidelity.
    fn fit(&self, lo: f64, hi: f64) -> Self {
        let lowest = self.values.iter().cloned().fold(f64::INFINITY, f64::min);
        let highest = self
            .values
            .iter()
            .cloned()
            .fold(f64::NEG_INFINITY, f64::max);
        let span = highest - lowest;
        let values = self
            .values
            .iter()
            .map(|v| {
                if span == 0.0 {
                    lo
                } else {
                    (v - lowest) * (hi - lo) / span + lo
                }
            })
            .collect();
        Self {
            values,
            speed: self.speed,
            offset: 0.0,
            smooth: self.smooth,
            easing: self.easing,
        }
    }

    fn to_glsl(&self) -> String {
        let n = self.values.len();
        if n == 0 {
            return "0.0".into();
        }
        if n == 1 {
            return fmt_f(self.values[0]);
        }

        // Real hydra.js: index = time * speed * (bpm/60) + offset (see
        // array-utils.js's getValue - the array is stepped once per
        // *beat*, not once per raw second).
        let idx = format!(
            "(iTime * {} * (iTempo / 60.0) + {})",
            fmt_f(self.speed),
            fmt_f(self.offset)
        );

        if self.smooth != 0.0 {
            // _index = index - smooth/2; currValue/nextValue are the
            // values at floor(mod(_index, n))/floor(mod(_index+1, n));
            // Apply the easing curve to the interpolation fraction.
            let smooth = fmt_f(self.smooth);
            let sub_idx = format!("({idx} - {smooth} / 2.0)");
            let curr = self.select_term(&format!("mod({sub_idx}, {n}.0)"));
            let next = self.select_term(&format!("mod({sub_idx} + 1.0, {n}.0)"));
            let t = self
                .easing
                .to_glsl(&format!("min(mod({sub_idx}, 1.0) / {smooth}, 1.0)"));
            format!("(({t}) * (({next}) - ({curr})) + ({curr}))")
        } else {
            format!("({})", self.select_term(&format!("mod({idx}, {n}.0)")))
        }
    }

    fn ease(mut self, name: &str) -> Self {
        if let Some(easing) = Easing::named(name) {
            self.easing = easing;
            self.smooth = 1.0;
        } else {
            log::warn!("Unknown pattern easing curve {name:?}; keeping the current curve");
        }
        self
    }

    /// `values[floor(wrapped_idx)]`, built as a sum of step-masked terms:
    /// GLSL 330 doesn't reliably support indexing an inline-constructed
    /// array as a pure expression, and `to_glsl` only ever produces one
    /// (no local variables), so this stays arithmetic rather than an
    /// actual array lookup.
    fn select_term(&self, wrapped_idx: &str) -> String {
        self.values
            .iter()
            .enumerate()
            .map(|(i, v)| {
                format!(
                    "{} * step(abs(floor({wrapped_idx}) - {i}.0), 0.5)",
                    fmt_f(*v)
                )
            })
            .collect::<Vec<_>>()
            .join(" + ")
    }
}

#[derive(Debug, Clone, CustomType)]
pub struct Node {
    pub(crate) ops: Vec<Op>,
}

#[derive(Debug, Clone)]
pub(crate) enum Op {
    Effect {
        other: Node,
        effect: crate::extended::Effect,
        radius: Arg,
    },
    Tileable {
        other: Node,
        width: Arg,
    },
    Source {
        func: Cow<'static, str>,
        args: Vec<Arg>,
    },
    Geo {
        func: Cow<'static, str>,
        args: Vec<Arg>,
    },
    Color {
        func: Cow<'static, str>,
        args: Vec<Arg>,
    },
    Blend {
        func: Cow<'static, str>,
        other: Node,
        args: Vec<Arg>,
    },
    Modulate {
        func: Cow<'static, str>,
        other: Node,
        args: Vec<Arg>,
    },
}

#[derive(Clone, Copy)]
pub(crate) enum OpKind {
    Source,
    Geo,
    Color,
    Blend,
    Modulate,
}

pub(crate) struct FnMeta {
    pub(crate) name: &'static str,
    pub(crate) kind: OpKind,
    pub(crate) defaults: &'static [f64],
}

pub(crate) const FUNCTIONS: &[FnMeta] = &[
    FnMeta {
        name: "osc",
        kind: OpKind::Source,
        defaults: &[60.0, 0.1, 0.0],
    },
    FnMeta {
        name: "noise",
        kind: OpKind::Source,
        defaults: &[10.0, 0.1],
    },
    FnMeta {
        name: "voronoi",
        kind: OpKind::Source,
        defaults: &[5.0, 0.3, 0.3],
    },
    FnMeta {
        name: "shape",
        kind: OpKind::Source,
        defaults: &[3.0, 0.3, 0.01],
    },
    FnMeta {
        name: "gradient",
        kind: OpKind::Source,
        defaults: &[0.0],
    },
    FnMeta {
        name: "solid",
        kind: OpKind::Source,
        defaults: &[0.0, 0.0, 0.0, 1.0],
    },
    FnMeta {
        name: "rings",
        kind: OpKind::Source,
        defaults: &[8.0, 0.1],
    },
    FnMeta {
        name: "checker",
        kind: OpKind::Source,
        defaults: &[4.0, 4.0],
    },
    // Ported community-extension functions (see SPEC.md §4, loadScript).
    FnMeta {
        name: "spiral",
        kind: OpKind::Source,
        defaults: &[1.0, 5.0, 0.1],
    },
    FnMeta {
        name: "turb",
        kind: OpKind::Source,
        defaults: &[10.0, 0.1, 3.0],
    },
    FnMeta {
        name: "uturb",
        kind: OpKind::Source,
        defaults: &[10.0, 0.1, 3.0],
    },
    FnMeta {
        name: "unoise",
        kind: OpKind::Source,
        defaults: &[10.0, 0.1],
    },
    FnMeta {
        name: "whitenoise",
        kind: OpKind::Source,
        defaults: &[10.0, 0.0],
    },
    FnMeta {
        name: "colornoise",
        kind: OpKind::Source,
        defaults: &[10.0, 0.0],
    },
    FnMeta {
        name: "warp",
        kind: OpKind::Source,
        defaults: &[10.0, 0.1, 2.0, 3.0, 1.0],
    },
    FnMeta {
        name: "cwarp",
        kind: OpKind::Source,
        defaults: &[10.0, 0.1, 2.0, 3.0, 1.0, 0.5],
    },
    FnMeta {
        name: "ncontour",
        kind: OpKind::Source,
        defaults: &[0.5, 0.1, 3.0, 5.0, 0.5, 2.0],
    },
    FnMeta {
        name: "pulse",
        kind: OpKind::Source,
        defaults: &[0.5, 0.05, 0.001],
    },
    FnMeta {
        name: "pulsetrain",
        kind: OpKind::Source,
        defaults: &[3.0, 0.5, 0.05, 0.001],
    },
    FnMeta {
        name: "hextile",
        kind: OpKind::Source,
        defaults: &[10.0],
    },
    FnMeta {
        name: "concentric",
        kind: OpKind::Source,
        defaults: &[100.0, 0.5, 0.5],
    },
    FnMeta {
        name: "brick",
        kind: OpKind::Source,
        defaults: &[0.25, 0.08, 0.01],
    },
    FnMeta {
        name: "wave",
        kind: OpKind::Source,
        defaults: &[0.0, 10.0, 3.0, 0.025],
    },
    FnMeta {
        name: "lissa",
        kind: OpKind::Source,
        defaults: &[0.0, 10.0, 3.0, 0.025],
    },
    FnMeta {
        name: "rotate",
        kind: OpKind::Geo,
        defaults: &[10.0, 0.0],
    },
    FnMeta {
        name: "scale",
        kind: OpKind::Geo,
        defaults: &[1.5, 1.0, 1.0, 0.5, 0.5],
    },
    FnMeta {
        name: "scroll",
        kind: OpKind::Geo,
        defaults: &[0.5, 0.5, 0.0, 0.0],
    },
    FnMeta {
        name: "kaleid",
        kind: OpKind::Geo,
        defaults: &[4.0],
    },
    FnMeta {
        name: "pixelate",
        kind: OpKind::Geo,
        defaults: &[20.0, 20.0],
    },
    FnMeta {
        name: "repeat",
        kind: OpKind::Geo,
        defaults: &[3.0, 3.0, 0.0, 0.0],
    },
    FnMeta {
        name: "scrollX",
        kind: OpKind::Geo,
        defaults: &[0.5, 0.0],
    },
    FnMeta {
        name: "scrollY",
        kind: OpKind::Geo,
        defaults: &[0.5, 0.0],
    },
    FnMeta {
        name: "repeatX",
        kind: OpKind::Geo,
        defaults: &[3.0, 0.0],
    },
    FnMeta {
        name: "repeatY",
        kind: OpKind::Geo,
        defaults: &[3.0, 0.0],
    },
    FnMeta {
        name: "polar",
        kind: OpKind::Geo,
        defaults: &[],
    },
    FnMeta {
        name: "cart",
        kind: OpKind::Geo,
        defaults: &[],
    },
    FnMeta {
        name: "fold",
        kind: OpKind::Geo,
        defaults: &[1.0],
    },
    FnMeta {
        name: "inversion",
        kind: OpKind::Geo,
        defaults: &[],
    },
    FnMeta {
        name: "mirrorX",
        kind: OpKind::Geo,
        defaults: &[0.0, 1.0],
    },
    FnMeta {
        name: "mirrorY",
        kind: OpKind::Geo,
        defaults: &[0.0, 1.0],
    },
    FnMeta {
        name: "mirrorX2",
        kind: OpKind::Geo,
        defaults: &[0.0, 1.0],
    },
    FnMeta {
        name: "mirrorY2",
        kind: OpKind::Geo,
        defaults: &[0.0, 1.0],
    },
    FnMeta {
        name: "mirrorWrap",
        kind: OpKind::Geo,
        defaults: &[],
    },
    FnMeta {
        name: "mandeloffs",
        kind: OpKind::Geo,
        defaults: &[0.05, 0.0, 0.0],
    },
    FnMeta {
        name: "color",
        kind: OpKind::Color,
        defaults: &[1.0, 1.0, 1.0, 1.0],
    },
    FnMeta {
        name: "invert",
        kind: OpKind::Color,
        defaults: &[1.0],
    },
    FnMeta {
        name: "contrast",
        kind: OpKind::Color,
        defaults: &[1.6],
    },
    FnMeta {
        name: "brightness",
        kind: OpKind::Color,
        defaults: &[0.4],
    },
    FnMeta {
        name: "saturate",
        kind: OpKind::Color,
        defaults: &[2.0],
    },
    FnMeta {
        name: "hue",
        kind: OpKind::Color,
        defaults: &[0.4],
    },
    FnMeta {
        name: "posterize",
        kind: OpKind::Color,
        defaults: &[3.0, 0.6],
    },
    FnMeta {
        name: "luma",
        kind: OpKind::Color,
        defaults: &[0.5, 0.1],
    },
    FnMeta {
        name: "colorama",
        kind: OpKind::Color,
        defaults: &[0.005],
    },
    FnMeta {
        name: "shift",
        kind: OpKind::Color,
        defaults: &[0.5, 0.0, 0.0, 0.0],
    },
    FnMeta {
        name: "thresh",
        kind: OpKind::Color,
        defaults: &[0.5, 0.04],
    },
    FnMeta {
        name: "r",
        kind: OpKind::Color,
        defaults: &[1.0, 0.0],
    },
    FnMeta {
        name: "g",
        kind: OpKind::Color,
        defaults: &[1.0, 0.0],
    },
    FnMeta {
        name: "b",
        kind: OpKind::Color,
        defaults: &[1.0, 0.0],
    },
    FnMeta {
        name: "a",
        kind: OpKind::Color,
        defaults: &[1.0, 0.0],
    },
    FnMeta {
        name: "sum",
        kind: OpKind::Color,
        defaults: &[1.0, 1.0, 1.0, 1.0],
    },
    FnMeta {
        name: "add",
        kind: OpKind::Blend,
        defaults: &[1.0],
    },
    FnMeta {
        name: "mult",
        kind: OpKind::Blend,
        defaults: &[1.0],
    },
    FnMeta {
        name: "blend",
        kind: OpKind::Blend,
        defaults: &[0.5],
    },
    FnMeta {
        name: "diff",
        kind: OpKind::Blend,
        defaults: &[],
    },
    FnMeta {
        name: "layer",
        kind: OpKind::Blend,
        defaults: &[],
    },
    FnMeta {
        name: "mask",
        kind: OpKind::Blend,
        defaults: &[],
    },
    FnMeta {
        name: "sub",
        kind: OpKind::Blend,
        defaults: &[1.0],
    },
    FnMeta {
        name: "colreflect",
        kind: OpKind::Blend,
        defaults: &[1.0],
    },
    FnMeta {
        name: "modulate",
        kind: OpKind::Modulate,
        defaults: &[0.1],
    },
    FnMeta {
        name: "modulateScale",
        kind: OpKind::Modulate,
        defaults: &[1.0, 1.0],
    },
    FnMeta {
        name: "modulateRotate",
        kind: OpKind::Modulate,
        defaults: &[1.0, 0.0],
    },
    FnMeta {
        name: "modulateRepeat",
        kind: OpKind::Modulate,
        defaults: &[3.0, 3.0, 0.5, 0.5],
    },
    FnMeta {
        name: "modulateRepeatX",
        kind: OpKind::Modulate,
        defaults: &[3.0, 0.5],
    },
    FnMeta {
        name: "modulateRepeatY",
        kind: OpKind::Modulate,
        defaults: &[3.0, 0.5],
    },
    FnMeta {
        name: "modulateKaleid",
        kind: OpKind::Modulate,
        defaults: &[4.0],
    },
    FnMeta {
        name: "modulateScrollX",
        kind: OpKind::Modulate,
        defaults: &[0.5, 0.0],
    },
    FnMeta {
        name: "modulateScrollY",
        kind: OpKind::Modulate,
        defaults: &[0.5, 0.0],
    },
    FnMeta {
        name: "modulatePixelate",
        kind: OpKind::Modulate,
        defaults: &[10.0, 3.0],
    },
    FnMeta {
        name: "modulateHue",
        kind: OpKind::Modulate,
        defaults: &[1.0],
    },
];

impl Node {
    fn source(func: impl Into<Cow<'static, str>>, args: Vec<Arg>) -> Self {
        Self {
            ops: vec![Op::Source {
                func: func.into(),
                args,
            }],
        }
    }

    fn push_geo(mut self, func: impl Into<Cow<'static, str>>, args: Vec<Arg>) -> Self {
        self.ops.push(Op::Geo {
            func: func.into(),
            args,
        });
        self
    }

    fn push_color(mut self, func: impl Into<Cow<'static, str>>, args: Vec<Arg>) -> Self {
        self.ops.push(Op::Color {
            func: func.into(),
            args,
        });
        self
    }

    fn push_blend(
        mut self,
        func: impl Into<Cow<'static, str>>,
        other: Node,
        args: Vec<Arg>,
    ) -> Self {
        self.ops.push(Op::Blend {
            func: func.into(),
            other,
            args,
        });
        self
    }

    fn push_modulate(
        mut self,
        func: impl Into<Cow<'static, str>>,
        other: Node,
        args: Vec<Arg>,
    ) -> Self {
        self.ops.push(Op::Modulate {
            func: func.into(),
            other,
            args,
        });
        self
    }
}

fn fill_args(provided: &[Arg], defaults: &[f64]) -> Vec<Arg> {
    let mut args = provided.to_vec();
    for d in defaults.iter().skip(args.len()) {
        args.push(Arg::Lit(*d));
    }
    args
}

fn as_arg(d: Dynamic) -> Arg {
    if d.is::<Node>() {
        Arg::Texture {
            node: Box::new(d.cast::<Node>()),
            channel: 0,
        }
    } else if let Some(v) = crate::numeric::as_number(&d) {
        Arg::Lit(v)
    } else if d.is::<GlslExpr>() {
        Arg::Expr(d.cast::<GlslExpr>().0)
    } else if d.is::<Pattern>() {
        Arg::Expr(d.cast::<Pattern>().to_glsl())
    } else if d.is_array() {
        Arg::Expr(Pattern::from_array(d.into_array().unwrap()).to_glsl())
    } else {
        #[cfg(feature = "midi")]
        if d.is::<MidiSignal>() {
            return Arg::Expr(d.cast::<MidiSignal>().expr);
        }
        Arg::Lit(0.0)
    }
}

#[cfg(feature = "midi")]
fn midi_clamp(i: i64, len: usize) -> usize {
    i.clamp(0, len as i64 - 1) as usize
}

#[cfg(feature = "midi")]
fn midi_note_glsl(note: i64) -> String {
    format!("iMidiNote[{}]", midi_clamp(note, NUM_MIDI_NOTES))
}

#[cfg(feature = "midi")]
fn midi_velocity_glsl(note: i64) -> String {
    format!("iMidiVelocity[{}]", midi_clamp(note, NUM_MIDI_NOTES))
}

#[cfg(feature = "midi")]
fn midi_cc_glsl(index: i64) -> String {
    format!("iMidiCC[{}]", midi_clamp(index, NUM_MIDI_CC))
}

#[cfg(feature = "midi")]
fn midi_cc_smoothed_glsl(index: i64) -> String {
    format!("iMidiCCSmoothed[{}]", midi_clamp(index, NUM_MIDI_CC))
}

#[cfg(feature = "osc")]
fn osc_glsl(slot: usize) -> String {
    format!("iOsc[{slot}]")
}

/// `note: None` -> real hydra-midi's channel-wide aftertouch; `Some(n)` ->
/// per-note polyphonic aftertouch.
#[cfg(feature = "midi")]
fn midi_aft_glsl(note: Option<i64>) -> String {
    match note {
        Some(n) => format!("iMidiAftertouch[{}]", midi_clamp(n, NUM_MIDI_NOTES)),
        None => "iMidiChannelAftertouch".to_string(),
    }
}

#[cfg(feature = "midi")]
fn midi_envelope_glsl(slot: usize) -> String {
    format!("iMidiEnvelope[{slot}]")
}

#[cfg(feature = "midi")]
type MidiResult<T> = Result<T, Box<rhai::EvalAltResult>>;

#[cfg(feature = "midi")]
fn midi_channel(value: Dynamic) -> MidiResult<Option<u8>> {
    if value.is_unit()
        || value
            .clone()
            .try_cast::<ImmutableString>()
            .is_some_and(|s| s == "*")
    {
        return Ok(None);
    }
    let channel = value
        .as_int()
        .ok()
        .or_else(|| {
            value
                .as_float()
                .ok()
                .filter(|v| v.fract() == 0.0)
                .map(|v| v as i64)
        })
        .ok_or("MIDI channel must be an integer in 0..15 or '*'")?;
    if !(0..16).contains(&channel) {
        return Err("MIDI channel must be in 0..15 (zero-based)".into());
    }
    Ok(Some(channel as u8))
}

#[cfg(feature = "midi")]
fn midi_input(value: Dynamic) -> MidiResult<InputFilter> {
    if value.is_unit() {
        return Ok(InputFilter::Any);
    }
    if let Some(name) = value.clone().try_cast::<ImmutableString>() {
        return if name == "*" {
            Ok(InputFilter::Any)
        } else if name.is_empty() {
            Err("MIDI input name must not be empty".into())
        } else {
            Ok(InputFilter::Name(name.into()))
        };
    }
    let index = value
        .as_int()
        .ok()
        .or_else(|| {
            value
                .as_float()
                .ok()
                .filter(|v| v.fract() == 0.0)
                .map(|v| v as i64)
        })
        .filter(|v| *v >= 0)
        .ok_or("MIDI input must be a nonnegative index, name, or '*'")?;
    Ok(InputFilter::Index(index as usize))
}

#[cfg(feature = "midi")]
fn midi_binding_glsl(state: &mut PatchState, binding: MidiBinding) -> MidiResult<String> {
    if binding.filter == MidiFilter::default() {
        if binding.kind == MidiValueKind::ChannelAftertouch {
            return Ok(midi_aft_glsl(None));
        }
        if let Some(index) = binding.index {
            return Ok(match binding.kind {
                MidiValueKind::Note => midi_note_glsl(index as i64),
                MidiValueKind::Velocity => midi_velocity_glsl(index as i64),
                MidiValueKind::Cc => {
                    if let Some(factor) = binding.smooth {
                        state.midi_requests.push(MidiRequest::SetCcSmooth {
                            index: index as usize,
                            factor,
                        });
                        midi_cc_smoothed_glsl(index as i64)
                    } else {
                        midi_cc_glsl(index as i64)
                    }
                }
                MidiValueKind::Aftertouch => midi_aft_glsl(Some(index as i64)),
                MidiValueKind::ChannelAftertouch => unreachable!(),
            });
        }
    }
    let slot = if let Some(slot) = state
        .midi_bindings
        .iter()
        .position(|existing| existing == &binding)
    {
        slot
    } else {
        let slot = state.midi_bindings.len();
        if slot >= NUM_MIDI_VALUES {
            return Err(
                format!("A script can use at most {NUM_MIDI_VALUES} filtered MIDI values").into(),
            );
        }
        state.midi_bindings.push(binding.clone());
        state
            .midi_requests
            .push(MidiRequest::Bind { slot, binding });
        slot
    };
    Ok(format!("iMidiValue[{slot}]"))
}

#[cfg(feature = "midi")]
fn midi_source(
    state: &Mutex<PatchState>,
    mut kind: MidiValueKind,
    key: Dynamic,
    channel: Dynamic,
    input: Dynamic,
    selector: Midi,
    raw: bool,
) -> MidiResult<Dynamic> {
    let wildcard = key.is_unit()
        || key
            .clone()
            .try_cast::<ImmutableString>()
            .is_some_and(|s| s == "*");
    if key.is_unit() && kind == MidiValueKind::Aftertouch {
        kind = MidiValueKind::ChannelAftertouch;
    }
    let index = if wildcard {
        None
    } else {
        Some(midi_clamp(
            if kind == MidiValueKind::Cc {
                dyn_to_f64(key) as i64
            } else {
                note_number_from_dynamic(key)
            },
            NUM_MIDI_NOTES,
        ) as u8)
    };
    let mut st = state.lock().unwrap();
    let mut filter = selector.filter.unwrap_or_else(|| st.midi_defaults.clone());
    if !channel.is_unit() {
        filter.channel = midi_channel(channel)?;
    }
    if !input.is_unit() {
        filter.input = midi_input(input)?;
    }
    let binding = MidiBinding {
        kind,
        index,
        filter,
        smooth: None,
    };
    let expr = midi_binding_glsl(&mut st, binding.clone())?;
    Ok(if raw {
        Dynamic::from(GlslExpr(expr))
    } else {
        Dynamic::from(MidiSignal { binding, expr })
    })
}

#[cfg(feature = "midi")]
fn register_midi_source(
    engine: &mut Engine,
    state: Arc<Mutex<PatchState>>,
    name: &'static str,
    kind: MidiValueKind,
) {
    let raw = name.starts_with('_');
    let s = state.clone();
    engine.register_fn(name, move || {
        midi_source(
            &s,
            kind,
            Dynamic::UNIT,
            Dynamic::UNIT,
            Dynamic::UNIT,
            Midi::default(),
            raw,
        )
    });
    let s = state.clone();
    engine.register_fn(name, move |key: Dynamic| {
        midi_source(
            &s,
            kind,
            key,
            Dynamic::UNIT,
            Dynamic::UNIT,
            Midi::default(),
            raw,
        )
    });
    let s = state.clone();
    engine.register_fn(name, move |key: Dynamic, channel: Dynamic| {
        midi_source(&s, kind, key, channel, Dynamic::UNIT, Midi::default(), raw)
    });
    let s = state.clone();
    engine.register_fn(
        name,
        move |key: Dynamic, channel: Dynamic, input: Dynamic| {
            midi_source(&s, kind, key, channel, input, Midi::default(), raw)
        },
    );
    if !raw {
        let s = state.clone();
        engine.register_fn(name, move |selector: Midi| {
            midi_source(
                &s,
                kind,
                Dynamic::UNIT,
                Dynamic::UNIT,
                Dynamic::UNIT,
                selector,
                false,
            )
        });
        let s = state.clone();
        engine.register_fn(name, move |selector: Midi, key: Dynamic| {
            midi_source(&s, kind, key, Dynamic::UNIT, Dynamic::UNIT, selector, false)
        });
        let s = state.clone();
        engine.register_fn(
            name,
            move |selector: Midi, key: Dynamic, channel: Dynamic| {
                midi_source(&s, kind, key, channel, Dynamic::UNIT, selector, false)
            },
        );
        engine.register_fn(
            name,
            move |selector: Midi, key: Dynamic, channel: Dynamic, input: Dynamic| {
                midi_source(&state, kind, key, channel, input, selector, false)
            },
        );
    }
}

#[cfg(feature = "midi")]
fn midi_value(
    context: rhai::NativeCallContext,
    expr: String,
    callback: rhai::FnPtr,
) -> MidiResult<GlslExpr> {
    let result = callback
        .call_within_context::<Dynamic>(&context, (GlslExpr(expr),))
        .map_err(|error| format!("MIDI .value() callback is not shader-compatible: {error}"))?;
    if !(result.is::<GlslExpr>() || result.is::<f64>() || result.is::<i64>()) {
        return Err("MIDI .value() callback must return a numeric shader expression".into());
    }
    Ok(GlslExpr(match as_arg(result) {
        Arg::Lit(number) => fmt_f(number),
        Arg::Expr(expr) => expr,
        Arg::Texture { .. } => unreachable!("MIDI shader math uses scalar arguments"),
    }))
}

#[cfg(feature = "midi")]
fn register_midi(engine: &mut Engine, state: Arc<Mutex<PatchState>>) {
    for (name, request) in [
        ("start", MidiRequest::Start),
        ("pause", MidiRequest::Pause),
        ("show", MidiRequest::Show),
        ("hide", MidiRequest::Hide),
    ] {
        let s = state.clone();
        engine.register_fn(name, move |selector: Midi| -> Midi {
            s.lock().unwrap().midi_requests.push(request.clone());
            selector
        });
    }
    let s = state.clone();
    engine.register_fn("start", move |_selector: Midi, defaults: Map| -> MidiResult<Midi> {
        let mut st = s.lock().unwrap();
        for (key, value) in defaults {
            match key.as_str() {
                "channel" => st.midi_defaults.channel = midi_channel(value)?,
                "input" => st.midi_defaults.input = midi_input(value)?,
                _ => return Err(format!("Unsupported midi.start() option {key:?}; supported options are channel and input").into()),
            }
        }
        st.midi_requests.push(MidiRequest::Start);
        Ok(Midi::default())
    });
    for (name, kind) in [
        ("note", MidiValueKind::Note),
        ("_note", MidiValueKind::Note),
        ("_noteVelocity", MidiValueKind::Velocity),
        ("cc", MidiValueKind::Cc),
        ("_cc", MidiValueKind::Cc),
        ("aft", MidiValueKind::Aftertouch),
        ("_aft", MidiValueKind::Aftertouch),
    ] {
        register_midi_source(engine, state.clone(), name, kind);
    }
    let s = state.clone();
    engine.register_fn(
        "channel",
        move |selector: Midi, value: Dynamic| -> MidiResult<Midi> {
            let mut filter = selector
                .filter
                .unwrap_or_else(|| s.lock().unwrap().midi_defaults.clone());
            filter.channel = midi_channel(value)?;
            Ok(Midi {
                filter: Some(filter),
            })
        },
    );
    let s = state.clone();
    engine.register_fn(
        "input",
        move |selector: Midi, value: Dynamic| -> MidiResult<Midi> {
            let mut filter = selector
                .filter
                .unwrap_or_else(|| s.lock().unwrap().midi_defaults.clone());
            filter.input = midi_input(value)?;
            Ok(Midi {
                filter: Some(filter),
            })
        },
    );
    let s = state.clone();
    engine.register_fn(
        "velocity",
        move |mut signal: MidiSignal| -> MidiResult<MidiSignal> {
            if signal.binding.kind != MidiValueKind::Note {
                return Err(".velocity() requires a MIDI note".into());
            }
            signal.binding.kind = MidiValueKind::Velocity;
            signal.expr = midi_binding_glsl(&mut s.lock().unwrap(), signal.binding.clone())?;
            Ok(signal)
        },
    );
    let s = state.clone();
    engine.register_fn(
        "adsr",
        move |signal: MidiSignal,
              a: Dynamic,
              d: Dynamic,
              sus: Dynamic,
              r: Dynamic|
              -> MidiResult<GlslExpr> {
            if !matches!(
                signal.binding.kind,
                MidiValueKind::Note | MidiValueKind::Velocity
            ) {
                return Err(".adsr() requires a MIDI note".into());
            }
            let mut st = s.lock().unwrap();
            let slot = st.next_midi_envelope_slot;
            if slot >= NUM_MIDI_ENVELOPES {
                return Err(format!(
                    "A script can use at most {NUM_MIDI_ENVELOPES} MIDI envelopes"
                )
                .into());
            }
            st.next_midi_envelope_slot += 1;
            let note = signal.binding.index.map_or(-1, i64::from);
            let [a, d, s, r] = [a, d, sus, r].map(|v| dyn_to_f64(v) as f32);
            if signal.binding.filter == MidiFilter::default() {
                st.midi_requests.push(MidiRequest::AdsrSlot {
                    slot,
                    note,
                    a,
                    d,
                    s,
                    r,
                });
            } else {
                st.midi_requests.push(MidiRequest::FilteredAdsrSlot {
                    slot,
                    note,
                    filter: signal.binding.filter,
                    adsr: [a, d, s, r],
                });
            }
            Ok(GlslExpr(midi_envelope_glsl(slot)))
        },
    );
    let smooth = move |mut signal: MidiSignal, factor: f32| -> MidiResult<GlslExpr> {
        if signal.binding.kind != MidiValueKind::Cc {
            return Err(".smooth() requires a MIDI CC value".into());
        }
        if !factor.is_finite() || !(0.0..=1.0).contains(&factor) {
            return Err("MIDI smoothing factor must be in 0..1".into());
        }
        signal.binding.smooth = Some(factor);
        Ok(GlslExpr(midi_binding_glsl(
            &mut state.lock().unwrap(),
            signal.binding,
        )?))
    };
    let smooth_default = smooth.clone();
    engine.register_fn("smooth", move |signal: MidiSignal| {
        smooth_default(signal, crate::midi::DEFAULT_CC_SMOOTH)
    });
    engine.register_fn(
        "smooth",
        move |signal: MidiSignal, factor: Dynamic| -> MidiResult<GlslExpr> {
            let factor = crate::numeric::as_number(&factor)
                .ok_or("MIDI smoothing factor must be a static number in 0..1")?;
            smooth(signal, factor as f32)
        },
    );
    engine.register_fn("range", |signal: MidiSignal, lo: Dynamic, hi: Dynamic| {
        midi_range(signal.expr, lo, hi)
    });
    engine.register_fn("scale", |signal: MidiSignal, factor: Dynamic| {
        midi_scale(signal.expr, factor)
    });
    engine.register_fn(
        "value",
        |context: rhai::NativeCallContext, signal: MidiSignal, callback: rhai::FnPtr| {
            midi_value(context, signal.expr, callback)
        },
    );
    engine.register_fn(
        "value",
        |context: rhai::NativeCallContext, expr: GlslExpr, callback: rhai::FnPtr| {
            midi_value(context, expr.0, callback)
        },
    );
}

#[cfg(feature = "midi")]
fn validate_midi_value_callbacks(code: &str) -> Result<(), String> {
    use crate::jsfunctions::matching_close;
    use crate::srcscan::mask_strings_and_comments;
    let chars: Vec<char> = code.chars().collect();
    let mask = mask_strings_and_comments(&chars);
    for i in 0..chars.len() {
        if mask[i] || chars[i] != '.' {
            continue;
        }
        let mut start = i + 1;
        while start < chars.len() && (mask[start] || chars[start].is_whitespace()) {
            start += 1;
        }
        if chars.get(start..start + 5) != Some(&['v', 'a', 'l', 'u', 'e']) {
            continue;
        }
        let mut open = start + 5;
        while open < chars.len() && (mask[open] || chars[open].is_whitespace()) {
            open += 1;
        }
        if chars.get(open) != Some(&'(') {
            continue;
        }
        let close = matching_close(&chars, &mask, open, '(', ')')
            .ok_or("Unclosed MIDI .value() callback")?;
        let mut body = open + 1;
        while body < close && (mask[body] || chars[body].is_whitespace()) {
            body += 1;
        }
        let parameters = if chars.get(body) == Some(&'|') {
            let begin = body + 1;
            body = begin;
            while body < close && chars[body] != '|' {
                body += 1;
            }
            let parameters: String = (begin..body)
                .map(|i| if mask[i] { ' ' } else { chars[i] })
                .collect();
            body += 1;
            parameters
        } else {
            let begin = body;
            while body + 1 < close && !(chars[body] == '=' && chars[body + 1] == '>' && !mask[body])
            {
                body += 1;
            }
            if body + 1 >= close {
                return Err("MIDI .value() requires an inline single-parameter expression callback (v => expression)".into());
            }
            let parameters: String = (begin..body)
                .map(|i| if mask[i] { ' ' } else { chars[i] })
                .collect();
            body += 2;
            parameters
        };
        let parameters = parameters
            .trim()
            .trim_start_matches('(')
            .trim_end_matches(')')
            .trim();
        if parameters.is_empty()
            || !parameters
                .chars()
                .enumerate()
                .all(|(i, c)| c == '_' || c.is_alphabetic() || (i > 0 && c.is_ascii_digit()))
        {
            return Err("MIDI .value() requires exactly one plain callback parameter".into());
        }
        let mut j = body;
        while j < close {
            if mask[j] {
                j += 1;
                continue;
            }
            if matches!(chars[j], '{' | '}' | ';')
                || (chars[j] == '='
                    && !matches!(chars.get(j.wrapping_sub(1)), Some('=' | '<' | '>' | '!'))
                    && chars.get(j + 1) != Some(&'='))
            {
                return Err(
                    "MIDI .value() supports pure shader expressions, not blocks or assignments"
                        .into(),
                );
            }
            if chars[j].is_alphabetic() || chars[j] == '_' {
                let begin = j;
                while j < close && (chars[j].is_alphanumeric() || chars[j] == '_') {
                    j += 1;
                }
                let name: String = chars[begin..j].iter().collect();
                let mut next = j;
                while next < close && (mask[next] || chars[next].is_whitespace()) {
                    next += 1;
                }
                if chars.get(next) == Some(&'(')
                    && !matches!(
                        name.as_str(),
                        "sin"
                            | "cos"
                            | "tan"
                            | "asin"
                            | "acos"
                            | "atan"
                            | "abs"
                            | "fract"
                            | "floor"
                            | "ceil"
                            | "sqrt"
                            | "sign"
                            | "exp"
                            | "log"
                            | "pow"
                            | "min"
                            | "max"
                    )
                {
                    return Err(format!(
                        "MIDI .value() cannot call {name:?}; only pure shader math functions are supported"
                    ));
                }
                continue;
            }
            j += 1;
        }
    }
    Ok(())
}

/// Real hydra-midi's `range(min=0, max=1)`: linearly remaps a value already
/// assumed to be in `[0, 1]` (every reactive value this module produces is)
/// into `[min, max]`. Also used by `_osc.get(...)`'s own `.range()` (OSC
/// values aren't guaranteed `[0, 1]`, but the remap itself is generic).
fn midi_range(expr: String, lo: Dynamic, hi: Dynamic) -> GlslExpr {
    let lo = fmt_f(dyn_to_f64(lo));
    let hi = fmt_f(dyn_to_f64(hi));
    GlslExpr(format!("(({expr}) * ({hi} - {lo}) + {lo})"))
}

/// Real hydra-midi's `scale(factor)`: multiplies the upstream value. Also
/// used by `_osc.get(...)`'s own `.scale()` (see `midi_range` above).
fn midi_scale(expr: String, factor: Dynamic) -> GlslExpr {
    GlslExpr(format!("(({expr}) * {})", fmt_f(dyn_to_f64(factor))))
}

/// Real hydra-midi's `note(nameOrNumber)`: a plain number passes through
/// unchanged, a name like `"C4"` is parsed via standard scientific-pitch-
/// notation/General-MIDI numbering (`"C4"` -> 60, middle C) - ported from
/// `utils/getNoteNumber.ts`'s actual formula, `offset + (octave + 1) * 12`.
/// (Its own doc comment claims `"C3"` is middle C instead, but that
/// contradicts its own code - `"C3"` -> 48 by this formula, not 60 - so
/// this port follows the code, not the comment.)
#[cfg(feature = "midi")]
fn note_number_from_dynamic(d: Dynamic) -> i64 {
    if d.is::<ImmutableString>() {
        let s = d.cast::<ImmutableString>();
        note_name_to_number(&s).unwrap_or_else(|| {
            log::warn!("note(\"{s}\"): note name not recognized");
            0
        })
    } else {
        dyn_to_f64(d) as i64
    }
}

#[cfg(feature = "midi")]
fn note_name_to_number(name: &str) -> Option<i64> {
    if name.len() < 2 {
        return None;
    }
    let (letter, octave) = name.split_at(name.len() - 1);
    let octave: i64 = octave.parse().ok()?;
    let offset = match letter.to_lowercase().as_str() {
        "c" => 0,
        "c#" | "db" => 1,
        "d" => 2,
        "d#" | "eb" => 3,
        "e" => 4,
        "f" => 5,
        "f#" | "gb" => 6,
        "g" => 7,
        "g#" | "ab" => 8,
        "a" => 9,
        "a#" | "bb" => 10,
        "b" => 11,
        _ => return None,
    };
    Some(offset + (octave + 1) * 12)
}

// s0-s3 constants are 100-103; indices below 100 are internal buffers.
fn idx_to_source(idx: i64) -> Node {
    if idx >= 100 {
        Node::source("ext_src", vec![Arg::Lit((idx - 100) as f64)])
    } else {
        Node::source("src", vec![Arg::Lit(idx as f64)])
    }
}

/// Converts the "other" operand of a blend/modulate call into a `Node`.
/// Real hydra.js lets you write e.g. `.modulate(s0, 0.5)`, treating `s0`/`o1`
/// as first-class chainable source objects; here they're bare `i64`
/// constants, so this accepts that raw index directly (equivalent to
/// `src(s0)`) as well as an already-built `Node` chain. Also accepts a
/// plain `f64` (`.mult(0.2)`, a common real-sketch idiom): real hydra.js
/// auto-promotes a bare number passed where a texture is expected into a
/// flat color, so this does too - `solid(v, v, v, 1)`, matching `solid`'s
/// own default alpha. `i64` is deliberately kept as "buffer/source index"
/// rather than also being colorized: `o0`/`s0` etc. are themselves `i64`
/// constants, and that meaning is by far the dominant real usage.
fn as_node(d: Dynamic) -> Result<Node, Box<rhai::EvalAltResult>> {
    if d.is::<Node>() {
        Ok(d.cast::<Node>())
    } else if let Ok(idx) = d.as_int() {
        Ok(idx_to_source(idx))
    } else if let Ok(v) = d.as_float() {
        Ok(Node::source(
            "solid",
            vec![Arg::Lit(v), Arg::Lit(v), Arg::Lit(v), Arg::Lit(1.0)],
        ))
    } else {
        Err(format!("expected a source or a chain, found {}", d.type_name()).into())
    }
}

fn dyn_to_f64(d: Dynamic) -> f64 {
    crate::numeric::as_number(&d).unwrap_or(0.0)
}

/// Like `dyn_to_f64`, but returns `None` for anything that isn't a plain
/// number - deliberately *not* falling back to `0.0` for a reactive
/// `GlslExpr` (e.g. `window.innerWidth`) or anything else, since a caller
/// treating that as a real, statically-known value would be wrong (see
/// `setResolution`'s registration for why this matters).
fn dyn_as_static_u32(d: &Dynamic) -> Option<u32> {
    if let Ok(v) = d.as_int() {
        Some(v.max(0) as u32)
    } else {
        d.as_float().ok().map(|v| v.max(0.0) as u32)
    }
}

fn fmt_f(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{v:.1}")
    } else {
        format!("{v}")
    }
}

fn fmt_arg(a: &Arg) -> String {
    match a {
        Arg::Lit(v) => fmt_f(*v),
        Arg::Expr(s) => s.clone(),
        Arg::Texture { .. } => unreachable!("Texture arguments require the graph emitter"),
    }
}

struct Emitter {
    lines: Vec<String>,
    functions: Vec<String>,
    st_counter: usize,
    var_counter: usize,
    depth: usize,
}

const MAX_DEPTH: usize = 16;

impl Emitter {
    fn arg(&mut self, arg: &Arg, coordinate: &str) -> Result<String, String> {
        if let Arg::Texture { node, channel } = arg {
            if *channel > 4 {
                return Err("Invalid per-pixel parameter channel".into());
            }
            let outer = std::mem::take(&mut self.lines);
            let value = self.compile_node(node)?;
            let body = std::mem::replace(&mut self.lines, outer).join("\n");
            let name = format!("{value}_parameter");
            self.functions.push(format!(
                "vec4 {name}(vec2 st) {{\n{body}\nreturn {value};\n}}"
            ));
            return Ok(if *channel == 4 {
                format!("dot({name}({coordinate}).rgb, vec3(0.2126,0.7152,0.0722))")
            } else {
                format!("{name}({coordinate}).{}", ["r", "g", "b", "a"][*channel])
            });
        }
        Ok(fmt_arg(arg))
    }

    fn args(&mut self, args: &[Arg], coordinate: &str) -> Result<String, String> {
        args.iter()
            .map(|arg| self.arg(arg, coordinate))
            .collect::<Result<Vec<_>, _>>()
            .map(|args| args.join(", "))
    }

    fn new() -> Self {
        Self {
            lines: Vec::new(),
            functions: Vec::new(),
            st_counter: 0,
            var_counter: 0,
            depth: 0,
        }
    }

    fn next_st(&mut self) -> String {
        let name = format!("_st{}", self.st_counter);
        self.st_counter += 1;
        name
    }

    fn next_var(&mut self) -> String {
        let name = format!("_n{}", self.var_counter);
        self.var_counter += 1;
        name
    }

    fn compile_node(&mut self, node: &Node) -> Result<String, String> {
        self.compile_node_at(node, "st")
    }

    fn compile_node_at(&mut self, node: &Node, coordinate: &str) -> Result<String, String> {
        if self.depth >= MAX_DEPTH {
            return Err("nesting too deep (max 16)".into());
        }
        self.depth += 1;

        let mut source: Option<&Op> = None;
        let mut colors: Vec<(&Op, String)> = Vec::new();

        for op in &node.ops {
            match op {
                Op::Source { .. } | Op::Tileable { .. } => {
                    if source.is_some() {
                        return Err("chain must have exactly one source".into());
                    }
                    source = Some(op);
                }
                Op::Geo { .. } | Op::Modulate { .. } | Op::Color { .. } | Op::Blend { .. } => {}
                Op::Effect { .. } => {
                    return Err("Neighborhood effects require an extended render plan".into());
                }
            }
        }

        let source = source.ok_or("chain must start with a source (osc, noise, src, etc.)")?;

        let mut current_st = coordinate.to_string();
        for op in node.ops.iter().rev() {
            match op {
                Op::Geo { func, args } => {
                    let new_st = self.next_st();
                    let a = self.args(args, &current_st)?;
                    let sep = if a.is_empty() { "" } else { ", " };
                    self.lines
                        .push(format!("  vec2 {new_st} = {func}({current_st}{sep}{a});"));
                    current_st = new_st;
                }
                Op::Modulate { func, other, args } => {
                    let sub_var = self.compile_node_at(other, &current_st)?;
                    let new_st = self.next_st();
                    let a = self.args(args, &current_st)?;
                    let sep = if a.is_empty() { "" } else { ", " };
                    self.lines.push(format!(
                        "  vec2 {new_st} = {func}({current_st}, {sub_var}{sep}{a});"
                    ));
                    current_st = new_st;
                }
                // Later transforms affect both blend inputs, but earlier transforms affect only the preceding chain.
                Op::Color { .. } | Op::Blend { .. } => colors.push((op, current_st.clone())),
                Op::Source { .. } | Op::Tileable { .. } => {}
                Op::Effect { .. } => unreachable!(),
            }
        }

        let current_var = self.next_var();

        if let Op::Tileable { other, width } = source {
            // Compile the complete preceding graph into a callable sampler,
            // rather than applying a coordinate transform to only its source.
            let outer_lines = std::mem::take(&mut self.lines);
            let sampled = self.compile_node(other)?;
            let body = std::mem::replace(&mut self.lines, outer_lines).join("\n");
            let sampler = format!("{current_var}_sample");
            let tile = format!("{current_var}_tile");
            // Inset the domain so opposite borders sample the same pair of
            // locations with equal weights. Translated (not mirrored) samples
            // and smooth weights also preserve seam slopes for smooth inputs.
            self.functions.push(format!(
                "vec4 {sampler}(vec2 st) {{\n{body}\n  return {sampled};\n}}\n\
                 vec4 {tile}(vec2 st, float width) {{\n\
                   float w = clamp(width, 0.001, 0.5);\n\
                   vec2 p = fract(st) * (1.0 - w) + 0.5 * w;\n\
                   vec2 q = clamp(p + (1.0 - 2.0 * step(vec2(0.5), p)) * (1.0 - w), 0.0, 1.0);\n\
                   vec2 blend = 0.5 * (1.0 - smoothstep(vec2(0.5 * w), vec2(w), min(p, 1.0 - p)));\n\
                   return mix(mix({sampler}(p), {sampler}(vec2(q.x, p.y)), blend.x),\n\
                              mix({sampler}(vec2(p.x, q.y)), {sampler}(q), blend.x), blend.y);\n\
                 }}"
            ));
            let width = self.arg(width, &current_st)?;
            self.lines.push(format!(
                "  vec4 {current_var} = {tile}({current_st}, {});",
                width
            ));
        } else if let Op::Source { func, args } = source {
            if *func == "pass_src" {
                let Some(Arg::Lit(index)) = args.first() else {
                    return Err("Invalid intermediate pass".into());
                };
                let declaration = format!("uniform sampler2D iPass{};", *index as usize);
                if !self.functions.contains(&declaration) {
                    self.functions.push(declaration);
                }
                self.lines.push(format!(
                    "  vec4 {current_var} = texture(iPass{}, {current_st});",
                    *index as usize
                ));
            } else if *func == "history_src" {
                let [Arg::Lit(output), Arg::Lit(delay)] = args.as_slice() else {
                    return Err("Invalid history source".into());
                };
                let sampler = if *delay == 1.0 {
                    format!("iBuffer{}", *output as usize)
                } else {
                    format!("iHistory{}_{}", *output as usize, *delay as usize)
                };
                if *delay > 1.0
                    && !self
                        .functions
                        .iter()
                        .any(|declaration| declaration == &format!("uniform sampler2D {sampler};"))
                {
                    self.functions.push(format!("uniform sampler2D {sampler};"));
                }
                self.lines.push(format!(
                    "  vec4 {current_var} = texture({sampler}, fract({current_st}));"
                ));
            } else if *func == "src" {
                let buf_idx = match args.first() {
                    Some(Arg::Lit(v)) => (*v as usize).min(3),
                    _ => 0,
                };
                self.lines.push(format!(
                    "  vec4 {current_var} = texture(iBuffer{buf_idx}, fract({current_st}));"
                ));
            } else if *func == "text_src" {
                self.lines.push(format!(
                "  vec4 {current_var} = texture(iText0, vec2({current_st}.x, 1.0 - {current_st}.y));"
            ));
            } else if *func == "ext_src" {
                let src_idx = match args.first() {
                    Some(Arg::Lit(v)) => (*v as usize).min(3),
                    _ => 0,
                };
                // Force alpha=1.0: cameras produce RGB data, GL fills alpha=1.0 for RGB textures
                // but we force it here too for clarity and to guard against format changes
                self.lines.push(format!(
                "  vec4 {current_var} = vec4(texture(iSource{src_idx}, vec2({current_st}.x, 1.0 - {current_st}.y)).rgb, 1.0);"
            ));
            } else {
                let a = self.args(args, &current_st)?;
                let sep = if a.is_empty() { "" } else { ", " };
                self.lines.push(format!(
                    "  vec4 {current_var} = {func}({current_st}{sep}{a});"
                ));
            }
        } else {
            unreachable!()
        }

        let mut prev_var = current_var;
        for (op, coordinate) in colors.iter().rev() {
            match op {
                Op::Color { func, args } => {
                    let new_var = self.next_var();
                    let a = self.args(args, coordinate)?;
                    let sep = if a.is_empty() { "" } else { ", " };
                    self.lines
                        .push(format!("  vec4 {new_var} = {func}({prev_var}{sep}{a});"));
                    prev_var = new_var;
                }
                Op::Blend { func, other, args } => {
                    let sub_var = self.compile_node_at(other, coordinate)?;
                    let new_var = self.next_var();
                    let a = self.args(args, coordinate)?;
                    let sep = if a.is_empty() { "" } else { ", " };
                    self.lines.push(format!(
                        "  vec4 {new_var} = {func}({prev_var}, {sub_var}{sep}{a});"
                    ));
                    prev_var = new_var;
                }
                _ => unreachable!(),
            }
        }

        self.depth -= 1;
        Ok(prev_var)
    }
}

pub(crate) fn compile_node(node: &Node) -> Result<String, String> {
    crate::extended::validate_shader_work(node)?;
    let mut emitter = Emitter::new();
    let final_var = emitter.compile_node(node)?;
    let body = emitter.lines.join("\n");
    let functions = if emitter.functions.is_empty() {
        String::new()
    } else {
        format!("{}\n", emitter.functions.join("\n"))
    };
    Ok(format!(
        "{functions}void mainImage(out vec4 c, in vec2 st) {{\n{body}\n  c = {final_var};\n}}"
    ))
}

fn text_size(value: &Dynamic, property: &str) -> Result<text::TextSize, Box<rhai::EvalAltResult>> {
    let value = if let Some(value) = value.clone().try_cast::<ImmutableString>() {
        value.to_string()
    } else {
        let number = crate::numeric::as_number(value).ok_or_else(|| {
            format!("Text {property} must be a static number, pixel size, or percentage")
        })?;
        (number as f32).to_string()
    };
    text::parse_size(&value, property).map_err(Into::into)
}

fn rasterize_text(
    state: &Mutex<PatchState>,
    defaults: &Dynamic,
    content: &str,
    mode: text::TextMode,
    overrides: Dynamic,
) -> Node {
    let defaults = defaults
        .read_lock::<Map>()
        .map(|map| map.clone())
        .unwrap_or_else(|| {
            log::warn!("hydraText must be a configuration map; using default text settings");
            Map::new()
        });
    // Strings are font-name shorthand; font selection remains deferred.
    let overrides = if overrides.is_unit() || overrides.is::<ImmutableString>() {
        Map::new()
    } else {
        overrides.try_cast::<Map>().unwrap_or_else(|| {
            log::warn!(
                "Text configuration must be a map or font-name string; using global text settings"
            );
            Map::new()
        })
    };
    let mut config = text::TextConfig::default();
    for (property, destination) in [
        ("fontSize", &mut config.font_size),
        ("lineWidth", &mut config.line_width),
    ] {
        if let Some(value) = overrides.get(property).or_else(|| defaults.get(property)) {
            match text_size(value, property) {
                Ok(size) => *destination = size,
                Err(error) => log::warn!("{error}; using default {property}"),
            }
        }
    }
    let data = text::rasterize(content, mode, &config);
    state.lock().unwrap().text_data = Some(data);
    Node::source("text_src", vec![])
}

struct PatchState {
    parameters: Vec<crate::parameters::Parameter>,
    history_limit: usize,
    buffers: [Option<Node>; 4],
    render_mode: RenderMode,
    text_data: Option<TextData>,
    screencap: bool,
    regions: Vec<crate::extended::Region>,
    region_outputs: Vec<crate::extended::RegionOutput>,
    region_sampling: crate::extended::RegionSampling,
    render_resolution: Option<(u32, u32)>,
    buffer_filter: [Option<BufferFilter>; 4],
    #[cfg(any(
        feature = "screen",
        feature = "webcam",
        feature = "image_url",
        feature = "video",
        feature = "stream"
    ))]
    source_requests: Vec<SourceRequest>,
    #[cfg(feature = "fft")]
    audio_requests: Vec<AudioRequest>,
    #[cfg(feature = "fft")]
    audio_settings: AudioSettings,
    #[cfg(feature = "midi")]
    midi_requests: Vec<MidiRequest>,
    #[cfg(feature = "midi")]
    next_midi_envelope_slot: usize,
    #[cfg(feature = "midi")]
    midi_bindings: Vec<MidiBinding>,
    #[cfg(feature = "midi")]
    midi_defaults: MidiFilter,
    #[cfg(feature = "osc")]
    osc_requests: Vec<OscRequest>,
    #[cfg(feature = "osc")]
    next_osc_slot: usize,
    #[cfg(feature = "stream")]
    broadcast_request: Option<BroadcastRequest>,
}

fn register_functions(engine: &mut Engine) {
    for meta in FUNCTIONS {
        match meta.kind {
            OpKind::Source => register_source(engine, meta),
            OpKind::Geo => register_geo(engine, meta),
            OpKind::Color => register_color(engine, meta),
            OpKind::Blend => register_blend(engine, meta),
            OpKind::Modulate => register_modulate(engine, meta),
        }
    }
}

fn register_glsl_ops(engine: &mut Engine) {
    macro_rules! binop {
        ($op:literal) => {
            engine.register_fn($op, |a: GlslExpr, b: GlslExpr| -> GlslExpr {
                GlslExpr(format!(concat!("({} ", $op, " {})"), a.0, b.0))
            });
            engine.register_fn($op, |a: GlslExpr, b: f64| -> GlslExpr {
                GlslExpr(format!(concat!("({} ", $op, " {})"), a.0, fmt_f(b)))
            });
            engine.register_fn($op, |a: f64, b: GlslExpr| -> GlslExpr {
                GlslExpr(format!(concat!("({} ", $op, " {})"), fmt_f(a), b.0))
            });
            engine.register_fn($op, |a: GlslExpr, b: i64| -> GlslExpr {
                GlslExpr(format!(concat!("({} ", $op, " {})"), a.0, fmt_f(b as f64)))
            });
            engine.register_fn($op, |a: i64, b: GlslExpr| -> GlslExpr {
                GlslExpr(format!(concat!("({} ", $op, " {})"), fmt_f(a as f64), b.0))
            });
        };
    }

    binop!("+");
    binop!("-");
    binop!("*");
    binop!("/");

    // A handful of real sketches do arithmetic on a p5.js instance
    // property we don't populate a real value for (`p1.frameCount * 256`,
    // `mouseX - mouseY`, `p1.frameCount / fps`) - reading an unregistered
    // key off the `P5()` stand-in map (see below) yields `()`, same as any
    // other undefined JS value here, and `() OP i64`/`() OP f64` has no
    // operator otherwise. Treated as `0`, same graceful-fallback spirit as
    // the rest of this sketch's harmless p5.js no-ops - there's no real p5
    // canvas rendering to make these values meaningful anyway.
    macro_rules! unit_fallback {
        ($op:literal) => {
            engine.register_fn($op, |_a: (), _b: i64| -> i64 { 0 });
            engine.register_fn($op, |_a: i64, _b: ()| -> i64 { 0 });
            engine.register_fn($op, |_a: (), _b: f64| -> f64 { 0.0 });
            engine.register_fn($op, |_a: f64, _b: ()| -> f64 { 0.0 });
        };
    }
    unit_fallback!("+");
    unit_fallback!("-");
    unit_fallback!("*");
    unit_fallback!("/");

    // `%` maps to GLSL's `mod()` builtin, not the `%` operator (which in
    // GLSL only applies to integers) - GLSL is float-typed throughout here.
    engine.register_fn("%", |a: GlslExpr, b: GlslExpr| -> GlslExpr {
        GlslExpr(format!("mod({}, {})", a.0, b.0))
    });
    engine.register_fn("%", |a: GlslExpr, b: f64| -> GlslExpr {
        GlslExpr(format!("mod({}, {})", a.0, fmt_f(b)))
    });
    engine.register_fn("%", |a: f64, b: GlslExpr| -> GlslExpr {
        GlslExpr(format!("mod({}, {})", fmt_f(a), b.0))
    });
    engine.register_fn("%", |a: GlslExpr, b: i64| -> GlslExpr {
        GlslExpr(format!("mod({}, {})", a.0, fmt_f(b as f64)))
    });
    engine.register_fn("%", |a: i64, b: GlslExpr| -> GlslExpr {
        GlslExpr(format!("mod({}, {})", fmt_f(a as f64), b.0))
    });

    engine.register_fn("-", |a: GlslExpr| -> GlslExpr {
        GlslExpr(format!("(-{})", a.0))
    });

    macro_rules! glsl_fn {
        ($name:literal) => {
            engine.register_fn($name, |a: GlslExpr| -> GlslExpr {
                GlslExpr(format!(concat!($name, "({})"), a.0))
            });
        };
    }

    glsl_fn!("sin");
    glsl_fn!("cos");
    glsl_fn!("tan");
    glsl_fn!("asin");
    glsl_fn!("acos");
    glsl_fn!("atan");
    glsl_fn!("abs");
    glsl_fn!("fract");
    glsl_fn!("floor");
    glsl_fn!("ceil");
    glsl_fn!("sqrt");
    glsl_fn!("sign");
    glsl_fn!("exp");
    glsl_fn!("log");

    // Plain-number overloads (no GlslExpr involved) for the same unary
    // functions - e.g. `sin(4)` with a static literal, not a reactive value.
    engine.register_fn("sin", |x: f64| -> f64 { x.sin() });
    engine.register_fn("sin", |x: i64| -> f64 { (x as f64).sin() });
    engine.register_fn("cos", |x: f64| -> f64 { x.cos() });
    engine.register_fn("cos", |x: i64| -> f64 { (x as f64).cos() });
    engine.register_fn("tan", |x: f64| -> f64 { x.tan() });
    engine.register_fn("tan", |x: i64| -> f64 { (x as f64).tan() });
    engine.register_fn("asin", |x: f64| -> f64 { x.asin() });
    engine.register_fn("asin", |x: i64| -> f64 { (x as f64).asin() });
    engine.register_fn("acos", |x: f64| -> f64 { x.acos() });
    engine.register_fn("acos", |x: i64| -> f64 { (x as f64).acos() });
    engine.register_fn("atan", |x: f64| -> f64 { x.atan() });
    engine.register_fn("atan", |x: i64| -> f64 { (x as f64).atan() });
    engine.register_fn("abs", |x: f64| -> f64 { x.abs() });
    engine.register_fn("abs", |x: i64| -> i64 { x.abs() });
    engine.register_fn("fract", |x: f64| -> f64 { x.fract() });
    engine.register_fn("fract", |x: i64| -> f64 { (x as f64).fract() });
    engine.register_fn("floor", |x: f64| -> f64 { x.floor() });
    engine.register_fn("floor", |x: i64| -> i64 { x });
    engine.register_fn("ceil", |x: f64| -> f64 { x.ceil() });
    engine.register_fn("ceil", |x: i64| -> i64 { x });
    engine.register_fn("sqrt", |x: f64| -> f64 { x.sqrt() });
    engine.register_fn("sqrt", |x: i64| -> f64 { (x as f64).sqrt() });
    engine.register_fn("sign", |x: f64| -> f64 { x.signum() });
    engine.register_fn("sign", |x: i64| -> i64 { x.signum() });
    engine.register_fn("exp", |x: f64| -> f64 { x.exp() });
    engine.register_fn("exp", |x: i64| -> f64 { (x as f64).exp() });
    engine.register_fn("log", |x: f64| -> f64 { x.ln() });
    engine.register_fn("log", |x: i64| -> f64 { (x as f64).ln() });

    macro_rules! glsl_fn2 {
        ($name:literal) => {
            engine.register_fn($name, |a: GlslExpr, b: GlslExpr| -> GlslExpr {
                GlslExpr(format!(concat!($name, "({}, {})"), a.0, b.0))
            });
            engine.register_fn($name, |a: GlslExpr, b: f64| -> GlslExpr {
                GlslExpr(format!(concat!($name, "({}, {})"), a.0, fmt_f(b)))
            });
            engine.register_fn($name, |a: f64, b: GlslExpr| -> GlslExpr {
                GlslExpr(format!(concat!($name, "({}, {})"), fmt_f(a), b.0))
            });
            engine.register_fn($name, |a: GlslExpr, b: i64| -> GlslExpr {
                GlslExpr(format!(concat!($name, "({}, {})"), a.0, fmt_f(b as f64)))
            });
            engine.register_fn($name, |a: i64, b: GlslExpr| -> GlslExpr {
                GlslExpr(format!(concat!($name, "({}, {})"), fmt_f(a as f64), b.0))
            });
        };
    }

    // Two-argument passthroughs. `atan` is registered again here for GLSL's
    // two-argument `atan(y, x)` overload (JS's `Math.atan2`), alongside the
    // one-argument form above.
    glsl_fn2!("pow");
    glsl_fn2!("min");
    glsl_fn2!("max");
    glsl_fn2!("atan");

    // Plain-number overloads (no GlslExpr involved) for the same four names.
    // Real JS's Math.* functions coerce either argument type freely (unlike
    // Rhai, which needs a distinct overload per exact type combination), so
    // every i64/f64 mix is registered too - not just the all-f64 case.
    engine.register_fn("pow", |a: f64, b: f64| -> f64 { a.powf(b) });
    engine.register_fn("pow", |a: i64, b: i64| -> f64 { (a as f64).powf(b as f64) });
    engine.register_fn("pow", |a: f64, b: i64| -> f64 { a.powf(b as f64) });
    engine.register_fn("pow", |a: i64, b: f64| -> f64 { (a as f64).powf(b) });
    engine.register_fn("min", |a: f64, b: f64| -> f64 { a.min(b) });
    engine.register_fn("min", |a: i64, b: i64| -> f64 { (a as f64).min(b as f64) });
    engine.register_fn("min", |a: f64, b: i64| -> f64 { a.min(b as f64) });
    engine.register_fn("min", |a: i64, b: f64| -> f64 { (a as f64).min(b) });
    engine.register_fn("max", |a: f64, b: f64| -> f64 { a.max(b) });
    engine.register_fn("max", |a: i64, b: i64| -> f64 { (a as f64).max(b as f64) });
    engine.register_fn("max", |a: f64, b: i64| -> f64 { a.max(b as f64) });
    engine.register_fn("max", |a: i64, b: f64| -> f64 { (a as f64).max(b) });
    engine.register_fn("atan", |a: f64, b: f64| -> f64 { a.atan2(b) });
    engine.register_fn("atan", |a: i64, b: i64| -> f64 {
        (a as f64).atan2(b as f64)
    });
    engine.register_fn("atan", |a: f64, b: i64| -> f64 { a.atan2(b as f64) });
    engine.register_fn("atan", |a: i64, b: f64| -> f64 { (a as f64).atan2(b) });

    // `Math.random()` (rewritten to `random()` by mathjs::rewrite_math) is
    // called once at script-eval time, same as everywhere else it's used in
    // real hydra.js sketches (hydra-rust has no per-frame closures for a
    // "reactive" random() to make sense of anyway) - so a genuine one-shot
    // RNG call here is a faithful equivalent, baking a real random literal
    // into the compiled GLSL, same as JS would. Real JS's Math.random()
    // takes no arguments at all, but silently ignores any extras passed to
    // it rather than erroring (ordinary JS excess-argument tolerance) - real
    // sketches sometimes call it as if it took a range (`random(min, max)`),
    // so 1- and 2-argument overloads are registered too, matching that
    // same "ignore whatever's passed" behavior rather than implementing an
    // actual ranged random that real hydra.js doesn't have either.
    engine.register_fn("random", || -> f64 { next_random_f64() });
    engine.register_fn("random", |_a: Dynamic| -> f64 { next_random_f64() });
    engine.register_fn("random", |_a: Dynamic, _b: Dynamic| -> f64 {
        next_random_f64()
    });
}

/// One-shot, dependency-free pseudo-random `f64` in `[0, 1)`, mixed from the
/// system clock and a per-process call counter via splitmix64. Not
/// cryptographic - just needs to vary between calls and patch reloads,
/// which is all `Math.random()` is ever used for in a sketch.
fn next_random_f64() -> f64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut z = nanos.wrapping_add(count.wrapping_mul(0x9E3779B97F4A7C15));
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    z ^= z >> 31;
    (z >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
}

fn register_patterns(engine: &mut Engine) {
    // fast()'s default (speed=1) matches Pattern::from_array's own default,
    // so a 0-arg call is a no-op. offset()'s 0-arg default is *not* a
    // no-op - see its own registrations below.
    engine.register_fn("fast", |arr: Array| -> Pattern { Pattern::from_array(arr) });
    engine.register_fn("fast", |arr: Array, speed: Dynamic| -> Pattern {
        let mut p = Pattern::from_array(arr);
        p.speed = dyn_to_f64(speed);
        p
    });
    // Real hydra.js's smooth(amount=1) sets the interpolation window's
    // width in array-steps (array-utils.js: `this._smooth = smooth`).
    engine.register_fn("smooth", |arr: Array| -> Pattern {
        let mut p = Pattern::from_array(arr);
        p.smooth = 1.0;
        p
    });
    engine.register_fn("smooth", |arr: Array, amount: Dynamic| -> Pattern {
        let mut p = Pattern::from_array(arr);
        p.smooth = dyn_to_f64(amount);
        p
    });
    engine.register_fn("fast", |p: Pattern| -> Pattern { p });
    engine.register_fn("fast", |mut p: Pattern, speed: Dynamic| -> Pattern {
        p.speed = dyn_to_f64(speed);
        p
    });
    engine.register_fn("smooth", |mut p: Pattern| -> Pattern {
        p.smooth = 1.0;
        p
    });
    engine.register_fn("smooth", |mut p: Pattern, amount: Dynamic| -> Pattern {
        p.smooth = dyn_to_f64(amount);
        p
    });
    // Real hydra.js's offset(amount=0.5) shifts the pattern's phase by a
    // fraction of one array-step (array-utils.js reduces it `% 1.0`).
    engine.register_fn("offset", |mut p: Pattern| -> Pattern {
        p.offset = 0.5;
        p
    });
    engine.register_fn("offset", |arr: Array| -> Pattern {
        let mut p = Pattern::from_array(arr);
        p.offset = 0.5;
        p
    });
    engine.register_fn("offset", |mut p: Pattern, o: Dynamic| -> Pattern {
        p.offset = dyn_to_f64(o) % 1.0;
        p
    });
    engine.register_fn("offset", |arr: Array, o: Dynamic| -> Pattern {
        let mut p = Pattern::from_array(arr);
        p.offset = dyn_to_f64(o) % 1.0;
        p
    });
    engine.register_fn("ease", |arr: Array| -> Pattern {
        Pattern::from_array(arr).ease("linear")
    });
    engine.register_fn("ease", |p: Pattern| -> Pattern { p.ease("linear") });
    engine.register_fn("ease", |arr: Array, name: Dynamic| -> Pattern {
        let pattern = Pattern::from_array(arr);
        if let Some(name) = name.try_cast::<ImmutableString>() {
            pattern.ease(&name)
        } else {
            log::warn!("Unsupported pattern easing value; keeping the current curve");
            pattern
        }
    });
    engine.register_fn("ease", |pattern: Pattern, name: Dynamic| -> Pattern {
        if let Some(name) = name.try_cast::<ImmutableString>() {
            pattern.ease(&name)
        } else {
            log::warn!("Unsupported pattern easing value; keeping the current curve");
            pattern
        }
    });
    // fit(low=0, high=1): remaps the array's own [min,max] into [low,high]
    // (real hydra.js: array-utils.js's `Array.prototype.fit`).
    engine.register_fn("fit", |arr: Array| -> Pattern {
        Pattern::from_array(arr).fit(0.0, 1.0)
    });
    engine.register_fn("fit", |p: Pattern| -> Pattern { p.fit(0.0, 1.0) });
    engine.register_fn("fit", |arr: Array, lo: Dynamic| -> Pattern {
        Pattern::from_array(arr).fit(dyn_to_f64(lo), 1.0)
    });
    engine.register_fn("fit", |p: Pattern, lo: Dynamic| -> Pattern {
        p.fit(dyn_to_f64(lo), 1.0)
    });
    engine.register_fn("fit", |arr: Array, lo: Dynamic, hi: Dynamic| -> Pattern {
        Pattern::from_array(arr).fit(dyn_to_f64(lo), dyn_to_f64(hi))
    });
    engine.register_fn("fit", |p: Pattern, lo: Dynamic, hi: Dynamic| -> Pattern {
        p.fit(dyn_to_f64(lo), dyn_to_f64(hi))
    });

    // Rhai's built-in Array::reverse() mutates in place and returns unit
    // (Rust convention); JS's Array.prototype.reverse() returns the array
    // itself for chaining (`[0,1].reverse().smooth()`). Override to match.
    engine.register_fn("reverse", |mut arr: Array| -> Array {
        arr.reverse();
        arr
    });
}

/// Runs the fixed JS-compatibility preprocessing pipeline (see SPEC.md §4)
/// and returns the resulting Rhai source, without evaluating it. Exposed
/// (undocumented) purely as a debugging/tooling aid for inspecting what a
/// given sketch looks like right before it's handed to Rhai's parser.
#[doc(hidden)]
pub fn preprocess(code: &str) -> String {
    let code = if code.is_ascii() && !code.contains(['\x0B', '\x0C']) {
        Cow::Borrowed(code)
    } else {
        Cow::Owned(whitespace::normalize_whitespace(code))
    };
    let code = rewrite_marked(code, &["'"], quotes::rewrite_single_quoted_strings);
    let code = rewrite_marked(code, &["."], numlit::insert_leading_zero);
    let code = rewrite_marked(
        code,
        &[
            "var", "null", "new", "await", "async", "import", "===", "!==",
        ],
        jskeywords::rewrite_keywords,
    );
    let code = rewrite_marked(code, &["="], kwargs::strip_named_args);
    let code = rewrite_marked(code, &["function"], jsfunctions::rewrite_function_decls);
    let code = rewrite_marked(code, &["=>", "function"], iife::unwrap_iife);
    let code = rewrite_marked(code, &["++", "--"], increment::rewrite_increment_decrement);
    let code = rewrite_marked(code, &["for"], forloop::rewrite_for_loops);
    let code = rewrite_marked(code, &["="], autolet::insert_missing_let);
    let code = rewrite_marked(code, &["Math."], mathjs::rewrite_math);
    let code = Cow::Owned(argtrunc::truncate_extra_args(&code));
    let code = rewrite_marked(code, &["=>"], patcall::rewrite_pattern_calls);
    let code = rewrite_marked(code, &["=>"], arrow::strip_zero_arg_arrows);
    let code = rewrite_marked(code, &["=>"], closurefn::rewrite_argument_position_closures);
    let code = rewrite_marked(code, &["{"], objlit::rewrite_object_literals);
    let code = rewrite_marked(code, &["?"], ternary::rewrite_ternaries);
    let code = rewrite_marked(code, &[","], commastmt::rewrite_top_level_comma_statements);
    let code = rewrite_marked(code, &["if"], ifstmt::brace_bare_if_bodies);
    let code = Cow::Owned(asi::insert_missing_semicolons(&code));
    let code = rewrite_marked(
        code,
        &["{", "["],
        destructure::rewrite_destructuring_declarations,
    );
    let code = rewrite_marked(code, &["=>", "function"], arrowfn::rewrite_named_arrows);
    rewrite_marked(code, &[","], commaexpr::rewrite_comma_expressions).into_owned()
}

fn rewrite_marked<'a>(
    code: Cow<'a, str>,
    markers: &[&str],
    rewrite: fn(&str) -> String,
) -> Cow<'a, str> {
    if markers.iter().any(|marker| code.contains(marker)) {
        Cow::Owned(rewrite(&code))
    } else {
        code
    }
}

pub fn eval(code: &str) -> Result<EvalResult, String> {
    eval_impl(
        code,
        1.0,
        #[cfg(feature = "fft")]
        AudioSettings::default(),
        None,
    )
}

/// Evaluate against the host's current audio configuration, so settings
/// reads and indexed writes remain consistent across live-code evaluations.
#[cfg(feature = "fft")]
pub fn eval_with_audio_settings(
    code: &str,
    settings: &AudioSettings,
) -> Result<EvalResult, String> {
    eval_impl(code, 1.0, settings.clone(), None)
}

pub(crate) fn eval_cancellable(
    code: &str,
    speed: f64,
    #[cfg(feature = "fft")] settings: AudioSettings,
    cancellation: crate::background_eval::Cancellation,
) -> Result<EvalResult, String> {
    eval_impl(
        code,
        speed,
        #[cfg(feature = "fft")]
        settings,
        Some(cancellation),
    )
}

fn eval_impl(
    code: &str,
    speed: f64,
    #[cfg(feature = "fft")] audio_settings: AudioSettings,
    cancellation: Option<crate::background_eval::Cancellation>,
) -> Result<EvalResult, String> {
    crate::playback::validate_speed(speed)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
    if cancellation
        .as_ref()
        .is_some_and(|token| token.is_cancelled())
    {
        return Err("Evaluation cancelled".into());
    }
    // Must run before `preprocess` (and before anything else touches the
    // source): pulls `setFunction({...})` calls out whole, so the raw
    // GLSL body text inside them never gets rewritten by a later pass
    // that doesn't know it's looking at embedded shader code.
    let (code, custom_fns) = customfn::extract(code);
    #[cfg(feature = "midi")]
    validate_midi_value_callbacks(&code)?;
    let code = &preprocess(&code);
    let state = Arc::new(Mutex::new(PatchState {
        parameters: Vec::new(),
        history_limit: crate::extended::MAX_HISTORY,
        buffers: [None, None, None, None],
        render_mode: RenderMode::default(),
        text_data: None,
        screencap: false,
        regions: Vec::new(),
        region_outputs: Vec::new(),
        region_sampling: Default::default(),
        render_resolution: None,
        buffer_filter: [None; 4],
        #[cfg(any(
            feature = "screen",
            feature = "webcam",
            feature = "image_url",
            feature = "video",
            feature = "stream"
        ))]
        source_requests: Vec::new(),
        #[cfg(feature = "fft")]
        audio_requests: Vec::new(),
        #[cfg(feature = "fft")]
        audio_settings,
        #[cfg(feature = "midi")]
        midi_requests: Vec::new(),
        #[cfg(feature = "midi")]
        next_midi_envelope_slot: 0,
        #[cfg(feature = "midi")]
        midi_bindings: Vec::new(),
        #[cfg(feature = "midi")]
        midi_defaults: MidiFilter::default(),
        #[cfg(feature = "osc")]
        osc_requests: Vec::new(),
        #[cfg(feature = "osc")]
        next_osc_slot: 0,
        #[cfg(feature = "stream")]
        broadcast_request: None,
    }));

    let mut engine = Engine::new();
    engine.set_max_operations(1_000_000);
    engine.build_type::<Node>();
    {
        let state = state.clone();
        let set = move |rate: f64, asynchronous: bool| -> Result<(), Box<rhai::EvalAltResult>> {
            if !rate.is_finite() || (rate != 0.0 && !(1.0..=240.0).contains(&rate)) {
                return Err("Region sampling rate must be zero or between 1 and 240 Hz".into());
            }
            let sampling = crate::extended::RegionSampling {
                rate: rate as f32,
                asynchronous,
            };
            sampling.validate()?;
            state.lock().unwrap().region_sampling = sampling;
            Ok(())
        };
        engine.register_fn("setRegionSampling", set.clone());
        engine.register_fn("setRegionSampling", move |rate: i64, asynchronous: bool| {
            set(rate as f64, asynchronous)
        });
    }
    {
        let state = state.clone();
        engine.register_fn(
            "setHistoryLimit",
            move |limit: i64| -> Result<(), Box<rhai::EvalAltResult>> {
                if !(1..=crate::extended::MAX_HISTORY as i64).contains(&limit) {
                    return Err("History limit must be in 1..8 frames".into());
                }
                state.lock().unwrap().history_limit = limit as usize;
                Ok(())
            },
        );
    }
    {
        let state = state.clone();
        engine.register_fn(
            "region",
            move |output: i64,
                  x: f64,
                  y: f64,
                  width: f64,
                  height: f64,
                  channel: i64|
                  -> Result<GlslExpr, Box<rhai::EvalAltResult>> {
                let region = crate::extended::Region {
                    output: output as usize,
                    rect: [x as f32, y as f32, width as f32, height as f32],
                    channel: channel as usize,
                };
                region.validate()?;
                let mut state = state.lock().unwrap();
                if state.regions.len() >= crate::extended::MAX_REGIONS {
                    return Err("Image region limit exceeded".into());
                }
                let slot = state.regions.len();
                state.regions.push(region);
                Ok(GlslExpr(format!("iRegionValues[{slot}]")))
            },
        );
    }
    {
        let state = state.clone();
        engine.register_fn(
            "sendRegion",
            move |signal: GlslExpr,
                  destination: ImmutableString,
                  address: ImmutableString,
                  rate: f64|
                  -> Result<(), Box<rhai::EvalAltResult>> {
                #[cfg(not(feature = "osc"))]
                {
                    let _ = (&state, signal, destination, address, rate);
                    Err("sendRegion requires the osc feature".into())
                }
                #[cfg(feature = "osc")]
                {
                    let slot = signal
                        .0
                        .strip_prefix("iRegionValues[")
                        .and_then(|value| value.strip_suffix(']'))
                        .and_then(|value| value.parse::<usize>().ok())
                        .ok_or("sendRegion requires a direct region signal")?;
                    let output = crate::extended::RegionOutput {
                        slot,
                        destination: destination.into(),
                        address: address.into(),
                        rate: rate as f32,
                    };
                    let mut state = state.lock().unwrap();
                    output.validate(state.regions.len())?;
                    if state.region_outputs.len() >= crate::extended::MAX_REGIONS {
                        return Err("Region OSC output limit exceeded".into());
                    }
                    state.region_outputs.push(output);
                    Ok(())
                }
            },
        );
    }
    for name in ["blur", "sharpen", "sobel", "emboss", "dilate", "erode"] {
        let effect = crate::extended::Effect::parse(name).expect("native effect");
        engine.register_fn(name, move |node: Node| Node {
            ops: vec![Op::Effect {
                other: node,
                effect,
                radius: Arg::Lit(1.0),
            }],
        });
        engine.register_fn(name, move |node: Node, radius: Dynamic| -> Result<Node,Box<rhai::EvalAltResult>> {
            if !radius.is_int() && !radius.is_float() && !radius.is::<GlslExpr>() && !radius.is::<Pattern>() {
                return Err("Effect radius requires a number or frame signal".into());
            }
            let radius = as_arg(radius);
            if matches!(&radius,Arg::Lit(value) if !value.is_finite() || !(0.0..=32.0).contains(value)) {
                return Err("Effect radius must be in 0..32 pixels".into());
            }
            Ok(Node { ops:vec![Op::Effect { other:node, effect, radius }] })
        });
    }
    engine.register_fn(
        "history",
        |output: i64, delay: i64| -> Result<Node, Box<rhai::EvalAltResult>> {
            if !(0..4).contains(&output)
                || !(1..=crate::extended::MAX_HISTORY as i64).contains(&delay)
            {
                return Err("history requires an output and 1..8 frames".into());
            }
            Ok(Node::source(
                "history_src",
                vec![Arg::Lit(output as f64), Arg::Lit(delay as f64)],
            ))
        },
    );
    for (name, operation) in [("*", "mult"), ("+", "add"), ("-", "sub")] {
        engine.register_fn(
            name,
            move |node: Node, value: Dynamic| -> Result<Node, Box<rhai::EvalAltResult>> {
                let number = crate::numeric::as_number(&value)
                    .filter(|value| value.is_finite())
                    .ok_or("Texture arithmetic requires a finite scalar")?;
                Ok(node.push_blend(
                    operation,
                    Node::source(
                        "solid",
                        vec![
                            Arg::Lit(number),
                            Arg::Lit(number),
                            Arg::Lit(number),
                            Arg::Lit(1.0),
                        ],
                    ),
                    vec![Arg::Lit(1.0)],
                ))
            },
        );
    }
    register_functions(&mut engine);
    register_glsl_ops(&mut engine);
    {
        let state = state.clone();
        engine.register_fn(
            "parameter",
            move |name: ImmutableString,
                  default: Dynamic,
                  min: Dynamic,
                  max: Dynamic|
                  -> Result<GlslExpr, Box<rhai::EvalAltResult>> {
                let parameter = crate::parameters::Parameter::new(
                    name.to_string(),
                    crate::modulation::static_number(default)?,
                    crate::modulation::static_number(min)?,
                    crate::modulation::static_number(max)?,
                )?;
                let slot =
                    crate::parameters::register(&mut state.lock().unwrap().parameters, parameter)?;
                Ok(GlslExpr(format!("iParameterValues[{slot}]")))
            },
        );
    }
    crate::modulation::register(&mut engine);
    engine.register_fn(
        "range",
        |expr: GlslExpr, lo: Dynamic, hi: Dynamic| -> Result<GlslExpr, Box<rhai::EvalAltResult>> {
            let lo = crate::modulation::static_number(lo)?;
            let hi = crate::modulation::static_number(hi)?;
            Ok(midi_range(expr.0, lo.into(), hi.into()))
        },
    );
    engine.register_fn(
        "scale",
        |expr: GlslExpr, factor: Dynamic| -> Result<GlslExpr, Box<rhai::EvalAltResult>> {
            let factor = crate::modulation::static_number(factor)?;
            Ok(midi_scale(expr.0, factor.into()))
        },
    );
    register_patterns(&mut engine);
    engine.register_fn("tileable", |node: Node| Node {
        ops: vec![Op::Tileable {
            other: node,
            width: Arg::Lit(0.15),
        }],
    });
    engine.register_fn(
        "tileable",
        |node: Node, width: Dynamic| -> Result<Node, Box<rhai::EvalAltResult>> {
            let supported = width.is_int()
                || width.is_float()
                || width.is::<GlslExpr>()
                || width.is::<Pattern>()
                || width.is_array();
            #[cfg(feature = "midi")]
            let supported = supported || width.is::<MidiSignal>();
            if !supported {
                return Err("tileable width must be a number, reactive value, or pattern".into());
            }
            let width = as_arg(width);
            if let Arg::Lit(value) = &width
                && !value.is_finite()
            {
                return Err("tileable width must be finite".into());
            }
            Ok(Node {
                ops: vec![Op::Tileable { other: node, width }],
            })
        },
    );

    // Register each `setFunction`-defined custom function as a real
    // overload, exactly like a built-in `FUNCTIONS` entry, and collect its
    // generated GLSL definition to splice ahead of every buffer's shader
    // text (GLSL requires a function to be defined before it's called).
    let mut custom_glsl = String::new();
    for def in &custom_fns {
        custom_glsl.push_str(&register_custom_function(&mut engine, def));
    }

    {
        let s = state.clone();
        engine.register_fn("out", move |node: Node| {
            s.lock().unwrap().buffers[0] = Some(node);
        });
    }
    {
        let s = state.clone();
        engine.register_fn("out", move |node: Node, idx: i64| {
            let i = idx as usize;
            if i < 4 {
                s.lock().unwrap().buffers[i] = Some(node);
            }
        });
    }
    {
        // A buffer-index argument that's a float rather than an int, e.g.
        // `.out(0.1)` (JS silently ignores extra arguments, so
        // `.out(0.1,0.7,0.5)` reaches here as just `.out(0.1)` once
        // argtrunc.rs has already dropped the rest) or `.out(o0+0.9)`
        // (arithmetic on a buffer constant instead of picking a different
        // one) - rounds and clamps into the valid 0..=3 range rather than
        // hard-erroring on a call shape real sketches do actually use.
        let s = state.clone();
        engine.register_fn("out", move |node: Node, idx: f64| {
            let i = (idx.round().clamp(0.0, 3.0)) as usize;
            s.lock().unwrap().buffers[i] = Some(node);
        });
    }
    // A chained `.out()`/`.out(idx)` immediately after another `.out(...)`
    // call (`osc(10).out(o0).out()`, `render(o0).out()`) - the first call
    // already returns `()` (its own render side effect has no further
    // chainable value), so the second one's receiver is `()` rather than a
    // Node. Harmless no-op: there is nothing further to render.
    engine.register_fn("out", |_unit: ()| {});
    engine.register_fn("out", |_unit: (), _idx: Dynamic| {});
    // A bare, receiver-less `out(...)` statement (no preceding chain at
    // all) - seen in a handful of real sketches, most plausibly leftover/
    // broken authoring rather than a real hydra.js idiom. Harmless no-op
    // rather than a hard parse-adjacent failure that would also take out
    // the rest of the script.
    engine.register_fn("out", || {
        log::warn!("out() ignored: no preceding chain to render");
    });
    engine.register_fn("out", |_idx: i64| {
        log::warn!("out(...) ignored: no preceding chain to render");
    });
    // s0-s3 constants are 100-103; indices below 100 are internal buffers
    engine.register_fn("src", idx_to_source);
    let mut text_defaults = Map::new();
    text_defaults.insert("fontSize".into(), Dynamic::from("auto"));
    text_defaults.insert("lineWidth".into(), Dynamic::from("2%"));
    let text_defaults = Dynamic::from_map(text_defaults).into_shared();
    for (name, mode) in [
        ("text", text::TextMode::Fill),
        ("strokeText", text::TextMode::Stroke),
        ("fillStrokeText", text::TextMode::FillStroke),
        ("strokeFillText", text::TextMode::FillStroke),
    ] {
        let s = state.clone();
        let defaults = text_defaults.clone();
        engine.register_fn(name, move |txt: ImmutableString| -> Node {
            rasterize_text(&s, &defaults, &txt, mode, Dynamic::UNIT)
        });
        let s = state.clone();
        let defaults = text_defaults.clone();
        engine.register_fn(name, move |txt: ImmutableString, config: Dynamic| -> Node {
            rasterize_text(&s, &defaults, &txt, mode, config)
        });
    }
    {
        let s = state.clone();
        engine.register_fn("render", move || {
            s.lock().unwrap().render_mode = RenderMode::All;
        });
    }
    {
        let s = state.clone();
        engine.register_fn("render", move |idx: i64| {
            s.lock().unwrap().render_mode = RenderMode::Single(idx as usize);
        });
    }
    {
        let s = state.clone();
        engine.register_fn("hush", move || {
            let mut st = s.lock().unwrap();
            st.buffers = [None, None, None, None];
            st.buffers[0] = Some(Node::source(
                "solid",
                vec![Arg::Lit(0.0), Arg::Lit(0.0), Arg::Lit(0.0), Arg::Lit(1.0)],
            ));
        });
    }

    #[cfg(feature = "webcam")]
    {
        // initCam(slot) — default camera (index 0). Returns the slot's
        // source Node (`src(slot)`), matching real hydra.js returning the
        // source object itself - real sketches routinely chain straight off
        // of it (`s0.initCam(0).out()`).
        //
        // `slot` must be a source index (`s0`-`s3`, i.e. >= 100); calling
        // this on an output index (`o0`-`o3`, < 100) by mistake used to
        // silently degenerate into `src(slot).out()` - a same-buffer
        // read/write identity feedback loop that never starts a camera and
        // makes the display appear frozen on whatever was last rendered,
        // with no error at all. That's now rejected explicitly.
        {
            let s = state.clone();
            engine.register_fn(
                "initCam",
                move |slot: i64| -> Result<Node, Box<rhai::EvalAltResult>> {
                    if slot < 100 {
                        return Err(format!(
                            "initCam() must be called on a source (s0-s3), not an output (got index {slot}, did you mean s{slot} instead of o{slot}?)"
                        )
                        .into());
                    }
                    let idx = (slot - 100) as usize;
                    s.lock()
                        .unwrap()
                        .source_requests
                        .push(SourceRequest::InitCam {
                            slot: idx,
                            camera_index: 0,
                        });
                    Ok(idx_to_source(slot))
                },
            );
        }
        // initCam(slot, camera_index)
        {
            let s = state.clone();
            engine.register_fn(
                "initCam",
                move |slot: i64, cam: i64| -> Result<Node, Box<rhai::EvalAltResult>> {
                    if slot < 100 {
                        return Err(format!(
                            "initCam() must be called on a source (s0-s3), not an output (got index {slot}, did you mean s{slot} instead of o{slot}?)"
                        )
                        .into());
                    }
                    let idx = (slot - 100) as usize;
                    s.lock()
                        .unwrap()
                        .source_requests
                        .push(SourceRequest::InitCam {
                            slot: idx,
                            camera_index: cam as u32,
                        });
                    Ok(idx_to_source(slot))
                },
            );
        }
    }

    #[cfg(feature = "fft")]
    {
        engine.register_get("fft", |_a: &mut Audio| -> AudioFft { AudioFft });
        engine.register_get("onset", |_a: &mut Audio| GlslExpr("iAudioRhythm.x".into()));
        engine.register_get("beat", |_a: &mut Audio| GlslExpr("iAudioRhythm.y".into()));
        engine.register_get("bpm", |_a: &mut Audio| GlslExpr("iAudioRhythm.z".into()));
        engine.register_get("settings", |_a: &mut Audio| AudioBins);
        {
            let s = state.clone();
            engine.register_get("length", move |_bins: &mut AudioBins| {
                s.lock().unwrap().audio_settings.bins as i64
            });
        }
        {
            let s = state.clone();
            engine.register_indexer_get(
                move |_bins: &mut AudioBins,
                      index: i64|
                      -> Result<AudioBin, Box<rhai::EvalAltResult>> {
                    let bins = s.lock().unwrap().audio_settings.bins;
                    if index < 0 || index as usize >= bins {
                        return Err(format!("Audio bin index {index} is outside 0..{bins}").into());
                    }
                    Ok(AudioBin(index as usize))
                },
            );
        }
        for (name, property) in [
            ("cutoff", BinProperty::Cutoff),
            ("scale", BinProperty::Scale),
            ("smooth", BinProperty::Smooth),
        ] {
            let s = state.clone();
            engine.register_get(name, move |bin: &mut AudioBin| -> f64 {
                let settings = s.lock().unwrap().audio_settings.settings[bin.0];
                match property {
                    BinProperty::Cutoff => settings.cutoff as f64,
                    BinProperty::Scale => settings.scale as f64,
                    BinProperty::Smooth => settings.smooth as f64,
                }
            });
            let s = state.clone();
            engine.register_set(
                name,
                move |bin: &mut AudioBin, value: Dynamic| -> Result<(), Box<rhai::EvalAltResult>> {
                    let value = crate::numeric::as_number(&value)
                        .ok_or("Audio bin settings require a static numeric value")?
                        as f32;
                    let mut st = s.lock().unwrap();
                    st.audio_settings.set(Some(bin.0), property, value)?;
                    st.audio_requests.push(AudioRequest::SetBin {
                        index: bin.0,
                        property,
                        value,
                    });
                    Ok(())
                },
            );
        }

        engine.register_indexer_get(|_f: &mut AudioFft, i: i64| -> GlslExpr {
            GlslExpr(format!(
                "iFft[{}]",
                (i.max(0) as usize).min(NUM_FFT_BINS - 1)
            ))
        });
        engine.register_indexer_get(|_f: &mut AudioFft, e: GlslExpr| -> GlslExpr {
            GlslExpr(format!("iFft[int(mod({}, {}.0))]", e.0, NUM_FFT_BINS))
        });

        {
            let s = state.clone();
            engine.register_fn("setBins", move |_a: Audio, n: Dynamic| {
                let n = dyn_to_f64(n).max(1.0) as usize;
                let mut st = s.lock().unwrap();
                st.audio_settings.set_bins(n);
                st.audio_requests.push(AudioRequest::SetBins(n));
            });
        }
        {
            let s = state.clone();
            engine.register_fn(
                "setCutoff",
                move |_a: Audio, c: Dynamic| -> Result<(), Box<rhai::EvalAltResult>> {
                    let value = dyn_to_f64(c) as f32;
                    let mut st = s.lock().unwrap();
                    st.audio_settings.set(None, BinProperty::Cutoff, value)?;
                    st.audio_requests.push(AudioRequest::SetCutoff(value));
                    Ok(())
                },
            );
        }
        {
            let s = state.clone();
            engine.register_fn(
                "setScale",
                move |_a: Audio, sc: Dynamic| -> Result<(), Box<rhai::EvalAltResult>> {
                    let value = dyn_to_f64(sc) as f32;
                    let mut st = s.lock().unwrap();
                    st.audio_settings.set(None, BinProperty::Scale, value)?;
                    st.audio_requests.push(AudioRequest::SetScale(value));
                    Ok(())
                },
            );
        }
        {
            let s = state.clone();
            engine.register_fn(
                "setSmooth",
                move |_a: Audio, sm: Dynamic| -> Result<(), Box<rhai::EvalAltResult>> {
                    let value = dyn_to_f64(sm) as f32;
                    let mut st = s.lock().unwrap();
                    st.audio_settings.set(None, BinProperty::Smooth, value)?;
                    st.audio_requests.push(AudioRequest::SetSmooth(value));
                    Ok(())
                },
            );
        }
        for (name, property) in [
            ("setOnsetThreshold", OnsetProperty::Threshold),
            ("setOnsetMinFlux", OnsetProperty::MinFlux),
            ("setOnsetMinInterval", OnsetProperty::MinInterval),
        ] {
            let s = state.clone();
            engine.register_fn(
                name,
                move |_a: Audio, value: Dynamic| -> Result<(), Box<rhai::EvalAltResult>> {
                    let value = crate::numeric::as_number(&value)
                        .ok_or("Onset settings require a static numeric value")?
                        as f32;
                    let mut st = s.lock().unwrap();
                    st.audio_settings.set_onset(property, value)?;
                    st.audio_requests
                        .push(AudioRequest::SetOnset { property, value });
                    Ok(())
                },
            );
        }
        // Real hydra.js's a.show()/a.hide() toggle an on-screen debug graph
        // of the FFT bins - here they toggle the host's own egui overlay
        // (see `AudioRequest::Show`/`Hide`) instead of drawing into the GL
        // canvas itself.
        {
            let s = state.clone();
            engine.register_fn("show", move |_a: Audio| {
                s.lock().unwrap().audio_requests.push(AudioRequest::Show);
            });
        }
        {
            let s = state.clone();
            engine.register_fn("hide", move |_a: Audio| {
                s.lock().unwrap().audio_requests.push(AudioRequest::Hide);
            });
        }
    }

    #[cfg(feature = "midi")]
    {
        register_midi(&mut engine, state.clone());
    }

    // OSC input - see src/osc.rs's module doc comment for the faithfulness
    // notes (value-accessor `.get()` instead of real hydra-osc/atom-hydra's
    // `.on(address, callback)` event style, and why the object is `_osc`
    // rather than `osc`).
    #[cfg(feature = "osc")]
    {
        {
            let s = state.clone();
            engine.register_fn(
                "get",
                move |_o: Osc, address: ImmutableString| -> GlslExpr {
                    let mut st = s.lock().unwrap();
                    let slot = st.next_osc_slot;
                    st.next_osc_slot = (slot + 1) % NUM_OSC_SLOTS;
                    st.osc_requests.push(OscRequest::Bind {
                        slot,
                        address: address.to_string(),
                        arg_index: 0,
                    });
                    GlslExpr(osc_glsl(slot))
                },
            );
        }
        {
            let s = state.clone();
            engine.register_fn(
                "get",
                move |_o: Osc, address: ImmutableString, arg_index: Dynamic| -> GlslExpr {
                    let mut st = s.lock().unwrap();
                    let slot = st.next_osc_slot;
                    st.next_osc_slot = (slot + 1) % NUM_OSC_SLOTS;
                    st.osc_requests.push(OscRequest::Bind {
                        slot,
                        address: address.to_string(),
                        arg_index: dyn_to_f64(arg_index).max(0.0) as usize,
                    });
                    GlslExpr(osc_glsl(slot))
                },
            );
        }
        {
            let s = state.clone();
            // Real atom-hydra's `_osc` is constructed with an explicit
            // port (`new OscLoader(port)`); here that's `_osc.start(port)`
            // instead, defaulting to the same `57101` atom-hydra's own
            // `lib/main.js` uses when no argument is given.
            engine.register_fn("start", move |_o: Osc| -> Osc {
                s.lock()
                    .unwrap()
                    .osc_requests
                    .push(OscRequest::Start(DEFAULT_OSC_PORT));
                Osc
            });
        }
        {
            let s = state.clone();
            engine.register_fn("start", move |_o: Osc, port: Dynamic| -> Osc {
                s.lock()
                    .unwrap()
                    .osc_requests
                    .push(OscRequest::Start(dyn_to_f64(port) as u16));
                Osc
            });
        }
        {
            let s = state.clone();
            engine.register_fn("pause", move |_o: Osc| {
                s.lock().unwrap().osc_requests.push(OscRequest::Pause);
            });
        }
        // `_osc.show()`/`.hide()` toggle an on-screen OSC monitor overlay
        // listing every address received so far and its latest arguments -
        // see `OscRequest::Show`/`Hide`'s own doc comment.
        {
            let s = state.clone();
            engine.register_fn("show", move |_o: Osc| {
                s.lock().unwrap().osc_requests.push(OscRequest::Show);
            });
        }
        {
            let s = state.clone();
            engine.register_fn("hide", move |_o: Osc| {
                s.lock().unwrap().osc_requests.push(OscRequest::Hide);
            });
        }
    }

    // Feature-disabled source initializers remain chainable for compatibility with gallery scripts.
    #[cfg(feature = "image_url")]
    {
        let s = state.clone();
        engine.register_fn("initImage", move |idx: i64, url: ImmutableString| -> Node {
            if idx >= 100 {
                s.lock()
                    .unwrap()
                    .source_requests
                    .push(SourceRequest::InitImage {
                        slot: (idx - 100) as usize,
                        url: url.to_string(),
                    });
            }
            idx_to_source(idx)
        });
    }
    #[cfg(not(feature = "image_url"))]
    engine.register_fn("initImage", |idx: i64, url: ImmutableString| -> Node {
        log::warn!("initImage({idx}, \"{url}\") ignored: image sources are not supported");
        idx_to_source(idx)
    });
    // initVideo is a real implementation when `video` is enabled - it
    // streams frames from a local file or URL via a standalone `ffmpeg`
    // subprocess (see video.rs), looping indefinitely.
    #[cfg(feature = "video")]
    {
        let s = state.clone();
        engine.register_fn("initVideo", move |idx: i64, url: ImmutableString| -> Node {
            if idx >= 100 {
                s.lock()
                    .unwrap()
                    .source_requests
                    .push(SourceRequest::InitVideo {
                        slot: (idx - 100) as usize,
                        url: url.to_string(),
                    });
            }
            idx_to_source(idx)
        });
    }
    #[cfg(not(feature = "video"))]
    engine.register_fn("initVideo", |idx: i64, url: ImmutableString| -> Node {
        log::warn!("initVideo({idx}, \"{url}\") ignored: video sources are not supported");
        idx_to_source(idx)
    });
    // initGif is a real implementation when `image_url` is enabled - it
    // reuses that feature's fetch pipeline (see imageload.rs), decoding
    // every frame up front and cycling through them by elapsed time once
    // loaded, looping indefinitely like a real animated GIF.
    #[cfg(feature = "image_url")]
    {
        let s = state.clone();
        engine.register_fn("initGif", move |idx: i64, url: ImmutableString| -> Node {
            if idx >= 100 {
                s.lock()
                    .unwrap()
                    .source_requests
                    .push(SourceRequest::InitGif {
                        slot: (idx - 100) as usize,
                        url: url.to_string(),
                    });
            }
            idx_to_source(idx)
        });
    }
    #[cfg(not(feature = "image_url"))]
    engine.register_fn("initGif", |idx: i64, url: ImmutableString| -> Node {
        log::warn!("initGif({idx}, \"{url}\") ignored: GIF sources are not supported");
        idx_to_source(idx)
    });
    // initStream is a real implementation when `stream` is enabled - it
    // connects to another hydra-rust instance's `examples/webrtc_broadcast`
    // over WebRTC (see stream.rs). `url` is reinterpreted as `"host:port"`
    // rather than real hydra.js's session-name argument - this is a
    // hydra-rust-to-hydra-rust feature, not interoperable with (currently
    // broken) real hydra.js sessions, see stream.rs's module doc comment.
    #[cfg(feature = "stream")]
    {
        let s = state.clone();
        engine.register_fn(
            "initStream",
            move |idx: i64, url: ImmutableString| -> Node {
                if idx >= 100 {
                    s.lock()
                        .unwrap()
                        .source_requests
                        .push(SourceRequest::InitStream {
                            slot: (idx - 100) as usize,
                            addr: url.to_string(),
                        });
                }
                idx_to_source(idx)
            },
        );
    }
    #[cfg(not(feature = "stream"))]
    engine.register_fn("initStream", |idx: i64, url: ImmutableString| -> Node {
        log::warn!(
            "initStream({idx}, \"{url}\") ignored: WebRTC/live-stream sources are not supported"
        );
        idx_to_source(idx)
    });
    // broadcastStream/stopBroadcast are hydra-rust-specific - not real
    // hydra.js functions (unlike initStream, which mirrors one), so unlike
    // the exceptions listed in SPEC.md §8 there's no reason to register a
    // no-op fallback without `stream`: a script calling them without the
    // feature enabled just gets the ordinary "Function not found," the same
    // treatment `note()`/`cc()`/`midi.*` get without `midi`.
    #[cfg(feature = "stream")]
    {
        let s = state.clone();
        engine.register_fn("broadcastStream", move |port: i64| {
            s.lock().unwrap().broadcast_request =
                Some(BroadcastRequest::Start(port.clamp(1, 65535) as u16));
        });
        let s = state.clone();
        engine.register_fn("stopBroadcast", move || {
            s.lock().unwrap().broadcast_request = Some(BroadcastRequest::Stop);
        });
    }
    #[cfg(feature = "screen")]
    {
        let state = state.clone();
        let init = move |idx: i64, screen: i64| -> Result<Node, Box<rhai::EvalAltResult>> {
            if !(100..104).contains(&idx) {
                return Err("initScreen() must be called on a source (s0-s3)".into());
            }
            let screen_index = u32::try_from(screen)
                .map_err(|_| "Screen index must be an integer in 0..4294967295")?;
            state
                .lock()
                .unwrap()
                .source_requests
                .push(SourceRequest::InitScreen {
                    slot: (idx - 100) as usize,
                    screen_index,
                });
            Ok(idx_to_source(idx))
        };
        let init_default = init.clone();
        engine.register_fn("initScreen", move |idx: i64| init_default(idx, 0));
        engine.register_fn("initScreen", init);
    }
    #[cfg(not(feature = "screen"))]
    engine.register_fn("initScreen", |idx: i64| -> Node {
        log::warn!("initScreen({idx}) ignored: enable the screen Cargo feature");
        idx_to_source(idx)
    });
    #[cfg(not(feature = "screen"))]
    engine.register_fn("initScreen", |idx: i64, screen: i64| -> Node {
        log::warn!("initScreen({idx}, {screen}) ignored: enable the screen Cargo feature");
        idx_to_source(idx)
    });
    // Real sketches often call this with reactive values (e.g.
    // `setResolution(window.innerWidth, window.innerHeight)`), not just
    // plain numbers - accept `Dynamic`. Only a *statically* known width/
    // height (see `dyn_as_static_u32`) sets a real override; a reactive
    // argument is deliberately treated the same as "not called" (i.e.
    // keep tracking the window size), since that's already the correct
    // behavior for the `window.innerWidth`/`innerHeight` idiom - there's
    // no per-frame callback here to re-evaluate a reactive expression
    // against: render-target allocation isn't a shader expression.
    // Clamped to a sane ceiling as a light guard against a
    // copy-pasted/untrusted script requesting an enormous GPU allocation.
    {
        let s = state.clone();
        engine.register_fn("setResolution", move |w: Dynamic, h: Dynamic| {
            if let (Some(w), Some(h)) = (dyn_as_static_u32(&w), dyn_as_static_u32(&h)) {
                s.lock().unwrap().render_resolution = Some((w.clamp(1, 4096), h.clamp(1, 4096)));
            }
        });
    }
    // A widely-copy-pasted community extension adds o0-o3.setNearest()/
    // .setLinear()/.setMode("nearest"|"linear") to toggle a buffer's
    // texture filtering (see `BufferFilter`, applied in renderer.rs).
    {
        let s = state.clone();
        engine.register_fn("setNearest", move |buf: i64| {
            if (0..4).contains(&buf) {
                s.lock().unwrap().buffer_filter[buf as usize] = Some(BufferFilter::Nearest);
            } else {
                log::warn!("o{buf}.setNearest() ignored: buffer index must be 0-3");
            }
        });
    }
    {
        let s = state.clone();
        engine.register_fn("setLinear", move |buf: i64| {
            if (0..4).contains(&buf) {
                s.lock().unwrap().buffer_filter[buf as usize] = Some(BufferFilter::Linear);
            } else {
                log::warn!("o{buf}.setLinear() ignored: buffer index must be 0-3");
            }
        });
    }
    {
        let s = state.clone();
        engine.register_fn("setMode", move |buf: i64, mode: ImmutableString| {
            let parsed = match mode.to_lowercase().as_str() {
                "nearest" => Some(BufferFilter::Nearest),
                "linear" => Some(BufferFilter::Linear),
                _ => {
                    log::warn!(
                        "o{buf}.setMode(\"{mode}\") ignored: expected \"nearest\" or \"linear\""
                    );
                    None
                }
            };
            if let Some(mode) = parsed {
                if (0..4).contains(&buf) {
                    s.lock().unwrap().buffer_filter[buf as usize] = Some(mode);
                } else {
                    log::warn!("o{buf}.setMode(\"{mode:?}\") ignored: buffer index must be 0-3");
                }
            }
        });
    }
    let s = state.clone();
    engine.register_fn("screencap", move || {
        s.lock().unwrap().screencap = true;
    });
    // Real hydra.js sketches use loadScript(url) to fetch and run an
    // extension library at runtime (custom functions, effects, etc.).
    // There's no dynamic module-loading/execution here, so this is a
    // no-op: the sketch's *other* effects still get a chance to evaluate,
    // even though whatever the extension would have defined won't exist.
    engine.register_fn("loadScript", |url: ImmutableString| {
        log::warn!("loadScript(\"{url}\") ignored: dynamic script loading is not supported");
    });
    // `P5`/`new P5(...)` (`new` is already stripped as a bare keyword - see
    // jskeywords.rs) constructs a p5.js instance real sketches use to draw
    // extra overlay graphics alongside the hydra visuals (see README.md's
    // "Known-broken sketches: p5.js dependency") - a whole separate
    // creative-coding framework with no Rust equivalent here. Returning a
    // plain Rhai map (like `hydraText`) rather than hard-erroring means the
    // assignment itself (`let p1 = P5(...)`) still succeeds, and later
    // property reads/writes on it (`p1.canvas`, `p1.width = ...`) are
    // harmless instead of "Variable not found" - real method calls on it
    // (`p1.createCanvas(...)`) still won't exist, same as before.
    engine.register_fn("P5", || -> Map { Map::new() });
    engine.register_fn("P5", |_config: Dynamic| -> Map { Map::new() });
    // A handful of the most commonly-called p5.js instance methods, as
    // no-ops on that same stand-in map - not an attempt at covering p5's
    // whole API (dozens of methods), just the ones seen often enough in
    // the corpus to be worth it.
    engine.register_fn("hide", |_p: Map| {});
    engine.register_fn("show", |_p: Map| {});
    engine.register_fn("textSize", |_p: Map, _size: Dynamic| {});
    engine.register_fn("fill", |_p: Map, _color: Dynamic| {});
    engine.register_fn("fill", |_p: Map, _r: Dynamic, _g: Dynamic, _b: Dynamic| {});
    engine.register_fn("stroke", |_p: Map, _color: Dynamic| {});
    engine.register_fn(
        "stroke",
        |_p: Map, _r: Dynamic, _g: Dynamic, _b: Dynamic| {},
    );
    engine.register_fn("strokeWeight", |_p: Map, _weight: Dynamic| {});
    engine.register_fn("noStroke", |_p: Map| {});
    engine.register_fn("noFill", |_p: Map| {});
    engine.register_fn(
        "text",
        |_p: Map, _str: ImmutableString, _x: Dynamic, _y: Dynamic| {},
    );
    engine.register_fn("textFont", |_p: Map, _name: ImmutableString| {});
    engine.register_fn("color", |_p: Map, _r: Dynamic, _g: Dynamic, _b: Dynamic| {});
    engine.register_fn(
        "color",
        |_p: Map, _r: Dynamic, _g: Dynamic, _b: Dynamic, _a: Dynamic| {},
    );
    // p5.js's `color(r,g,b[,a])`/`color(gray)` free function (global mode,
    // no `p1.` instance prefix) - a *different* function from hydra's own
    // `.color()` chain method (always Node-receiver, registered via
    // `register_color` below): dispatches correctly on the first
    // argument's type, no collision. Returns a settable stand-in map,
    // same treatment as every other p5.js value-constructor here - real
    // sketches only ever pass the result along to `fill`/`stroke`, which
    // already accept any `Dynamic` color argument.
    engine.register_fn("color", |_gray: Dynamic| -> Map { Map::new() });
    engine.register_fn("color", |_r: Dynamic, _g: Dynamic, _b: Dynamic| -> Map {
        Map::new()
    });
    engine.register_fn(
        "color",
        |_r: Dynamic, _g: Dynamic, _b: Dynamic, _a: Dynamic| -> Map { Map::new() },
    );
    // `new THREE.PerspectiveCamera(fov, aspect, near, far)` - three.js's
    // camera constructor, seen after `THREE` itself degrades to a plain
    // string (`let THREE = await import(url)`, with `await`/`import`
    // already stripped as bare keywords, leaving just the url string as
    // `THREE`'s value) - so this call's real receiver is that string, not
    // a `Map`. Also registered as a bare 4-arg free function for sketches
    // that destructure `PerspectiveCamera` off `THREE` first instead.
    // Neither actually renders a 3D scene (see README's "Known-broken
    // sketches" - no 3D pipeline exists here); returns a settable stand-in
    // map so later property/method access on the camera is harmless too.
    engine.register_fn(
        "PerspectiveCamera",
        |_receiver: Dynamic,
         _fov: Dynamic,
         _aspect: Dynamic,
         _near: Dynamic,
         _far: Dynamic|
         -> Map { Map::new() },
    );
    engine.register_fn(
        "PerspectiveCamera",
        |_fov: Dynamic, _aspect: Dynamic, _near: Dynamic, _far: Dynamic| -> Map { Map::new() },
    );
    // `new THREE.WebGLRenderer([{antialias: true, ...}])` - same idiom as
    // `PerspectiveCamera` above (a stripped-import `THREE` string as the
    // real receiver), typically constructed right alongside a camera in
    // real three.js setup code. Optional config object accepted and
    // ignored, same as `P5(...)`'s own optional config.
    engine.register_fn("WebGLRenderer", |_receiver: Dynamic| -> Map { Map::new() });
    engine.register_fn("WebGLRenderer", |_receiver: Dynamic, _config: Map| -> Map {
        Map::new()
    });
    engine.register_fn("WebGLRenderer", || -> Map { Map::new() });
    engine.register_fn("WebGLRenderer", |_config: Map| -> Map { Map::new() });
    // `renderer.setSize(width, height)` - the very next call in the same
    // three.js setup chain, right after constructing the renderer.
    engine.register_fn("setSize", |_r: Map, _w: Dynamic, _h: Dynamic| {});
    // `sN.init({src: ...})` - not a real hydra.js API at all, but a
    // pattern some external platforms/community sketches use to feed a
    // p5.js canvas (or other DOM element) into a hydra source slot. No
    // such canvas-capture pipeline exists here, so this is a no-op that
    // still returns the slot's own source Node for chaining, same
    // treatment as `initImage`/`initVideo` without the `image_url` feature.
    engine.register_fn("init", |idx: i64, _config: Map| -> Node {
        log::warn!("init({idx}, ...) ignored: canvas/DOM element sources are not supported");
        idx_to_source(idx)
    });
    // Real hydra.js's setFunction(descriptor) registers a custom GLSL
    // source/color/combine/combineCoord function from a JS object
    // describing its name/inputs/GLSL body. Ordinary `setFunction({...})`
    // calls never actually reach here - `customfn::extract` pulls them out
    // of the source text and registers the real thing before the script
    // runs (see `eval()`). This registration only remains as a fallback
    // for a call shape that pre-scan doesn't recognize (e.g. a descriptor
    // built from variables instead of an object literal), so such a
    // sketch still gets to evaluate instead of hard-erroring.
    engine.register_fn("setFunction", |_descriptor: Map| {
        log::warn!("setFunction(...) ignored: custom GLSL function registration is not supported");
    });
    // Some external VJ/live-coding integrations call a bare `Scene("name")`
    // to switch between named cue banks - not a hydra.js API at all, and
    // with no such integration here, a no-op.
    engine.register_fn("Scene", |name: ImmutableString| {
        log::warn!("Scene(\"{name}\") ignored: external scene/cue integration is not supported");
    });
    // `document` - real sketches commonly build an offscreen `<canvas>`/
    // `<img>` element (usually to feed a p5.js overlay, or occasionally
    // just leftover DOM boilerplate that's never actually used for
    // anything hydra renders) - the exact same "no Rust equivalent here"
    // situation as `P5()`. Each of these returns a plain settable map:
    // later property reads/writes (`.width = 1024`, `.style.opacity`)
    // and further real hydra.js-side method calls on it are harmless
    // instead of "Variable not found"/"Function not found", matching the
    // `P5()`/`hydraText` treatment.
    engine.register_fn("createElement", |_doc: Map, _tag: ImmutableString| -> Map {
        Map::new()
    });
    engine.register_fn("getElementById", |_doc: Map, _id: ImmutableString| -> Map {
        Map::new()
    });
    engine.register_fn(
        "querySelector",
        |_doc: Map, _selector: ImmutableString| -> Map { Map::new() },
    );
    // Returns a one-element array (not empty) so a real sketch's common
    // `document.getElementsByTagName('canvas')[0]` indexing doesn't itself
    // hard-fail on an out-of-bounds access.
    engine.register_fn(
        "getElementsByTagName",
        |_doc: Map, _tag: ImmutableString| -> Array { Array::from([Dynamic::from(Map::new())]) },
    );
    engine.register_fn(
        "addEventListener",
        |_doc: Map, _event: ImmutableString, _handler: Dynamic| {},
    );
    // `canvasEl.getContext("2d")` - the resulting 2D drawing context is
    // itself just another settable stand-in map (its own properties like
    // `.fillStyle`/`.font` need no per-property registration, same as
    // `hydraText`); only its *methods* need registering. Arities match
    // the real Canvas 2D API exactly (`fillText`'s optional trailing
    // `maxWidth`, `measureText` returning a `TextMetrics`-like stand-in
    // in case `.width` is read off it).
    engine.register_fn("getContext", |_el: Map, _kind: ImmutableString| -> Map {
        Map::new()
    });
    engine.register_fn(
        "fillText",
        |_ctx: Map, _text: ImmutableString, _x: Dynamic, _y: Dynamic| {},
    );
    engine.register_fn(
        "fillText",
        |_ctx: Map, _text: ImmutableString, _x: Dynamic, _y: Dynamic, _max_width: Dynamic| {},
    );
    engine.register_fn(
        "strokeText",
        |_ctx: Map, _text: ImmutableString, _x: Dynamic, _y: Dynamic| {},
    );
    engine.register_fn(
        "fillRect",
        |_ctx: Map, _x: Dynamic, _y: Dynamic, _w: Dynamic, _h: Dynamic| {},
    );
    engine.register_fn(
        "clearRect",
        |_ctx: Map, _x: Dynamic, _y: Dynamic, _w: Dynamic, _h: Dynamic| {},
    );
    engine.register_fn("save", |_ctx: Map| {});
    engine.register_fn("restore", |_ctx: Map| {});
    engine.register_fn("translate", |_ctx: Map, _x: Dynamic, _y: Dynamic| {});
    engine.register_fn("scale", |_ctx: Map, _x: Dynamic, _y: Dynamic| {});
    engine.register_fn("measureText", |_ctx: Map, _text: ImmutableString| -> Map {
        Map::new()
    });
    engine.register_fn(
        "createLinearGradient",
        |_ctx: Map, _x0: Dynamic, _y0: Dynamic, _x1: Dynamic, _y1: Dynamic| -> Map { Map::new() },
    );
    // The `hyper-hydra` community extension (see the `mandeloffs`/
    // `mirrorX`/etc. ports above, same `hydra-outputs.js`/
    // `hydra-fractals.js` family) also exposes a top-level `canvas`
    // object real sketches configure right after loading it
    // (`canvas.setRelativeSize(1)`, `.setLinear()`) - a no-op stand-in
    // map, same treatment.
    engine.register_fn("setRelativeSize", |_c: Map, _size: Dynamic| {});
    engine.register_fn("setAlign", |_c: Map, _align: Dynamic| {});
    engine.register_fn("setLinear", |_c: Map| {});
    engine.register_fn("setNearest", |_c: Map| {});

    engine.register_get("x", |_m: &mut Mouse| -> GlslExpr {
        GlslExpr("iMouse.x".to_string())
    });
    engine.register_get("y", |_m: &mut Mouse| -> GlslExpr {
        GlslExpr("iMouse.y".to_string())
    });
    engine.register_get("innerWidth", |_w: &mut Window| -> GlslExpr {
        GlslExpr("iResolution.x".to_string())
    });
    engine.register_get("innerHeight", |_w: &mut Window| -> GlslExpr {
        GlslExpr("iResolution.y".to_string())
    });
    engine.register_fn("setName", |_pb: Pb, _name: ImmutableString| {});
    engine.register_fn("list", |_pb: Pb| {});

    let mut scope = Scope::new();
    scope.push_constant("modulation", crate::modulation::Toolkit);
    scope.push_constant("o0", 0_i64);
    scope.push_constant("o1", 1_i64);
    scope.push_constant("o2", 2_i64);
    scope.push_constant("o3", 3_i64);
    scope.push_constant("s0", 100_i64);
    scope.push_constant("s1", 101_i64);
    scope.push_constant("s2", 102_i64);
    scope.push_constant("s3", 103_i64);
    // Pushed as a regular (non-constant) variable: real hydra.js lets
    // scripts reassign `time` (e.g. `time = 0` to reset/loop). Reassigning
    // it only rebinds the local script variable for the rest of this
    // evaluation - it doesn't reset the live iTime uniform - but that's a
    // reasonable approximation, and it's strictly better than a hard error.
    scope.push("time", GlslExpr("iTime".to_string()));
    scope.push("speed", speed);
    scope.push_constant("beat", GlslExpr("iBeat".to_string()));
    scope.push_constant("tempo", GlslExpr("iTempo".to_string()));
    scope.push_constant("phase", GlslExpr("iPhase".to_string()));
    scope.push_constant("mouseX", GlslExpr("iMouse.x".to_string()));
    scope.push_constant("mouseY", GlslExpr("iMouse.y".to_string()));
    scope.push_constant("width", GlslExpr("iResolution.x".to_string()));
    scope.push_constant("height", GlslExpr("iResolution.y".to_string()));
    // In a real browser `window` is the global object, so `innerWidth`/
    // `innerHeight` are usable bare, without a `window.` prefix - and real
    // sketches often do exactly that.
    scope.push_constant("innerWidth", GlslExpr("iResolution.x".to_string()));
    scope.push_constant("innerHeight", GlslExpr("iResolution.y".to_string()));
    // Pushed as a regular (non-constant) variable, same reasoning as `a` below:
    // property-getter dispatch on a constant `Mouse`/`Window` isn't worth risking.
    scope.push("mouse", Mouse);
    scope.push("window", Window);
    scope.push("pb", Pb);
    // Share the map with the native text functions, keeping arbitrary property support.
    scope.push_dynamic("hydraText", text_defaults);
    // `document`/`canvas` - see the `createElement`/`setRelativeSize`/etc.
    // registrations above.
    scope.push("document", Map::new());
    scope.push("canvas", Map::new());
    // Pushed as a regular (non-constant) variable, unlike the GlslExpr constants above:
    // Rhai forbids mutable-receiver method calls on constants, and `a.setBins(...)`
    // dispatches as one even though the registered fns take `Audio` by value.
    #[cfg(feature = "fft")]
    scope.push("a", Audio);
    #[cfg(feature = "midi")]
    scope.push("midi", Midi::default());
    #[cfg(feature = "osc")]
    scope.push("_osc", Osc);

    engine.on_progress(move |_| {
        if cancellation
            .as_ref()
            .is_some_and(|token| token.check_progress())
        {
            return Some(Dynamic::from("Evaluation cancelled"));
        }
        (std::time::Instant::now() >= deadline)
            .then(|| Dynamic::from("Rhai execution exceeded the 200 ms time limit"))
    });
    let result = engine
        .eval_with_scope::<Dynamic>(&mut scope, code)
        .map_err(|error| {
            if let rhai::EvalAltResult::ErrorTerminated(reason, _) = error.as_ref()
                && let Some(message) = reason.clone().try_cast::<String>()
            {
                return message;
            }
            error.to_string()
        })?;

    let speed = scope
        .get_value::<Dynamic>("speed")
        .and_then(|value| crate::numeric::as_number(&value))
        .ok_or("speed must be a static number")?;
    crate::playback::validate_speed(speed)?;
    let mut patch = state.lock().unwrap();

    if patch.buffers.iter().all(|b| b.is_none()) && result.is::<Node>() {
        patch.buffers[0] = result.try_cast::<Node>();
    }

    let mut shaders: [Option<String>; 4] = [None, None, None, None];
    let mut render_plan = crate::extended::RenderPlan {
        history_limit: patch.history_limit,
        ..Default::default()
    };
    for (i, buf) in patch.buffers.iter().enumerate() {
        if let Some(node) = buf {
            let start = render_plan.passes.len();
            let body = crate::extended::compile(node, &mut render_plan)?;
            for pass in &mut render_plan.passes[start..] {
                if !custom_glsl.is_empty() {
                    *pass = format!("{custom_glsl}{pass}");
                }
            }
            shaders[i] = Some(if custom_glsl.is_empty() {
                body
            } else {
                format!("{custom_glsl}{body}")
            });
        }
    }

    Ok(EvalResult {
        speed,
        parameters: std::mem::take(&mut patch.parameters),
        shaders,
        render_mode: patch.render_mode,
        text_data: patch.text_data.take(),
        screencap: patch.screencap,
        render_resolution: patch.render_resolution,
        buffer_filter: patch.buffer_filter,
        buffer_clear: [false; 4],
        render_plan,
        regions: std::mem::take(&mut patch.regions),
        region_outputs: std::mem::take(&mut patch.region_outputs),
        region_sampling: patch.region_sampling,
        #[cfg(any(
            feature = "screen",
            feature = "webcam",
            feature = "image_url",
            feature = "video",
            feature = "stream"
        ))]
        source_requests: std::mem::take(&mut patch.source_requests),
        #[cfg(feature = "fft")]
        audio_requests: std::mem::take(&mut patch.audio_requests),
        #[cfg(feature = "midi")]
        midi_requests: std::mem::take(&mut patch.midi_requests),
        #[cfg(feature = "osc")]
        osc_requests: std::mem::take(&mut patch.osc_requests),
        #[cfg(feature = "stream")]
        broadcast_request: patch.broadcast_request,
    })
}

struct CustomRegistration {
    name: String,
    defaults: Vec<f64>,
    kind: OpKind,
}

fn register_owned_operator(engine: &mut Engine, registration: Arc<CustomRegistration>) {
    use std::any::TypeId;

    let (prefix, maximum) = match registration.kind {
        OpKind::Source => (vec![], 6),
        OpKind::Geo => (vec![TypeId::of::<Node>()], 5),
        OpKind::Color => (vec![TypeId::of::<Node>()], 4),
        OpKind::Blend => (vec![TypeId::of::<Node>(), TypeId::of::<Dynamic>()], 1),
        OpKind::Modulate => (vec![TypeId::of::<Node>(), TypeId::of::<Dynamic>()], 4),
    };
    let prefix_len = prefix.len();
    for provided in 0..=registration.defaults.len().min(maximum) {
        let mut types = prefix.clone();
        types.extend(std::iter::repeat_n(TypeId::of::<Dynamic>(), provided));
        let owned = registration.clone();
        engine.register_raw_fn::<Node>(&registration.name, types, move |_, values| {
            let args = values[prefix_len..]
                .iter_mut()
                .map(|value| as_arg((**value).clone()))
                .collect::<Vec<_>>();
            let args = fill_args(&args, &owned.defaults);
            let name = owned.name.clone();
            if matches!(owned.kind, OpKind::Source) {
                return Ok(Node::source(name, args));
            }
            let node = (*values[0]).clone().cast::<Node>();
            Ok(match owned.kind {
                OpKind::Geo => node.push_geo(name, args),
                OpKind::Color => node.push_color(name, args),
                OpKind::Blend => node.push_blend(name, as_node((*values[1]).clone())?, args),
                OpKind::Modulate => node.push_modulate(name, as_node((*values[1]).clone())?, args),
                OpKind::Source => unreachable!(),
            })
        });
    }
}

/// Registers owned custom metadata and returns its shader definition.
fn register_custom_function(engine: &mut Engine, def: &customfn::CustomFnDef) -> String {
    let name = &def.name;
    let kind = match def.kind {
        customfn::CustomFnKind::Src => OpKind::Source,
        customfn::CustomFnKind::Coord => OpKind::Geo,
        customfn::CustomFnKind::Color => OpKind::Color,
        customfn::CustomFnKind::Combine => OpKind::Blend,
        customfn::CustomFnKind::CombineCoord => OpKind::Modulate,
    };
    register_owned_operator(
        engine,
        Arc::new(CustomRegistration {
            name: def.name.clone(),
            kind,
            defaults: def.inputs.iter().map(|(_, default)| *default).collect(),
        }),
    );

    let (ret_ty, fixed_args, aliases) = match def.kind {
        customfn::CustomFnKind::Src => ("vec4", "vec2 st", "vec2 _st = st;"),
        customfn::CustomFnKind::Coord => ("vec2", "vec2 st", "vec2 _st = st;"),
        customfn::CustomFnKind::Color => ("vec4", "vec4 c0", "vec4 _c0 = c0;"),
        customfn::CustomFnKind::Combine => {
            ("vec4", "vec4 c0, vec4 c1", "vec4 _c0 = c0; vec4 _c1 = c1;")
        }
        customfn::CustomFnKind::CombineCoord => {
            ("vec2", "vec2 st, vec4 c0", "vec2 _st = st; vec4 _c0 = c0;")
        }
    };
    let extra_args: String = def
        .inputs
        .iter()
        .map(|(pname, _)| format!(", float {pname}"))
        .collect();
    // A nested scope allows common Hydra bodies such as `vec2 st = _st * 2.0`.
    format!(
        "{ret_ty} {name}({fixed_args}{extra_args}) {{\n{aliases}\n{{\n{}\n}}\n}}\n",
        def.glsl_body
    )
}

fn register_source(engine: &mut Engine, meta: &FnMeta) {
    let name = meta.name;
    let defaults = meta.defaults;
    let n = defaults.len();

    engine.register_fn(name, move || Node::source(name, fill_args(&[], defaults)));
    if n >= 1 {
        engine.register_fn(name, move |a: Dynamic| {
            Node::source(name, fill_args(&[as_arg(a)], defaults))
        });
    }
    if n >= 2 {
        engine.register_fn(name, move |a: Dynamic, b: Dynamic| {
            Node::source(name, fill_args(&[as_arg(a), as_arg(b)], defaults))
        });
    }
    if n >= 3 {
        engine.register_fn(name, move |a: Dynamic, b: Dynamic, c: Dynamic| {
            Node::source(
                name,
                fill_args(&[as_arg(a), as_arg(b), as_arg(c)], defaults),
            )
        });
    }
    if n >= 4 {
        engine.register_fn(
            name,
            move |a: Dynamic, b: Dynamic, c: Dynamic, d: Dynamic| {
                Node::source(
                    name,
                    fill_args(&[as_arg(a), as_arg(b), as_arg(c), as_arg(d)], defaults),
                )
            },
        );
    }
    if n >= 5 {
        engine.register_fn(
            name,
            move |a: Dynamic, b: Dynamic, c: Dynamic, d: Dynamic, e: Dynamic| {
                Node::source(
                    name,
                    fill_args(
                        &[as_arg(a), as_arg(b), as_arg(c), as_arg(d), as_arg(e)],
                        defaults,
                    ),
                )
            },
        );
    }
    if n >= 6 {
        engine.register_fn(
            name,
            move |a: Dynamic, b: Dynamic, c: Dynamic, d: Dynamic, e: Dynamic, f: Dynamic| {
                Node::source(
                    name,
                    fill_args(
                        &[
                            as_arg(a),
                            as_arg(b),
                            as_arg(c),
                            as_arg(d),
                            as_arg(e),
                            as_arg(f),
                        ],
                        defaults,
                    ),
                )
            },
        );
    }
}

fn register_geo(engine: &mut Engine, meta: &FnMeta) {
    let name = meta.name;
    let defaults = meta.defaults;
    let n = defaults.len();

    engine.register_fn(name, move |node: Node| {
        node.push_geo(name, fill_args(&[], defaults))
    });
    if n >= 1 {
        engine.register_fn(name, move |node: Node, a: Dynamic| {
            node.push_geo(name, fill_args(&[as_arg(a)], defaults))
        });
    }
    if n >= 2 {
        engine.register_fn(name, move |node: Node, a: Dynamic, b: Dynamic| {
            node.push_geo(name, fill_args(&[as_arg(a), as_arg(b)], defaults))
        });
    }
    if n >= 3 {
        engine.register_fn(
            name,
            move |node: Node, a: Dynamic, b: Dynamic, c: Dynamic| {
                node.push_geo(
                    name,
                    fill_args(&[as_arg(a), as_arg(b), as_arg(c)], defaults),
                )
            },
        );
    }
    if n >= 4 {
        engine.register_fn(
            name,
            move |node: Node, a: Dynamic, b: Dynamic, c: Dynamic, d: Dynamic| {
                node.push_geo(
                    name,
                    fill_args(&[as_arg(a), as_arg(b), as_arg(c), as_arg(d)], defaults),
                )
            },
        );
    }
    if n >= 5 {
        engine.register_fn(
            name,
            move |node: Node, a: Dynamic, b: Dynamic, c: Dynamic, d: Dynamic, e: Dynamic| {
                node.push_geo(
                    name,
                    fill_args(
                        &[as_arg(a), as_arg(b), as_arg(c), as_arg(d), as_arg(e)],
                        defaults,
                    ),
                )
            },
        );
    }
}

fn register_color(engine: &mut Engine, meta: &FnMeta) {
    let name = meta.name;
    let defaults = meta.defaults;
    let n = defaults.len();

    engine.register_fn(name, move |node: Node| {
        node.push_color(name, fill_args(&[], defaults))
    });
    if n >= 1 {
        engine.register_fn(name, move |node: Node, a: Dynamic| {
            node.push_color(name, fill_args(&[as_arg(a)], defaults))
        });
    }
    if n >= 2 {
        engine.register_fn(name, move |node: Node, a: Dynamic, b: Dynamic| {
            node.push_color(name, fill_args(&[as_arg(a), as_arg(b)], defaults))
        });
    }
    if n >= 3 {
        engine.register_fn(
            name,
            move |node: Node, a: Dynamic, b: Dynamic, c: Dynamic| {
                node.push_color(
                    name,
                    fill_args(&[as_arg(a), as_arg(b), as_arg(c)], defaults),
                )
            },
        );
    }
    if n >= 4 {
        engine.register_fn(
            name,
            move |node: Node, a: Dynamic, b: Dynamic, c: Dynamic, d: Dynamic| {
                node.push_color(
                    name,
                    fill_args(&[as_arg(a), as_arg(b), as_arg(c), as_arg(d)], defaults),
                )
            },
        );
    }
}

fn register_blend(engine: &mut Engine, meta: &FnMeta) {
    let name = meta.name;
    let defaults = meta.defaults;
    let n = defaults.len();

    engine.register_fn(
        name,
        move |node: Node, other: Dynamic| -> Result<Node, Box<rhai::EvalAltResult>> {
            Ok(node.push_blend(name, as_node(other)?, fill_args(&[], defaults)))
        },
    );
    if n >= 1 {
        engine.register_fn(
            name,
            move |node: Node,
                  other: Dynamic,
                  a: Dynamic|
                  -> Result<Node, Box<rhai::EvalAltResult>> {
                Ok(node.push_blend(name, as_node(other)?, fill_args(&[as_arg(a)], defaults)))
            },
        );
    }
}

fn register_modulate(engine: &mut Engine, meta: &FnMeta) {
    let name = meta.name;
    let defaults = meta.defaults;
    let n = defaults.len();

    engine.register_fn(
        name,
        move |node: Node, other: Dynamic| -> Result<Node, Box<rhai::EvalAltResult>> {
            Ok(node.push_modulate(name, as_node(other)?, fill_args(&[], defaults)))
        },
    );
    if n >= 1 {
        engine.register_fn(
            name,
            move |node: Node,
                  other: Dynamic,
                  a: Dynamic|
                  -> Result<Node, Box<rhai::EvalAltResult>> {
                Ok(node.push_modulate(name, as_node(other)?, fill_args(&[as_arg(a)], defaults)))
            },
        );
    }
    if n >= 2 {
        engine.register_fn(
            name,
            move |node: Node,
                  other: Dynamic,
                  a: Dynamic,
                  b: Dynamic|
                  -> Result<Node, Box<rhai::EvalAltResult>> {
                Ok(node.push_modulate(
                    name,
                    as_node(other)?,
                    fill_args(&[as_arg(a), as_arg(b)], defaults),
                ))
            },
        );
    }
    if n >= 3 {
        engine.register_fn(
            name,
            move |node: Node,
                  other: Dynamic,
                  a: Dynamic,
                  b: Dynamic,
                  c: Dynamic|
                  -> Result<Node, Box<rhai::EvalAltResult>> {
                Ok(node.push_modulate(
                    name,
                    as_node(other)?,
                    fill_args(&[as_arg(a), as_arg(b), as_arg(c)], defaults),
                ))
            },
        );
    }
    if n >= 4 {
        engine.register_fn(
            name,
            move |node: Node,
                  other: Dynamic,
                  a: Dynamic,
                  b: Dynamic,
                  c: Dynamic,
                  d: Dynamic|
                  -> Result<Node, Box<rhai::EvalAltResult>> {
                Ok(node.push_modulate(
                    name,
                    as_node(other)?,
                    fill_args(&[as_arg(a), as_arg(b), as_arg(c), as_arg(d)], defaults),
                ))
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owned_custom_operators_preserve_defaults_and_reusable_input_nodes() {
        let graph = eval(
            "setFunction({name:'customGeo',type:'coord',inputs:[{name:'amount',default:0.25}],glsl:'return st*amount;'});\
             setFunction({name:'customColor',type:'color',inputs:[{name:'amount',default:0.75}],glsl:'return c0*amount;'});\
             let base=osc();base.customGeo().out(o0);base.customColor(0.5).out(o1);base.out(o2)"
        ).unwrap();
        assert!(
            graph.shaders[0]
                .as_ref()
                .unwrap()
                .contains("customGeo(st, 0.25)")
        );
        assert!(graph.shaders[1].as_ref().unwrap().contains(", 0.5)"));
        assert_eq!(
            graph.shaders[2]
                .as_ref()
                .unwrap()
                .split("void mainImage")
                .last(),
            eval("osc().out()").unwrap().shaders[0]
                .as_ref()
                .unwrap()
                .split("void mainImage")
                .last()
        );
    }

    #[test]
    fn custom_registration_metadata_drops_with_the_engine_even_after_failure() {
        for fail in [false, true] {
            let registration = Arc::new(CustomRegistration {
                name: "ownedSource".into(),
                defaults: vec![0.25, 0.75],
                kind: OpKind::Source,
            });
            let weak = Arc::downgrade(&registration);
            let mut engine = Engine::new();
            register_owned_operator(&mut engine, registration.clone());
            drop(registration);
            let node = engine.eval::<Node>("ownedSource(0.5)").unwrap();
            match &node.ops[..] {
                [
                    Op::Source {
                        func: Cow::Owned(name),
                        args,
                    },
                ] => {
                    assert_eq!(name, "ownedSource");
                    assert!(matches!(&args[..], [Arg::Lit(0.5), Arg::Lit(0.75)]));
                }
                _ => panic!("Custom nodes must own their function names"),
            }
            if fail {
                assert!(
                    engine
                        .eval::<Dynamic>("ownedSource(); throw \"failed\"")
                        .is_err()
                );
            }
            assert!(weak.upgrade().is_some());
            drop(engine);
            assert!(weak.upgrade().is_none());
            assert_eq!(node.ops.len(), 1);
        }
    }

    #[test]
    fn preprocessing_fast_paths_match_the_unconditional_pipeline() {
        let passes: &[fn(&str) -> String] = &[
            whitespace::normalize_whitespace,
            quotes::rewrite_single_quoted_strings,
            numlit::insert_leading_zero,
            jskeywords::rewrite_keywords,
            kwargs::strip_named_args,
            jsfunctions::rewrite_function_decls,
            iife::unwrap_iife,
            increment::rewrite_increment_decrement,
            forloop::rewrite_for_loops,
            autolet::insert_missing_let,
            mathjs::rewrite_math,
            argtrunc::truncate_extra_args,
            patcall::rewrite_pattern_calls,
            arrow::strip_zero_arg_arrows,
            closurefn::rewrite_argument_position_closures,
            objlit::rewrite_object_literals,
            ternary::rewrite_ternaries,
            commastmt::rewrite_top_level_comma_statements,
            ifstmt::brace_bare_if_bodies,
            asi::insert_missing_semicolons,
            destructure::rewrite_destructuring_declarations,
            arrowfn::rewrite_named_arrows,
            commaexpr::rewrite_comma_expressions,
        ];
        for source in [
            "",
            "osc(10).out()",
            "let value = 1 + 2;\nosc(value).out();",
            "osc\u{000B}(10)\u{000C}.out()",
            "let\u{00A0}café = .5\nsolid(café).out()",
            "text('Math.PI => var ++').out() // ignored syntax",
            "var speed=.5; noise(scale=2).rotate(()=>Math.sin(time)*speed).out()",
            "function double(x=2){return x*2}\nsolid(double()).out()",
            "(function(){solid(1).out()})()",
            "(()=>{let pat=()=>osc(3);pat().out()})()",
            "for(let i=0;i<3;i++){if(i===1) solid(1).out();else solid(0).out()}",
            "let values=[0,1].map((x,i)=>x+i);solid(values[0]).out()",
            "const {a,b}=value;let fn=(x)=>x?{value:1}:{value:2}",
            "let data={default:2};solid(data.default).out(),src(o0).out(o1)",
            "solid((1,2),1,0,1).polar(2).out()",
            "foo(/* comment */);osc(10 /* comment */).out()",
        ] {
            let expected = passes
                .iter()
                .fold(source.to_owned(), |code, pass| pass(&code));
            assert_eq!(preprocess(source), expected, "{source:?}");
        }
    }

    #[test]
    fn named_easing_curves_match_upstream_samples_and_enable_smoothing() {
        let mut engine = Engine::new();
        register_glsl_ops(&mut engine);
        for degree in 2..=5 {
            for easing in [
                Easing::In(degree),
                Easing::Out(degree),
                Easing::InOut(degree),
            ] {
                for t in [0.0_f64, 0.25, 0.5, 0.75, 1.0] {
                    let expected = match easing {
                        Easing::In(_) => t.powi(degree as i32),
                        Easing::Out(_) => 1.0 - (1.0 - t).powi(degree as i32),
                        _ if t < 0.5 => 0.5 * (2.0 * t).powi(degree as i32),
                        _ => 1.0 - 0.5 * (2.0 * (1.0 - t)).powi(degree as i32),
                    };
                    let expression = ternary::rewrite_ternaries(&easing.to_glsl(&fmt_f(t)));
                    let actual = engine
                        .eval::<f64>(&expression)
                        .unwrap_or_else(|error| panic!("{expression}: {error}"));
                    assert!(
                        (actual - expected).abs() < 1e-10,
                        "{easing:?} at {t}: {actual}"
                    );
                }
            }
        }
        let pattern = Pattern::from_array(vec![0.into(), 1.into()]).ease("easeInCubic");
        assert_eq!(pattern.smooth, 1.0);
        assert_eq!(pattern.fit(0.0, 10.0).easing, Easing::In(3));
        let unchanged = pattern.clone().ease("unknown");
        assert_eq!(unchanged.easing, pattern.easing);
        let sin = engine.eval::<f64>(&Easing::Sin.to_glsl("0.25")).unwrap();
        assert!((sin - (1.0 - std::f64::consts::FRAC_1_SQRT_2) / 2.0).abs() < 1e-10);
    }

    // --- fmt_f ---

    #[test]
    fn fmt_f_appends_point_zero_to_whole_numbers() {
        assert_eq!(fmt_f(1.0), "1.0");
        assert_eq!(fmt_f(-2.0), "-2.0");
        assert_eq!(fmt_f(0.0), "0.0");
    }

    #[test]
    fn fmt_f_leaves_fractional_numbers_alone() {
        assert_eq!(fmt_f(0.1), "0.1");
        assert_eq!(fmt_f(-0.5), "-0.5");
        assert_eq!(fmt_f(60.25), "60.25");
    }

    // --- dyn_as_static_u32 ---

    #[test]
    fn dyn_as_static_u32_accepts_plain_numbers() {
        assert_eq!(dyn_as_static_u32(&Dynamic::from(320_i64)), Some(320));
        assert_eq!(dyn_as_static_u32(&Dynamic::from(240.0_f64)), Some(240));
    }

    #[test]
    fn dyn_as_static_u32_rejects_a_reactive_expression() {
        assert_eq!(
            dyn_as_static_u32(&Dynamic::from(GlslExpr("iResolution.x".into()))),
            None
        );
    }

    // --- fill_args ---

    #[test]
    fn fill_args_appends_missing_defaults() {
        let filled = fill_args(&[Arg::Lit(1.0)], &[1.0, 2.0, 3.0]);
        assert_eq!(filled.len(), 3);
        assert!(matches!(filled[1], Arg::Lit(v) if v == 2.0));
        assert!(matches!(filled[2], Arg::Lit(v) if v == 3.0));
    }

    #[test]
    fn fill_args_leaves_fully_provided_args_alone() {
        let filled = fill_args(&[Arg::Lit(9.0), Arg::Lit(8.0)], &[1.0, 2.0]);
        assert!(matches!(filled[0], Arg::Lit(v) if v == 9.0));
        assert!(matches!(filled[1], Arg::Lit(v) if v == 8.0));
    }

    #[test]
    fn fill_args_handles_more_provided_than_defaults() {
        // shouldn't happen via the registered arity-limited overloads, but
        // fill_args itself must not panic if it ever does
        let filled = fill_args(&[Arg::Lit(1.0), Arg::Lit(2.0), Arg::Lit(3.0)], &[1.0]);
        assert_eq!(filled.len(), 3);
    }

    // --- initCam() slot validation ---

    #[cfg(feature = "webcam")]
    #[test]
    fn init_cam_on_output_slot_is_rejected() {
        match eval("o0.initCam().out()") {
            Err(err) => assert!(
                err.contains("initCam() must be called on a source"),
                "unexpected error: {err}"
            ),
            Ok(_) => panic!("expected an error, got Ok"),
        }
    }

    #[cfg(feature = "webcam")]
    #[test]
    fn init_cam_with_explicit_camera_index_on_output_slot_is_rejected() {
        match eval("o1.initCam(0).out()") {
            Err(err) => assert!(
                err.contains("initCam() must be called on a source"),
                "unexpected error: {err}"
            ),
            Ok(_) => panic!("expected an error, got Ok"),
        }
    }

    #[cfg(feature = "webcam")]
    #[test]
    fn init_cam_on_source_slot_is_accepted() {
        assert!(eval("s0.initCam().out()").is_ok());
        assert!(eval("s1.initCam(0).out()").is_ok());
    }

    // --- idx_to_source ---

    #[test]
    fn idx_to_source_below_100_reads_internal_buffer() {
        let node = idx_to_source(2);
        match &node.ops[..] {
            [Op::Source { func, args }] => {
                assert_eq!(*func, "src");
                assert!(matches!(args[0], Arg::Lit(v) if v == 2.0));
            }
            other => panic!("unexpected ops: {other:?}"),
        }
    }

    #[test]
    fn idx_to_source_at_99_is_still_internal_buffer() {
        let node = idx_to_source(99);
        match &node.ops[..] {
            [Op::Source { func, .. }] => assert_eq!(*func, "src"),
            other => panic!("unexpected ops: {other:?}"),
        }
    }

    #[test]
    fn idx_to_source_at_100_switches_to_external_source() {
        let node = idx_to_source(100);
        match &node.ops[..] {
            [Op::Source { func, args }] => {
                assert_eq!(*func, "ext_src");
                assert!(matches!(args[0], Arg::Lit(v) if v == 0.0));
            }
            other => panic!("unexpected ops: {other:?}"),
        }
    }

    #[test]
    fn idx_to_source_103_is_external_source_slot_3() {
        let node = idx_to_source(103);
        match &node.ops[..] {
            [Op::Source { func, args }] => {
                assert_eq!(*func, "ext_src");
                assert!(matches!(args[0], Arg::Lit(v) if v == 3.0));
            }
            other => panic!("unexpected ops: {other:?}"),
        }
    }

    // --- as_node ---

    #[test]
    fn as_node_promotes_a_bare_float_to_a_flat_color() {
        // real hydra.js idiom: `.mult(0.2)` auto-promotes the bare number
        // into a flat-color texture rather than requiring an explicit
        // `solid(...)` chain.
        let node = as_node(Dynamic::from_float(0.2)).unwrap();
        match &node.ops[..] {
            [Op::Source { func, args }] => {
                assert_eq!(*func, "solid");
                assert!(matches!(args[0], Arg::Lit(v) if v == 0.2));
                assert!(matches!(args[1], Arg::Lit(v) if v == 0.2));
                assert!(matches!(args[2], Arg::Lit(v) if v == 0.2));
                assert!(matches!(args[3], Arg::Lit(v) if v == 1.0));
            }
            other => panic!("unexpected ops: {other:?}"),
        }
    }

    #[test]
    fn as_node_still_treats_int_as_a_buffer_index_not_a_color() {
        // o0/s0 etc. are i64 constants - that meaning must take priority
        // over the new float-to-color promotion.
        let node = as_node(Dynamic::from_int(2)).unwrap();
        match &node.ops[..] {
            [Op::Source { func, .. }] => assert_eq!(*func, "src"),
            other => panic!("unexpected ops: {other:?}"),
        }
    }

    #[test]
    fn as_node_passes_through_an_existing_node() {
        let inner = Node::source("noise", vec![]);
        let node = as_node(Dynamic::from(inner)).unwrap();
        match &node.ops[..] {
            [Op::Source { func, .. }] => assert_eq!(*func, "noise"),
            other => panic!("unexpected ops: {other:?}"),
        }
    }

    // --- Pattern::to_glsl ---

    #[test]
    fn pattern_to_glsl_empty_is_zero() {
        assert_eq!(Pattern::from_array(Array::new()).to_glsl(), "0.0");
    }

    #[test]
    fn pattern_to_glsl_single_value_is_a_plain_literal() {
        let arr: Array = vec![Dynamic::from_float(0.5)];
        assert_eq!(Pattern::from_array(arr).to_glsl(), "0.5");
    }

    #[test]
    fn pattern_to_glsl_multi_value_uses_step_function_selection() {
        let arr: Array = vec![Dynamic::from_float(1.0), Dynamic::from_float(2.0)];
        let glsl = Pattern::from_array(arr).to_glsl();
        assert!(glsl.contains("iTime * 1.0 * (iTempo / 60.0)"), "{glsl}");
        assert!(glsl.contains("1.0 * step("), "{glsl}");
        assert!(glsl.contains("2.0 * step("), "{glsl}");
    }

    #[test]
    fn pattern_to_glsl_smooth_interpolates_between_current_and_next_value() {
        let mut p = Pattern::from_array(vec![Dynamic::from_float(1.0), Dynamic::from_float(2.0)]);
        p.smooth = 1.0;
        let glsl = p.to_glsl();
        // linear-interpolation shape: t * (next - curr) + curr, with both
        // curr/next themselves step-selected from the array's values.
        assert!(glsl.contains("min(mod("), "{glsl}");
        assert!(glsl.contains(" - 1.0 / 2.0)"), "{glsl}");
        assert!(glsl.contains("1.0 * step("), "{glsl}");
        assert!(glsl.contains("2.0 * step("), "{glsl}");
    }

    #[test]
    fn pattern_to_glsl_zero_smooth_amount_falls_back_to_stepped() {
        // real hydra.js treats `_smooth == 0` as falsy/off, same as never
        // having called .smooth() at all.
        let mut p = Pattern::from_array(vec![Dynamic::from_float(1.0), Dynamic::from_float(2.0)]);
        p.smooth = 0.0;
        let glsl = p.to_glsl();
        assert!(!glsl.contains("min(mod("), "{glsl}");
    }

    #[test]
    fn pattern_to_glsl_nonzero_offset_appears_in_the_time_expression() {
        let mut p = Pattern::from_array(vec![Dynamic::from_float(1.0), Dynamic::from_float(2.0)]);
        p.offset = 0.25;
        let glsl = p.to_glsl();
        assert!(glsl.contains("+ 0.25"), "{glsl}");
    }

    #[test]
    fn eval_offset_with_no_args_defaults_to_half_a_step() {
        let result = eval("osc(60, [1, 2].offset(), 0).out()").unwrap();
        let glsl = result.shaders[0].as_ref().unwrap();
        assert!(glsl.contains("+ 0.5"), "{glsl}");
    }

    #[test]
    fn eval_offset_reduces_its_argument_modulo_one_step() {
        let result = eval("osc(60, [1, 2].offset(1.25), 0).out()").unwrap();
        let glsl = result.shaders[0].as_ref().unwrap();
        assert!(glsl.contains("+ 0.25"), "{glsl}");
    }

    #[test]
    fn pattern_fit_remaps_values_into_the_given_range() {
        let arr: Array = vec![
            Dynamic::from_float(0.0),
            Dynamic::from_float(5.0),
            Dynamic::from_float(10.0),
        ];
        let p = Pattern::from_array(arr).fit(0.0, 1.0);
        assert_eq!(p.values, vec![0.0, 0.5, 1.0]);
    }

    #[test]
    fn pattern_fit_preserves_speed_and_smooth_but_resets_offset() {
        let mut p = Pattern::from_array(vec![Dynamic::from_float(0.0), Dynamic::from_float(10.0)]);
        p.speed = 2.0;
        p.smooth = 1.0;
        p.offset = 0.5;
        let fitted = p.fit(0.0, 1.0);
        assert_eq!(fitted.speed, 2.0);
        assert_eq!(fitted.smooth, 1.0);
        assert_eq!(fitted.offset, 0.0);
    }

    #[test]
    fn pattern_fit_on_a_constant_array_does_not_divide_by_zero() {
        let arr: Array = vec![Dynamic::from_float(3.0), Dynamic::from_float(3.0)];
        let p = Pattern::from_array(arr).fit(2.0, 4.0);
        assert_eq!(p.values, vec![2.0, 2.0]);
    }

    // --- compile_node (GLSL codegen) ---

    #[test]
    fn compile_node_emits_a_plain_source_call() {
        let node = Node::source("osc", vec![Arg::Lit(60.0), Arg::Lit(0.1), Arg::Lit(0.0)]);
        let glsl = compile_node(&node).unwrap();
        assert!(
            glsl.contains("fn mainImage(") || glsl.contains("void mainImage("),
            "{glsl}"
        );
        assert!(glsl.contains("osc(st, 60.0, 0.1, 0.0)"), "{glsl}");
    }

    #[test]
    fn compile_node_applies_geo_before_the_source_samples_it() {
        let node = Node::source("osc", vec![]).push_geo("rotate", vec![Arg::Lit(10.0)]);
        let glsl = compile_node(&node).unwrap();
        // the geo transform must run first, producing a new `st`-like var
        // that the source then samples with instead of the original `st`
        assert!(glsl.contains("rotate(st, 10.0)"), "{glsl}");
        assert!(glsl.contains("osc(_st0"), "{glsl}");
    }

    #[test]
    fn compile_node_applies_color_after_the_source() {
        let node = Node::source("osc", vec![]).push_color("invert", vec![Arg::Lit(1.0)]);
        let glsl = compile_node(&node).unwrap();
        let osc_pos = glsl.find("osc(").unwrap();
        let invert_pos = glsl.find("invert(").unwrap();
        assert!(osc_pos < invert_pos, "{glsl}");
    }

    #[test]
    fn compile_node_blend_compiles_the_other_chain_and_feeds_it_in() {
        let a = Node::source("osc", vec![]);
        let b = Node::source("noise", vec![]);
        let node = a.push_blend("add", b, vec![Arg::Lit(1.0)]);
        let glsl = compile_node(&node).unwrap();
        assert!(glsl.contains("osc(st)"), "{glsl}");
        assert!(glsl.contains("noise(st)"), "{glsl}");
        assert!(glsl.contains("add("), "{glsl}");
    }

    #[test]
    fn compile_node_modulate_compiles_the_other_chain_and_feeds_it_in() {
        let a = Node::source("osc", vec![]);
        let b = Node::source("noise", vec![]);
        let node = a.push_modulate("modulate", b, vec![Arg::Lit(0.1)]);
        let glsl = compile_node(&node).unwrap();
        assert!(glsl.contains("noise(st)"), "{glsl}");
        assert!(glsl.contains("modulate("), "{glsl}");
    }

    #[test]
    fn compile_node_nested_modulation_inherits_later_geometry() {
        let other = Node::source("noise", vec![]).push_geo("rotate", vec![Arg::Lit(0.4)]);
        let node = Node::source("osc", vec![])
            .push_modulate("modulate", other, vec![Arg::Lit(0.1)])
            .push_geo("scale", vec![Arg::Lit(0.7)]);
        let glsl = compile_node(&node).unwrap();
        assert!(glsl.contains("scale(st, 0.7)"), "{glsl}");
        assert!(glsl.contains("rotate(_st0, 0.4)"), "{glsl}");
        assert!(glsl.contains("noise(_st1)"), "{glsl}");
        assert!(glsl.contains("modulate(_st0, _n0, 0.1)"), "{glsl}");
    }

    #[test]
    fn compile_node_blend_samples_at_its_own_geometry_stage() {
        let node = Node::source("osc", vec![])
            .push_geo("rotate", vec![Arg::Lit(0.4)])
            .push_blend("diff", Node::source("noise", vec![]), vec![])
            .push_geo("scale", vec![Arg::Lit(0.7)]);
        let glsl = compile_node(&node).unwrap();
        assert!(glsl.contains("rotate(_st0, 0.4)"), "{glsl}");
        assert!(glsl.contains("osc(_st1)"), "{glsl}");
        assert!(glsl.contains("noise(_st0)"), "{glsl}");
    }

    #[test]
    fn compile_node_src_reads_the_matching_buffer_index() {
        let node = Node::source("src", vec![Arg::Lit(2.0)]);
        let glsl = compile_node(&node).unwrap();
        assert!(glsl.contains("iBuffer2"), "{glsl}");
    }

    #[test]
    fn compile_node_src_clamps_out_of_range_buffer_index() {
        let node = Node::source("src", vec![Arg::Lit(7.0)]);
        let glsl = compile_node(&node).unwrap();
        assert!(glsl.contains("iBuffer3"), "{glsl}");
    }

    #[test]
    fn compile_node_wraps_transformed_output_and_history_coordinates() {
        for (func, args, sampler) in [
            ("src", vec![Arg::Lit(2.0)], "iBuffer2"),
            (
                "history_src",
                vec![Arg::Lit(2.0), Arg::Lit(1.0)],
                "iBuffer2",
            ),
            (
                "history_src",
                vec![Arg::Lit(2.0), Arg::Lit(3.0)],
                "iHistory2_3",
            ),
        ] {
            let node = Node::source(func, args).push_geo("scale", vec![Arg::Lit(0.8)]);
            let glsl = compile_node(&node).unwrap();
            assert!(
                glsl.contains(&format!("texture({sampler}, fract(_st0))")),
                "{glsl}"
            );
        }
    }

    #[test]
    fn compile_node_ext_src_reads_the_matching_source_slot() {
        let node = Node::source("ext_src", vec![Arg::Lit(1.0)]);
        let glsl = compile_node(&node).unwrap();
        assert!(glsl.contains("iSource1"), "{glsl}");
    }

    #[test]
    fn compile_node_text_src_reads_the_text_texture() {
        let node = Node::source("text_src", vec![]);
        let glsl = compile_node(&node).unwrap();
        assert!(glsl.contains("iText0"), "{glsl}");
    }

    #[test]
    fn compile_node_rejects_a_chain_with_two_sources() {
        let node = Node {
            ops: vec![
                Op::Source {
                    func: "osc".into(),
                    args: vec![],
                },
                Op::Source {
                    func: "noise".into(),
                    args: vec![],
                },
            ],
        };
        let err = compile_node(&node).unwrap_err();
        assert!(err.contains("exactly one source"), "{err}");
    }

    #[test]
    fn compile_node_rejects_a_chain_with_no_source() {
        let node = Node {
            ops: vec![Op::Color {
                func: "invert".into(),
                args: vec![],
            }],
        };
        let err = compile_node(&node).unwrap_err();
        assert!(err.contains("must start with a source"), "{err}");
    }

    #[test]
    fn compile_node_enforces_max_nesting_depth() {
        fn make_deep_chain(depth: usize) -> Node {
            let base = Node::source("osc", vec![]);
            if depth == 0 {
                return base;
            }
            base.push_blend("add", make_deep_chain(depth - 1), vec![])
        }
        let shallow = make_deep_chain(5);
        assert!(compile_node(&shallow).is_ok());

        let too_deep = make_deep_chain(20);
        let err = compile_node(&too_deep).unwrap_err();
        assert!(err.contains("nesting too deep"), "{err}");
    }

    // --- note_name_to_number (MIDI note names) ---

    #[test]
    #[cfg(feature = "midi")]
    fn note_name_to_number_matches_general_midi_numbering() {
        // C4 = 60 = middle C, standard scientific-pitch-notation/General-
        // MIDI numbering - see note_number_from_dynamic's doc comment for
        // why this (not real hydra-midi's own doc comment, which
        // contradicts its own code) is the source of truth.
        assert_eq!(note_name_to_number("C4"), Some(60));
        assert_eq!(note_name_to_number("A4"), Some(69));
        assert_eq!(note_name_to_number("C0"), Some(12));
    }

    #[test]
    #[cfg(feature = "midi")]
    fn note_name_to_number_handles_sharps_and_flats() {
        assert_eq!(note_name_to_number("C#4"), Some(61));
        assert_eq!(note_name_to_number("Db4"), Some(61));
        assert_eq!(note_name_to_number("Gb3"), Some(54));
    }

    #[test]
    #[cfg(feature = "midi")]
    fn note_name_to_number_is_case_insensitive() {
        assert_eq!(note_name_to_number("c4"), Some(60));
        assert_eq!(note_name_to_number("a#4"), Some(70));
    }

    #[test]
    #[cfg(feature = "midi")]
    fn note_name_to_number_rejects_unrecognized_names() {
        assert_eq!(note_name_to_number("H4"), None);
        assert_eq!(note_name_to_number(""), None);
        assert_eq!(note_name_to_number("C"), None);
    }

    #[test]
    #[cfg(feature = "midi")]
    fn note_number_from_dynamic_passes_bare_numbers_through() {
        assert_eq!(note_number_from_dynamic(Dynamic::from_int(60)), 60);
        assert_eq!(note_number_from_dynamic(Dynamic::from_float(60.0)), 60);
    }

    // --- `_osc` (OSC input) ---

    #[test]
    #[cfg(feature = "osc")]
    fn osc_get_compiles_to_an_iosc_uniform_read() {
        let result = eval("solid(1,1,1,_osc.get(\"/hue\")).out()").unwrap();
        let glsl = result.shaders[0].as_ref().unwrap();
        assert!(glsl.contains("iOsc[0]"), "{glsl}");
    }

    #[test]
    #[cfg(feature = "osc")]
    fn osc_get_with_an_explicit_arg_index_still_reads_iosc() {
        let result = eval("solid(1,1,1,_osc.get(\"/xyz\", 2)).out()").unwrap();
        let glsl = result.shaders[0].as_ref().unwrap();
        assert!(glsl.contains("iOsc["), "{glsl}");
    }

    #[test]
    #[cfg(feature = "osc")]
    fn each_osc_get_call_site_claims_its_own_slot() {
        let result =
            eval("solid(1,1,1,_osc.get(\"/a\")).out(o0); solid(1,1,1,_osc.get(\"/b\")).out(o1)")
                .unwrap();
        let a = result.shaders[0].as_ref().unwrap();
        let b = result.shaders[1].as_ref().unwrap();
        assert!(a.contains("iOsc[0]"), "{a}");
        assert!(b.contains("iOsc[1]"), "{b}");
    }

    #[test]
    #[cfg(feature = "osc")]
    fn osc_start_pause_show_hide_are_accepted_without_erroring() {
        assert!(eval("_osc.start()").is_ok());
        assert!(eval("_osc.start(9000)").is_ok());
        assert!(eval("_osc.pause()").is_ok());
        assert!(eval("_osc.show()").is_ok());
        assert!(eval("_osc.hide()").is_ok());
    }

    #[test]
    #[cfg(feature = "osc")]
    fn osc_get_supports_range_and_scale_chaining() {
        let result = eval("solid(1,1,1,_osc.get(\"/hue\").range(0,1)).out()").unwrap();
        let glsl = result.shaders[0].as_ref().unwrap();
        assert!(glsl.contains("iOsc[0]"), "{glsl}");
    }
}
