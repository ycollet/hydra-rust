use std::path::Path;
use std::sync::Arc;

use hydra_rust::background_eval::{BackgroundEvaluator, Completion, EvalRequest};

#[cfg(all(test, target_os = "macos"))]
use crate::app::native_gl;

use super::super::egui;

#[derive(Clone, Debug)]
pub(in crate::app) enum PreviewError {
    Evaluation(String),
    Rendering(String),
    ExternalSource,
    Limit,
    MissingJavascript,
}

impl PreviewError {
    pub fn label(&self) -> String {
        match self {
            Self::Evaluation(error) => format!("Script evaluation failed: {error}"),
            Self::Rendering(error) => format!("Preview rendering failed: {error}"),
            Self::ExternalSource => {
                "Live input required. Isolated previews never open external sources.".into()
            }
            Self::Limit => "Preview limit: more than eight intermediate render passes.".into(),
            Self::MissingJavascript => "Missing build feature: javascript.".into(),
        }
    }

    pub fn short_label(&self) -> &'static str {
        match self {
            Self::Evaluation(_) => "Evaluation failed",
            Self::Rendering(_) => "Rendering failed",
            Self::ExternalSource => "Live input required",
            Self::Limit => "Preview limit",
            Self::MissingJavascript => "JavaScript not built",
        }
    }
}

pub(in crate::app) type Outcome = Result<egui::TextureHandle, PreviewError>;

#[derive(Default)]
pub(in crate::app) struct Preview {
    evaluator: Option<BackgroundEvaluator>,
    renderer: Option<hydra_rust::renderer::PreviewRenderer>,
    request: Option<u64>,
    graph: Option<Box<hydra_rust::EvalResult>>,
    texture: Option<egui::TextureHandle>,
    error: Option<PreviewError>,
}

fn validate(result: &hydra_rust::EvalResult) -> Result<(), PreviewError> {
    #[cfg(any(
        feature = "screen",
        feature = "webcam",
        feature = "image_url",
        feature = "video",
        feature = "stream"
    ))]
    let initializes_sources = !result.source_requests.is_empty();
    #[cfg(not(any(
        feature = "screen",
        feature = "webcam",
        feature = "image_url",
        feature = "video",
        feature = "stream"
    )))]
    let initializes_sources = false;
    if initializes_sources {
        return Err(PreviewError::ExternalSource);
    }
    if result.render_plan.passes.len() > 8 {
        return Err(PreviewError::Limit);
    }
    Ok(())
}

impl Preview {
    pub fn release_graphics(&mut self) {
        self.clear();
        self.renderer = None;
    }

    pub fn clear(&mut self) {
        if self.request.take().is_some()
            && let Some(evaluator) = &self.evaluator
        {
            evaluator.submit(EvalRequest::rhai(""));
        }
        if let Some(renderer) = &mut self.renderer {
            renderer.cancel();
        }
        self.graph = None;
        self.texture = None;
        self.error = None;
    }

    pub fn select(&mut self, path: &Path, code: &Result<String, String>, javascript: bool) {
        self.clear();
        let code = match code {
            Ok(code) => code,
            Err(error) => {
                self.error = Some(PreviewError::Evaluation(error.clone()));
                return;
            }
        };
        self.submit(path, EvalRequest::rhai(code), javascript, false);
    }

    pub fn select_file(&mut self, path: &Path, javascript: bool) {
        self.clear();
        self.submit(path, EvalRequest::rhai(""), javascript, true);
    }

    fn submit(&mut self, path: &Path, mut request: EvalRequest, javascript: bool, from_file: bool) {
        request.preview = true;
        let extension = path.extension().and_then(|value| value.to_str());
        if (javascript || matches!(extension, Some("js" | "mjs"))) && !cfg!(feature = "javascript")
        {
            self.error = Some(PreviewError::MissingJavascript);
            return;
        }
        if javascript || matches!(extension, Some("js" | "mjs")) {
            #[cfg(feature = "javascript")]
            {
                let Some(root) = path.parent() else {
                    self.error = Some(PreviewError::Evaluation(
                        "Preview script has no parent directory".into(),
                    ));
                    return;
                };
                request.javascript = Some(hydra_rust::background_eval::JavascriptConfig {
                    library_root: root.to_path_buf(),
                    settings: Default::default(),
                });
                request.filename = Some(path.to_path_buf());
                request.module = extension == Some("mjs");
            }
        }
        let evaluator = self.evaluator.get_or_insert_with(BackgroundEvaluator::new);
        self.request = Some(if from_file {
            evaluator.submit_file(request, path.to_path_buf())
        } else {
            evaluator.submit(request)
        });
    }

    pub fn update(&mut self, ctx: &egui::Context, gl: Option<&Arc<glow::Context>>) {
        let Some(evaluator) = &self.evaluator else {
            return;
        };
        if let Some(completion) = evaluator.poll() {
            match completion {
                Completion::Evaluated {
                    id,
                    javascript,
                    result,
                    ..
                } => {
                    if self.request != Some(id) {
                        evaluator.resolve(id, false);
                        return;
                    }
                    match result
                        .map_err(PreviewError::Evaluation)
                        .and_then(|result| validate(&result).map(|()| result))
                    {
                        Ok(result) => {
                            evaluator.resolve(id, javascript);
                            if javascript {
                                #[cfg(feature = "javascript")]
                                evaluator.frame(hydra_rust::javascript::JavascriptFrame {
                                    time: result.speed as f32,
                                    beat: result.speed as f32 * hydra_rust::DEFAULT_TEMPO / 60.0,
                                    tempo: hydra_rust::DEFAULT_TEMPO,
                                    resolution: [256.0; 2],
                                    mouse: [0.5; 2],
                                    ..Default::default()
                                });
                                self.graph = Some(result);
                            } else {
                                self.start_rendering(gl, &result, [0.0; 128]);
                            }
                        }
                        Err(error) => {
                            evaluator.resolve(id, false);
                            self.request = None;
                            self.error = Some(error);
                        }
                    }
                }
                Completion::Failed(error) => {
                    self.request = None;
                    self.error = Some(PreviewError::Evaluation(error));
                }
                #[cfg(feature = "javascript")]
                Completion::Reset { .. } => {}
            }
        }
        #[cfg(feature = "javascript")]
        if let Some(completion) = self
            .evaluator
            .as_ref()
            .and_then(BackgroundEvaluator::poll_frame)
            && let Some(result) = self.graph.take()
        {
            match completion.values {
                Ok(values) => self.start_rendering(gl, &result, values),
                Err(error) => {
                    self.request = None;
                    self.error = Some(PreviewError::Evaluation(error));
                }
            }
        }
        if self.request.is_some()
            && let Some(renderer) = &mut self.renderer
        {
            match renderer.poll() {
                Ok(Some(pixels)) => {
                    self.request = None;
                    self.texture = Some(ctx.load_texture(
                        "gallery_static_preview",
                        egui::ColorImage::from_rgba_unmultiplied([256, 256], &pixels),
                        egui::TextureOptions::LINEAR,
                    ));
                }
                Ok(None) => {}
                Err(error) => {
                    self.request = None;
                    self.error = Some(PreviewError::Rendering(error));
                }
            }
        }
        if self.request.is_some() {
            ctx.request_repaint();
        }
    }

    fn start_rendering(
        &mut self,
        gl: Option<&Arc<glow::Context>>,
        result: &hydra_rust::EvalResult,
        values: [f32; 128],
    ) {
        let started = gl
            .ok_or_else(|| "Preview requires an OpenGL context".to_string())
            .and_then(|gl| {
                self.renderer
                    .get_or_insert_with(|| hydra_rust::renderer::PreviewRenderer::new(gl.clone()))
                    .start(result, values)
            });
        if let Err(error) = started {
            self.request = None;
            self.error = Some(PreviewError::Rendering(error));
        }
    }

    pub fn take_result(&mut self) -> Option<Outcome> {
        self.texture
            .take()
            .map(Ok)
            .or_else(|| self.error.take().map(Err))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_previews_report_read_limits_and_recover_with_a_new_selection() {
        let fixture = super::super::tests::Fixture::new();
        let path = fixture.0.join("preview.hydra");
        let ctx = egui::Context::default();
        let mut preview = Preview::default();
        let wait = |preview: &mut Preview| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while preview.request.is_some() {
                preview.update(&ctx, None);
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        };
        preview.select_file(&path, false);
        wait(&mut preview);
        assert!(matches!(
            preview.take_result(),
            Some(Err(PreviewError::Evaluation(_)))
        ));
        std::fs::File::create(&path)
            .unwrap()
            .set_len(hydra_rust::background_eval::MAX_SOURCE_BYTES + 1)
            .unwrap();
        preview.select_file(&path, false);
        wait(&mut preview);
        assert!(
            matches!(preview.take_result(), Some(Err(PreviewError::Evaluation(error))) if error.contains("4096 KiB"))
        );
        std::fs::write(&path, "solid(1,0,0).out()").unwrap();
        preview.select_file(&path, false);
        wait(&mut preview);
        assert!(matches!(
            preview.take_result(),
            Some(Err(PreviewError::Rendering(_)))
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn previews_remain_pending_until_incremental_rendering_completes() {
        use glow::HasContext;

        let context = native_gl::NativeContext::new().unwrap();
        let gl = context.gl_with_loader(|_| None);
        let ctx = egui::Context::default();
        for javascript in [false, true]
            .into_iter()
            .filter(|javascript| !javascript || cfg!(feature = "javascript"))
        {
            let mut preview = Preview::default();
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(if javascript {
                "preview.js"
            } else {
                "preview.hydra"
            });
            let fixture = super::super::tests::Fixture::new();
            let path = fixture.0.join(path.file_name().unwrap());
            std::fs::write(&path, "solid(1,0,0).out()").unwrap();
            preview.select_file(&path, javascript);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while preview.renderer.is_none() {
                preview.update(&ctx, Some(&gl));
                assert!(preview.error.is_none(), "{:?}", preview.error);
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            for _ in 1..8 {
                assert!(preview.request.is_some());
                assert!(preview.take_result().is_none());
                preview.update(&ctx, Some(&gl));
            }
            assert!(preview.request.is_some());
            assert!(preview.take_result().is_none());
            unsafe { gl.finish() };
            preview.update(&ctx, Some(&gl));
            assert!(preview.request.is_none());
            assert!(matches!(preview.take_result(), Some(Ok(_))));
            preview.clear();
            assert!(preview.renderer.is_some());
            assert!(preview.take_result().is_none());
            preview.release_graphics();
            assert!(preview.renderer.is_none());
            assert_eq!(unsafe { gl.get_error() }, glow::NO_ERROR);
        }
    }

    #[test]
    fn preview_accepts_procedural_graphs_with_uninitialized_sources() {
        assert!(validate(&hydra_rust::eval("osc().out()").unwrap()).is_ok());
        assert!(validate(&hydra_rust::eval("src(s0).out()").unwrap()).is_ok());
        let script = include_str!("../../../../../examples/gallery/n8UonAiJZlQMLBXZ.hydra");
        assert!(validate(&hydra_rust::eval(script).unwrap()).is_ok());
    }

    #[cfg(feature = "webcam")]
    #[test]
    fn preview_rejects_explicit_camera_initialization() {
        assert!(matches!(
            validate(&hydra_rust::eval("s0.initCam(); src(s0).out()").unwrap()),
            Err(PreviewError::ExternalSource)
        ));
    }

    #[test]
    fn selecting_another_script_discards_the_previous_preview() {
        let mut preview = Preview::default();
        preview.select(Path::new("one.hydra"), &Ok("osc().out()".into()), false);
        let first = preview.request.unwrap();
        preview.select(Path::new("two.hydra"), &Ok("noise().out()".into()), false);
        assert!(preview.request.unwrap() > first);
        preview.clear();
        assert!(preview.request.is_none());
        assert!(preview.texture.is_none());
        preview.select(
            Path::new("missing.hydra"),
            &Err("missing file".into()),
            false,
        );
        assert!(
            matches!(preview.error, Some(PreviewError::Evaluation(ref error)) if error == "missing file")
        );
    }
}
