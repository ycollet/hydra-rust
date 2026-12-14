use super::egui;

const DOCUMENTATION: &str = include_str!("../../../../DOCUMENTATION.md");

struct Entry {
    title: String,
    category: String,
    body: String,
    search: String,
}

impl Entry {
    fn new(title: String, category: String, body: String) -> Self {
        let search = format!("{title}\n{category}\n{body}").to_lowercase();
        Self {
            title,
            category,
            body,
            search,
        }
    }

    fn matches(&self, query: &str, category: &str) -> bool {
        (category == "All"
            || self.category == category
            || self
                .category
                .strip_prefix(category)
                .is_some_and(|suffix| suffix.starts_with(" / ")))
            && query
                .split_whitespace()
                .all(|word| self.search.contains(word))
    }
}

pub(super) struct Help {
    pub open: bool,
    was_open: bool,
    query: String,
    category: String,
    selected: Option<usize>,
    entries: Vec<Entry>,
}

impl Default for Help {
    fn default() -> Self {
        Self {
            open: false,
            was_open: false,
            query: String::new(),
            category: "All".into(),
            selected: None,
            entries: Vec::new(),
        }
    }
}

fn cells(line: &str) -> Vec<&str> {
    line.trim()
        .trim_matches('|')
        .split('|')
        .map(str::trim)
        .collect()
}

fn entries(document: &str) -> Vec<Entry> {
    let mut result = Vec::new();
    let mut title = "";
    let mut group = "";
    let mut function_title = "";
    let mut body = String::new();
    let mut code = false;
    let mut functions = false;
    for line in document.lines().chain(std::iter::once("## ")) {
        if line.starts_with("```") {
            code = !code;
        }
        let heading = if code {
            None
        } else {
            line.strip_prefix("## ")
                .map(|next| (true, next))
                .or_else(|| line.strip_prefix("### ").map(|next| (false, next)))
        };
        if let Some((top_level, next)) = heading {
            if !title.is_empty() && title != "Contents" && !body.trim().is_empty() {
                result.push(Entry::new(
                    title.into(),
                    if title == group && top_level {
                        "Guides"
                    } else {
                        group
                    }
                    .into(),
                    std::mem::take(&mut body),
                ));
            }
            body.clear();
            if top_level {
                group = next;
            }
            title = next;
            function_title = next;
            functions = false;
            continue;
        }
        body.push_str(line);
        body.push('\n');
        if code {
            continue;
        }
        if let Some(next) = line.strip_prefix("#### ") {
            function_title = next;
        }
        if line.starts_with('|') {
            let columns = cells(line);
            if columns.first() == Some(&"Function") {
                functions = columns.len() == 4;
            } else if functions && columns.len() == 4 && columns[0].starts_with('`') {
                result.push(Entry::new(
                    columns[0].replace('`', ""),
                    if function_title == group {
                        function_title.into()
                    } else {
                        format!("{group} / {function_title}")
                    },
                    format!(
                        "### Arguments and defaults\n{}\n\n### Definition\n{}\n\n### Example\n```\n{}\n```",
                        columns[1], columns[2], columns[3].trim_matches('`')
                    ),
                ));
            }
        } else {
            functions = false;
        }
    }
    result
}

fn prose(ui: &mut egui::Ui, text: &str) {
    ui.label(text.replace('`', "").replace("**", ""));
}

fn document(ui: &mut egui::Ui, body: &str) {
    let mut lines = body.lines().peekable();
    let mut paragraph = String::new();
    while let Some(line) = lines.next() {
        if line.is_empty()
            || line.starts_with('#')
            || line.starts_with("```")
            || line.starts_with('|')
        {
            if !paragraph.is_empty() {
                prose(ui, &paragraph);
                paragraph.clear();
            }
            if line.starts_with("```") {
                let mut code = String::new();
                for line in lines.by_ref() {
                    if line.starts_with("```") {
                        break;
                    }
                    code.push_str(line);
                    code.push('\n');
                }
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    if ui.small_button("Copy example").clicked() {
                        ui.ctx().copy_text(code.trim_end().into());
                    }
                    ui.add(
                        egui::Label::new(egui::RichText::new(code.trim_end()).monospace()).wrap(),
                    );
                });
            } else if line.starts_with('#') {
                ui.add_space(6.0);
                ui.strong(line.trim_start_matches('#').trim());
            } else if line.starts_with('|') {
                let headings = cells(line);
                if lines
                    .peek()
                    .is_some_and(|line| line.starts_with('|') && line.contains("---"))
                {
                    lines.next();
                }
                while lines.peek().is_some_and(|line| line.starts_with('|')) {
                    let row = cells(lines.next().unwrap());
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        for (heading, value) in headings.iter().zip(row) {
                            prose(ui, &format!("{heading}: {value}"));
                        }
                    });
                }
            } else {
                ui.add_space(4.0);
            }
        } else {
            if !paragraph.is_empty() {
                paragraph.push('\n');
            }
            paragraph.push_str(line);
        }
    }
    if !paragraph.is_empty() {
        prose(ui, &paragraph);
    }
}

impl Help {
    pub fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::F1)) {
            self.open = !self.open;
        }
        if self.open
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.open = false;
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, javascript: bool) {
        if !self.open {
            self.was_open = false;
            return;
        }
        let focus_search = !self.was_open;
        if self.entries.is_empty() {
            self.entries = entries(DOCUMENTATION);
        }
        egui::Window::new("Hydra language reference")
            .open(&mut self.open)
            .default_size([900.0, 620.0])
            .min_size([480.0, 320.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Search");
                    let search = ui.add(
                        egui::TextEdit::singleline(&mut self.query)
                            .id_salt("help_search"),
                    );
                    if focus_search {
                        search.request_focus();
                    }
                    if ui.button("Clear").clicked() {
                        self.query.clear();
                    }
                    egui::ComboBox::from_id_salt("help_category")
                        .selected_text(&self.category)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.category, "All".into(), "All");
                            let mut categories: Vec<_> = self.entries.iter().map(|entry| &entry.category).collect();
                            categories.sort();
                            categories.dedup();
                            for category in categories {
                                ui.selectable_value(&mut self.category, category.clone(), category);
                            }
                        });
                });
                ui.label(if javascript {
                    "JavaScript mode. See the JavaScript scripting guide for callbacks, objects, and local modules."
                } else {
                    "Rhai mode. JavaScript-specific APIs require JavaScript mode; see the scripting and compatibility guides."
                });
                ui.horizontal(|ui| {
                    ui.hyperlink_to("Official Hydra documentation", "https://hydra.ojack.xyz/docs/");
                    ui.hyperlink_to("Official function reference", "https://hydra.ojack.xyz/docs/docs/reference/");
                });
                ui.small("Offline project reference. Some functions require optional build features. Examples are never run automatically.");
                ui.separator();
                let query = self.query.to_lowercase();
                let matches: Vec<_> = self.entries.iter().enumerate()
                    .filter(|(_, entry)| entry.matches(&query, &self.category))
                    .map(|(index, _)| index)
                    .collect();
                if self.selected.is_none_or(|selected| !matches.contains(&selected)) {
                    self.selected = matches.first().copied();
                }
                ui.columns(2, |columns| {
                    egui::ScrollArea::vertical().id_salt("help_results").show(&mut columns[0], |ui| {
                        ui.small(format!("{} results", matches.len()));
                        for index in matches {
                            let entry = &self.entries[index];
                            if ui.selectable_label(self.selected == Some(index), format!("{} / {}", entry.category, entry.title)).clicked() {
                                self.selected = Some(index);
                            }
                        }
                    });
                    egui::ScrollArea::vertical().id_salt(("help_detail", self.selected)).show(&mut columns[1], |ui| {
                        if let Some(selected) = self.selected {
                            let entry = &self.entries[selected];
                            ui.heading(&entry.title);
                            ui.small(&entry.category);
                            document(ui, &entry.body);
                        } else {
                            ui.label("No matching definitions or guides.");
                        }
                    });
                });
            });
        self.was_open = self.open;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_focuses_search_and_escape_closes_help() {
        let ctx = egui::Context::default();
        let mut help = Help {
            open: true,
            ..Default::default()
        };
        let _ = ctx.run(Default::default(), |ctx| help.show(ctx, false));
        let search = ctx.memory(|memory| memory.focused()).unwrap();
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Text("osc".into())],
                ..Default::default()
            },
            |ctx| help.show(ctx, false),
        );
        assert_eq!(help.query, "osc");
        ctx.memory_mut(|memory| memory.surrender_focus(search));
        let _ = ctx.run(Default::default(), |ctx| help.show(ctx, false));
        assert!(!ctx.memory(|memory| memory.has_focus(search)));

        for key in [egui::Key::Escape, egui::Key::F1] {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    ..Default::default()
                },
                |ctx| {
                    help.handle_shortcuts(ctx);
                    assert!(!ctx.input(|input| input.key_pressed(key)));
                    help.show(ctx, false);
                },
            );
            if key == egui::Key::Escape {
                assert!(!help.open);
            } else {
                assert!(help.open);
                assert!(ctx.memory(|memory| memory.has_focus(search)));
                assert_eq!(help.query, "osc");
            }
        }
    }

    #[test]
    fn reference_extracts_definitions_and_ignores_tables_inside_examples() {
        let document = "## Sources\n| Function | Parameters | Description | Example |\n|---|---|---|---|\n| `osc` | `frequency=60` | Oscillator | `osc().out()` |\n```\n## Not a section\n| `fake` | x | y | z |\n```\n## Geometry\nRotate a chain.";
        let entries = entries(document);
        assert_eq!(entries.len(), 3);
        let oscillator = &entries[0];
        assert_eq!(oscillator.title, "osc");
        assert!(oscillator.body.contains("frequency=60"));
        assert!(oscillator.body.contains("osc().out()"));
        assert!(oscillator.matches(&"OSC frequency".to_lowercase(), "Sources"));
        assert!(!oscillator.matches("osc", "Geometry"));
        assert!(!oscillator.matches("osc missing", "All"));
        assert_eq!(entries[2].title, "Geometry");
        assert_eq!(entries[2].category, "Guides");
    }

    #[test]
    fn embedded_reference_includes_core_functions_and_native_guides() {
        let entries = entries(DOCUMENTATION);
        for name in ["osc", "rotate", "color", "blend", "modulate"] {
            assert!(
                entries
                    .iter()
                    .any(|entry| entry.title == name && entry.body.contains("Example")),
                "{name}"
            );
        }
        assert_eq!(entries.first().unwrap().title, "Keyboard shortcuts");
        for (name, category) in [
            ("Modulation toolkit", "EXTENSION"),
            ("Performance workspace", "EXTENSION"),
            ("JavaScript scripting", "LANGUAGE"),
            ("Differences from browser Hydra", "LANGUAGE"),
        ] {
            assert!(
                entries
                    .iter()
                    .any(|entry| entry.title == name && entry.category == category),
                "{name}"
            );
        }
    }

    #[test]
    fn grouped_reference_filters_topics_and_nested_functions() {
        let document = "## LANGUAGE\n### Sources\n| Function | Parameters | Description | Example |\n|---|---|---|---|\n| `osc` | frequency | Oscillator | `osc().out()` |\n## EXTENSION\n### Additional shader functions\n#### Source extensions\n| Function | Parameters | Description | Example |\n|---|---|---|---|\n| `spiral` | a, b | Spiral | `spiral().out()` |\n```\n### Not a topic\n#### Not a category\n| `fake` | x | y | z |\n```\n";
        let entries = entries(document);
        let oscillator = entries.iter().find(|entry| entry.title == "osc").unwrap();
        assert_eq!(oscillator.category, "LANGUAGE / Sources");
        assert!(oscillator.matches("frequency", "LANGUAGE"));
        assert!(oscillator.matches("osc", "LANGUAGE / Sources"));
        assert!(!oscillator.matches("osc", "EXTENSION"));
        let spiral = entries
            .iter()
            .find(|entry| entry.title == "spiral")
            .unwrap();
        assert_eq!(spiral.category, "EXTENSION / Source extensions");
        assert!(spiral.matches("spiral", "EXTENSION"));
        assert!(!spiral.matches("spiral", "LANGUAGE"));
        assert!(!spiral.matches("spiral", "EXT"));
        assert!(
            entries
                .iter()
                .any(|entry| entry.title == "Sources" && entry.category == "LANGUAGE")
        );
        assert!(
            !entries
                .iter()
                .any(|entry| entry.title == "fake" || entry.title == "Not a topic")
        );
    }

    #[test]
    fn help_filters_results_and_renders_guides_without_a_graphics_context() {
        let ctx = egui::Context::default();
        let mut help = Help {
            open: true,
            query: "OSC frequency".into(),
            category: "LANGUAGE / Sources".into(),
            ..Default::default()
        };
        let _ = ctx.run(Default::default(), |ctx| help.show(ctx, false));
        assert_eq!(help.entries[help.selected.unwrap()].title, "osc");
        help.query = "no_such_hydra_function".into();
        let _ = ctx.run(Default::default(), |ctx| help.show(ctx, false));
        assert!(help.selected.is_none());
        help.query.clear();
        for (title, category) in [
            ("JavaScript scripting", "LANGUAGE"),
            ("Sources", "LANGUAGE"),
            ("Modulation toolkit", "EXTENSION"),
        ] {
            help.category = category.into();
            help.selected = help
                .entries
                .iter()
                .position(|entry| entry.category == category && entry.title == title);
            let _ = ctx.run(Default::default(), |ctx| help.show(ctx, true));
            assert_eq!(help.entries[help.selected.unwrap()].title, title);
        }
    }
}
