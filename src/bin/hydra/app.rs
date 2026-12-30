use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use eframe::egui;
use egui::{Color32, FontId, TextBuffer};
#[cfg(feature = "audio")]
use hydra_rust::audio::AudioManager;
#[cfg(feature = "stream")]
use hydra_rust::broadcast::{BroadcastManager, capture_dimensions, push_owned_captured_frame};
#[cfg(feature = "audio")]
use hydra_rust::eval::AudioRequest;
#[cfg(feature = "stream")]
use hydra_rust::eval::BroadcastRequest;
#[cfg(feature = "midi")]
use hydra_rust::eval::MidiRequest;
#[cfg(feature = "osc")]
use hydra_rust::eval::OscRequest;
use hydra_rust::format_code;
#[cfg(feature = "image_url")]
use hydra_rust::imageload::ImageManager;
use hydra_rust::javascript_settings::JavascriptSettings;
#[cfg(feature = "midi")]
use hydra_rust::midi::MidiManager;
#[cfg(feature = "osc")]
use hydra_rust::osc::OscManager;
use hydra_rust::parameters::{Parameter, ParameterValues};
use hydra_rust::renderer::{self, RenderUniforms, ShaderRenderer};
#[cfg(feature = "screen")]
use hydra_rust::screen::{ScreenManager, ScreenStatus};
#[cfg(all(
    any(
        feature = "image_url",
        feature = "video",
        feature = "stream",
        feature = "screen"
    ),
    not(feature = "webcam")
))]
use hydra_rust::source::NUM_SOURCES;
#[cfg(feature = "webcam")]
use hydra_rust::source::{CameraStatus, NUM_SOURCES, SourceManager};
#[cfg(feature = "stream")]
use hydra_rust::stream::StreamManager;
#[cfg(feature = "video")]
use hydra_rust::video::VideoManager;

use crate::highlight::HydraHighlighter;

mod capabilities;
#[cfg(feature = "mcp")]
mod control;
mod editor;
mod gallery;
mod generator;
mod help;
#[cfg(all(test, target_os = "macos"))]
#[path = "../../../tests/support/native_gl.rs"]
mod native_gl;
mod resources;
#[cfg(all(test, not(feature = "audio")))]
mod sidebar_tests;
#[cfg(any(
    feature = "screen",
    feature = "webcam",
    feature = "image_url",
    feature = "video",
    feature = "stream"
))]
mod sources;
mod storage;
mod workspace;

#[cfg(test)]
use editor::{current_block, current_line, toggle_line_comments};
#[cfg(test)]
use storage::SLOTS_PER_BANK;
use storage::{
    Bank, BankFile, NUM_BANKS, Scene, ScriptLanguage, Session, SlotFile, wrap_bank_index,
};

/// Stable `egui::Id` salt for the code editor's `TextEdit`, so its cursor/
/// selection state can be looked up on demand (for `Ctrl`/`Cmd`+`Shift`+
/// `Enter`'s "evaluate selection") without threading an `Id` through the
/// struct.
const CODE_EDITOR_ID: &str = "hydra_code_editor";

fn parameter_snapshot<'a>(
    values: &'a ParameterValues,
    preset: Option<&'a (u64, ParameterValues)>,
    request: u64,
) -> &'a ParameterValues {
    // Keep saved code and its requested preset together while evaluation is pending.
    preset
        .filter(|(id, _)| *id == request)
        .map(|(_, values)| values)
        .unwrap_or(values)
}

#[cfg(feature = "nsm")]
pub struct ManagedSession {
    client: hydra_rust::nsm::NsmClient,
    session: Session,
}

#[cfg(all(feature = "nsm", feature = "audio"))]
impl ManagedSession {
    pub fn client_id(&self) -> &str {
        &self.client.client_id
    }
}

#[cfg(feature = "nsm")]
pub fn open_nsm() -> std::io::Result<Option<ManagedSession>> {
    let Some(client) = hydra_rust::nsm::NsmClient::from_env("Hydra") else {
        return Ok(None);
    };
    let result =
        hydra_rust::nsm::load(&client.project_dir.join("session.json")).and_then(|session| {
            std::fs::create_dir_all(&client.project_dir)?;
            Ok(session)
        });
    match result {
        Ok(session) => {
            client.reply("/nsm/client/open", Ok(()))?;
            Ok(Some(ManagedSession { client, session }))
        }
        Err(err) => {
            client.reply(
                "/nsm/client/open",
                Err(std::io::Error::other(err.to_string())),
            )?;
            Err(err)
        }
    }
}

pub struct HydraApp {
    performance: Option<Arc<std::sync::Mutex<super::perf_index::Recorder>>>,
    #[cfg(feature = "mcp")]
    control: Option<hydra_rust::control::Server>,
    #[cfg(feature = "mcp")]
    control_evaluation: Option<(u64, hydra_rust::control::Request)>,
    #[cfg(feature = "mcp")]
    control_capture: Option<control::Capture>,
    #[cfg(feature = "mcp")]
    control_gallery: (
        std::sync::mpsc::Sender<control::GalleryCompletion>,
        std::sync::mpsc::Receiver<control::GalleryCompletion>,
    ),
    #[cfg(feature = "mcp")]
    control_gallery_waiting: Vec<hydra_rust::control::Request>,
    gallery: gallery::Gallery,
    generator: generator::Generator,
    help: help::Help,
    parameters: Vec<Parameter>,
    parameter_values: ParameterValues,
    evaluation_id: u64,
    evaluation_reset_buffers: Option<u64>,
    parameter_preset: Option<(u64, ParameterValues)>,
    #[cfg(feature = "nsm")]
    nsm: Option<hydra_rust::nsm::NsmClient>,
    code: String,
    javascript: bool,
    javascript_module: bool,
    library_root: PathBuf,
    javascript_settings: JavascriptSettings,
    #[cfg(feature = "javascript")]
    javascript_settings_draft: JavascriptSettings,
    #[cfg(feature = "javascript")]
    javascript_reset_confirmation: bool,
    #[cfg(feature = "javascript")]
    javascript_initialized: bool,
    evaluator: hydra_rust::background_eval::BackgroundEvaluator,
    evaluation_empty: bool,
    #[cfg(feature = "javascript")]
    javascript_active: bool,
    #[cfg(feature = "javascript")]
    javascript_suspended: bool,
    #[cfg(feature = "javascript")]
    javascript_values: [f32; 128],
    renderer: Option<ShaderRenderer>,
    error: Option<(String, Instant)>,
    highlighter: HydraHighlighter,
    tempo: f32,
    font_size: f32,
    text_opacity: f32,
    editor_visible: bool,
    editor_opacity: f32,
    sidebar_open: bool,
    current_file: Option<PathBuf>,
    example_file: Option<PathBuf>,
    example_library_root: Option<PathBuf>,
    /// Do not run newly opened code before the user approves it.
    pending_confirmation: bool,
    /// Set by `Ctrl`/`Cmd`+`P`; consumed (and cleared) by the very next
    /// `paint_background` render-callback invocation, which reads back
    /// exactly what was just drawn to the window - before any UI layer
    /// (sidebar, code editor) is painted on top - and saves it as a PNG.
    pending_screenshot: bool,
    pending_buffer_clear: [bool; 4],
    last_buffer_clear: Option<Instant>,
    regions: Vec<hydra_rust::extended::Region>,
    region_sampling: hydra_rust::extended::RegionSampling,
    last_region_sample: Option<Instant>,
    region_values: Arc<std::sync::Mutex<Option<[f32; hydra_rust::extended::MAX_REGIONS]>>>,
    region_error: Arc<std::sync::Mutex<Option<String>>>,
    #[cfg(feature = "osc")]
    region_sender: hydra_rust::extended::RegionSender,
    banks: Vec<Bank>,
    current_bank: usize,
    /// The last slot recalled or saved to, for the sidebar's highlight -
    /// purely a UI cue, not otherwise load-bearing.
    active_slot: Option<usize>,
    /// Set from `-bs/--bank-save`; when present, `Alt+X` writes straight
    /// here instead of prompting a save dialog.
    bank_export_path: Option<PathBuf>,
    /// Set by a script's `setResolution(w, h)` (static numeric args only -
    /// see `dyn_as_static_u32` in eval.rs) - `None` means "no override,
    /// track the window size" (`paint_background`'s existing behavior).
    render_resolution_override: Option<(u32, u32)>,
    #[cfg(feature = "webcam")]
    source_manager: SourceManager,
    #[cfg(feature = "screen")]
    screen_manager: ScreenManager,
    #[cfg(feature = "screen")]
    screen_index_choices: [Option<(u32, u32)>; NUM_SOURCES],
    #[cfg(feature = "audio")]
    audio_manager: AudioManager,
    /// Toggled by a script's `a.show()`/`a.hide()` - see `show_audio_overlay`.
    #[cfg(feature = "audio")]
    audio_overlay_visible: bool,
    #[cfg(feature = "audio")]
    audio_bpm_sync: bool,
    /// This frame's FFT bins, cached from `paint_background`'s own poll so
    /// `show_audio_overlay` (called later, from `update()`) doesn't need to
    /// poll `audio_manager` a second time.
    #[cfg(feature = "audio")]
    last_fft: [f32; hydra_rust::audio::NUM_FFT_BINS],
    #[cfg(feature = "image_url")]
    image_manager: ImageManager,
    #[cfg(feature = "midi")]
    midi_manager: MidiManager,
    /// Toggled by a script's `midi.show()`/`midi.hide()` - see `show_midi_overlay`.
    #[cfg(feature = "midi")]
    midi_overlay_visible: bool,
    /// This frame's per-note velocity and per-CC value, cached from
    /// `paint_background`'s own poll - same reasoning as `last_fft`.
    #[cfg(feature = "midi")]
    last_midi_velocity: [f32; hydra_rust::midi::NUM_MIDI_NOTES],
    #[cfg(feature = "midi")]
    last_midi_cc: [f32; hydra_rust::midi::NUM_MIDI_CC],
    #[cfg(feature = "osc")]
    osc_manager: OscManager,
    /// Toggled by a script's `_osc.show()`/`_osc.hide()` - see `show_osc_overlay`.
    #[cfg(feature = "osc")]
    osc_overlay_visible: bool,
    #[cfg(feature = "video")]
    video_manager: VideoManager,
    #[cfg(feature = "stream")]
    stream_manager: StreamManager,
    #[cfg(feature = "stream")]
    broadcast_manager: BroadcastManager,
    /// Throttles how often `paint_background` reads the framebuffer back
    /// for `broadcast_manager` - a GPU readback is a real cost, not worth
    /// paying every render frame for a ~25fps encode target.
    #[cfg(feature = "stream")]
    last_broadcast_capture: Option<Instant>,
}

impl HydraApp {
    pub fn new(
        cc: &eframe::CreationContext,
        cli: super::CliArgs,
        performance: Option<super::perf_index::Config>,
        #[cfg(feature = "audio")] audio_manager: AudioManager,
        #[cfg(feature = "nsm")] managed: Option<ManagedSession>,
    ) -> Self {
        #[cfg(feature = "nsm")]
        let (nsm, session) = if performance.is_some() {
            (None, Session::default())
        } else {
            match managed {
                Some(managed) => (Some(managed.client), managed.session),
                None => (None, Session::load()),
            }
        };
        #[cfg(not(feature = "nsm"))]
        let session = if performance.is_some() {
            Session::default()
        } else {
            Session::load()
        };
        let mut app = Self::from_session(
            &cc.egui_ctx,
            cc.gl.clone(),
            cli,
            session,
            #[cfg(feature = "nsm")]
            nsm,
            #[cfg(feature = "audio")]
            audio_manager,
        );
        if let Some(config) = performance {
            app.code = config.script().unwrap().into();
            app.javascript = config.javascript;
            app.tempo = 120.0;
            app.sidebar_open = true;
            app.performance = Some(Arc::new(std::sync::Mutex::new(
                super::perf_index::Recorder::new(config),
            )));
            app.evaluate();
        }
        app
    }

    fn from_session(
        ctx: &egui::Context,
        gl: Option<Arc<glow::Context>>,
        cli: super::CliArgs,
        mut session: Session,
        #[cfg(feature = "nsm")] nsm: Option<hydra_rust::nsm::NsmClient>,
        #[cfg(feature = "audio")] audio_manager: AudioManager,
    ) -> Self {
        let super::CliArgs {
            input: file_arg,
            javascript,
            library_root,
            bank_save,
            bank_load,
            slot_save,
            slot_load,
            #[cfg(feature = "mcp")]
            mcp_port,
            ..
        } = cli;
        ctx.set_theme(egui::ThemePreference::Dark);
        if session.banks.len() != NUM_BANKS {
            session.banks = vec![Bank::default(); NUM_BANKS];
        }
        if session.current_bank >= NUM_BANKS {
            session.current_bank = 0;
        }
        for bank in &mut session.banks {
            bank.assign_legacy_language(ScriptLanguage::selected(session.javascript));
        }
        let cli_javascript = javascript || library_root.is_some();
        let file_is_module = file_arg
            .as_ref()
            .or(session.current_file.as_ref())
            .is_some_and(|path| path.extension().is_some_and(|extension| extension == "mjs"));
        let startup_javascript = cli_javascript || session.javascript;
        let startup_module = file_is_module || session.javascript_module;
        let mut app = Self {
            performance: None,
            #[cfg(feature = "mcp")]
            control: None,
            #[cfg(feature = "mcp")]
            control_evaluation: None,
            #[cfg(feature = "mcp")]
            control_capture: None,
            #[cfg(feature = "mcp")]
            control_gallery: std::sync::mpsc::channel(),
            #[cfg(feature = "mcp")]
            control_gallery_waiting: Vec::new(),
            parameters: Vec::new(),
            parameter_values: session.parameters,
            evaluation_id: 0,
            evaluation_reset_buffers: None,
            parameter_preset: None,
            #[cfg(feature = "nsm")]
            nsm,
            code: session.code,
            javascript: startup_javascript,
            javascript_module: startup_module,
            library_root: library_root
                .or(session.library_root)
                .unwrap_or_else(|| PathBuf::from(".")),
            #[cfg(feature = "javascript")]
            javascript_settings_draft: session.javascript_settings.clone(),
            javascript_settings: session.javascript_settings,
            #[cfg(feature = "javascript")]
            javascript_reset_confirmation: false,
            #[cfg(feature = "javascript")]
            javascript_initialized: false,
            evaluator: hydra_rust::background_eval::BackgroundEvaluator::new(),
            evaluation_empty: false,
            #[cfg(feature = "javascript")]
            javascript_active: false,
            #[cfg(feature = "javascript")]
            javascript_suspended: false,
            #[cfg(feature = "javascript")]
            javascript_values: [0.0; 128],
            renderer: gl.map(ShaderRenderer::new),
            error: None,
            highlighter: HydraHighlighter::new(),
            tempo: session.tempo,
            font_size: session.font_size,
            text_opacity: session.text_opacity,
            editor_visible: true,
            editor_opacity: 1.0,
            sidebar_open: false,
            help: help::Help::default(),
            gallery: gallery::Gallery::default(),
            generator: generator::Generator::default(),
            current_file: session.current_file,
            example_file: session.example_file,
            example_library_root: None,
            pending_confirmation: session.pending_confirmation,
            pending_screenshot: false,
            pending_buffer_clear: [false; 4],
            last_buffer_clear: None,
            regions: Vec::new(),
            region_values: Arc::new(std::sync::Mutex::new(None)),
            region_error: Arc::new(std::sync::Mutex::new(None)),
            region_sampling: Default::default(),
            last_region_sample: None,
            #[cfg(feature = "osc")]
            region_sender: hydra_rust::extended::RegionSender::default(),
            banks: session.banks,
            current_bank: session.current_bank,
            active_slot: None,
            bank_export_path: bank_save,
            render_resolution_override: None,
            #[cfg(feature = "webcam")]
            source_manager: SourceManager::new(),
            #[cfg(feature = "screen")]
            screen_manager: ScreenManager::new(),
            #[cfg(feature = "screen")]
            screen_index_choices: [None; NUM_SOURCES],
            #[cfg(feature = "audio")]
            audio_manager,
            #[cfg(feature = "audio")]
            audio_overlay_visible: false,
            #[cfg(feature = "audio")]
            audio_bpm_sync: false,
            #[cfg(feature = "audio")]
            last_fft: [0.0; hydra_rust::audio::NUM_FFT_BINS],
            #[cfg(feature = "image_url")]
            image_manager: ImageManager::new(),
            #[cfg(feature = "midi")]
            midi_manager: MidiManager::new(),
            #[cfg(feature = "midi")]
            midi_overlay_visible: false,
            #[cfg(feature = "midi")]
            last_midi_velocity: [0.0; hydra_rust::midi::NUM_MIDI_NOTES],
            #[cfg(feature = "midi")]
            last_midi_cc: [0.0; hydra_rust::midi::NUM_MIDI_CC],
            #[cfg(feature = "osc")]
            osc_manager: OscManager::new(),
            #[cfg(feature = "osc")]
            osc_overlay_visible: false,
            #[cfg(feature = "video")]
            video_manager: VideoManager::new(),
            #[cfg(feature = "stream")]
            stream_manager: StreamManager::new(),
            #[cfg(feature = "stream")]
            broadcast_manager: BroadcastManager::new(),
            #[cfg(feature = "stream")]
            last_broadcast_capture: None,
        };

        #[cfg(feature = "mcp")]
        if let Some(port) = mcp_port {
            let port: u16 = port.parse().expect("CLI port validation");
            let ctx = ctx.clone();
            let result = hydra_rust::control::Server::bind(
                ([127, 0, 0, 1], port).into(),
                Arc::new(move || ctx.request_repaint()),
            )
            .and_then(|mut server| {
                server.publish(hydra_rust::control::endpoint_path(port)?)?;
                Ok(server)
            });
            match result {
                Ok(server) => {
                    log::info!("Hydra MCP control listening on {}", server.endpoint.address);
                    app.control = Some(server);
                }
                Err(error) => Self::report_error(&mut app.error, format!("MCP control: {error}")),
            }
        }

        if let Some(path) = bank_load {
            match std::fs::read_to_string(&path).map(|s| {
                serde_json::from_str::<BankFile>(&s)
                    .map_err(|error| error.to_string())
                    .and_then(|file| file.into_bank(ScriptLanguage::selected(cli_javascript)))
            }) {
                Ok(Ok(bank)) => {
                    app.banks[app.current_bank] = bank;
                }
                Ok(Err(e)) => log::warn!("failed to parse bank {}: {e}", path.display()),
                Err(e) => log::warn!("failed to read bank {}: {e}", path.display()),
            }
        }

        let mut loaded_from_file = false;
        if let Some(path) = slot_load {
            match std::fs::read_to_string(&path).map(|s| {
                serde_json::from_str::<SlotFile>(&s)
                    .map_err(|error| error.to_string())
                    .and_then(|file| file.into_scene(ScriptLanguage::selected(cli_javascript)))
            }) {
                Ok(Ok(scene)) => {
                    app.parameter_values = scene.parameters;
                    app.code = scene.code;
                    app.javascript = scene.language == Some(ScriptLanguage::Javascript);
                    app.javascript_module = scene.module;
                    // Not a `.hydra` file - `Ctrl+S` shouldn't silently
                    // overwrite the `.shr` JSON with plain code text, so
                    // leave `current_file` unset (prompts for a new path).
                    app.current_file = None;
                    loaded_from_file = true;
                }
                Ok(Err(e)) => log::warn!("failed to parse slot {}: {e}", path.display()),
                Err(e) => log::warn!("failed to read slot {}: {e}", path.display()),
            }
        }
        if let Some(path) = file_arg {
            match std::fs::read_to_string(&path) {
                Ok(contents) => {
                    app.code = contents;
                    app.javascript = startup_javascript;
                    app.javascript_module = startup_module;
                    app.current_file = Some(path);
                    loaded_from_file = true;
                }
                Err(e) => log::warn!("failed to read {}: {e}", path.display()),
            }
        }

        if loaded_from_file {
            app.example_file = None;
            app.example_library_root = None;
            app.pending_confirmation = !app.code.is_empty();
        } else if !app.code.is_empty() && !app.pending_confirmation {
            app.evaluate();
        }
        #[cfg(feature = "nsm")]
        if app.nsm.is_some() {
            // Imported scripts belong to the managed project, not their original source file.
            app.current_file = None;
        }

        // `-ss/--slot-save`: snapshot whatever code the app is starting
        // with (restored session, `-sl`, or `-i` - in that increasing
        // order of precedence) out to this path once, right at launch.
        // There's no per-slot keybinding to defer to the way `-bs` defers
        // to `Alt+X`, so this just happens immediately instead.
        if let Some(path) = slot_save {
            let file = SlotFile {
                version: 3,
                code: app.code.clone(),
                language: Some(ScriptLanguage::selected(app.javascript)),
                module: app.module_mode(),
                parameters: app.parameter_values.clone(),
            };
            if let Ok(json) = serde_json::to_string_pretty(&file) {
                let _ = std::fs::write(&path, json);
            }
        }

        app
    }

    fn session(&self) -> Session {
        Session {
            parameters: parameter_snapshot(
                &self.parameter_values,
                self.parameter_preset.as_ref(),
                self.evaluation_id,
            )
            .clone(),
            code: self.code.clone(),
            javascript: self.javascript,
            javascript_module: self.javascript_module,
            library_root: Some(
                self.example_library_root
                    .as_ref()
                    .unwrap_or(&self.library_root)
                    .clone(),
            ),
            javascript_settings: self.javascript_settings.clone(),
            tempo: self.tempo,
            font_size: self.font_size,
            text_opacity: self.text_opacity,
            current_file: self.current_file.clone(),
            example_file: self.example_file.clone(),
            pending_confirmation: self.pending_confirmation,
            banks: self.banks.clone(),
            current_bank: self.current_bank,
        }
    }

    /// Loads slot `index`'s saved code (if any) into the editor and
    /// evaluates it immediately - as explicit a user action as `Ctrl+O`'s
    /// `load_file` (which also auto-evaluates with no confirmation gate).
    fn recall_slot(&mut self, index: usize) {
        if let Some(scene) = self.banks[self.current_bank].slots[index].clone() {
            self.code = scene.code;
            self.javascript = scene.language.unwrap_or_default() == ScriptLanguage::Javascript;
            self.javascript_module = scene.module;
            self.current_file = None;
            self.example_file = None;
            self.example_library_root = None;
            self.active_slot = Some(index);
            self.evaluate();
            self.parameter_preset = Some((self.evaluation_id, scene.parameters));
        }
    }

    fn module_mode(&self) -> bool {
        self.javascript
            && (self.javascript_module
                || self.current_file.as_ref().is_some_and(|path| {
                    path.extension().is_some_and(|extension| extension == "mjs")
                }))
    }

    /// Saves the editor's current code into slot `index` of the active bank.
    fn save_slot(&mut self, index: usize) {
        self.banks[self.current_bank].slots[index] = Some(Scene {
            code: self.code.clone(),
            language: Some(ScriptLanguage::selected(self.javascript)),
            module: self.module_mode(),
            parameters: parameter_snapshot(
                &self.parameter_values,
                self.parameter_preset.as_ref(),
                self.evaluation_id,
            )
            .clone(),
        });
        self.active_slot = Some(index);
    }

    fn cycle_bank(&mut self, delta: i32) {
        self.current_bank = wrap_bank_index(self.current_bank, delta, self.banks.len());
        self.active_slot = None;
    }

    /// Exports the active bank's 16 slots as a `.bhr` file - to
    /// `bank_export_path` (set via `-bs/--bank-save`) if given, otherwise
    /// via an interactive save dialog, mirroring `save_file`.
    fn export_bank(&mut self) {
        let path = self.bank_export_path.clone().or_else(|| {
            rfd::FileDialog::new()
                .add_filter("Hydra Bank", &["bhr"])
                .set_file_name("bank.bhr")
                .save_file()
        });
        if let Some(p) = path {
            let file = BankFile {
                version: 3,
                slots: self.banks[self.current_bank].slots.clone(),
            };
            if let Ok(json) = serde_json::to_string_pretty(&file) {
                let _ = std::fs::write(&p, json);
            }
        }
    }

    /// Imports a `.bhr` file into the active bank, replacing its 16 slots -
    /// mirrors `load_file`.
    fn import_bank(&mut self) {
        if let Some(p) = rfd::FileDialog::new()
            .add_filter("Hydra Bank", &["bhr"])
            .pick_file()
        {
            let result = std::fs::read_to_string(&p)
                .map_err(|error| error.to_string())
                .and_then(|contents| {
                    serde_json::from_str::<BankFile>(&contents).map_err(|error| error.to_string())
                })
                .and_then(|file| file.into_bank(ScriptLanguage::Rhai));
            match result {
                Ok(bank) => {
                    self.banks[self.current_bank] = bank;
                    self.active_slot = None;
                }
                Err(error) => {
                    log::error!("Bank import failed: {error}");
                    self.error = Some((error, Instant::now()));
                }
            }
        }
    }

    fn report_error(slot: &mut Option<(String, Instant)>, error: String) {
        log::error!("{error}");
        *slot = Some((error, Instant::now()));
    }

    fn evaluate(&mut self) {
        let code = self.code.clone();
        self.evaluate_code_with_reset(&code, true);
    }

    fn evaluate_code(&mut self, code: &str) {
        self.evaluate_code_with_reset(code, false);
    }

    fn evaluate_code_with_reset(&mut self, code: &str, reset_buffers: bool) {
        self.pending_confirmation = false;
        let Some(renderer) = &self.renderer else {
            return;
        };
        #[cfg(not(feature = "javascript"))]
        if self.javascript {
            self.error = Some((
                "JavaScript mode requires a build with --features javascript".into(),
                Instant::now(),
            ));
            return;
        }
        let mut request = hydra_rust::background_eval::EvalRequest::rhai(code);
        request.speed = renderer.playback_speed();
        #[cfg(feature = "audio")]
        {
            request.audio_settings = self.audio_manager.settings().clone();
        }
        #[cfg(feature = "javascript")]
        if self.javascript {
            request.fresh_javascript = self
                .example_library_root
                .as_ref()
                .is_some_and(|root| !self.javascript_initialized || *root != self.library_root);
            request.javascript = Some(hydra_rust::background_eval::JavascriptConfig {
                library_root: self
                    .example_library_root
                    .as_ref()
                    .unwrap_or(&self.library_root)
                    .clone(),
                settings: self.javascript_settings.clone(),
            });
            request.filename = self
                .current_file
                .as_ref()
                .or(self.example_file.as_ref())
                .map(|path| std::path::absolute(path).unwrap_or_else(|_| path.clone()));
            request.module = self.javascript_module;
        }
        self.evaluation_empty = code.is_empty() && !self.javascript;
        self.evaluation_id = self.evaluator.submit(request);
        self.evaluation_reset_buffers = reset_buffers.then_some(self.evaluation_id);
        self.parameter_preset = None;
    }

    fn poll_evaluation(&mut self) {
        use hydra_rust::background_eval::Completion;
        let Some(completion) = self.evaluator.poll() else {
            return;
        };
        match completion {
            Completion::Evaluated {
                id,
                javascript,
                uses_audio,
                uses_audio_bpm,
                result,
                #[cfg(feature = "javascript")]
                runtime_config,
            } => {
                let accepted =
                    self.apply_evaluation(id, javascript, uses_audio, uses_audio_bpm, result);
                if accepted && let Some(performance) = &self.performance {
                    let mut performance = performance.lock().unwrap();
                    self.render_resolution_override = Some(performance.config.size.into());
                    performance.activate();
                }
                #[cfg(feature = "mcp")]
                self.finish_control_evaluation(id, accepted);
                #[cfg(feature = "javascript")]
                if let Some(config) = runtime_config {
                    if accepted {
                        self.library_root = config.library_root;
                        self.javascript_settings = config.settings;
                    }
                    self.javascript_initialized = true;
                }
                #[cfg(not(feature = "javascript"))]
                let _ = accepted;
            }
            #[cfg(feature = "javascript")]
            Completion::Reset { result } => match result {
                Ok(config) => {
                    self.javascript_initialized = true;
                    self.javascript_settings = config.settings;
                    self.library_root = config.library_root;
                    self.javascript_active = false;
                    self.javascript_suspended = false;
                    self.error = None;
                }
                Err(error) => self.error = Some((error, Instant::now())),
            },
            Completion::Failed(error) => {
                #[cfg(feature = "mcp")]
                if let Some((_, request)) = self.control_evaluation.take() {
                    request.respond(Err(error.clone()));
                }
                #[cfg(feature = "javascript")]
                {
                    self.javascript_suspended = true;
                }
                self.error = Some((error, Instant::now()));
            }
        }
    }

    fn apply_evaluation(
        &mut self,
        id: u64,
        _javascript: bool,
        _uses_audio: bool,
        _uses_audio_bpm: bool,
        result: Result<Box<hydra_rust::EvalResult>, String>,
    ) -> bool {
        let Some(renderer) = &mut self.renderer else {
            self.evaluator.resolve(id, false);
            return false;
        };
        match result {
            Ok(mut result) => {
                let previous = self
                    .parameter_preset
                    .as_ref()
                    .filter(|(request, _)| *request == id)
                    .map(|(_, values)| values)
                    .unwrap_or(&self.parameter_values);
                let values = match ParameterValues::reconcile(&result.parameters, previous) {
                    Ok(values) => values,
                    Err(error) => {
                        self.evaluator.resolve(id, false);
                        Self::report_error(&mut self.error, error);
                        return false;
                    }
                };
                if self.evaluation_empty {
                    result.shaders[0] = Some(hydra_rust::shader::DEFAULT_SHADER.to_owned());
                }
                #[cfg(feature = "osc")]
                let (next_region_sender, output_errors) = {
                    let mut sender = hydra_rust::extended::RegionSender::default();
                    let errors = sender
                        .configure(&result.region_outputs, result.regions.len())
                        .err()
                        .into_iter()
                        .collect::<Vec<_>>();
                    (sender, errors)
                };
                #[cfg(not(feature = "osc"))]
                let output_errors = Vec::new();
                let errors = if output_errors.is_empty() {
                    renderer.compile_result_with_parameters_atomic(&result, &values)
                } else {
                    output_errors
                };
                if !errors.is_empty() {
                    let message = format!("shader compile error: {}", errors.join("; "));
                    self.evaluator.resolve(id, false);
                    Self::report_error(&mut self.error, message);
                    return false;
                }
                if self.evaluation_reset_buffers.take() == Some(id) {
                    self.pending_buffer_clear.fill(true);
                    #[cfg(feature = "audio")]
                    {
                        self.audio_overlay_visible = false;
                        self.audio_bpm_sync = false;
                    }
                }
                self.evaluator.resolve(id, true);
                self.parameters = result.parameters.clone();
                self.parameter_values = values;
                self.parameter_preset = None;
                renderer.apply_output_settings(&result);
                self.render_resolution_override = result.render_resolution;
                {
                    self.regions = result.regions.clone();
                    self.region_sampling = result.region_sampling;
                    self.last_region_sample = None;
                    *self.region_values.lock().unwrap() = None;
                    #[cfg(feature = "osc")]
                    {
                        self.region_sender = next_region_sender;
                    }
                    for (pending, clear) in self
                        .pending_buffer_clear
                        .iter_mut()
                        .zip(result.buffer_clear)
                    {
                        *pending |= clear;
                    }
                }
                #[cfg(feature = "stream")]
                match result.broadcast_request {
                    Some(BroadcastRequest::Start(port)) => {
                        renderer.cancel_capture_readback();
                        self.last_broadcast_capture = None;
                        self.broadcast_manager.start(port);
                    }
                    Some(BroadcastRequest::Stop) => {
                        renderer.cancel_capture_readback();
                        self.last_broadcast_capture = None;
                        self.broadcast_manager.stop();
                    }
                    None => {}
                }
                #[cfg(any(
                    feature = "screen",
                    feature = "webcam",
                    feature = "image_url",
                    feature = "video",
                    feature = "stream"
                ))]
                for req in &result.source_requests {
                    if let Some(slot) = sources::apply_request(
                        req,
                        #[cfg(feature = "webcam")]
                        &mut self.source_manager,
                        #[cfg(feature = "image_url")]
                        &mut self.image_manager,
                        #[cfg(feature = "video")]
                        &mut self.video_manager,
                        #[cfg(feature = "stream")]
                        &mut self.stream_manager,
                        #[cfg(feature = "screen")]
                        &mut self.screen_manager,
                    ) {
                        renderer.clear_source(slot);
                    }
                }
                #[cfg(feature = "audio")]
                {
                    self.audio_bpm_sync |= (_javascript && _uses_audio_bpm)
                        || result.shaders.iter().any(|shader| {
                            shader
                                .as_deref()
                                .is_some_and(|shader| shader.contains("iAudioRhythm.z"))
                        });
                    // Only open the microphone once a script is actually
                    // known to use it - either by calling one of the
                    // setters below, or by reading audio signals (which
                    // compile straight to GLSL uniform references,
                    // with no AudioRequest of its own to detect it by).
                    // Merely having the `audio` feature compiled in must
                    // not, by itself, start capturing audio.
                    let uses_audio = !result.audio_requests.is_empty()
                        || result.shaders.iter().any(|s| {
                            s.as_deref()
                                .is_some_and(|s| s.contains("iFft[") || s.contains("iAudioRhythm."))
                        });
                    #[cfg(feature = "javascript")]
                    let uses_audio = uses_audio || (_javascript && _uses_audio);
                    if uses_audio {
                        self.audio_manager.ensure_started();
                    }
                    for req in &result.audio_requests {
                        match req {
                            AudioRequest::Show => self.audio_overlay_visible = true,
                            AudioRequest::Hide => self.audio_overlay_visible = false,
                            _ => {
                                if let Err(error) = self.audio_manager.apply_request(req) {
                                    Self::report_error(&mut self.error, error);
                                }
                            }
                        }
                    }
                }
                // Unlike audio (which lazily starts on inferred usage - see
                // above), real hydra-midi requires an explicit
                // `midi.start()` call before anything works, so `Start` is
                // just another queued request here, no heuristic needed.
                #[cfg(feature = "midi")]
                for req in &result.midi_requests {
                    match req {
                        MidiRequest::Start => self.midi_manager.ensure_started(),
                        MidiRequest::Pause => self.midi_manager.pause(),
                        MidiRequest::SetCcSmooth { index, factor } => {
                            self.midi_manager.set_cc_smooth(*index, *factor);
                        }
                        MidiRequest::Bind { slot, binding } => {
                            if let Err(error) = self.midi_manager.bind(*slot, binding.clone()) {
                                Self::report_error(&mut self.error, error);
                            }
                        }
                        MidiRequest::FilteredAdsrSlot {
                            slot,
                            note,
                            filter,
                            adsr,
                        } => {
                            self.midi_manager.set_filtered_adsr_slot(
                                *slot,
                                *note,
                                filter.clone(),
                                *adsr,
                            );
                        }
                        MidiRequest::AdsrSlot {
                            slot,
                            note,
                            a,
                            d,
                            s,
                            r,
                        } => {
                            self.midi_manager
                                .set_adsr_slot(*slot, *note, *a, *d, *s, *r);
                        }
                        MidiRequest::Show => self.midi_overlay_visible = true,
                        MidiRequest::Hide => self.midi_overlay_visible = false,
                    }
                }
                #[cfg(feature = "osc")]
                for req in &result.osc_requests {
                    match req {
                        OscRequest::Start(port) => self.osc_manager.ensure_started(*port),
                        OscRequest::Pause => self.osc_manager.pause(),
                        OscRequest::Bind {
                            slot,
                            address,
                            arg_index,
                        } => {
                            self.osc_manager
                                .bind_slot(*slot, address.clone(), *arg_index);
                        }
                        OscRequest::Show => self.osc_overlay_visible = true,
                        OscRequest::Hide => self.osc_overlay_visible = false,
                    }
                }
                #[cfg(feature = "javascript")]
                {
                    self.javascript_initialized |= _javascript;
                    self.javascript_active = _javascript;
                    self.javascript_suspended = false;
                }
                self.pending_screenshot |= result.screencap;
                self.error = None;
                true
            }
            Err(e) => {
                log::error!("patch eval error: {e}");
                self.error = Some((e, Instant::now()));
                false
            }
        }
    }

    fn save_file(&mut self) {
        #[cfg(feature = "nsm")]
        if let Some(client) = &self.nsm {
            if let Err(err) =
                hydra_rust::nsm::save(&client.project_dir.join("session.json"), &self.session())
            {
                log::error!("NSM save failed: {err}");
                self.error = Some((format!("NSM save failed: {err}"), Instant::now()));
            }
            return;
        }
        let path = if let Some(ref p) = self.current_file {
            Some(p.clone())
        } else {
            rfd::FileDialog::new()
                .add_filter("Hydra scripts", &["hydra", "js", "mjs"])
                .set_file_name(if self.javascript {
                    "patch.js"
                } else {
                    "patch.hydra"
                })
                .save_file()
        };
        if let Some(p) = path {
            let _ = std::fs::write(&p, &self.code);
            self.current_file = Some(p);
            self.example_file = None;
            self.example_library_root = None;
        }
    }

    fn load_file(&mut self) {
        let path = rfd::FileDialog::new()
            .add_filter("Hydra scripts", &["hydra", "js", "mjs"])
            .pick_file();
        if let Some(p) = path
            && let Ok(contents) = std::fs::read_to_string(&p)
        {
            self.code = contents;
            self.javascript_module = p.extension().is_some_and(|extension| extension == "mjs");
            self.current_file = Some(p);
            self.example_file = None;
            self.example_library_root = None;
            #[cfg(feature = "nsm")]
            if self.nsm.is_some() {
                self.current_file = None;
            }
            self.evaluate();
        }
    }

    fn load_example(&mut self, example: help::Example) {
        self.code = example.script.code;
        self.javascript = example.script.javascript;
        self.javascript_module = example.script.module;
        self.current_file = None;
        self.example_file = Some(example.filename);
        self.example_library_root = example.library_root;
        self.active_slot = None;
        self.editor_visible = true;
        self.pending_confirmation = !self.code.is_empty();
    }

    fn paint_background(&mut self, ctx: &egui::Context) {
        let Some(renderer) = &mut self.renderer else {
            return;
        };

        ctx.request_repaint();
        let rect = ctx.available_rect();
        let time = renderer.playback_time();
        let ppp = ctx.pixels_per_point();
        let res_w = (rect.width() * ppp) as u32;
        let res_h = (rect.height() * ppp) as u32;
        // A script's `setResolution(w, h)` overrides the *buffers'* own
        // render resolution, independent of the window's actual size -
        // the final display quad below still blits into the real window
        // viewport regardless, so this naturally upscales/downscales like
        // real hydra.js's own low-res/pixelation trick.
        let (buf_w, buf_h) = self.render_resolution_override.unwrap_or((res_w, res_h));

        let mouse = ctx.input(|i| {
            i.pointer.hover_pos().map_or([0.0, 0.0], |pos| {
                [
                    ((pos.x - rect.min.x) / rect.width()).clamp(0.0, 1.0),
                    (1.0 - (pos.y - rect.min.y) / rect.height()).clamp(0.0, 1.0),
                ]
            })
        });

        if let Err(error) = renderer.ensure_resolution_checked(buf_w, buf_h) {
            Self::report_error(&mut self.error, error);
            return;
        }
        let buffers_to_clear = std::mem::take(&mut self.pending_buffer_clear);
        if buffers_to_clear.iter().any(|clear| *clear) {
            renderer.clear_buffers(buffers_to_clear);
            self.last_buffer_clear = Some(Instant::now());
        }
        if let Some(error) = self.region_error.lock().unwrap().take() {
            Self::report_error(&mut self.error, error);
        }
        let region_sample = *self.region_values.lock().unwrap();
        let region_values = region_sample.unwrap_or([0.0; hydra_rust::extended::MAX_REGIONS]);
        #[cfg(feature = "osc")]
        if region_sample.is_some()
            && let Err(error) = self.region_sender.send(&region_values)
        {
            Self::report_error(&mut self.error, error);
        }

        #[cfg(feature = "webcam")]
        for slot in 0..NUM_SOURCES {
            if let Some(frame) = self.source_manager.poll(slot) {
                renderer.upload_source(slot, &frame);
            }
        }
        #[cfg(feature = "webcam")]
        if let Some(error) = self.source_manager.take_error() {
            Self::report_error(&mut self.error, error);
        }
        #[cfg(feature = "image_url")]
        for slot in 0..NUM_SOURCES {
            sources::poll_image(
                &mut self.image_manager,
                slot,
                |frame| renderer.upload_source(slot, frame),
                #[cfg(feature = "webcam")]
                &mut self.source_manager,
                #[cfg(feature = "video")]
                &mut self.video_manager,
                #[cfg(feature = "stream")]
                &mut self.stream_manager,
                #[cfg(feature = "screen")]
                &mut self.screen_manager,
            );
        }
        #[cfg(feature = "image_url")]
        if let Some(error) = self.image_manager.take_error() {
            self.error = Some((error, Instant::now()));
        }
        #[cfg(feature = "video")]
        for slot in 0..NUM_SOURCES {
            if let Some(frame) = self.video_manager.poll(slot) {
                renderer.upload_source(slot, &frame);
            }
        }
        #[cfg(feature = "stream")]
        for slot in 0..NUM_SOURCES {
            if let Some(frame) = self.stream_manager.poll(slot) {
                renderer.upload_source(slot, &frame);
            }
        }
        #[cfg(feature = "screen")]
        {
            for slot in 0..NUM_SOURCES {
                if let Some(frame) = self.screen_manager.poll(slot) {
                    renderer.upload_source(slot, &frame);
                }
            }
            if let Some(error) = self.screen_manager.take_error() {
                Self::report_error(&mut self.error, error);
            }
        }

        #[cfg(feature = "audio")]
        let fft = self.audio_manager.poll();
        #[cfg(not(feature = "audio"))]
        let fft = [0.0; hydra_rust::audio::NUM_FFT_BINS];
        #[cfg(feature = "audio")]
        let audio = self.audio_manager.features();
        #[cfg(not(feature = "audio"))]
        let audio = hydra_rust::audio::AudioFeatures::default();
        #[cfg(feature = "audio")]
        {
            self.last_fft = fft;
            self.tempo = detected_audio_tempo(self.tempo, self.audio_bpm_sync, audio.bpm);
            if let Some(error) = self.audio_manager.take_error() {
                self.error = Some((error, Instant::now()));
            }
        }

        #[cfg(feature = "midi")]
        let midi_frame = self.midi_manager.poll();
        #[cfg(feature = "midi")]
        {
            self.last_midi_velocity = midi_frame.velocity;
            self.last_midi_cc = midi_frame.cc;
        }
        #[cfg(not(feature = "midi"))]
        let midi_frame = {
            struct EmptyMidiFrame {
                values: [f32; hydra_rust::midi::NUM_MIDI_VALUES],
                note: [f32; hydra_rust::midi::NUM_MIDI_NOTES],
                velocity: [f32; hydra_rust::midi::NUM_MIDI_NOTES],
                cc: [f32; hydra_rust::midi::NUM_MIDI_CC],
                cc_smoothed: [f32; hydra_rust::midi::NUM_MIDI_CC],
                envelope: [f32; hydra_rust::midi::NUM_MIDI_ENVELOPES],
                aftertouch: [f32; hydra_rust::midi::NUM_MIDI_NOTES],
                channel_aftertouch: f32,
            }
            EmptyMidiFrame {
                values: [0.0; hydra_rust::midi::NUM_MIDI_VALUES],
                note: [0.0; hydra_rust::midi::NUM_MIDI_NOTES],
                velocity: [0.0; hydra_rust::midi::NUM_MIDI_NOTES],
                cc: [0.0; hydra_rust::midi::NUM_MIDI_CC],
                cc_smoothed: [0.0; hydra_rust::midi::NUM_MIDI_CC],
                envelope: [0.0; hydra_rust::midi::NUM_MIDI_ENVELOPES],
                aftertouch: [0.0; hydra_rust::midi::NUM_MIDI_NOTES],
                channel_aftertouch: 0.0,
            }
        };

        #[cfg(feature = "osc")]
        let osc_frame_values = self.osc_manager.poll().values;
        #[cfg(not(feature = "osc"))]
        let osc_frame_values = [0.0; hydra_rust::osc::NUM_OSC_SLOTS];

        #[cfg(feature = "javascript")]
        if self.javascript_active && !self.javascript_suspended {
            let input = hydra_rust::javascript::JavascriptFrame {
                regions: region_values,
                time,
                resolution: [buf_w as f32, buf_h as f32],
                mouse,
                beat: time * (self.tempo / 60.0),
                tempo: self.tempo,
                phase: 0.0,
                fft,
                audio_onset: audio.onset,
                audio_beat: audio.beat,
                audio_bpm: audio.bpm,
                #[cfg(feature = "midi")]
                midi_values: midi_frame.values,
                #[cfg(feature = "midi")]
                midi_envelope: midi_frame.envelope,
                #[cfg(feature = "osc")]
                osc: osc_frame_values,
            };
            if let Some(completion) = self.evaluator.poll_frame() {
                #[cfg(feature = "audio")]
                let frame_succeeded = completion.values.is_ok();
                match completion.values {
                    Ok(values) => {
                        self.javascript_values = values;
                        if let Err(error) = renderer.set_playback_speed(completion.speed) {
                            Self::report_error(&mut self.error, error);
                            self.javascript_suspended = true;
                        }
                    }
                    Err(error) => {
                        self.javascript_suspended = true;
                        log::error!("JavaScript frame error: {error}");
                        self.error = Some((error, Instant::now()));
                    }
                }
                #[cfg(feature = "audio")]
                if completion.uses_audio {
                    self.audio_manager.ensure_started();
                }
                #[cfg(feature = "audio")]
                if frame_succeeded {
                    self.audio_bpm_sync |= completion.uses_audio_bpm;
                }
            }
            if !self.javascript_suspended {
                self.evaluator.frame(input);
            }
        }

        // Poll every active update, but limit new capture submissions to 25 frames per second.
        #[cfg(feature = "stream")]
        let submit_broadcast = self.broadcast_manager.needs_capture()
            && self
                .last_broadcast_capture
                .is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(40));
        #[cfg(feature = "stream")]
        let broadcast_sink = if self.broadcast_manager.needs_capture() {
            match capture_dimensions(res_w, res_h).and_then(|size| renderer.prepare_capture(size)) {
                Ok(()) => {
                    if submit_broadcast {
                        self.last_broadcast_capture = Some(Instant::now());
                    }
                    self.broadcast_manager.frame_sink()
                }
                Err(error) => {
                    Self::report_error(&mut self.error, error);
                    None
                }
            }
        } else {
            None
        };

        let take_screenshot = std::mem::take(&mut self.pending_screenshot);
        #[cfg(feature = "mcp")]
        let control_capture = self
            .control_capture
            .as_ref()
            .map(|capture| capture.result.clone());

        let snap = renderer.snapshot();
        let ping = renderer.ping().clone();
        let uniforms = RenderUniforms {
            region_values,
            time,
            resolution: [buf_w as f32, buf_h as f32],
            mouse,
            beat: time * (self.tempo / 60.0),
            tempo: self.tempo,
            phase: 0.0,
            fft,
            audio,
            midi_note: midi_frame.note,
            midi_velocity: midi_frame.velocity,
            midi_cc: midi_frame.cc,
            midi_cc_smoothed: midi_frame.cc_smoothed,
            midi_envelope: midi_frame.envelope,
            midi_aftertouch: midi_frame.aftertouch,
            midi_channel_aftertouch: midi_frame.channel_aftertouch,
            midi_values: midi_frame.values,
            osc: osc_frame_values,
            #[cfg(feature = "javascript")]
            javascript_values: self.javascript_values,
            #[cfg(not(feature = "javascript"))]
            javascript_values: [0.0; 128],
        };

        let regions = self.regions.clone();
        let region_sampling = self.region_sampling;
        let now = Instant::now();
        let sample_regions =
            !regions.is_empty() && region_sampling.due(self.last_region_sample, now);
        if sample_regions {
            self.last_region_sample = Some(now);
        }
        let region_values = self.region_values.clone();
        let region_error = self.region_error.clone();
        let performance = self.performance.clone();
        let cb = eframe::egui_glow::CallbackFn::new(move |_info, painter| {
            renderer::render_multipass(painter.gl(), &snap, &ping, uniforms);
            #[cfg(feature = "mcp")]
            if let Some(result) = &control_capture {
                let mut result = result.lock().unwrap();
                if result.is_none() {
                    match renderer::read_control_capture_async(
                        painter.gl(),
                        &snap,
                        [res_w, res_h],
                        true,
                    ) {
                        Ok(Some((width, height, pixels))) => {
                            *result = Some(Ok(hydra_rust::control::Frame {
                                width,
                                height,
                                pixels,
                            }));
                        }
                        Ok(None) => {}
                        Err(error) => *result = Some(Err(error)),
                    }
                }
            }
            if !regions.is_empty() && (sample_regions || region_sampling.asynchronous) {
                let sampled = if region_sampling.asynchronous {
                    renderer::read_regions_async(
                        painter.gl(),
                        &snap,
                        &ping,
                        [buf_w, buf_h],
                        &regions,
                        sample_regions,
                    )
                } else {
                    renderer::read_regions(painter.gl(), &snap, &ping, [buf_w, buf_h], &regions)
                        .map(Some)
                };
                match sampled {
                    Ok(Some(values)) => *region_values.lock().unwrap() = Some(values),
                    Ok(None) => {}
                    Err(error) => {
                        *region_values.lock().unwrap() = None;
                        *region_error.lock().unwrap() = Some(error);
                    }
                }
            }
            #[cfg(feature = "stream")]
            if let Some(sink) = &broadcast_sink {
                match renderer::read_capture_async(
                    painter.gl(),
                    &snap,
                    [res_w, res_h],
                    submit_broadcast,
                ) {
                    Ok(Some((width, height, pixels))) => {
                        push_owned_captured_frame(sink, width, height, pixels)
                    }
                    Ok(None) => {}
                    Err(error) => *region_error.lock().unwrap() = Some(error),
                }
            }
            if take_screenshot {
                // Same reasoning as the broadcast readback above: this runs
                // on the background layer, before the sidebar/editor UI
                // layers are painted, so the capture is the bare render -
                // no menu/overlay in it.
                use glow::HasContext;
                let gl = painter.gl();
                let mut buf = vec![0u8; (res_w * res_h * 3) as usize];
                unsafe {
                    let alignment = gl.get_parameter_i32(glow::PACK_ALIGNMENT);
                    gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
                    gl.read_pixels(
                        0,
                        0,
                        res_w as i32,
                        res_h as i32,
                        glow::RGB,
                        glow::UNSIGNED_BYTE,
                        glow::PixelPackData::Slice(Some(&mut buf)),
                    );
                    gl.pixel_store_i32(glow::PACK_ALIGNMENT, alignment);
                }
                save_screenshot(res_w, res_h, &buf);
            }
            if let Some(performance) = &performance {
                performance.lock().unwrap().observe(Instant::now());
            }
        });

        let painter = ctx.layer_painter(egui::LayerId::background());
        painter.add(egui::PaintCallback {
            rect,
            callback: Arc::new(cb),
        });
    }

    #[cfg(feature = "javascript")]
    fn reset_javascript(&mut self) {
        let settings = self.javascript_settings_draft.clone();
        self.evaluator
            .reset(hydra_rust::background_eval::JavascriptConfig {
                library_root: self.library_root.clone(),
                settings,
            });
        self.javascript_reset_confirmation = false;
    }

    fn show_sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::right("options")
            .default_width(300.0)
            .min_width(260.0)
            .resizable(true)
            .show(ctx, |ui| {
                let scroll = egui::ScrollArea::vertical().auto_shrink([false, false]);
                scroll.show(ui, |ui| {
                    ui.heading("Options");
                    if ui.button("Help (F1)").clicked() {
                        self.help.open = true;
                    }
                    if ui.button("Script gallery (F2)").clicked() {
                        self.gallery.open = true;
                    }
                    if ui.button("Random script generator (F3)").clicked() {
                        self.generator.open = true;
                    }
                    if ui
                        .button("Reset buffers")
                        .on_hover_text(
                            "Clear o0-o3 and their history. The script keeps running and can immediately redraw the image.",
                        )
                        .clicked()
                    {
                        self.pending_buffer_clear.fill(true);
                    }
                    if self
                        .last_buffer_clear
                        .is_some_and(|when| when.elapsed().as_secs_f32() < 2.0)
                    {
                        ui.small("Buffers reset; script still running.");
                    }
                    ui.add_space(8.0);
                    #[cfg(feature = "javascript")]
                    {
                        ui.checkbox(&mut self.javascript, "JavaScript scripting");
                        ui.add_enabled(
                            self.javascript,
                            egui::Checkbox::new(
                                &mut self.javascript_module,
                                "Evaluate as a module",
                            ),
                        );
                        ui.small("Evaluate to apply a language change.");
                        ui.small(format!("Libraries: {}", self.library_root.display()));
                        if self.javascript && !self.javascript_active && self.javascript_initialized
                        {
                            ui.small("Evaluate to activate this JavaScript interpreter.");
                        }
                        if self.javascript_suspended {
                            ui.colored_label(
                                Color32::RED,
                                "Callbacks paused. Fix the script and evaluate.",
                            );
                        }
                        if ui.button("Reset JavaScript interpreter").clicked() {
                            self.javascript_settings_draft = self.javascript_settings.clone();
                            self.javascript_reset_confirmation = true;
                        }
                        ui.collapsing("JavaScript runtime limits", |ui| {
                            let settings = &mut self.javascript_settings_draft;
                            ui.label("Time (ms)");
                            ui.add(
                                egui::Slider::new(&mut settings.execution_ms, 1..=2000),
                            );
                            ui.label("Heap (MiB)");
                            ui.add(
                                egui::Slider::new(&mut settings.memory_mib, 8..=256),
                            );
                            ui.label("Stack (KiB)");
                            ui.add(
                                egui::Slider::new(&mut settings.stack_kib, 128..=2048),
                            );
                            ui.label("Script (KiB)");
                            ui.add(
                                egui::Slider::new(&mut settings.script_kib, 1..=4096),
                            );
                            ui.label("Library (KiB)");
                            ui.add(
                                egui::Slider::new(&mut settings.library_kib, 1..=4096),
                            );
                            ui.label("Loaded (MiB)");
                            ui.add(
                                egui::Slider::new(&mut settings.loaded_mib, 1..=64),
                            );
                            ui.label("Promise jobs");
                            ui.add(
                                egui::Slider::new(&mut settings.pending_jobs, 1..=4096),
                            );
                            ui.small("Applying limits resets JavaScript state.");
                            if ui.button("Apply limits and reset").clicked() {
                                self.javascript_reset_confirmation = true;
                            }
                        });
                        if self.javascript_reset_confirmation {
                            ui.colored_label(
                                Color32::YELLOW,
                                "Clear JavaScript variables, libraries, and modules?",
                            );
                            ui.small(
                                "Current shaders keep their last callback values until evaluation.",
                            );
                            ui.horizontal(|ui| {
                                if ui.button("Reset now").clicked() {
                                    self.reset_javascript();
                                }
                                if ui.button("Cancel").clicked() {
                                    self.javascript_reset_confirmation = false;
                                }
                            });
                        }
                        ui.add_space(8.0);
                    }
                    #[cfg(not(feature = "javascript"))]
                    if self.javascript {
                        ui.colored_label(Color32::RED, "JavaScript support is not compiled in.");
                        if ui.button("Use Rhai instead").clicked() {
                            self.javascript = false;
                        }
                    }

                    ui.label("Tempo (BPM)");
                    ui.add(egui::Slider::new(&mut self.tempo, 20.0..=300.0));
                    #[cfg(feature = "audio")]
                    if self.audio_bpm_sync {
                        ui.small("Tempo follows a.bpm");
                    }

                    #[cfg(feature = "audio")]
                    {
                        ui.add_space(4.0);
                        ui.label("Audio gain");
                        let mut gain = self.audio_manager.input_gain();
                        let changed = ui
                            .add(egui::Slider::new(&mut gain, 0.0..=10.0).suffix("x"))
                            .on_hover_text("Amplify audio input before analysis for a.fft and audio rhythm detection.")
                            .changed();
                        let reset = ui.button("Reset gain").clicked();
                        if (changed || reset)
                            && let Err(error) = self.audio_manager.set_input_gain(
                                if reset { 1.0 } else { gain },
                            )
                        {
                            Self::report_error(&mut self.error, error);
                        }
                    }

                    ui.add_space(4.0);
                    ui.label("Font size");
                    ui.add(egui::Slider::new(&mut self.font_size, 10.0..=40.0));

                    ui.add_space(4.0);
                    ui.label("Text opacity");
                    ui.add(egui::Slider::new(&mut self.text_opacity, 0.0..=1.0));

                    ui.add_space(4.0);
                    ui.checkbox(&mut self.editor_visible, "Editor visible");
                    self.show_performance_workspace(ui);

                    ui.add_space(12.0);
                    ui.separator();
                    ui.add_space(4.0);

                    #[cfg(feature = "webcam")]
                    {
                        ui.horizontal(|ui| {
                            ui.label("Cameras");
                            if ui.small_button("Refresh").clicked() {
                                self.source_manager.refresh_cameras();
                            }
                        });
                        let cameras = self.source_manager.cameras();
                        if cameras.is_empty() {
                            ui.small("No cameras found");
                        } else {
                            for cam in cameras {
                                ui.small(format!("[{}] {}", cam.index, cam.name));
                            }
                        }

                        ui.add_space(4.0);
                        for slot in 0..NUM_SOURCES {
                            match self.source_manager.status(slot) {
                                CameraStatus::Idle => {}
                                CameraStatus::Opening { camera_index } => {
                                    ui.small(format!("s{slot}: opening cam {camera_index}..."));
                                }
                                CameraStatus::Active {
                                    camera_name,
                                    width,
                                    height,
                                    ..
                                } => {
                                    ui.small(format!("s{slot}: {camera_name} ({width}x{height})"));
                                }
                                CameraStatus::Error { message, .. } => {
                                    ui.colored_label(
                                        Color32::from_rgb(255, 80, 80),
                                        format!("s{slot}: {message}"),
                                    );
                                }
                            }
                        }
                    }

                    ui.add_space(12.0);
                    ui.separator();
                    ui.add_space(4.0);
                    #[cfg(feature = "screen")]
                    {
                        ui.label("Screen capture");
                        let picker = ScreenManager::uses_desktop_picker();
                        for slot in 0..NUM_SOURCES {
                            let status = self.screen_manager.status(slot);
                            if status == ScreenStatus::Idle {
                                self.screen_index_choices[slot] = None;
                                continue;
                            }
                            let current = self.screen_manager.screen_index(slot).unwrap_or_default();
                            let mut index = self.screen_index_choices[slot]
                                .filter(|(captured, _)| *captured == current)
                                .map_or(current, |(_, choice)| choice);
                            ui.horizontal_wrapped(|ui| {
                                match status {
                                    ScreenStatus::Starting => { ui.small(format!("s{slot}: requesting screen access...")); }
                                    ScreenStatus::Active { width, height } => { ui.small(format!("s{slot}: screen {width}x{height}")); }
                                    ScreenStatus::Error(error) => { ui.colored_label(Color32::YELLOW, error); }
                                    ScreenStatus::Idle => {}
                                }
                                if ui.small_button(format!("Stop s{slot}")).clicked() {
                                    self.screen_manager.stop(slot);
                                    self.screen_index_choices[slot] = None;
                                }
                            });
                            ui.push_id(("screen_selection", slot), |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    if !picker && ui.add(egui::DragValue::new(&mut index).prefix("Screen ")).on_hover_text("Screen 0 is the primary display.").changed() {
                                        self.screen_index_choices[slot] = Some((current, index));
                                    }
                                    if ui.small_button("Change screen")
                                        .on_hover_text("Stop this capture and select a screen again.")
                                        .clicked()
                                    {
                                        self.screen_manager.restart_screen(slot, if picker { 0 } else { index });
                                        self.screen_index_choices[slot] = None;
                                    }
                                });
                            });
                        }
                        ui.add_space(8.0);
                    }
                    ui.label(format!("Bank {} / {NUM_BANKS}", self.current_bank + 1));
                    ui.horizontal_wrapped(|ui| {
                        let slots = self.banks[self.current_bank].slots.clone();
                        for (i, slot) in slots.iter().enumerate() {
                            let label = format!("{i:X}");
                            let filled = slot.is_some();
                            let active = self.active_slot == Some(i);
                            let color = if active {
                                Color32::from_rgb(255, 255, 255)
                            } else if filled {
                                Color32::from_rgb(255, 0, 200)
                            } else {
                                Color32::from_gray(90)
                            };
                            let response = ui.add(
                                egui::Button::new(egui::RichText::new(label).color(color)).small(),
                            );
                            if response.clicked() {
                                // Mirror the Alt(+Shift)+<hex> keyboard shortcuts: a plain click
                                // recalls the slot, Shift+click saves the editor's current code
                                // into it. Without this, mouse-only users had no way to save at
                                // all - clicking a slot always overwrote the editor, silently
                                // discarding any code that was never bound to a slot yet (e.g.
                                // typed before ever using the keyboard shortcut).
                                if ui.input(|i| i.modifiers.shift) {
                                    self.save_slot(i);
                                } else {
                                    self.recall_slot(i);
                                }
                            }
                            response.on_hover_text("Click: recall  •  Shift+click: save");
                        }
                    });

                    ui.add_space(12.0);
                    ui.separator();
                    if let Some(ref p) = self.current_file {
                        ui.small(
                            p.file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .to_string(),
                        );
                    }
                    ui.add_space(4.0);
                    ui.scope(|ui| {
                        if let Some(font) =
                            ui.style_mut().text_styles.get_mut(&egui::TextStyle::Small)
                        {
                            font.size += 2.0;
                        }
                        ui.small("Tab — toggle this panel");
                        ui.small("Ctrl+Enter — evaluate line");
                        ui.small("Alt+Enter — evaluate block");
                        ui.small("Ctrl+Shift+Enter — evaluate all, reset buffers");
                        ui.small("Ctrl+Alt+Enter — evaluate selection");
                        ui.small("Ctrl+Shift+H — toggle editor");
                        ui.small("Ctrl+S — save");
                        ui.small("Ctrl+O — open");
                        ui.small("Ctrl+P / Ctrl+Shift+S — screenshot");
                        ui.small("Ctrl+/ — toggle comment");
                        ui.small("Ctrl+Shift+F — format code");
                        ui.small("Alt+0-9/A-F — recall slot");
                        ui.small("Alt+Shift+0-9/A-F — save slot");
                        ui.small("Alt+Left/Right — cycle bank");
                        ui.small("Alt+X / Alt+I — export/import bank");
                    });
                });
            });
    }

    /// Persistent (non-fading, unlike `show_error_toast`) banner shown
    /// while a gallery or command-line file hasn't been explicitly run
    /// yet - see the `pending_confirmation` field doc comment.
    fn show_pending_confirmation_banner(&self, ctx: &egui::Context) {
        if !self.pending_confirmation {
            return;
        }
        egui::Area::new(egui::Id::new("pending_confirmation_banner"))
            .anchor(egui::Align2::CENTER_TOP, [0.0, 20.0])
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(60, 45, 0, 200))
                    .inner_margin(egui::Margin::symmetric(12, 6))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(
                                "Loaded from file, not yet run (it may access your camera/mic) - press Ctrl+Shift+Enter to run it",
                            )
                            .color(Color32::from_rgb(255, 200, 100))
                            .monospace(),
                        );
                    });
            });
    }

    /// A script's `a.show()`/`a.hide()` toggle this - a small bar-graph
    /// overlay of the current FFT bins, standing in for real hydra.js's own
    /// on-screen debug graph (which draws directly onto the canvas the
    /// visuals render to; nothing else here draws into the GL output, so
    /// this is a separate egui overlay instead).
    ///
    /// This overlay shows relative loudness on a dB (logarithmic) scale
    /// rather than `a.fft[i]`'s own raw linear amplitude - human hearing
    /// (and the visual "punch" a script's own audio-reactivity usually
    /// wants to convey) is much closer to logarithmic than linear, so a
    /// linear bar graph makes quiet-but-audible detail invisible at the
    /// bottom of the scale. This only affects this on-screen graph -
    /// `a.fft[i]` itself, read by scripts, is untouched (its own scale is
    /// deliberately kept unchanged for compatibility with existing sketches
    /// already tuned against it).
    #[cfg(feature = "audio")]
    fn show_audio_overlay(&self, ctx: &egui::Context) {
        if !self.audio_overlay_visible {
            return;
        }
        // Below this, a bin is drawn at the very bottom of the graph -
        // a fairly generous floor (rather than e.g. a "true" digital-audio
        // -96dB floor) since these are already-smoothed, already-scaled FFT
        // magnitudes, not raw sample values - quiet bins routinely sit
        // much closer to 0dB than a full-range signal would.
        const DB_FLOOR: f32 = -48.0;

        egui::Area::new(egui::Id::new("audio_fft_overlay"))
            .anchor(egui::Align2::LEFT_BOTTOM, [20.0, -20.0])
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(0, 0, 0, 160))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new("a.fft (dB)")
                                .small()
                                .color(Color32::from_gray(200)),
                        );
                        let n = self.audio_manager.settings().bin_count();
                        // A little taller than a purely linear graph would
                        // need, so the 0dB reference line has clear room
                        // above the tallest bar instead of sitting flush
                        // against the frame's own top edge.
                        let (rect, _) = ui.allocate_exact_size(
                            egui::vec2(8.0 * n as f32 * 2.0, 48.0),
                            egui::Sense::hover(),
                        );
                        let painter = ui.painter();

                        let line_y = rect.top() + 8.0;
                        let graph_top = line_y + 3.0;
                        let graph_height = rect.bottom() - graph_top;
                        let bar_w = rect.width() / n as f32;

                        for (i, v) in self.last_fft[..n].iter().enumerate() {
                            let x0 = rect.left() + i as f32 * bar_w;
                            let cell = egui::Rect::from_min_max(
                                egui::pos2(x0 + 1.0, graph_top),
                                egui::pos2(x0 + bar_w - 1.0, rect.bottom()),
                            );
                            painter.rect_stroke(
                                cell,
                                0.0,
                                egui::Stroke::new(1.0_f32, Color32::from_gray(90)),
                                egui::StrokeKind::Inside,
                            );

                            // 20*log10(amplitude): 0dB at unity amplitude,
                            // negative below it - the standard amplitude-
                            // to-dB conversion (power would use 10*log10
                            // instead, but these are FFT magnitudes, i.e.
                            // amplitudes, not power values).
                            let db = 20.0 * v.max(1e-6).log10();
                            let normalized = ((db - DB_FLOOR) / -DB_FLOOR).clamp(0.0, 1.0);
                            let h = normalized * graph_height;
                            let bar = egui::Rect::from_min_max(
                                egui::pos2(cell.left() + 1.0, rect.bottom() - h),
                                egui::pos2(cell.right() - 1.0, rect.bottom()),
                            );
                            painter.rect_filled(bar, 0.0, Color32::from_rgb(80, 220, 255));
                        }

                        // 0dB reference line - unity amplitude, the level
                        // every bin's own height is measured against.
                        painter.hline(
                            rect.left()..=rect.right(),
                            line_y,
                            egui::Stroke::new(1.0_f32, Color32::from_rgb(255, 180, 60)),
                        );
                        painter.text(
                            egui::pos2(rect.right(), line_y - 1.0),
                            egui::Align2::RIGHT_BOTTOM,
                            "0dB",
                            FontId::proportional(9.0),
                            Color32::from_rgb(255, 180, 60),
                        );
                    });
            });
    }

    /// A script's `midi.show()`/`midi.hide()` toggle this - lists
    /// currently-held notes (with velocity) and non-zero CC values. Real
    /// hydra-midi's own monitor is a scrolling log of raw incoming
    /// messages; this shows the current state instead, which is simpler to
    /// implement and just as useful for confirming a controller is
    /// connected and being read correctly.
    #[cfg(feature = "midi")]
    fn show_midi_overlay(&self, ctx: &egui::Context) {
        if !self.midi_overlay_visible {
            return;
        }
        egui::Area::new(egui::Id::new("midi_monitor_overlay"))
            .anchor(egui::Align2::RIGHT_BOTTOM, [-20.0, -20.0])
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(0, 0, 0, 160))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new("MIDI")
                                .small()
                                .color(Color32::from_gray(200)),
                        );
                        let mut any = false;
                        for (note, v) in self.last_midi_velocity.iter().enumerate() {
                            if *v > 0.0 {
                                any = true;
                                ui.small(format!("note {note}: {v:.2}"));
                            }
                        }
                        for (idx, v) in self.last_midi_cc.iter().enumerate() {
                            if *v > 0.0 {
                                any = true;
                                ui.small(format!("cc {idx}: {v:.2}"));
                            }
                        }
                        if !any {
                            ui.small("(no input yet)");
                        }
                    });
            });
    }

    /// A script's `_osc.show()`/`_osc.hide()` toggle this - lists every
    /// OSC address received so far and its latest arguments, the same
    /// "current state" snapshot treatment `show_midi_overlay` gives MIDI.
    #[cfg(feature = "osc")]
    fn show_osc_overlay(&mut self, ctx: &egui::Context) {
        if !self.osc_overlay_visible {
            return;
        }
        egui::Area::new(egui::Id::new("osc_monitor_overlay"))
            .anchor(egui::Align2::RIGHT_BOTTOM, [-20.0, -20.0])
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(0, 0, 0, 160))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new("OSC")
                                .small()
                                .color(Color32::from_gray(200)),
                        );
                        let entries = self.osc_manager.monitor_snapshot();
                        if entries.is_empty() {
                            ui.small("(no input yet)");
                        }
                        for (address, args) in entries.iter() {
                            let args_str = args
                                .iter()
                                .map(|v| format!("{v:.3}"))
                                .collect::<Vec<_>>()
                                .join(", ");
                            ui.small(format!("{address}: [{args_str}]"));
                        }
                    });
            });
    }

    fn show_error_toast(&mut self, ctx: &egui::Context) {
        let Some((msg, when)) = &self.error else {
            return;
        };
        let elapsed = when.elapsed().as_secs_f32();
        if elapsed > 5.0 {
            self.error = None;
            return;
        }

        let alpha = if elapsed > 4.0 {
            ((5.0 - elapsed) * 255.0) as u8
        } else {
            255
        };

        let msg = msg.clone();
        egui::Area::new(egui::Id::new("error_toast"))
            .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -20.0])
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(40, 0, 0, alpha / 2))
                    .inner_margin(egui::Margin::symmetric(12, 6))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(&msg)
                                .color(Color32::from_rgba_unmultiplied(255, 80, 80, alpha))
                                .monospace(),
                        );
                    });
            });
    }

    fn show_editor(&mut self, ctx: &egui::Context) {
        let opacity = self.editor_opacity;

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                if opacity <= 0.0 {
                    return;
                }

                let a = |base: u8| -> u8 { (base as f32 * opacity) as u8 };

                let v = ui.visuals_mut();
                v.extreme_bg_color = Color32::TRANSPARENT;
                v.widgets.inactive.bg_fill = Color32::TRANSPARENT;
                v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                v.widgets.hovered.bg_fill = Color32::from_white_alpha(a(20));
                v.widgets.active.bg_fill = Color32::from_white_alpha(a(30));
                v.selection.bg_fill = Color32::from_rgba_unmultiplied(80, 80, 200, a(100));
                v.override_text_color = Some(Color32::from_white_alpha(a(255)));

                let font_id = FontId::monospace(self.font_size);
                let highlighter = &self.highlighter;
                let font_clone = font_id.clone();
                let text_bg_alpha = (self.text_opacity * 255.0 * opacity) as u8;
                let text_bg = Color32::from_black_alpha(text_bg_alpha);
                let mut layouter = move |ui: &egui::Ui, text: &dyn TextBuffer, _wrap_width: f32| {
                    let job = highlighter.layout_job(text.as_str(), &font_clone, text_bg);
                    ui.fonts_mut(|f| f.layout_job(job))
                };

                let available = ui.available_size();
                ui.add_sized(
                    available,
                    egui::TextEdit::multiline(&mut self.code)
                        .id(egui::Id::new(CODE_EDITOR_ID))
                        .font(font_id)
                        .desired_width(f32::INFINITY)
                        .layouter(&mut layouter),
                );
            });
    }
}

/// Converts a packed bottom-up `RGB8` framebuffer readback (OpenGL's
/// `read_pixels` convention: row 0 is the bottom of the image) into a
/// top-down PNG file named `hydra_screenshot_DD_MM_YYYY.png` in the current
/// directory - adding a numeric suffix (`_1`, `_2`, ...) if that name is
/// already taken (e.g. a second screenshot on the same day).
fn save_screenshot(width: u32, height: u32, bottom_up_rgb: &[u8]) {
    let row_bytes = (width * 3) as usize;
    let mut pixels = vec![0u8; bottom_up_rgb.len()];
    for y in 0..height as usize {
        let src = &bottom_up_rgb[y * row_bytes..(y + 1) * row_bytes];
        let dst_row = height as usize - 1 - y;
        pixels[dst_row * row_bytes..(dst_row + 1) * row_bytes].copy_from_slice(src);
    }

    let (year, month, day) = civil_date_today();
    let base = format!("hydra_screenshot_{day:02}_{month:02}_{year:04}");
    let mut path = PathBuf::from(format!("{base}.png"));
    let mut suffix = 1;
    while path.exists() {
        path = PathBuf::from(format!("{base}_{suffix}.png"));
        suffix += 1;
    }

    match image::save_buffer(&path, &pixels, width, height, image::ColorType::Rgb8) {
        Ok(()) => log::info!("saved screenshot to {}", path.display()),
        Err(e) => log::error!("failed to save screenshot {}: {e}", path.display()),
    }
}

/// Today's UTC calendar date as `(year, month, day)`, computed from scratch
/// (Howard Hinnant's `civil_from_days` algorithm) to avoid pulling in a
/// date/time crate for just a screenshot filename.
fn civil_date_today() -> (i64, u32, u32) {
    let days_since_epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64 / 86_400)
        .unwrap_or(0);
    civil_from_days(days_since_epoch)
}

/// Howard Hinnant's `civil_from_days`: days since the 1970-01-01 Unix epoch
/// (negative for earlier dates) to a proleptic-Gregorian `(year, month,
/// day)`.
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    let year = if month <= 2 { y + 1 } else { y };
    (year, month, day)
}

impl eframe::App for HydraApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(feature = "mcp")]
        self.poll_control(ctx);
        self.poll_evaluation();
        if let Some(performance) = &self.performance {
            let mut performance = performance.lock().unwrap();
            if performance.complete() || self.error.is_some() {
                let graphics = if let Some(gl) = _frame.gl() {
                    use glow::HasContext;
                    unsafe {
                        serde_json::json!({
                            "vendor": gl.get_parameter_string(glow::VENDOR),
                            "renderer": gl.get_parameter_string(glow::RENDERER),
                            "version": gl.get_parameter_string(glow::VERSION),
                            "window_pixels": [
                                ctx.viewport_rect().width() * ctx.pixels_per_point(),
                                ctx.viewport_rect().height() * ctx.pixels_per_point(),
                            ],
                            "editor_visible": self.editor_visible,
                            "sidebar_visible": self.sidebar_open,
                        })
                    }
                } else {
                    serde_json::Value::Null
                };
                if let Err(error) = performance.write(
                    "desktop_paint",
                    graphics,
                    self.error.as_ref().map(|(error, _)| error.as_str()),
                ) {
                    log::error!("Performance report failed: {error}");
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
        }
        self.paint_background(ctx);
        self.gallery.handle_shortcuts(ctx);
        self.help.handle_shortcuts(ctx);
        self.generator.handle_shortcuts(ctx);
        let viewer_keyboard = self.help.captures_keyboard(ctx)
            || self.gallery.captures_keyboard(ctx)
            || self.generator.captures_keyboard(ctx);

        // Keep the active slot's persisted content in sync with the
        // editor's live code every frame - otherwise recalling a
        // different slot, cycling banks, opening a different file, or
        // quitting the app would all silently discard an unsaved
        // in-progress edit, since none of those explicitly save back to
        // the slot being left. Cheap: only actually clones/writes when
        // the code has changed since the last frame.
        if let Some(idx) = self.active_slot
            && self.banks[self.current_bank].slots[idx]
                .as_ref()
                .is_none_or(|scene| {
                    scene.code != self.code
                        || scene.language != Some(ScriptLanguage::selected(self.javascript))
                        || scene.module != self.module_mode()
                })
        {
            self.save_slot(idx);
        }
        #[cfg(feature = "nsm")]
        if let Some(client) = &self.nsm
            && let Err(err) = client.poll_save(|| {
                hydra_rust::nsm::save(&client.project_dir.join("session.json"), &self.session())
            })
        {
            log::error!("NSM communication failed: {err}");
            self.error = Some((format!("NSM: {err}"), Instant::now()));
        }

        let is_mac = ctx.os().is_mac();
        let cmd = |i: &egui::InputState, key: egui::Key| {
            !viewer_keyboard
                && i.key_pressed(key)
                && if is_mac {
                    i.modifiers.mac_cmd
                } else {
                    i.modifiers.ctrl
                }
        };

        // Mirrors upstream Hydra's own CodeMirror keymap
        // (`src/views/editor/keymaps.js`) as closely as egui's modifier
        // model allows: `Ctrl`/`Cmd`+`Enter` evaluates just the current
        // line, `Alt`+`Enter` evaluates the current blank-line-delimited
        // "block", and `Ctrl`/`Cmd`+`Shift`+`Enter` evaluates the whole
        // script (upstream's `editor: eval all`). `Ctrl`/`Cmd`+`Alt`+`Enter`
        // isn't an upstream shortcut - it's where this project's own
        // selection-eval feature (added before these upstream bindings)
        // moved to, since `Ctrl`/`Cmd`+`Shift`+`Enter` was needed for
        // "eval all" instead.
        if let Some(mods) = ctx
            .input(|i| (!viewer_keyboard && i.key_pressed(egui::Key::Enter)).then_some(i.modifiers))
        {
            let primary = if is_mac { mods.mac_cmd } else { mods.ctrl };
            if primary && mods.shift {
                self.evaluate();
            } else if primary && mods.alt {
                self.evaluate_selection(ctx);
            } else if primary {
                self.evaluate_line(ctx);
            } else if mods.alt {
                self.evaluate_block(ctx);
            }
        }
        if ctx.input(|i| cmd(i, egui::Key::S) && !i.modifiers.shift) {
            self.save_file();
        }
        if ctx.input(|i| cmd(i, egui::Key::O)) {
            self.load_file();
        }
        // `Ctrl`/`Cmd`+`P` is this project's original screenshot shortcut;
        // `Ctrl`/`Cmd`+`Shift`+`S` is upstream Hydra's own `screencap`
        // binding, added as a second way to trigger the same action.
        if ctx.input(|i| cmd(i, egui::Key::P) || (cmd(i, egui::Key::S) && i.modifiers.shift)) {
            self.pending_screenshot = true;
        }
        if ctx.input(|i| cmd(i, egui::Key::Slash)) {
            self.toggle_comment_selection(ctx);
        }
        // `Ctrl`/`Cmd`+`Shift`+`F` - upstream Hydra's own `editor: format
        // code`, which always reformats the whole script, never a
        // selection.
        if ctx.input(|i| cmd(i, egui::Key::F) && i.modifiers.shift) {
            if self.javascript {
                let message = "The built-in formatter supports Rhai sketches, not JavaScript.";
                log::warn!("{message}");
                self.error = Some((message.into(), Instant::now()));
            } else {
                self.code = format_code(&self.code);
            }
        }
        if ctx.input(|i| {
            !viewer_keyboard
                && i.key_pressed(egui::Key::H)
                && i.modifiers.shift
                && if is_mac {
                    i.modifiers.mac_cmd
                } else {
                    i.modifiers.ctrl
                }
        }) {
            self.editor_visible = !self.editor_visible;
        }
        if !viewer_keyboard && ctx.input(|i| i.key_pressed(egui::Key::Tab)) {
            self.sidebar_open = !self.sidebar_open;
        }

        // Scene-bank shortcuts (ported from HYDRACTRL's own bank system,
        // github.com/dxviie/HYDRACTRL): Alt+0-9/A-F recalls slot 0-F (hex)
        // in the active bank, Alt+Shift+<same> saves the current code into
        // it instead, Alt+Left/Right cycles between the 4 banks, and
        // Alt+X/Alt+I export/import the active bank as a `.bhr` file.
        if !viewer_keyboard && ctx.input(|i| i.modifiers.alt) {
            // Alt/Option is reserved for the bank shortcuts below - on
            // some keyboard layouts, Option(+Shift)+digit is an OS-level
            // dead-key/symbol composition (e.g. producing "≠", "»", ...),
            // which would otherwise also get typed into the code editor
            // as a stray character. Drop any composed text for as long as
            // Alt is held so only the shortcut itself fires.
            ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Text(_))));

            const HEX_KEYS: [(egui::Key, usize); 16] = [
                (egui::Key::Num0, 0),
                (egui::Key::Num1, 1),
                (egui::Key::Num2, 2),
                (egui::Key::Num3, 3),
                (egui::Key::Num4, 4),
                (egui::Key::Num5, 5),
                (egui::Key::Num6, 6),
                (egui::Key::Num7, 7),
                (egui::Key::Num8, 8),
                (egui::Key::Num9, 9),
                (egui::Key::A, 10),
                (egui::Key::B, 11),
                (egui::Key::C, 12),
                (egui::Key::D, 13),
                (egui::Key::E, 14),
                (egui::Key::F, 15),
            ];
            for (key, idx) in HEX_KEYS {
                let (pressed, shift) = ctx.input(|i| (i.key_pressed(key), i.modifiers.shift));
                if pressed {
                    if shift {
                        self.save_slot(idx);
                    } else {
                        self.recall_slot(idx);
                    }
                }
            }
            if ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
                self.cycle_bank(-1);
            }
            if ctx.input(|i| i.key_pressed(egui::Key::ArrowRight)) {
                self.cycle_bank(1);
            }
            if ctx.input(|i| i.key_pressed(egui::Key::X)) {
                self.export_bank();
            }
            if ctx.input(|i| i.key_pressed(egui::Key::I)) {
                self.import_bank();
            }
        }

        self.editor_opacity = if self.editor_visible { 1.0 } else { 0.0 };

        if self.sidebar_open {
            self.show_sidebar(ctx);
        }

        self.show_editor(ctx);
        if let Some(example) = self.help.show(ctx, self.javascript, self.code.is_empty()) {
            self.load_example(example);
        }
        if let Some(example) =
            self.gallery
                .show(ctx, self.javascript, _frame.gl(), self.code.is_empty())
        {
            self.load_example(example);
        }
        if let Some(error) = self.gallery.take_error() {
            Self::report_error(&mut self.error, error);
        }
        if let Some(action) = self.generator.show(ctx, self.javascript, _frame.gl()) {
            let (code, javascript, evaluate) = match action {
                generator::Action::Load { code, javascript } => (code, javascript, false),
                generator::Action::Evaluate { code, javascript } => (code, javascript, true),
            };
            self.code = code;
            self.javascript = javascript;
            self.javascript_module = false;
            self.current_file = None;
            self.example_file = None;
            self.example_library_root = None;
            self.active_slot = None;
            self.editor_visible = true;
            self.pending_confirmation = true;
            if evaluate {
                self.evaluate();
            }
        }
        self.show_error_toast(ctx);
        self.show_pending_confirmation_banner(ctx);
        #[cfg(feature = "audio")]
        self.show_audio_overlay(ctx);
        #[cfg(feature = "midi")]
        self.show_midi_overlay(ctx);
        #[cfg(feature = "osc")]
        self.show_osc_overlay(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&glow::Context>) {
        // Release preview resources before the graphics context closes.
        self.gallery.release_graphics();
        self.generator.release_graphics();
        if let Some(renderer) = &mut self.renderer {
            renderer.cancel_capture_readback();
        }
        #[cfg(feature = "webcam")]
        self.source_manager.stop_all();
        #[cfg(feature = "video")]
        self.video_manager.stop_all();
        #[cfg(feature = "screen")]
        self.screen_manager.stop_all();
        #[cfg(feature = "stream")]
        self.stream_manager.stop_all();
        #[cfg(feature = "stream")]
        self.broadcast_manager.stop();
        #[cfg(feature = "nsm")]
        if self.nsm.is_some() {
            return;
        }
        if self.performance.is_none() {
            self.session().save();
        }
    }
}

#[cfg(feature = "audio")]
fn detected_audio_tempo(current: f32, enabled: bool, detected: f32) -> f32 {
    if enabled && detected.is_finite() && detected > 0.0 {
        detected
    } else {
        current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "audio")]
    #[test]
    fn detected_tempo_requires_opt_in_and_preserves_last_tempo_when_unknown() {
        assert_eq!(detected_audio_tempo(120.0, true, 137.5), 137.5);
        assert_eq!(detected_audio_tempo(120.0, false, 137.5), 120.0);
        for unknown in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(detected_audio_tempo(137.5, true, unknown), 137.5);
        }
    }

    #[test]
    fn civil_from_days_matches_known_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        assert_eq!(civil_from_days(20_734), (2026, 10, 8));
    }

    #[test]
    fn wrap_bank_index_moves_forward_and_back() {
        assert_eq!(wrap_bank_index(0, 1, 4), 1);
        assert_eq!(wrap_bank_index(1, -1, 4), 0);
    }

    #[test]
    fn wrap_bank_index_wraps_at_both_ends() {
        assert_eq!(wrap_bank_index(0, -1, 4), 3);
        assert_eq!(wrap_bank_index(3, 1, 4), 0);
    }

    #[test]
    fn toggle_line_comments_comments_a_single_selected_line() {
        let code = "osc(10).out()";
        let (new_code, lo, hi) = toggle_line_comments(code, 0, code.chars().count());
        assert_eq!(new_code, "// osc(10).out()");
        assert_eq!(&new_code[lo..hi], "// osc(10).out()");
    }

    #[test]
    fn toggle_line_comments_uncomments_when_already_commented() {
        let code = "// osc(10).out()";
        let (new_code, _, _) = toggle_line_comments(code, 0, code.chars().count());
        assert_eq!(new_code, "osc(10).out()");
    }

    #[test]
    fn toggle_line_comments_round_trips() {
        let code = "osc(10).out()";
        let (commented, lo, hi) = toggle_line_comments(code, 0, code.len());
        let (back, _, _) = toggle_line_comments(&commented, lo, hi);
        assert_eq!(back, code);
    }

    #[test]
    fn toggle_line_comments_covers_every_touched_line_from_a_partial_selection() {
        let code = "osc(10)\n  .out()\nrender()";
        // Selection only spans into the first two lines' content.
        let lo = 2; // inside "osc(10)"
        let hi = 10; // inside "  .out()"
        let (new_code, _, _) = toggle_line_comments(code, lo, hi);
        assert_eq!(new_code, "// osc(10)\n  // .out()\nrender()");
    }

    #[test]
    fn toggle_line_comments_leaves_blank_lines_alone() {
        let code = "osc(10)\n\n.out()";
        let (new_code, _, _) = toggle_line_comments(code, 0, code.chars().count());
        assert_eq!(new_code, "// osc(10)\n\n// .out()");
    }

    #[test]
    fn toggle_line_comments_with_no_selection_toggles_the_cursor_line_only() {
        let code = "osc(10)\n.out()";
        let (new_code, _, _) = toggle_line_comments(code, 3, 3);
        assert_eq!(new_code, "// osc(10)\n.out()");
    }

    #[test]
    fn toggle_line_comments_preserves_indentation() {
        let code = "  osc(10).out()";
        let (new_code, _, _) = toggle_line_comments(code, 0, code.chars().count());
        assert_eq!(new_code, "  // osc(10).out()");
        let (back, _, _) = toggle_line_comments(&new_code, 0, new_code.chars().count());
        assert_eq!(back, code);
    }

    #[test]
    fn current_line_returns_the_line_containing_the_cursor() {
        let code = "osc(10)\n.rotate(0.1)\n.out()";
        assert_eq!(current_line(code, 0), "osc(10)");
        assert_eq!(current_line(code, 10), ".rotate(0.1)");
        assert_eq!(current_line(code, code.chars().count()), ".out()");
    }

    #[test]
    fn current_line_on_a_blank_line_is_empty() {
        let code = "osc(10)\n\n.out()";
        assert_eq!(current_line(code, 8), "");
    }

    #[test]
    fn current_block_expands_through_non_blank_neighbors_until_a_blank_line() {
        let code = "osc(10)\n.rotate(0.1)\n.out()\n\nsrc(o0).out(o1)";
        // cursor on the middle line of the first block
        assert_eq!(current_block(code, 10), "osc(10)\n.rotate(0.1)\n.out()");
        // cursor inside the second (single-line) block
        assert_eq!(current_block(code, code.len() - 3), "src(o0).out(o1)");
    }

    #[test]
    fn current_block_on_a_blank_line_is_empty_not_the_whole_file() {
        let code = "osc(10).out()\n\nsrc(o0).out(o1)";
        assert_eq!(current_block(code, 14), "");
    }

    #[test]
    fn current_block_at_file_boundaries_stops_at_start_and_end() {
        let code = "osc(10)\n.out()";
        assert_eq!(current_block(code, 0), code);
        assert_eq!(current_block(code, code.chars().count()), code);
    }

    #[test]
    fn saving_during_preset_evaluation_keeps_requested_values_with_the_scene() {
        let live: ParameterValues = serde_json::from_str(r#"{"Frequency":8}"#).unwrap();
        let requested: ParameterValues = serde_json::from_str(r#"{"Frequency":30}"#).unwrap();
        let pending = (7, requested.clone());
        assert_eq!(parameter_snapshot(&live, Some(&pending), 7), &requested);
        assert_eq!(parameter_snapshot(&live, Some(&pending), 8), &live);
        assert_eq!(parameter_snapshot(&live, None, 7), &live);
        assert_eq!(live.get("Frequency"), Some(8.0));
    }

    #[test]
    fn bank_file_round_trips_through_json() {
        let file = BankFile {
            version: 3,
            slots: vec![
                Some(Scene {
                    code: "osc(60).out()".into(),
                    language: Some(ScriptLanguage::Javascript),
                    module: true,
                    parameters: serde_json::from_str(r#"{"frequency":23.5}"#).unwrap(),
                }),
                None,
                None,
            ],
        };
        let json = serde_json::to_string(&file).unwrap();
        let parsed: BankFile = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.version, 3);
        assert_eq!(parsed.slots, file.slots);
    }

    #[test]
    fn slot_file_round_trips_through_json() {
        let file = SlotFile {
            version: 3,
            code: "osc(60).out()".to_string(),
            language: Some(ScriptLanguage::Javascript),
            module: true,
            parameters: serde_json::from_str(r#"{"frequency":23.5}"#).unwrap(),
        };
        let json = serde_json::to_string(&file).unwrap();
        let parsed: SlotFile = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.version, 3);
        assert_eq!(parsed.code, file.code);
        assert_eq!(parsed.language, file.language);
        assert_eq!(parsed.module, file.module);
        assert_eq!(parsed.parameters, file.parameters);
        let scene = parsed.into_scene(ScriptLanguage::Rhai).unwrap();
        assert_eq!(scene.parameters, file.parameters);
    }

    #[test]
    fn bank_defaults_to_sixteen_empty_slots() {
        let bank = Bank::default();
        assert_eq!(bank.slots.len(), SLOTS_PER_BANK);
        assert!(bank.slots.iter().all(Option::is_none));
    }

    #[test]
    fn legacy_scenes_inherit_language_without_overwriting_tagged_scenes() {
        let mut bank: Bank = serde_json::from_str(
            r#"{"slots":["osc(1).out()",{"code":"osc(2).out()","language":"rhai"},null]}"#,
        )
        .unwrap();
        bank.assign_legacy_language(ScriptLanguage::Javascript);
        assert_eq!(
            bank.slots[0].as_ref().unwrap().language,
            Some(ScriptLanguage::Javascript)
        );
        assert_eq!(
            bank.slots[1].as_ref().unwrap().language,
            Some(ScriptLanguage::Rhai)
        );
        let restored: Bank = serde_json::from_str(&serde_json::to_string(&bank).unwrap()).unwrap();
        assert_eq!(restored.slots, bank.slots);
        let legacy: SlotFile =
            serde_json::from_str(r#"{"version":1,"code":"osc(1).out()"}"#).unwrap();
        assert!(legacy.language.is_none());
        assert!(!legacy.module);
        assert!(!bank.slots[0].as_ref().unwrap().module);
        assert!(!bank.slots[1].as_ref().unwrap().module);
        assert!(serde_json::from_str::<Scene>(r#"{"code":"osc()","language":"python"}"#).is_err());
        let legacy = SlotFile {
            version: 1,
            code: "osc(1).out()".into(),
            language: None,
            module: false,
            parameters: ParameterValues::default(),
        };
        assert_eq!(
            legacy
                .into_scene(ScriptLanguage::Javascript)
                .unwrap()
                .language,
            Some(ScriptLanguage::Javascript)
        );
        let tagged = SlotFile {
            version: 2,
            code: "osc(2).out()".into(),
            language: Some(ScriptLanguage::Rhai),
            module: false,
            parameters: ParameterValues::default(),
        };
        assert_eq!(
            tagged
                .into_scene(ScriptLanguage::Javascript)
                .unwrap()
                .language,
            Some(ScriptLanguage::Rhai)
        );
        assert!(
            BankFile {
                version: 2,
                slots: vec![]
            }
            .into_bank(ScriptLanguage::Rhai)
            .is_err()
        );
        assert!(
            SlotFile {
                version: 4,
                code: "".into(),
                language: None,
                module: false,
                parameters: ParameterValues::default(),
            }
            .into_scene(ScriptLanguage::Rhai)
            .is_err()
        );
    }

    #[test]
    fn sessions_preserve_runtime_limits_and_legacy_defaults() {
        let mut session = Session::default();
        session.javascript_settings.execution_ms = 50;
        session.javascript_settings.library_kib = 256;
        let restored: Session =
            serde_json::from_str(&serde_json::to_string(&session).unwrap()).unwrap();
        assert_eq!(restored.javascript_settings, session.javascript_settings);
        assert_eq!(restored.tempo, 30.0);
        let old: Session = serde_json::from_str(
            r#"{"code":"","tempo":120,"font_size":20,"text_opacity":0.5,"current_file":null}"#,
        )
        .unwrap();
        assert_eq!(old.javascript_settings, JavascriptSettings::default());
        assert_eq!(old.tempo, 120.0);
        assert!(!old.pending_confirmation);
        assert!(old.example_file.is_none());
    }

    #[test]
    fn sessions_keep_examples_untitled_and_pending_until_explicit_evaluation() {
        let session = Session {
            code: "import './libraries/pulse.mjs';".into(),
            javascript: true,
            javascript_module: true,
            example_file: Some(PathBuf::from("examples/javascript/module.mjs")),
            library_root: Some(PathBuf::from("examples/javascript")),
            pending_confirmation: true,
            ..Default::default()
        };
        let restored: Session =
            serde_json::from_slice(&serde_json::to_vec(&session).unwrap()).unwrap();
        assert!(restored.pending_confirmation);
        assert!(restored.current_file.is_none());
        assert_eq!(restored.example_file, session.example_file);
        assert_eq!(restored.library_root, session.library_root);
        assert!(restored.javascript && restored.javascript_module);
    }

    #[test]
    fn session_without_bank_fields_still_deserializes() {
        // a session file saved before this feature existed has neither
        // `banks` nor `current_bank` - `#[serde(default)]` must keep it
        // loading instead of failing outright.
        let old_json = r#"{
            "code": "osc(60).out()",
            "tempo": 120.0,
            "font_size": 20.0,
            "text_opacity": 0.55,
            "current_file": null
        }"#;
        let session: Session = serde_json::from_str(old_json).unwrap();
        assert!(!session.javascript);
        assert!(!session.javascript_module);
        assert!(session.library_root.is_none());
        assert!(session.banks.is_empty());
        assert_eq!(session.current_bank, 0);
    }

    #[test]
    fn managed_session_snapshot_restores_code_settings_and_scene_banks() {
        let mut session = Session {
            parameters: serde_json::from_str(r#"{"Frequency":23.5}"#).unwrap(),
            code: "osc(10).out()".into(),
            javascript: true,
            javascript_module: true,
            library_root: Some(PathBuf::from("examples/javascript")),
            tempo: 137.0,
            font_size: 24.0,
            text_opacity: 0.7,
            current_bank: 2,
            banks: vec![Bank::default(); NUM_BANKS],
            ..Default::default()
        };
        session.banks[2].slots[5] = Some(Scene {
            code: "noise(2).out()".into(),
            language: Some(ScriptLanguage::Javascript),
            module: true,
            parameters: ParameterValues::default(),
        });
        let restored: Session =
            serde_json::from_slice(&serde_json::to_vec(&session).unwrap()).unwrap();
        assert_eq!(restored.code, session.code);
        assert_eq!(restored.parameters, session.parameters);
        assert!(restored.javascript);
        assert!(restored.javascript_module);
        assert_eq!(restored.library_root, session.library_root);
        assert_eq!(restored.tempo, session.tempo);
        assert_eq!(restored.font_size, session.font_size);
        assert_eq!(restored.text_opacity, session.text_opacity);
        assert_eq!(restored.current_bank, 2);
        assert_eq!(restored.banks[2].slots[5], session.banks[2].slots[5]);
    }

    #[test]
    fn bank_with_missing_slots_field_defaults_to_empty() {
        let bank: Bank = serde_json::from_str("{}").unwrap();
        assert_eq!(bank.slots.len(), SLOTS_PER_BANK);
    }
}
