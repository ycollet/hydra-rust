mod argtrunc;
mod arrow;
mod arrowfn;
mod asi;
pub mod audio;
mod autolet;
pub mod background_eval;
pub mod broadcast;
mod closurefn;
mod commaexpr;
mod commastmt;
#[cfg(feature = "mcp")]
pub mod control;
mod customfn;
mod destructure;
pub mod eval;
pub mod extended;
mod fmt;
mod forloop;
mod glsl;
mod ifstmt;
mod iife;
pub mod imageload;
mod increment;
#[cfg(feature = "javascript")]
pub mod javascript;
pub mod javascript_settings;
mod jsfunctions;
mod jskeywords;
mod kwargs;
mod mathjs;
pub mod midi;
mod modulation;
#[cfg(feature = "nsm")]
pub mod nsm;
mod numeric;
mod numlit;
mod objlit;
pub mod osc;
pub mod parameters;
mod patcall;
mod playback;
mod quotes;
pub mod renderer;
pub mod screen;
pub mod shader;
pub mod source;
mod srcscan;
pub mod stream;
mod ternary;
mod text;
pub mod video;
mod whitespace;

pub const DEFAULT_TEMPO: f32 = 30.0;

#[cfg(feature = "audio")]
pub use audio::AudioManager;
#[cfg(feature = "stream")]
pub use broadcast::BroadcastManager;
#[cfg(feature = "fft")]
pub use eval::AudioRequest;
#[cfg(feature = "stream")]
pub use eval::BroadcastRequest;
#[cfg(feature = "midi")]
pub use eval::MidiRequest;
#[cfg(feature = "osc")]
pub use eval::OscRequest;
#[cfg(any(
    feature = "screen",
    feature = "webcam",
    feature = "image_url",
    feature = "video",
    feature = "stream"
))]
pub use eval::SourceRequest;
#[cfg(feature = "fft")]
pub use eval::eval_with_audio_settings;
pub use eval::{EvalResult, RenderMode, eval, preprocess};
pub use fmt::format_code;
#[cfg(feature = "midi")]
pub use midi::MidiManager;
#[cfg(feature = "osc")]
pub use osc::OscManager;
pub use renderer::{RenderSnapshot, RenderUniforms, ShaderRenderer, render_multipass};
pub use source::SourceFrame;
#[cfg(feature = "webcam")]
pub use source::{CameraInfo, CameraStatus, SourceManager};
#[cfg(feature = "stream")]
pub use stream::StreamManager;
pub use text::TextData;
#[cfg(feature = "video")]
pub use video::VideoManager;
