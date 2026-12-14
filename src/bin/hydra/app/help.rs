use super::egui;

mod availability;
mod examples;
mod markdown;

pub(super) use examples::Example;

const DOCUMENTATION: &str = include_str!("../../../../DOCUMENTATION.md");

struct Entry {
    title: String,
    category: String,
    #[cfg(test)]
    body: String,
    search: String,
    title_lower: String,
    blocks: Vec<markdown::Block>,
    availability: availability::Availability,
    function: bool,
}

impl Entry {
    fn new(title: String, category: String, body: String) -> Self {
        let search = format!("{title}\n{category}\n{body}").to_lowercase();
        Self {
            title_lower: title.to_lowercase(),
            blocks: markdown::parse(&body),
            availability: availability::Availability::for_entry(&title, &category),
            function: false,
            title,
            category,
            #[cfg(test)]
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

    fn rank(&self, query: &str) -> u8 {
        let query = query.trim().trim_end_matches("()").trim_start_matches('.');
        let exact = self.title_lower.split(" / ").any(|name| {
            let name = name
                .split('(')
                .next()
                .unwrap_or(name)
                .trim_start_matches('.');
            name == query || name.rsplit('.').next() == Some(query)
        });
        if query.is_empty() {
            0
        } else if exact {
            if self.function { 0 } else { 1 }
        } else if self.title_lower.trim_start_matches('.').starts_with(query) {
            2
        } else {
            3
        }
    }
}

#[derive(Clone)]
struct Visit {
    selected: usize,
    anchor: Option<String>,
    query: String,
    category: String,
}

pub(super) struct Help {
    pub open: bool,
    was_open: bool,
    query: String,
    category: String,
    selected: Option<usize>,
    entries: Vec<Entry>,
    back: Vec<Visit>,
    forward: Vec<Visit>,
    anchor: Option<String>,
    scroll_to: Option<String>,
    focus_search: bool,
    search_id: Option<egui::Id>,
    pending_example: Option<Example>,
    error: Option<String>,
    highlighter: crate::highlight::HydraHighlighter,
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
            back: Vec::new(),
            forward: Vec::new(),
            anchor: None,
            scroll_to: None,
            focus_search: false,
            search_id: None,
            pending_example: None,
            error: None,
            highlighter: crate::highlight::HydraHighlighter::new(),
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
    let mut functions = None;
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
            functions = None;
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
            if matches!(columns.first(), Some(&"Function" | &"Method")) {
                functions = columns
                    .iter()
                    .position(|column| *column == "Example")
                    .filter(|_| matches!(columns.len(), 3 | 4))
                    .map(|example| (columns.len(), example));
            } else if let Some((count, example)) = functions
                && columns.len() == count
                && columns[0].starts_with('`')
            {
                let arguments = if count == 4 { columns[1] } else { columns[0] };
                let description = if count == 4 {
                    columns[2]
                } else {
                    columns[if example == 1 { 2 } else { 1 }]
                };
                let mut entry = Entry::new(
                    columns[0].replace('`', ""),
                    if function_title == group {
                        function_title.into()
                    } else {
                        format!("{group} / {function_title}")
                    },
                    format!(
                        "### Arguments and defaults\n{}\n\n### Definition\n{}\n\n### Example\n```\n{}\n```",
                        arguments,
                        description,
                        columns[example].trim_matches('`')
                    ),
                );
                entry.function = true;
                result.push(entry);
            }
        } else {
            functions = None;
        }
    }
    result
}

impl Help {
    fn results(&self) -> Vec<usize> {
        let query = self.query.to_lowercase();
        let mut result: Vec<_> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.matches(&query, &self.category))
            .map(|(index, _)| index)
            .collect();
        result.sort_by_key(|index| self.entries[*index].rank(&query));
        result
    }

    fn location(&self) -> Option<Visit> {
        self.selected.map(|selected| Visit {
            selected,
            anchor: self.anchor.clone(),
            query: self.query.clone(),
            category: self.category.clone(),
        })
    }

    fn restore(&mut self, location: Visit) {
        self.selected = Some(location.selected);
        self.anchor = location.anchor;
        self.scroll_to = Some(self.anchor.clone().unwrap_or_default());
        self.query = location.query;
        self.category = location.category;
    }

    fn visit(&mut self, selected: usize, anchor: Option<String>, clear_filters: bool) {
        if self.selected != Some(selected) || self.anchor != anchor || clear_filters {
            if let Some(location) = self.location() {
                if self.back.len() >= 128 {
                    self.back.remove(0);
                }
                self.back.push(location);
            }
            self.forward.clear();
            if clear_filters {
                self.query.clear();
                self.category = "All".into();
            }
            self.selected = Some(selected);
            self.anchor = anchor;
            self.scroll_to = Some(self.anchor.clone().unwrap_or_default());
        }
    }

    fn go_back(&mut self) {
        if let Some(previous) = self.back.pop() {
            if let Some(current) = self.location() {
                self.forward.push(current);
            }
            self.restore(previous);
        }
    }

    fn go_forward(&mut self) {
        if let Some(next) = self.forward.pop() {
            if let Some(current) = self.location() {
                self.back.push(current);
            }
            self.restore(next);
        }
    }

    fn follow_anchor(&mut self, anchor: &str) -> Result<(), String> {
        let index = self.entries.iter().position(|entry| !entry.function && (
            markdown::anchor(&entry.title) == anchor
            || entry.blocks.iter().any(|block| matches!(block, markdown::Block::Heading { anchor: target, .. } if target == anchor))
        )).or_else(|| self.entries.iter().position(|entry| markdown::anchor(&entry.category) == anchor))
            .ok_or_else(|| format!("Help topic not found: #{anchor}"))?;
        self.visit(index, Some(anchor.into()), true);
        Ok(())
    }

    fn follow_link(&mut self, ctx: &egui::Context, link: &str) {
        let result = if let Some(anchor) = link
            .strip_prefix('#')
            .or_else(|| link.strip_prefix("DOCUMENTATION.md#"))
        {
            self.follow_anchor(anchor)
        } else if link.starts_with("examples/")
            && matches!(
                std::path::Path::new(link)
                    .extension()
                    .and_then(|part| part.to_str()),
                Some("hydra" | "js" | "mjs")
            )
        {
            let executable = std::env::current_exe().ok();
            let roots =
                super::resources::example_roots(executable.as_deref(), std::env::consts::OS);
            examples::load(link, &roots).map(|example| self.pending_example = Some(example))
        } else if link.starts_with("https://") || link.starts_with("http://") {
            ctx.open_url(egui::OpenUrl::new_tab(link));
            Ok(())
        } else if !link.contains(':')
            && !std::path::Path::new(link).is_absolute()
            && !link.split('/').any(|part| part == "..")
        {
            ctx.open_url(egui::OpenUrl::new_tab(format!(
                "https://github.com/sova-org/hydra-rust/blob/HEAD/{link}"
            )));
            Ok(())
        } else {
            Err(format!("Unsupported help link: {link}"))
        };
        match result {
            Ok(()) => self.error = None,
            Err(error) => {
                log::warn!("{error}");
                self.error = Some(error);
            }
        }
    }

    pub fn captures_keyboard(&self, ctx: &egui::Context) -> bool {
        self.open
            && (self.pending_example.is_some()
                || self.focus_search
                || !self.was_open
                || ctx
                    .memory(|memory| memory.focused().is_none_or(|id| self.search_id == Some(id))))
    }

    pub fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::F1)) {
            self.open = !self.open;
        }
        if self.open
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.open = false;
            self.pending_example = None;
        }
        if !self.open {
            return;
        }
        if self.entries.is_empty() {
            self.entries = entries(DOCUMENTATION);
        }
        if self.pending_example.is_some() {
            return;
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
            self.focus_search = true;
        }
        if !self.captures_keyboard(ctx) {
            return;
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::ALT, egui::Key::ArrowLeft)) {
            self.go_back();
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::ALT, egui::Key::ArrowRight)) {
            self.go_forward();
        }
        for (key, direction) in [(egui::Key::ArrowDown, 1isize), (egui::Key::ArrowUp, -1)] {
            if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, key)) {
                let results = self.results();
                if !results.is_empty() {
                    let position = self
                        .selected
                        .and_then(|selected| results.iter().position(|index| *index == selected))
                        .map_or(0, |position| {
                            position
                                .saturating_add_signed(direction)
                                .min(results.len() - 1)
                        });
                    self.visit(results[position], None, false);
                }
            }
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
            if self.selected.is_none() {
                self.selected = self.results().first().copied();
            }
            if let Some(id) = self.search_id {
                ctx.memory_mut(|memory| memory.surrender_focus(id));
            }
            self.scroll_to = Some(String::new());
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        javascript: bool,
        editor_empty: bool,
    ) -> Option<Example> {
        if !self.open {
            self.was_open = false;
            self.pending_example = None;
            return None;
        }
        let focus_search = std::mem::take(&mut self.focus_search) || !self.was_open;
        if self.entries.is_empty() {
            self.entries = entries(DOCUMENTATION);
        }
        let mut open = self.open;
        let mut link = None;
        egui::Window::new("Hydra language reference")
            .open(&mut open)
            .default_size([900.0, 620.0])
            .min_size([480.0, 320.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.add_enabled(!self.back.is_empty(), egui::Button::new("Back")).clicked() { self.go_back(); }
                    if ui.add_enabled(!self.forward.is_empty(), egui::Button::new("Forward")).clicked() { self.go_forward(); }
                    ui.small("Ctrl/Cmd+F: search | Up/Down: select | Enter: open");
                });
                ui.horizontal(|ui| {
                    ui.label("Search");
                    let search = ui.add(
                        egui::TextEdit::singleline(&mut self.query)
                            .id_salt("help_search"),
                    );
                    self.search_id = Some(search.id);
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
                if let Some(error) = &self.error { ui.colored_label(egui::Color32::YELLOW, error); }
                ui.separator();
                let matches = self.results();
                if self.selected.is_none_or(|selected| !matches.contains(&selected)) {
                    self.selected = matches.first().copied();
                    self.anchor = None;
                    self.scroll_to = Some(String::new());
                }
                ui.columns(2, |columns| {
                    egui::ScrollArea::vertical().id_salt("help_results").show(&mut columns[0], |ui| {
                        ui.small(format!("{} results", matches.len()));
                        for index in matches {
                            let entry = &self.entries[index];
                            let response = ui.selectable_label(self.selected == Some(index), format!("{} / {}", entry.category, entry.title));
                            if self.selected == Some(index) && self.scroll_to.is_some() {
                                response.scroll_to_me(Some(egui::Align::Center));
                            }
                            if response.clicked() { self.visit(index, None, false); }
                        }
                    });
                    egui::ScrollArea::vertical().id_salt(("help_detail", self.selected)).show(&mut columns[1], |ui| {
                        if let Some(selected) = self.selected {
                            let entry = &self.entries[selected];
                            let heading = ui.heading(&entry.title);
                            let scroll = self.scroll_to.take();
                            if scroll.as_deref().is_some_and(|target| target.is_empty() || target == markdown::anchor(&entry.title)) {
                                heading.scroll_to_me(Some(egui::Align::TOP));
                            }
                            ui.small(&entry.category);
                            entry.availability.show(ui, javascript);
                            ui.separator();
                            link = markdown::show(ui, &entry.blocks, &self.highlighter, scroll.as_deref());
                        } else {
                            ui.label("No matching definitions or guides.");
                        }
                    });
                });
            });
        self.open = open;
        if let Some(link) = link {
            self.follow_link(ctx, &link);
        }
        let mut loaded = None;
        if self.open && self.pending_example.is_some() {
            if editor_empty {
                loaded = self.pending_example.take();
            } else {
                egui::Modal::new(egui::Id::new("help_replace_example")).show(ctx, |ui| {
                    ui.heading("Replace editor contents?");
                    ui.label("Save or copy your current sketch before replacing it.");
                    ui.label("The example will load without running.");
                    if let Some(example) = &self.pending_example {
                        ui.monospace(example.filename.display().to_string());
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Replace editor").clicked() {
                            loaded = self.pending_example.take();
                        }
                        if ui.button("Cancel").clicked() {
                            self.pending_example = None;
                        }
                    });
                });
            }
        }
        if loaded.is_some() {
            self.open = false;
        }
        self.was_open = self.open;
        loaded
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
        let _ = ctx.run(Default::default(), |ctx| {
            help.show(ctx, false, true);
        });
        let search = ctx.memory(|memory| memory.focused()).unwrap();
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Text("osc".into())],
                ..Default::default()
            },
            |ctx| {
                help.show(ctx, false, true);
            },
        );
        assert_eq!(help.query, "osc");
        ctx.memory_mut(|memory| memory.surrender_focus(search));
        let _ = ctx.run(Default::default(), |ctx| {
            help.show(ctx, false, true);
        });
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
                    help.show(ctx, false, true);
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
    fn search_ranks_symbols_before_prefixes_and_body_mentions() {
        let mut help = Help {
            entries: entries(
                "## Sources\n| Function | Parameters | Description | Example |\n|---|---|---|---|\n| `noise` | scale | An alternative to osc | `noise().out()` |\n| `oscillator` | frequency | Prefix match | `oscillator().out()` |\n| `osc` | frequency | Exact match | `osc().out()` |\n## Effects\n| Method | Operation | Example |\n|---|---|---|\n| `.blur(radius)` | Soften edges | `osc().blur(1).out()` |\n",
            ),
            query: "osc".into(),
            ..Default::default()
        };
        let names: Vec<_> = help
            .results()
            .into_iter()
            .map(|index| help.entries[index].title.as_str())
            .collect();
        assert_eq!(&names[..2], ["osc", "oscillator"]);
        help.query = "blur".into();
        assert_eq!(help.entries[help.results()[0]].title, ".blur(radius)");
    }

    #[test]
    fn internal_links_and_history_restore_topics_and_search_filters() {
        let mut help = Help {
            entries: entries(DOCUMENTATION),
            ..Default::default()
        };
        help.follow_anchor("sources").unwrap();
        help.query = "osc".into();
        help.category = "LANGUAGE".into();
        help.follow_anchor("tileablewidth015").unwrap();
        assert_eq!(
            help.entries[help.selected.unwrap()].title,
            "Non compatible Hydra functions"
        );
        assert!(help.query.is_empty());
        assert_eq!(help.category, "All");
        help.go_back();
        assert_eq!(help.entries[help.selected.unwrap()].title, "Sources");
        assert_eq!(help.query, "osc");
        assert_eq!(help.category, "LANGUAGE");
        help.go_forward();
        assert_eq!(help.anchor.as_deref(), Some("tileablewidth015"));
        assert!(help.follow_anchor("no-such-topic").is_err());
    }

    #[test]
    fn bundled_internal_and_example_links_resolve() {
        let mut help = Help {
            entries: entries(DOCUMENTATION),
            ..Default::default()
        };
        let roots = vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples")];
        for event in
            pulldown_cmark::Parser::new_ext(DOCUMENTATION, pulldown_cmark::Options::ENABLE_TABLES)
        {
            if let pulldown_cmark::Event::Start(pulldown_cmark::Tag::Link { dest_url, .. }) = event
            {
                if let Some(anchor) = dest_url.strip_prefix('#') {
                    help.follow_anchor(anchor)
                        .unwrap_or_else(|error| panic!("{error}"));
                } else if dest_url.starts_with("examples/")
                    && matches!(
                        std::path::Path::new(dest_url.as_ref())
                            .extension()
                            .and_then(|part| part.to_str()),
                        Some("hydra" | "js" | "mjs")
                    )
                {
                    let example = examples::load(&dest_url, &roots);
                    if cfg!(feature = "javascript") || dest_url.ends_with(".hydra") {
                        assert!(example.is_ok(), "{dest_url}: {:?}", example.err());
                    } else {
                        assert!(example.err().unwrap().contains("--features javascript"));
                    }
                }
            }
        }
    }

    #[test]
    fn enter_leaves_search_and_help_does_not_steal_editor_navigation() {
        let ctx = egui::Context::default();
        let mut help = Help {
            open: true,
            ..Default::default()
        };
        let _ = ctx.run(Default::default(), |ctx| {
            help.show(ctx, false, true);
        });
        let search = help.search_id.unwrap();
        assert!(ctx.memory(|memory| memory.has_focus(search)));
        for key in [egui::Key::Enter, egui::Key::ArrowDown] {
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
                    if key == egui::Key::ArrowDown {
                        ctx.memory_mut(|memory| {
                            memory.request_focus(egui::Id::new("other_editor"))
                        });
                    }
                    let selected = help.selected;
                    help.handle_shortcuts(ctx);
                    assert!(!ctx.memory(|memory| memory.has_focus(search)));
                    if key == egui::Key::ArrowDown {
                        assert!(!help.captures_keyboard(ctx));
                        assert!(ctx.input(|input| input.key_pressed(key)));
                        assert_eq!(help.selected, selected);
                    }
                },
            );
        }
    }

    #[test]
    fn help_keys_are_consumed_before_editor_and_bank_shortcuts() {
        let ctx = egui::Context::default();
        let mut help = Help {
            open: true,
            entries: entries(DOCUMENTATION),
            query: "osc".into(),
            ..Default::default()
        };
        help.selected = help.results().first().copied();
        let first = help.selected;
        for (key, modifiers) in [
            (egui::Key::ArrowDown, egui::Modifiers::NONE),
            (egui::Key::Enter, egui::Modifiers::NONE),
            (egui::Key::ArrowLeft, egui::Modifiers::ALT),
            (egui::Key::F, egui::Modifiers::COMMAND),
        ] {
            let _ = ctx.run(
                egui::RawInput {
                    modifiers,
                    events: vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    }],
                    ..Default::default()
                },
                |ctx| {
                    help.handle_shortcuts(ctx);
                    assert!(!ctx.input(|input| input.key_pressed(key)));
                },
            );
            if key == egui::Key::ArrowDown {
                assert_ne!(help.selected, first);
            }
            if key == egui::Key::ArrowLeft {
                assert_eq!(help.selected, first);
            }
        }
        assert!(help.focus_search);
    }

    #[test]
    fn example_replacement_requires_confirmation_for_nonempty_editors() {
        let ctx = egui::Context::default();
        let roots = vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples")];
        let mut help = Help {
            open: true,
            ..Default::default()
        };
        help.pending_example =
            Some(examples::load("examples/extensions/blur.hydra", &roots).unwrap());
        let _ = ctx.run(Default::default(), |ctx| {
            assert!(help.show(ctx, false, false).is_none());
        });
        assert!(help.pending_example.is_some());
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| help.handle_shortcuts(ctx),
        );
        assert!(help.pending_example.is_none());
        help.open = true;
        help.pending_example =
            Some(examples::load("examples/extensions/blur.hydra", &roots).unwrap());
        let _ = ctx.run(Default::default(), |ctx| {
            let example = help.show(ctx, false, true).unwrap();
            assert!(example.script.code.contains("blur"));
            assert!(!example.script.javascript);
        });
        assert!(!help.open);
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
        let _ = ctx.run(Default::default(), |ctx| {
            help.show(ctx, false, true);
        });
        assert_eq!(help.entries[help.selected.unwrap()].title, "osc");
        help.query = "no_such_hydra_function".into();
        let _ = ctx.run(Default::default(), |ctx| {
            help.show(ctx, false, true);
        });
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
            let _ = ctx.run(Default::default(), |ctx| {
                help.show(ctx, true, true);
            });
            assert_eq!(help.entries[help.selected.unwrap()].title, title);
        }
    }
}
