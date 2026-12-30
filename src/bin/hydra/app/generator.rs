use super::egui;

mod history;
mod model;

use model::{Composition, Palette, Recipe, Settings, Style};

#[cfg(all(test, target_os = "macos"))]
use super::native_gl;

#[derive(Clone)]
struct Parameter {
    name: &'static str,
    bounds: [f64; 2],
    range: [f64; 2],
}

#[derive(Clone)]
struct Function {
    name: &'static str,
    weight: u32,
    parameters: Vec<Parameter>,
}

fn function(name: &'static str, parameters: &[(&'static str, f64, f64)]) -> Function {
    Function {
        name,
        weight: 1,
        parameters: parameters
            .iter()
            .map(|&(name, min, max)| Parameter {
                name,
                bounds: [min, max],
                range: [min, max],
            })
            .collect(),
    }
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
        value ^ (value >> 31)
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / ((1_u64 << 53) as f64)
    }

    fn choose<'a>(&mut self, functions: &'a [Function]) -> Result<&'a Function, String> {
        let total: u64 = functions
            .iter()
            .map(|function| function.weight as u64)
            .sum();
        if total == 0 {
            return Err("Enable at least one function in each required category.".into());
        }
        let mut choice = self.next() % total;
        for function in functions {
            if choice < function.weight as u64 {
                return Ok(function);
            }
            choice -= function.weight as u64;
        }
        Err("Could not select a generator function.".into())
    }
}

pub(super) enum Action {
    Load { code: String, javascript: bool },
    Evaluate { code: String, javascript: bool },
}

pub(super) struct Generator {
    pub open: bool,
    seed: u64,
    effects: usize,
    animation: f64,
    feedback: bool,
    feedback_amount: f64,
    audio: bool,
    sources: Vec<Function>,
    transforms: Vec<Function>,
    generated: Option<(String, bool)>,
    error: Option<String>,
    outputs: usize,
    composition: Composition,
    palette: Palette,
    style: Style,
    mutation_strength: f64,
    current_recipe: Option<Recipe>,
    current_id: Option<u64>,
    archive: history::Archive,
    favorites_only: bool,
    preview: super::gallery::preview::Preview,
    preview_result: Option<super::gallery::preview::Outcome>,
    preview_requested: bool,
    preview_busy: bool,
    automatic_preview: bool,
    layer: Option<egui::LayerId>,
}

impl Default for Generator {
    fn default() -> Self {
        Self {
            open: false,
            seed: 1,
            effects: 4,
            animation: 0.0,
            feedback: false,
            feedback_amount: 0.7,
            audio: false,
            sources: vec![
                function(
                    "osc",
                    &[
                        ("frequency", 2.0, 40.0),
                        ("sync", 0.0, 0.2),
                        ("offset", 0.0, 2.0),
                    ],
                ),
                function("noise", &[("scale", 1.0, 8.0), ("offset", 0.0, 0.2)]),
                function(
                    "voronoi",
                    &[
                        ("scale", 2.0, 10.0),
                        ("speed", 0.0, 0.5),
                        ("blending", 0.1, 1.0),
                    ],
                ),
                function(
                    "shape",
                    &[
                        ("sides", 3.0, 12.0),
                        ("radius", 0.1, 0.7),
                        ("smoothing", 0.01, 0.3),
                    ],
                ),
                function("gradient", &[("speed", 0.0, 0.5)]),
            ],
            transforms: vec![
                function(
                    "rotate",
                    &[
                        ("angle", -std::f64::consts::PI, std::f64::consts::PI),
                        ("speed", -0.1, 0.1),
                    ],
                ),
                function("scale", &[("amount", 0.5, 2.0)]),
                function("kaleid", &[("sides", 2.0, 10.0)]),
                function("pixelate", &[("x", 4.0, 80.0), ("y", 4.0, 80.0)]),
                function("repeat", &[("x", 1.0, 4.0), ("y", 1.0, 4.0)]),
                function("scrollX", &[("offset", -0.5, 0.5), ("speed", -0.1, 0.1)]),
                function("scrollY", &[("offset", -0.5, 0.5), ("speed", -0.1, 0.1)]),
                function(
                    "color",
                    &[("red", 0.2, 1.5), ("green", 0.2, 1.5), ("blue", 0.2, 1.5)],
                ),
                function("hue", &[("amount", 0.0, 1.0)]),
                function("contrast", &[("amount", 0.5, 2.0)]),
            ],
            generated: None,
            error: None,
            outputs: 1,
            composition: Composition::None,
            palette: Palette::None,
            style: Style::Custom,
            mutation_strength: 0.2,
            current_recipe: None,
            current_id: None,
            archive: history::Archive::new(
                super::storage::session_path().with_file_name(".hydra-generator.json"),
            ),
            favorites_only: false,
            preview: Default::default(),
            preview_result: None,
            preview_requested: false,
            preview_busy: false,
            automatic_preview: true,
            layer: None,
        }
    }
}

impl Generator {
    pub fn release_graphics(&mut self) {
        self.preview.release_graphics();
    }

    pub fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::F3)) {
            self.open = !self.open;
        }
    }

    pub fn captures_keyboard(&self, ctx: &egui::Context) -> bool {
        self.open
            && self.layer.is_some()
            && ctx.memory(|memory| memory.focused()).map_or_else(
                || {
                    ctx.memory(|memory| memory.areas().top_layer_id(egui::Order::Middle))
                        == self.layer
                },
                |id| {
                    ctx.read_response(id)
                        .is_some_and(|response| Some(response.layer_id) == self.layer)
                },
            )
    }

    #[cfg(test)]
    fn generate(&self) -> Result<String, String> {
        self.recipe().map(|recipe| recipe.code())
    }

    fn validate_code(code: &str, javascript: bool) -> Result<(), String> {
        if javascript {
            #[cfg(feature = "javascript")]
            {
                let mut runtime =
                    hydra_rust::javascript::JavascriptRuntime::new(std::path::PathBuf::from("."))?;
                runtime.eval(code)?;
                runtime.frame(Default::default())?;
            }
            #[cfg(not(feature = "javascript"))]
            return Err("JavaScript generation requires --features javascript.".into());
        } else {
            hydra_rust::eval(code)?;
        }
        Ok(())
    }

    fn accept(&mut self, recipe: Recipe, javascript: bool) -> Result<(), String> {
        recipe.validate(self)?;
        let code = recipe.code();
        Self::validate_code(&code, javascript)?;
        let id = self.archive.record(history::Entry {
            id: 0,
            code: code.clone(),
            javascript,
            recipe: recipe.clone(),
            settings: Settings::capture(self),
            favorite: false,
        })?;
        self.generated = Some((code, javascript));
        self.current_recipe = Some(recipe);
        self.current_id = Some(id);
        self.preview.clear();
        self.preview_result = None;
        self.preview_busy = false;
        self.preview_requested = self.automatic_preview;
        self.error = None;
        Ok(())
    }

    fn generate_new(&mut self, javascript: bool) {
        if self
            .archive
            .entries
            .iter()
            .any(|entry| Some(entry.id) == self.current_id && entry.settings.seed == self.seed)
        {
            self.seed = self.seed.wrapping_add(1);
        }
        self.generate_validated(javascript);
    }

    fn generate_validated(&mut self, javascript: bool) {
        let result = self
            .recipe()
            .and_then(|recipe| self.accept(recipe, javascript));
        match result {
            Ok(()) => {}
            Err(error) => {
                self.generated = None;
                self.preview.clear();
                self.preview_result = None;
                self.preview_busy = false;
                self.preview_requested = false;
                self.error = Some(error);
            }
        }
    }

    fn mutate(&mut self) {
        let Some(recipe) = &self.current_recipe else {
            return;
        };
        let Some((_, javascript)) = &self.generated else {
            return;
        };
        let javascript = *javascript;
        self.seed = self.seed.wrapping_add(1);
        if let Err(error) = recipe
            .mutate(self.seed, self.mutation_strength)
            .and_then(|recipe| self.accept(recipe, javascript))
        {
            self.error = Some(error);
        }
    }

    fn restore(&mut self, id: u64) {
        let Some(entry) = self
            .archive
            .entries
            .iter()
            .find(|entry| entry.id == id)
            .cloned()
        else {
            return;
        };
        let result = Self::validate_code(&entry.code, entry.javascript)
            .and_then(|()| entry.settings.apply(self));
        match result {
            Ok(()) => {
                self.generated = Some((entry.code, entry.javascript));
                self.current_recipe = Some(entry.recipe);
                self.current_id = Some(id);
                self.preview.clear();
                self.preview_result = None;
                self.preview_busy = false;
                self.preview_requested = self.automatic_preview;
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        javascript: bool,
        gl: Option<&std::sync::Arc<glow::Context>>,
    ) -> Option<Action> {
        if !self.open {
            return None;
        }
        if let Err(error) = self.archive.load() {
            self.error = Some(error);
        }
        if self.preview_requested
            && let Some((code, language)) = &self.generated
        {
            self.preview.select(
                std::path::Path::new("./generated.hydra"),
                &Ok(code.clone()),
                *language,
            );
            self.preview_requested = false;
            self.preview_busy = true;
        }
        self.preview.update(ctx, gl);
        if let Some(outcome) = self.preview.take_result() {
            self.preview_result = Some(outcome);
            self.preview_busy = false;
        }
        let mut open = self.open;
        let mut action = None;
        let shown = egui::Window::new("Random script generator")
            .open(&mut open)
            .default_size([560.0, 650.0])
            .show(ctx, |ui| {
                let scroll = egui::ScrollArea::vertical().auto_shrink([false, false]);
                scroll.show(ui, |ui| {
                    ui.label("Generate a procedural sketch without changing the running scene.");
                    ui.small("Inspired by alecominotti/hydracodegenerator.");
                    let previous_style = self.style;
                    egui::ComboBox::from_label("Style preset")
                        .selected_text(format!("{:?}", self.style))
                        .show_ui(ui, |ui| {
                            for style in Style::ALL {
                                ui.selectable_value(&mut self.style, style, format!("{style:?}"));
                            }
                        });
                    if self.style != previous_style {
                        self.apply_style(self.style);
                    }
                    ui.horizontal(|ui| {
                        ui.label("Seed");
                        ui.add(egui::DragValue::new(&mut self.seed));
                    });
                    ui.add(egui::Slider::new(&mut self.effects, 0..=8).text("Effects"));
                    ui.add(egui::Slider::new(&mut self.outputs, 1..=4).text("Outputs"));
                    egui::ComboBox::from_label("Composition")
                        .selected_text(format!("{:?}", self.composition))
                        .show_ui(ui, |ui| {
                            for composition in Composition::ALL {
                                ui.selectable_value(
                                    &mut self.composition,
                                    composition,
                                    format!("{composition:?}"),
                                );
                            }
                        });
                    egui::ComboBox::from_label("Palette")
                        .selected_text(format!("{:?}", self.palette))
                        .show_ui(ui, |ui| {
                            for palette in Palette::ALL {
                                ui.selectable_value(
                                    &mut self.palette,
                                    palette,
                                    format!("{palette:?}"),
                                );
                            }
                        });
                    ui.add(
                        egui::Slider::new(&mut self.animation, 0.0..=1.0)
                            .text("Animation probability"),
                    );
                    ui.checkbox(&mut self.feedback, "Feedback from each output");
                    if self.feedback {
                        ui.add(
                            egui::Slider::new(&mut self.feedback_amount, 0.0..=0.95)
                                .text("Feedback amount"),
                        );
                    }
                    ui.add_enabled(
                        cfg!(feature = "audio"),
                        egui::Checkbox::new(&mut self.audio, "Audio reactivity"),
                    );
                    ui.small("Audio reactivity starts microphone capture only when evaluated.");
                    Self::choices(ui, "Sources", &mut self.sources);
                    Self::choices(ui, "Effects", &mut self.transforms);
                    self.show_history(ui);
                    self.show_locks(ui);
                    ui.add(
                        egui::Slider::new(&mut self.mutation_strength, 0.01..=1.0)
                            .text("Mutation strength"),
                    );
                    ui.checkbox(
                        &mut self.automatic_preview,
                        "Preview new results automatically",
                    );
                    ui.horizontal(|ui| {
                        if ui
                            .button("Generate")
                            .on_hover_text(
                                "Generate a new sketch. Repeated clicks advance the seed.",
                            )
                            .clicked()
                        {
                            self.generate_new(javascript);
                        }
                        if ui
                            .add_enabled(self.generated.is_some(), egui::Button::new("Mutate"))
                            .clicked()
                        {
                            self.mutate();
                        }
                        if ui
                            .add_enabled(self.generated.is_some(), egui::Button::new("Preview"))
                            .clicked()
                        {
                            self.preview_requested = true;
                        }
                    });
                    if let Some(error) = &self.error {
                        ui.colored_label(egui::Color32::LIGHT_RED, error);
                    }
                    if let Some((code, language)) = &self.generated {
                        ui.separator();
                        ui.label(if *language { "JavaScript" } else { "Rhai" });
                        ui.code(code);
                        if let Some(result) = &self.preview_result {
                            match result {
                                Ok(texture) => {
                                    ui.image((texture.id(), egui::vec2(256.0, 256.0)));
                                }
                                Err(error) => {
                                    ui.colored_label(egui::Color32::LIGHT_RED, error.label());
                                }
                            }
                        } else if self.preview_busy || self.preview_requested {
                            ui.small("Preparing isolated preview...");
                        }
                        ui.horizontal(|ui| {
                            if ui.button("Copy").clicked() {
                                ctx.copy_text(code.clone());
                            }
                            if ui.button("Load into editor").clicked() {
                                action = Some(Action::Load {
                                    code: code.clone(),
                                    javascript: *language,
                                });
                            }
                            if ui
                                .button("Evaluate")
                                .on_hover_text(
                                    "Replace the editor script and evaluate the generated scene.",
                                )
                                .clicked()
                            {
                                action = Some(Action::Evaluate {
                                    code: code.clone(),
                                    javascript: *language,
                                });
                            }
                        });
                        ui.small("Loading replaces editor text, but does not evaluate it.");
                    }
                });
            });
        self.layer = shown.map(|shown| shown.response.layer_id);
        self.open = open;
        if self.archive.dirty
            && let Err(error) = self.archive.save()
        {
            self.error = Some(error);
        }
        if self.preview_requested {
            ctx.request_repaint();
        }
        action
    }

    fn show_history(&mut self, ui: &mut egui::Ui) {
        let mut selected = None;
        ui.collapsing("History and favorites", |ui| {
            ui.checkbox(&mut self.favorites_only, "Favorites only");
            egui::ScrollArea::vertical().id_salt("generator_history").max_height(160.0).show(ui, |ui| {
                for entry in &mut self.archive.entries {
                    if self.favorites_only && !entry.favorite { continue; }
                    ui.push_id(entry.id, |ui| {
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut entry.favorite, "Favorite").changed() { self.archive.dirty = true; }
                            if ui.selectable_label(self.current_id == Some(entry.id), format!("Result {} ({})", entry.id, if entry.javascript { "JS" } else { "Rhai" })).clicked() {
                                selected = Some(entry.id);
                            }
                        });
                    });
                }
            });
            ui.small("History saves scripts, recipes, seeds, and settings. Favorites are never automatically removed.");
        });
        if let Some(id) = selected {
            self.restore(id);
        }
    }

    fn show_locks(&mut self, ui: &mut egui::Ui) {
        let Some(recipe) = &mut self.current_recipe else {
            return;
        };
        ui.collapsing("Lock elements", |ui| {
            ui.small("Locked elements survive generation and mutation, including their output and effect positions.");
            for (output, chain) in recipe.chains.iter_mut().enumerate() {
                ui.push_id(output, |ui| {
                    ui.checkbox(&mut chain.source.locked, format!("o{output} source: {}", chain.source.name));
                    for (index, effect) in chain.effects.iter_mut().enumerate() {
                        ui.checkbox(&mut effect.locked, format!("o{output} effect {}: {}", index + 1, effect.name));
                    }
                    if let Some(other) = &mut chain.other {
                        ui.checkbox(&mut other.locked, format!("o{output} composition source: {}", other.name));
                    }
                });
            }
            if let Some(palette) = &mut recipe.palette { ui.checkbox(&mut palette.locked, "Color palette"); }
        });
        if let Some(entry) = self
            .archive
            .entries
            .iter_mut()
            .find(|entry| Some(entry.id) == self.current_id)
            && entry.recipe != *recipe
        {
            entry.recipe = recipe.clone();
            self.archive.dirty = true;
        }
    }

    fn choices(ui: &mut egui::Ui, title: &str, functions: &mut [Function]) {
        ui.collapsing(title, |ui| {
            ui.small("Weight 0 disables a function. Higher weights make it more likely.");
            for function in functions {
                ui.push_id(function.name, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(function.name);
                        ui.add(
                            egui::DragValue::new(&mut function.weight)
                                .range(0..=10)
                                .prefix("Weight "),
                        );
                    });
                    ui.collapsing("Parameter ranges", |ui| {
                        for parameter in &mut function.parameters {
                            ui.horizontal(|ui| {
                                ui.label(parameter.name);
                                let maximum = parameter.range[1];
                                ui.add(
                                    egui::DragValue::new(&mut parameter.range[0])
                                        .speed(0.01)
                                        .range(parameter.bounds[0]..=maximum)
                                        .prefix("Min "),
                                );
                                let minimum = parameter.range[0];
                                ui.add(
                                    egui::DragValue::new(&mut parameter.range[1])
                                        .speed(0.01)
                                        .range(minimum..=parameter.bounds[1])
                                        .prefix("Max "),
                                );
                            });
                        }
                    });
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn generator_frame(
        generator: &mut Generator,
        ctx: &egui::Context,
        size: egui::Vec2,
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, Option<Action>) {
        let mut action = None;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |ctx| action = generator.show(ctx, false, None),
        );
        (output, action)
    }

    fn long_result_generator() -> Generator {
        Generator {
            open: true,
            archive: Default::default(),
            automatic_preview: false,
            generated: Some((
                format!("{}solid().out()", "// Generated line\n".repeat(80)),
                false,
            )),
            ..Default::default()
        }
    }

    #[test]
    fn resizing_generator_increases_the_content_viewport_beyond_650_pixels() {
        let ctx = egui::Context::default();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut generator = long_result_generator();
        let code = generator.generated.as_ref().unwrap().0.clone();
        let size = egui::vec2(1200.0, 1600.0);
        let _ = generator_frame(&mut generator, &ctx, size, Vec::new());
        let (output, _) = generator_frame(&mut generator, &ctx, size, Vec::new());
        let clip = |output: &egui::FullOutput| {
            output
                .shapes
                .iter()
                .find_map(|shape| {
                    if let egui::Shape::Text(text) = &shape.shape
                        && text.galley.job.text == code
                    {
                        Some(shape.clip_rect)
                    } else {
                        None
                    }
                })
                .unwrap()
        };
        let before = clip(&output);
        let window = ctx
            .memory(|memory| memory.area_rect("Random script generator"))
            .unwrap();
        let start = window.right_bottom() - egui::vec2(4.0, 4.0);
        let end = start + egui::vec2(0.0, 350.0);
        let _ = generator_frame(
            &mut generator,
            &ctx,
            size,
            vec![
                egui::Event::PointerMoved(start),
                egui::Event::PointerButton {
                    pos: start,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let _ = generator_frame(
            &mut generator,
            &ctx,
            size,
            vec![egui::Event::PointerMoved(end)],
        );
        let _ = generator_frame(
            &mut generator,
            &ctx,
            size,
            vec![egui::Event::PointerButton {
                pos: end,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let (output, _) = generator_frame(&mut generator, &ctx, size, Vec::new());
        let after = clip(&output);
        assert!(after.height() > 650.0, "{before:?} -> {after:?}");
        assert!(
            after.height() > before.height() + 200.0,
            "{before:?} -> {after:?}"
        );
    }

    #[test]
    fn generator_bottom_controls_are_reachable_in_a_short_window() {
        let ctx = egui::Context::default();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut generator = long_result_generator();
        let size = egui::vec2(800.0, 480.0);
        let _ = generator_frame(&mut generator, &ctx, size, Vec::new());
        let _ = generator_frame(&mut generator, &ctx, size, Vec::new());
        let window = ctx
            .memory(|memory| memory.area_rect("Random script generator"))
            .unwrap();
        let position = egui::pos2(window.right() - 24.0, window.center().y);
        let _ = generator_frame(
            &mut generator,
            &ctx,
            size,
            vec![
                egui::Event::PointerMoved(position),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -10000.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let mut output = generator_frame(&mut generator, &ctx, size, Vec::new()).0;
        for _ in 0..12 {
            output = generator_frame(&mut generator, &ctx, size, Vec::new()).0;
        }
        let position = output
            .shapes
            .iter()
            .find_map(|shape| {
                if let egui::Shape::Text(text) = &shape.shape
                    && text.galley.job.text == "Load into editor"
                {
                    let rect = text.galley.rect.translate(text.pos.to_vec2());
                    assert!(shape.clip_rect.contains_rect(rect));
                    Some(rect.center())
                } else {
                    None
                }
            })
            .expect("Bottom controls should be visible after scrolling");
        let (_, action) = generator_frame(
            &mut generator,
            &ctx,
            size,
            vec![
                egui::Event::PointerMoved(position),
                egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let Some(Action::Load { code, javascript }) = action else {
            panic!("The bottom button should load the generated script");
        };
        assert_eq!(code, generator.generated.as_ref().unwrap().0);
        assert!(!javascript);
    }

    #[test]
    fn generate_button_advances_seed_and_creates_another_result() {
        let ctx = egui::Context::default();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut generator = Generator {
            open: true,
            archive: Default::default(),
            automatic_preview: false,
            ..Default::default()
        };
        let size = egui::vec2(1200.0, 1200.0);
        let _ = generator_frame(&mut generator, &ctx, size, Vec::new());
        let mut output = generator_frame(&mut generator, &ctx, size, Vec::new()).0;
        let mut codes = Vec::new();
        for seed in [1, 2] {
            assert!(!output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text == "Next seed")
            }));
            let position = output
                .shapes
                .iter()
                .find_map(|shape| {
                    if let egui::Shape::Text(text) = &shape.shape
                        && text.galley.job.text == "Generate"
                    {
                        Some(text.pos + text.galley.size() * 0.5)
                    } else {
                        None
                    }
                })
                .unwrap();
            let (_, action) = generator_frame(
                &mut generator,
                &ctx,
                size,
                vec![
                    egui::Event::PointerMoved(position),
                    egui::Event::PointerButton {
                        pos: position,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                    egui::Event::PointerButton {
                        pos: position,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            assert!(action.is_none());
            assert_eq!(generator.seed, seed);
            codes.push(generator.generated.as_ref().unwrap().0.clone());
            output = generator_frame(&mut generator, &ctx, size, Vec::new()).0;
        }
        assert_ne!(codes[0], codes[1]);
        assert_eq!(generator.archive.entries.len(), 2);
    }

    #[test]
    fn generating_respects_manual_seeds_and_advances_restored_seeds_with_wrapping() {
        let mut generator = Generator {
            seed: u64::MAX,
            archive: Default::default(),
            automatic_preview: false,
            ..Default::default()
        };
        generator.generate_new(false);
        assert_eq!(generator.seed, u64::MAX);
        let original = generator.current_id.unwrap();
        generator.generate_new(false);
        assert_eq!(generator.seed, 0);
        let zero_code = generator.generated.as_ref().unwrap().0.clone();
        generator.seed = 42;
        generator.generate_new(false);
        assert_eq!(generator.seed, 42);
        generator.restore(original);
        generator.generate_new(false);
        assert_eq!(generator.seed, 0);
        assert_eq!(generator.generated.as_ref().unwrap().0, zero_code);
    }

    #[test]
    fn f3_toggles_window_without_generating_or_loading_scripts() {
        let ctx = egui::Context::default();
        let mut generator = Generator {
            archive: Default::default(),
            ..Default::default()
        };
        for expected_open in [true, false] {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::Key {
                        key: egui::Key::F3,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    ..Default::default()
                },
                |ctx| {
                    generator.handle_shortcuts(ctx);
                    assert_eq!(generator.open, expected_open);
                    assert!(!ctx.input(|input| input.key_pressed(egui::Key::F3)));
                    assert!(generator.show(ctx, false, None).is_none());
                    assert!(generator.generated.is_none());
                },
            );
            let _ = ctx.run(Default::default(), |ctx| {
                generator.handle_shortcuts(ctx);
                assert_eq!(generator.open, expected_open);
            });
        }
    }

    #[test]
    fn generated_sketches_are_repeatable_bounded_and_valid_in_both_languages() {
        let mut generator = Generator::default();
        for seed in 0..64 {
            generator.seed = seed;
            generator.effects = seed as usize % 9;
            generator.animation = if seed % 2 == 0 { 0.0 } else { 1.0 };
            generator.feedback = seed % 3 == 0;
            generator.audio = cfg!(feature = "audio") && seed % 5 == 0;
            let code = generator.generate().unwrap();
            assert_eq!(code, generator.generate().unwrap());
            let result = hydra_rust::eval(&code).unwrap();
            assert!(result.shaders[0].is_some());
            assert!(result.shaders[1..].iter().all(Option::is_none));
            assert!(result.render_plan.passes.is_empty());
            #[cfg(feature = "javascript")]
            {
                let mut runtime =
                    hydra_rust::javascript::JavascriptRuntime::new(std::path::PathBuf::from("."))
                        .unwrap();
                runtime.eval(&code).unwrap();
                runtime.frame(Default::default()).unwrap();
            }
        }
    }

    #[test]
    fn excluded_functions_and_fixed_ranges_are_respected() {
        let mut generator = Generator::default();
        for source in &mut generator.sources {
            source.weight = u32::from(source.name == "noise");
            for parameter in &mut source.parameters {
                parameter.range[1] = parameter.range[0];
            }
        }
        generator
            .transforms
            .iter_mut()
            .for_each(|effect| effect.weight = 0);
        assert!(generator.generate().is_err());
        generator.effects = 0;
        assert_eq!(
            generator.generate().unwrap(),
            "noise(1.000000, 0.000000)\n  .out(o0);\nrender(o0);"
        );
        generator
            .sources
            .iter_mut()
            .for_each(|source| source.weight = 0);
        assert!(generator.generate().is_err());
    }

    #[test]
    fn validation_failure_removes_previous_generated_script() {
        let mut generator = Generator::default();
        generator.generate_validated(false);
        assert!(generator.generated.is_some());
        generator
            .sources
            .iter_mut()
            .for_each(|source| source.weight = 0);
        generator.generate_validated(false);
        assert!(generator.generated.is_none());
        assert!(generator.error.is_some());
    }

    #[test]
    fn invalid_parameter_ranges_fail_without_producing_a_script() {
        let mut generator = Generator::default();
        for source in &mut generator.sources {
            source.weight = u32::from(source.name == "noise");
        }
        generator.sources[1].parameters[0].range = [5.0, 2.0];
        assert!(generator.generate().unwrap_err().contains("noise.scale"));
        generator.sources[1].parameters[0].range = [f64::NAN, 2.0];
        assert!(generator.generate().is_err());
    }

    #[test]
    fn opening_window_and_generating_do_not_request_loading_or_evaluation() {
        let ctx = egui::Context::default();
        let mut generator = Generator {
            open: true,
            archive: Default::default(),
            ..Default::default()
        };
        let _ = ctx.run(Default::default(), |ctx| {
            assert!(generator.show(ctx, false, None).is_none());
        });
        assert!(generator.generated.is_none());
        generator.generate_validated(false);
        let _ = ctx.run(Default::default(), |ctx| {
            assert!(generator.show(ctx, false, None).is_none());
        });
        assert!(generator.generated.is_some());
    }

    #[test]
    fn history_restores_exact_mutated_code_settings_and_locks_without_loading() {
        let mut generator = Generator {
            archive: Default::default(),
            automatic_preview: false,
            ..Default::default()
        };
        generator.generate_validated(false);
        generator.current_recipe.as_mut().unwrap().chains[0]
            .source
            .locked = true;
        generator.mutate();
        let code = generator.generated.clone().unwrap();
        let recipe = generator.current_recipe.clone().unwrap();
        let id = generator.current_id.unwrap();
        let seed = generator.seed;
        generator.effects = 0;
        generator.seed = 999;
        generator.generate_validated(false);
        generator.restore(id);
        assert_eq!(generator.generated.as_ref(), Some(&code));
        assert_eq!(generator.current_recipe.as_ref(), Some(&recipe));
        assert_eq!(generator.seed, seed);
        assert_eq!(generator.effects, 4);
    }

    #[test]
    fn generator_does_not_capture_shortcuts_when_the_main_editor_has_focus() {
        let ctx = egui::Context::default();
        let mut generator = Generator {
            open: true,
            archive: Default::default(),
            ..Default::default()
        };
        let editor = egui::Id::new("generator_test_main_editor");
        let mut text = String::new();
        for _ in 0..2 {
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.add(egui::TextEdit::singleline(&mut text).id(editor));
                });
                let _ = generator.show(ctx, false, None);
                ctx.memory_mut(|memory| memory.request_focus(editor));
                assert!(!generator.captures_keyboard(ctx));
            });
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn isolated_generator_previews_complete_without_modifying_the_callers_framebuffer() {
        use glow::HasContext;
        let context = native_gl::NativeContext::new().unwrap();
        let gl = context.gl_with_loader(|_| None);
        let (texture, framebuffer) = unsafe {
            let texture = gl.create_texture().unwrap();
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                8,
                8,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            let framebuffer = gl.create_framebuffer().unwrap();
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(texture),
                0,
            );
            gl.clear_buffer_f32_slice(glow::COLOR, 0, &[0.25, 0.5, 0.75, 1.0]);
            (texture, framebuffer)
        };
        for javascript in [false, cfg!(feature = "javascript")] {
            let mut generator = Generator {
                open: true,
                archive: Default::default(),
                outputs: 4,
                composition: Composition::Blend,
                ..Default::default()
            };
            generator.generate_validated(javascript);
            let ctx = egui::Context::default();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while generator.preview_result.is_none() && std::time::Instant::now() < deadline {
                let _ = ctx.run(Default::default(), |ctx| {
                    assert!(generator.show(ctx, javascript, Some(&gl)).is_none());
                });
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(
                matches!(generator.preview_result, Some(Ok(_))),
                "{:?}",
                generator.error
            );
            unsafe {
                assert_eq!(
                    gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING),
                    framebuffer.0.get() as i32
                );
                let mut pixel = [0; 4];
                gl.read_pixels(
                    0,
                    0,
                    1,
                    1,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(&mut pixel)),
                );
                assert_eq!(pixel, [64, 128, 191, 255]);
                assert_eq!(gl.get_error(), glow::NO_ERROR);
            }
        }
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.delete_framebuffer(framebuffer);
            gl.delete_texture(texture);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn generated_sources_and_effects_compile_on_the_graphics_device() {
        let context = native_gl::NativeContext::new().unwrap();
        let gl = context.gl_with_loader(|_| None);
        let mut renderer = hydra_rust::renderer::ShaderRenderer::new(gl);
        let mut generator = Generator {
            animation: 1.0,
            feedback: true,
            ..Default::default()
        };
        for source in 0..generator.sources.len() {
            for effect in 0..generator.transforms.len() {
                for (index, function) in generator.sources.iter_mut().enumerate() {
                    function.weight = u32::from(index == source);
                }
                for (index, function) in generator.transforms.iter_mut().enumerate() {
                    function.weight = u32::from(index == effect);
                }
                let code = generator.generate().unwrap();
                let result = hydra_rust::eval(&code).unwrap();
                let errors = renderer.compile_result_atomic(&result);
                assert!(errors.is_empty(), "{code}: {errors:?}");
            }
        }
        for style in Style::ALL {
            generator.apply_style(style);
            for composition in Composition::ALL {
                generator.composition = composition;
                generator.outputs = 4;
                generator.effects = 8;
                let code = generator.generate().unwrap();
                let graph = hydra_rust::eval(&code).unwrap();
                let errors = renderer.compile_result_atomic(&graph);
                assert!(errors.is_empty(), "{code}: {errors:?}");
            }
        }
    }
}
