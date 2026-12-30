use serde::{Deserialize, Serialize};

use super::{Function, Generator, Random};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Style {
    #[default]
    Custom,
    Geometric,
    Organic,
    Glitch,
    Feedback,
}

impl Style {
    pub const ALL: [Self; 5] = [
        Self::Custom,
        Self::Geometric,
        Self::Organic,
        Self::Glitch,
        Self::Feedback,
    ];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Palette {
    #[default]
    None,
    Random,
    Warm,
    Cool,
    Monochrome,
}

impl Palette {
    pub const ALL: [Self; 5] = [
        Self::None,
        Self::Random,
        Self::Warm,
        Self::Cool,
        Self::Monochrome,
    ];
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Argument {
    pub value: f64,
    pub range: [f64; 2],
    pub motion: Option<[f64; 2]>,
}

impl Argument {
    fn code(&self) -> String {
        match self.motion {
            Some([amplitude, speed]) => format!(
                "() => {:.6} + Math.sin(time * {speed:.6}) * {amplitude:.6}",
                self.value
            ),
            None => format!("{:.6}", self.value),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Invocation {
    pub name: String,
    pub arguments: Vec<Argument>,
    pub locked: bool,
}

impl Invocation {
    pub fn code(&self) -> String {
        format!(
            "{}({})",
            self.name,
            self.arguments
                .iter()
                .map(Argument::code)
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Composition {
    #[default]
    None,
    Blend,
    Mask,
    Modulate,
}

impl Composition {
    pub const ALL: [Self; 4] = [Self::None, Self::Blend, Self::Mask, Self::Modulate];
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Chain {
    pub source: Invocation,
    pub effects: Vec<Invocation>,
    pub composition: Composition,
    pub other: Option<Invocation>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Recipe {
    pub chains: Vec<Chain>,
    pub palette: Option<Invocation>,
    pub audio: bool,
    pub feedback: Option<f64>,
    pub monochrome: bool,
}

impl Recipe {
    pub fn validate(&self, generator: &Generator) -> Result<(), String> {
        fn invocation(invocation: &Invocation, functions: &[Function]) -> Result<(), String> {
            let function = functions
                .iter()
                .find(|function| function.name == invocation.name)
                .ok_or("Unknown function in saved generator recipe.")?;
            if invocation.arguments.len() != function.parameters.len() {
                return Err("Invalid argument count in saved generator recipe.".into());
            }
            for (argument, parameter) in invocation.arguments.iter().zip(&function.parameters) {
                let [min, max] = argument.range;
                if ![min, max, argument.value]
                    .iter()
                    .all(|value| value.is_finite())
                    || min > max
                    || min < parameter.bounds[0]
                    || max > parameter.bounds[1]
                    || argument.value < min
                    || argument.value > max
                {
                    return Err("Invalid argument in saved generator recipe.".into());
                }
                if let Some([amplitude, speed]) = argument.motion
                    && (!amplitude.is_finite()
                        || !speed.is_finite()
                        || amplitude < 0.0
                        || speed <= 0.0
                        || argument.value - amplitude < min - 1e-9
                        || argument.value + amplitude > max + 1e-9)
                {
                    return Err("Invalid animation in saved generator recipe.".into());
                }
            }
            Ok(())
        }
        if !(1..=4).contains(&self.chains.len())
            || self
                .feedback
                .is_some_and(|amount| !(0.0..=0.95).contains(&amount))
        {
            return Err("Invalid saved generator output count or feedback amount.".into());
        }
        for chain in &self.chains {
            if chain.effects.len() > 8
                || (chain.composition == Composition::None) != chain.other.is_none()
            {
                return Err("Invalid saved generator composition.".into());
            }
            invocation(&chain.source, &generator.sources)?;
            for effect in &chain.effects {
                invocation(effect, &generator.transforms)?;
            }
            if let Some(other) = &chain.other {
                invocation(other, &generator.sources)?;
            }
        }
        if let Some(palette) = &self.palette {
            invocation(
                palette,
                &[super::function(
                    "color",
                    &[("red", 0.0, 1.5), ("green", 0.0, 1.5), ("blue", 0.0, 1.5)],
                )],
            )?;
            if palette.name != "color" {
                return Err("Invalid saved generator palette.".into());
            }
        }
        Ok(())
    }

    pub fn code(&self) -> String {
        let mut code = String::new();
        for (output, chain) in self.chains.iter().enumerate() {
            code.push_str(&chain.source.code());
            for effect in &chain.effects {
                code.push_str(&format!("\n  .{}", effect.code()));
            }
            if let Some(other) = &chain.other {
                let other = other.code();
                code.push_str(&match chain.composition {
                    Composition::None => String::new(),
                    Composition::Blend => format!("\n  .blend({other}, 0.5)"),
                    Composition::Mask => format!("\n  .mask({other})"),
                    Composition::Modulate => format!("\n  .modulate({other}, 0.1)"),
                });
            }
            if let Some(palette) = &self.palette {
                if self.monochrome {
                    code.push_str("\n  .saturate(0.0)");
                }
                code.push_str(&format!("\n  .{}", palette.code()));
            }
            if self.audio {
                code.push_str("\n  .brightness(() => a.fft[0] * 0.3)");
            }
            if let Some(amount) = self.feedback {
                code.push_str(&format!("\n  .blend(src(o{output}), {amount:.6})"));
            }
            code.push_str(&format!("\n  .out(o{output});\n"));
        }
        code.push_str(if self.chains.len() == 1 {
            "render(o0);"
        } else {
            "render();"
        });
        code
    }

    pub fn mutate(&self, seed: u64, strength: f64) -> Result<Self, String> {
        let mut next = self.clone();
        let mut candidates = Vec::new();
        for chain in &mut next.chains {
            for invocation in std::iter::once(&mut chain.source)
                .chain(chain.effects.iter_mut())
                .chain(chain.other.iter_mut())
            {
                if !invocation.locked {
                    candidates.extend(
                        invocation
                            .arguments
                            .iter_mut()
                            .filter(|argument| argument.range[0] < argument.range[1]),
                    );
                }
            }
        }
        if let Some(palette) = &mut next.palette
            && !palette.locked
        {
            candidates.extend(
                palette
                    .arguments
                    .iter_mut()
                    .filter(|argument| argument.range[0] < argument.range[1]),
            );
        }
        if candidates.is_empty() {
            return Err(
                "Unlock an element with a nonconstant parameter range before mutating.".into(),
            );
        }
        let mut random = Random(seed);
        let index = random.next() as usize % candidates.len();
        let argument = &mut candidates[index];
        if let Some([amplitude, speed]) = &mut argument.motion {
            *speed = (*speed * (1.0 + (random.unit() * 2.0 - 1.0) * strength)).clamp(0.05, 2.0);
            *amplitude *= 1.0 - random.unit() * strength * 0.5;
        } else {
            let [min, max] = argument.range;
            let step = (max - min) * strength * (0.1 + random.unit() * 0.9);
            argument.value = if argument.value + step <= max {
                argument.value + step
            } else {
                (argument.value - step).max(min)
            };
        }
        drop(candidates);
        if next.monochrome
            && let (Some(palette), Some(previous)) = (&mut next.palette, &self.palette)
        {
            // Grayscale palette channels must move together during mutation.
            let changed = palette
                .arguments
                .iter()
                .zip(&previous.arguments)
                .find(|(next, old)| next != old)
                .map(|(next, _)| next.value);
            if let Some(value) = changed {
                palette
                    .arguments
                    .iter_mut()
                    .for_each(|argument| argument.value = value);
            }
        }
        if next.code() == self.code() {
            return Err("Mutation is too small to change the script. Increase strength or widen the parameter ranges.".into());
        }
        Ok(next)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct FunctionSettings {
    name: String,
    weight: u32,
    ranges: Vec<[f64; 2]>,
}

impl FunctionSettings {
    fn from_functions(functions: &[Function]) -> Vec<Self> {
        functions
            .iter()
            .map(|function| Self {
                name: function.name.to_string(),
                weight: function.weight,
                ranges: function
                    .parameters
                    .iter()
                    .map(|parameter| parameter.range)
                    .collect(),
            })
            .collect()
    }

    fn apply(settings: &[Self], functions: &mut [Function]) -> Result<(), String> {
        if settings.len() != functions.len() {
            return Err("Saved generator function selection is incompatible.".into());
        }
        for (setting, function) in settings.iter().zip(functions) {
            if setting.name != function.name
                || setting.weight > 10
                || setting.ranges.len() != function.parameters.len()
            {
                return Err("Invalid saved generator function settings.".into());
            }
            function.weight = setting.weight;
            for (range, parameter) in setting.ranges.iter().zip(&mut function.parameters) {
                if !range.iter().all(|value| value.is_finite())
                    || range[0] > range[1]
                    || range[0] < parameter.bounds[0]
                    || range[1] > parameter.bounds[1]
                {
                    return Err("Invalid saved generator parameter range.".into());
                }
                parameter.range = *range;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Settings {
    pub(super) seed: u64,
    effects: usize,
    animation: f64,
    feedback: bool,
    feedback_amount: f64,
    audio: bool,
    outputs: usize,
    composition: Composition,
    palette: Palette,
    style: Style,
    mutation_strength: f64,
    sources: Vec<FunctionSettings>,
    transforms: Vec<FunctionSettings>,
}

impl Settings {
    pub fn capture(generator: &Generator) -> Self {
        Self {
            seed: generator.seed,
            effects: generator.effects,
            animation: generator.animation,
            feedback: generator.feedback,
            feedback_amount: generator.feedback_amount,
            audio: generator.audio,
            outputs: generator.outputs,
            composition: generator.composition,
            palette: generator.palette,
            style: generator.style,
            mutation_strength: generator.mutation_strength,
            sources: FunctionSettings::from_functions(&generator.sources),
            transforms: FunctionSettings::from_functions(&generator.transforms),
        }
    }

    pub fn apply(&self, generator: &mut Generator) -> Result<(), String> {
        if self.effects > 8
            || !(1..=4).contains(&self.outputs)
            || !(0.0..=1.0).contains(&self.animation)
            || !(0.0..=0.95).contains(&self.feedback_amount)
            || !(0.01..=1.0).contains(&self.mutation_strength)
        {
            return Err("Invalid saved generator settings.".into());
        }
        let mut sources = generator.sources.clone();
        let mut transforms = generator.transforms.clone();
        FunctionSettings::apply(&self.sources, &mut sources)?;
        FunctionSettings::apply(&self.transforms, &mut transforms)?;
        generator.sources = sources;
        generator.transforms = transforms;
        generator.seed = self.seed;
        generator.effects = self.effects;
        generator.animation = self.animation;
        generator.feedback = self.feedback;
        generator.feedback_amount = self.feedback_amount;
        generator.audio = self.audio;
        generator.outputs = self.outputs;
        generator.composition = self.composition;
        generator.palette = self.palette;
        generator.style = self.style;
        generator.mutation_strength = self.mutation_strength;
        Ok(())
    }
}

impl Generator {
    pub(super) fn make_invocation(
        &self,
        function: &Function,
        random: &mut Random,
    ) -> Result<Invocation, String> {
        let mut arguments = Vec::new();
        for parameter in &function.parameters {
            let [min, max] = parameter.range;
            if !min.is_finite()
                || !max.is_finite()
                || min > max
                || min < parameter.bounds[0]
                || max > parameter.bounds[1]
            {
                return Err(format!(
                    "Invalid range for {}.{}.",
                    function.name, parameter.name
                ));
            }

            let animate = random.unit() < self.animation && min != max;
            arguments.push(Argument {
                value: if animate {
                    (min + max) * 0.5
                } else {
                    min + random.unit() * (max - min)
                },
                range: [min, max],
                motion: animate.then(|| [(max - min) * 0.5, 0.1 + random.unit() * 0.9]),
            });
        }
        Ok(Invocation {
            name: function.name.to_string(),
            arguments,
            locked: false,
        })
    }

    pub(super) fn recipe(&self) -> Result<Recipe, String> {
        if self.effects > 8 || !(1..=4).contains(&self.outputs) {
            return Err("Generate at most eight effects and four outputs.".into());
        }
        if self.audio && !cfg!(feature = "audio") {
            return Err("Audio reactivity requires a build with --features audio.".into());
        }
        let previous = self.current_recipe.as_ref();
        let mut random = Random(self.seed);
        let mut chains = Vec::new();
        let outputs = self.outputs.max(previous.map_or(0, |recipe| {
            recipe
                .chains
                .iter()
                .rposition(|chain| {
                    chain.source.locked
                        || chain.effects.iter().any(|effect| effect.locked)
                        || chain.other.as_ref().is_some_and(|other| other.locked)
                })
                .map_or(0, |index| index + 1)
        }));
        for output in 0..outputs {
            let old = previous.and_then(|recipe| recipe.chains.get(output));
            let source = match old
                .map(|chain| &chain.source)
                .filter(|source| source.locked)
            {
                Some(source) => source.clone(),
                None => self.make_invocation(random.choose(&self.sources)?, &mut random)?,
            };
            let mut effects = Vec::new();
            let count = self.effects.max(old.map_or(0, |chain| {
                chain
                    .effects
                    .iter()
                    .rposition(|effect| effect.locked)
                    .map_or(0, |index| index + 1)
            }));
            for index in 0..count {
                effects.push(
                    match old
                        .and_then(|chain| chain.effects.get(index))
                        .filter(|effect| effect.locked)
                    {
                        Some(effect) => effect.clone(),
                        None => {
                            self.make_invocation(random.choose(&self.transforms)?, &mut random)?
                        }
                    },
                );
            }
            let locked_other = old
                .and_then(|chain| chain.other.as_ref())
                .filter(|other| other.locked);
            let composition = if locked_other.is_some() {
                old.map_or(self.composition, |chain| chain.composition)
            } else {
                self.composition
            };
            let other = if composition == Composition::None {
                None
            } else {
                Some(
                    match old
                        .and_then(|chain| chain.other.as_ref())
                        .filter(|other| other.locked)
                    {
                        Some(other) => other.clone(),
                        None => self.make_invocation(random.choose(&self.sources)?, &mut random)?,
                    },
                )
            };
            chains.push(Chain {
                source,
                effects,
                composition,
                other,
            });
        }
        let palette = match previous
            .and_then(|recipe| recipe.palette.as_ref())
            .filter(|palette| palette.locked)
        {
            Some(palette) => Some(palette.clone()),
            None if self.palette == Palette::None => None,
            None => {
                let ranges = match self.palette {
                    Palette::Warm => [[0.8, 1.2], [0.2, 0.6], [0.1, 0.3]],
                    Palette::Cool => [[0.1, 0.3], [0.4, 0.8], [0.8, 1.2]],
                    Palette::Monochrome => [[0.4, 1.0]; 3],
                    _ => [[0.2, 1.2]; 3],
                };
                let mut arguments: Vec<_> = ranges
                    .into_iter()
                    .map(|range| Argument {
                        value: range[0] + random.unit() * (range[1] - range[0]),
                        range,
                        motion: None,
                    })
                    .collect();
                if self.palette == Palette::Monochrome {
                    let value = arguments[0].value;
                    arguments
                        .iter_mut()
                        .for_each(|argument| argument.value = value);
                }
                Some(Invocation {
                    name: "color".into(),
                    arguments,
                    locked: false,
                })
            }
        };
        Ok(Recipe {
            chains,
            palette,
            audio: self.audio,
            feedback: self.feedback.then_some(self.feedback_amount),
            monochrome: previous.is_some_and(|recipe| {
                recipe
                    .palette
                    .as_ref()
                    .is_some_and(|palette| palette.locked)
                    && recipe.monochrome
            }) || (self.palette == Palette::Monochrome
                && !previous.is_some_and(|recipe| {
                    recipe
                        .palette
                        .as_ref()
                        .is_some_and(|palette| palette.locked)
                })),
        })
    }

    pub(super) fn apply_style(&mut self, style: Style) {
        self.style = style;
        if style == Style::Custom {
            return;
        }
        self.effects = 4;
        self.outputs = 1;
        self.audio = false;
        self.feedback = style == Style::Feedback;
        self.feedback_amount = 0.7;
        self.animation = match style {
            Style::Glitch => 0.15,
            _ => 0.4,
        };
        self.composition = match style {
            Style::Geometric => Composition::Mask,
            Style::Organic | Style::Feedback => Composition::Modulate,
            _ => Composition::Blend,
        };
        self.palette = match style {
            Style::Organic => Palette::Cool,
            Style::Geometric => Palette::Warm,
            Style::Glitch => Palette::Random,
            _ => Palette::None,
        };
        for source in &mut self.sources {
            source.weight = match style {
                Style::Geometric => u32::from(matches!(source.name, "shape" | "osc")),
                Style::Organic => u32::from(matches!(source.name, "noise" | "voronoi")),
                _ => 1,
            };
        }
        for effect in &mut self.transforms {
            effect.weight = match style {
                Style::Geometric => u32::from(matches!(
                    effect.name,
                    "rotate" | "repeat" | "kaleid" | "scale"
                )),
                Style::Organic => u32::from(matches!(
                    effect.name,
                    "scale" | "hue" | "scrollX" | "scrollY"
                )),
                Style::Glitch => {
                    if matches!(effect.name, "pixelate" | "repeat" | "contrast") {
                        4
                    } else {
                        1
                    }
                }
                _ => 1,
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_compositions_and_multiple_outputs_generate_valid_scripts() {
        for style in Style::ALL {
            for composition in Composition::ALL {
                let mut generator = Generator::default();
                generator.apply_style(style);
                generator.composition = composition;
                generator.outputs = 4;
                generator.animation = 1.0;
                let recipe = generator.recipe().unwrap();
                recipe.validate(&generator).unwrap();
                let code = recipe.code();
                let result = hydra_rust::eval(&code).unwrap();
                assert!(result.shaders.iter().all(Option::is_some));
                assert!(matches!(
                    result.render_mode,
                    hydra_rust::eval::RenderMode::All
                ));
                Generator::validate_code(&code, false).unwrap();
                #[cfg(feature = "javascript")]
                Generator::validate_code(&code, true).unwrap();
            }
        }
    }

    #[test]
    fn mutation_changes_one_unlocked_element_and_preserves_the_structure() {
        let mut generator = Generator {
            composition: Composition::Modulate,
            palette: Palette::Warm,
            ..Default::default()
        };
        let mut recipe = generator.recipe().unwrap();
        recipe.chains[0].source.locked = true;
        recipe.palette.as_mut().unwrap().locked = true;
        let mutated = recipe.mutate(42, 0.2).unwrap();
        assert_ne!(recipe.code(), mutated.code());
        assert_eq!(recipe.chains[0].source, mutated.chains[0].source);
        assert_eq!(recipe.palette, mutated.palette);
        assert_eq!(recipe.chains[0].composition, mutated.chains[0].composition);
        let changes = recipe.chains[0]
            .effects
            .iter()
            .zip(&mutated.chains[0].effects)
            .filter(|(old, new)| old != new)
            .count()
            + usize::from(recipe.chains[0].other != mutated.chains[0].other);
        assert_eq!(changes, 1);
        generator.current_recipe = Some(recipe.clone());
        generator.seed = 99;
        generator.composition = Composition::None;
        recipe.chains[0].other.as_mut().unwrap().locked = true;
        generator.current_recipe = Some(recipe.clone());
        let regenerated = generator.recipe().unwrap();
        assert_eq!(regenerated.chains[0].source, recipe.chains[0].source);
        assert_eq!(regenerated.palette, recipe.palette);
        assert_eq!(regenerated.chains[0].other, recipe.chains[0].other);
        assert_eq!(
            regenerated.chains[0].composition,
            recipe.chains[0].composition
        );
        for effect in &mut recipe.chains[0].effects {
            effect.locked = true;
        }
        recipe.chains[0].other.as_mut().unwrap().locked = true;
        assert!(recipe.mutate(99, 0.2).is_err());
    }

    #[test]
    fn locked_effect_positions_survive_lower_counts_and_monochrome_mutations_stay_gray() {
        let mut generator = Generator::default();
        let mut recipe = generator.recipe().unwrap();
        recipe.chains[0].effects[3].locked = true;
        generator.current_recipe = Some(recipe.clone());
        generator.effects = 0;
        assert_eq!(
            generator.recipe().unwrap().chains[0].effects[3],
            recipe.chains[0].effects[3]
        );
        generator.current_recipe = None;
        generator.palette = Palette::Monochrome;
        let mut recipe = generator.recipe().unwrap();
        recipe.chains[0].source.locked = true;
        let mutated = recipe.mutate(1, 0.5).unwrap();
        let arguments = &mutated.palette.as_ref().unwrap().arguments;
        assert_eq!(arguments[0].value, arguments[1].value);
        assert_eq!(arguments[1].value, arguments[2].value);
        assert!(mutated.code().contains(".saturate(0.0)"));
    }

    #[test]
    fn subprecision_mutations_report_an_error_instead_of_returning_identical_code() {
        let generator = Generator {
            effects: 0,
            ..Default::default()
        };
        let mut recipe = generator.recipe().unwrap();
        for argument in &mut recipe.chains[0].source.arguments {
            argument.value = (argument.range[0] + argument.range[1]) * 0.5;
            argument.range = [argument.value - 1e-10, argument.value + 1e-10];
            argument.motion = None;
        }
        assert!(recipe.mutate(1, 0.01).unwrap_err().contains("too small"));
    }
}
