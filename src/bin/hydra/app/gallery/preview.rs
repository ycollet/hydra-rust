use std::path::Path;
use std::sync::Arc;

use hydra_rust::background_eval::{BackgroundEvaluator, Completion, EvalRequest};

use super::super::egui;

#[derive(Default)]
pub(super) struct Preview {
    evaluator: Option<BackgroundEvaluator>,
    request: Option<u64>,
    graph: Option<Box<hydra_rust::EvalResult>>,
    texture: Option<egui::TextureHandle>,
    error: Option<String>,
}

fn validate(result: &hydra_rust::EvalResult) -> Result<(), String> {
    if result
        .shaders
        .iter()
        .flatten()
        .chain(&result.render_plan.passes)
        .any(|source| source.contains("iSource"))
    {
        return Err("This preview requires an external source. Load and evaluate the script explicitly instead.".into());
    }
    if result.render_plan.passes.len() > 8 {
        return Err(
            "This script exceeds the preview limit of eight intermediate render passes.".into(),
        );
    }
    Ok(())
}

impl Preview {
    pub fn clear(&mut self) {
        if self.request.take().is_some()
            && let Some(evaluator) = &self.evaluator
        {
            evaluator.submit(EvalRequest::rhai(""));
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
                self.error = Some(error.clone());
                return;
            }
        };
        let mut request = EvalRequest::rhai(code);
        request.preview = true;
        let extension = path.extension().and_then(|value| value.to_str());
        if javascript || matches!(extension, Some("js" | "mjs")) {
            #[cfg(feature = "javascript")]
            {
                let Some(root) = path.parent() else {
                    self.error = Some("Preview script has no parent directory".into());
                    return;
                };
                request.javascript = Some(hydra_rust::background_eval::JavascriptConfig {
                    library_root: root.to_path_buf(),
                    settings: Default::default(),
                });
                request.filename = Some(path.to_path_buf());
                request.module = extension == Some("mjs");
            }
            #[cfg(not(feature = "javascript"))]
            {
                self.error =
                    Some("JavaScript previews require a build with the javascript feature.".into());
                return;
            }
        }
        let evaluator = self.evaluator.get_or_insert_with(BackgroundEvaluator::new);
        self.request = Some(evaluator.submit(request));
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
                    match result.and_then(|result| validate(&result).map(|()| result)) {
                        Ok(result) => {
                            evaluator.resolve(id, javascript);
                            if javascript {
                                #[cfg(feature = "javascript")]
                                evaluator.frame(hydra_rust::javascript::JavascriptFrame {
                                    time: result.speed as f32,
                                    beat: result.speed as f32 * 2.0,
                                    resolution: [256.0; 2],
                                    mouse: [0.5; 2],
                                    ..Default::default()
                                });
                                self.graph = Some(result);
                            } else {
                                self.finish(ctx, gl, &result, [0.0; 128]);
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
                    self.error = Some(error);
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
                Ok(values) => self.finish(ctx, gl, &result, values),
                Err(error) => {
                    self.request = None;
                    self.error = Some(error);
                }
            }
        }
        if self.request.is_some() {
            ctx.request_repaint();
        }
    }

    fn finish(
        &mut self,
        ctx: &egui::Context,
        gl: Option<&Arc<glow::Context>>,
        result: &hydra_rust::EvalResult,
        values: [f32; 128],
    ) {
        self.request = None;
        let pixels = gl
            .ok_or_else(|| "Preview requires an OpenGL context".to_string())
            .and_then(|gl| hydra_rust::renderer::render_static_preview(gl.clone(), result, values));
        match pixels {
            Ok(pixels) => {
                self.texture = Some(ctx.load_texture(
                    "gallery_static_preview",
                    egui::ColorImage::from_rgba_unmultiplied([256, 256], &pixels),
                    egui::TextureOptions::LINEAR,
                ));
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub fn show(&self, ui: &mut egui::Ui) {
        ui.strong("Static preview");
        if let Some(texture) = &self.texture {
            let size = ui.available_width().min(256.0);
            ui.image((texture.id(), egui::vec2(size, size)));
            ui.small(
                "Approximation: eight frames at one second, centered mouse, and no live inputs.",
            );
        } else if let Some(error) = &self.error {
            ui.colored_label(
                egui::Color32::YELLOW,
                format!("Preview unavailable: {error}"),
            );
        } else if self.request.is_some() {
            ui.label("Generating preview...");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_accepts_procedural_graphs_and_rejects_external_sources() {
        assert!(validate(&hydra_rust::eval("osc().out()").unwrap()).is_ok());
        assert!(validate(&hydra_rust::eval("src(s0).out()").unwrap()).is_err());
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
        assert_eq!(preview.error.as_deref(), Some("missing file"));
    }
}
