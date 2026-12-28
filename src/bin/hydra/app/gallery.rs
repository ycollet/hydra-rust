use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use super::egui;
use super::help::Example;

pub(super) mod ancestry;
mod compatibility;
mod index;
mod preferences;
pub(in crate::app) mod preview;
mod thumbnails;
mod view;

const MAX_SCRIPT_BYTES: u64 = hydra_rust::background_eval::MAX_SOURCE_BYTES;
const MAX_METADATA_BYTES: u64 = 64 * 1024;

pub(super) struct Entry {
    pub(super) path: PathBuf,
    pub(super) name: String,
    name_lower: String,
    search: index::SearchText,
    code: Result<(), String>,
    pub(super) metadata_error: Option<String>,
    publication_date: Option<i128>,
    ancestry: ancestry::Link,
}

impl Entry {
    #[cfg(feature = "mcp")]
    pub(super) fn control_id(&self) -> &str {
        self.ancestry
            .id()
            .or_else(|| self.path.file_stem().and_then(|stem| stem.to_str()))
            .unwrap_or(&self.name)
    }
    fn read_code(&self) -> Result<String, String> {
        self.code.as_ref().map_err(Clone::clone)?;
        read_text(&self.path, MAX_SCRIPT_BYTES)
    }

    pub(super) fn matches(&self, query: &str) -> Result<bool, String> {
        let text = self.search.read(self)?;
        Ok(query.split_whitespace().all(|word| text.contains(word)))
    }

    fn javascript(&self, current: bool) -> bool {
        current
            || self
                .path
                .extension()
                .is_some_and(|extension| extension == "js" || extension == "mjs")
    }

    pub(super) fn rank(&self, query: &str) -> u8 {
        let query = query.trim();
        let stem = self
            .name_lower
            .rsplit_once('.')
            .map_or(self.name_lower.as_str(), |(stem, _)| stem);
        if query.is_empty() || self.name_lower == query || stem == query {
            0
        } else if self.name_lower.starts_with(query) {
            1
        } else if self.name_lower.contains(query) {
            2
        } else {
            3
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Collection {
    #[default]
    All,
    Newest,
    Favorites,
    Recent,
}

pub(super) struct LoadedScript {
    pub code: String,
    pub javascript: bool,
    pub module: bool,
}

pub(super) struct Gallery {
    thumbnails: thumbnails::Thumbnails,
    pub open: bool,
    was_open: bool,
    layer: Option<egui::LayerId>,
    focus_search: bool,
    search_id: Option<egui::Id>,
    navigation_ids: Vec<egui::Id>,
    directory: PathBuf,
    entries: Arc<Vec<Entry>>,
    selected_code: Result<String, String>,
    search_worker: Option<index::SearchWorker>,
    search_request: Option<u64>,
    receiver: Option<Receiver<Result<Vec<Entry>, String>>>,
    initialized: bool,
    query: String,
    filtered_query: Option<String>,
    filtered: Vec<usize>,
    selected: Option<usize>,
    metadata: Result<Option<serde_json::Map<String, serde_json::Value>>, String>,
    parent_history: ancestry::History,
    preferences: preferences::Preferences,
    preferences_path: PathBuf,
    preferences_loaded: bool,
    preferences_writable: bool,
    collection: Collection,
    grid: bool,
    grid_columns: usize,
    browser_offset: f32,
    browser_height: f32,
    scroll_selection: bool,
    scroll_detail: bool,
    pending_load: Option<Example>,
    highlighter: crate::highlight::HydraHighlighter,
    highlighted: Option<view::CodeView>,
    report: Option<(usize, bool, compatibility::Report)>,
    preview_size: f32,
    error: Option<String>,
    notification: Option<String>,
}

impl Default for Gallery {
    fn default() -> Self {
        let executable = std::env::current_exe().ok();
        let directory = find_gallery(gallery_candidates(
            executable.as_deref(),
            std::env::consts::OS,
        ));
        Self {
            thumbnails: Default::default(),
            open: false,
            was_open: false,
            layer: None,
            focus_search: false,
            search_id: None,
            navigation_ids: Vec::new(),
            directory,
            entries: Arc::default(),
            selected_code: Ok(String::new()),
            search_worker: None,
            search_request: None,
            receiver: None,
            initialized: false,
            query: String::new(),
            filtered_query: None,
            filtered: Vec::new(),
            selected: None,
            metadata: Ok(None),
            parent_history: Default::default(),
            preferences: Default::default(),
            preferences_path: super::storage::session_path()
                .with_file_name(".hydra-rust-gallery.json"),
            preferences_loaded: false,
            preferences_writable: false,
            collection: Collection::All,
            grid: false,
            grid_columns: 1,
            browser_offset: 0.0,
            browser_height: 400.0,
            scroll_selection: false,
            scroll_detail: false,
            pending_load: None,
            highlighter: crate::highlight::HydraHighlighter::new(),
            highlighted: None,
            report: None,
            preview_size: 384.0,
            error: None,
            notification: None,
        }
    }
}

fn gallery_candidates(executable: Option<&Path>, platform: &str) -> Vec<PathBuf> {
    super::resources::example_roots(executable, platform)
        .into_iter()
        .map(|root| root.join("gallery"))
        .collect()
}

fn find_gallery(candidates: Vec<PathBuf>) -> PathBuf {
    candidates
        .into_iter()
        .find(|path| path.is_dir())
        .unwrap_or_else(|| PathBuf::from("examples/gallery"))
}

fn scan(directory: &Path) -> Result<Vec<Entry>, String> {
    scan_with_index(directory, index::IndexBuilder::default())
}

fn search_text(
    name: &str,
    code: &Result<String, String>,
    fields: Result<Option<serde_json::Map<String, serde_json::Value>>, String>,
) -> (String, Option<String>) {
    let mut search = name.to_lowercase();
    if let Ok(code) = code {
        search.push('\n');
        search.push_str(&code.to_lowercase());
    }
    let error = match fields {
        Ok(Some(fields)) => {
            for key in [
                "author",
                "authors",
                "creator",
                "username",
                "tags",
                "title",
                "name",
                "sketch_id",
                "date",
            ] {
                if let Some(value) = fields.get(key) {
                    search.push('\n');
                    search.push_str(&value.to_string().to_lowercase());
                }
            }
            None
        }
        Ok(None) => None,
        Err(error) => Some(error),
    };
    (search, error)
}

fn scan_with_index(directory: &Path, mut index: index::IndexBuilder) -> Result<Vec<Entry>, String> {
    let directory = directory
        .canonicalize()
        .map_err(|error| format!("Cannot open gallery {}: {error}", directory.display()))?;
    let files = std::fs::read_dir(&directory)
        .map_err(|error| format!("Cannot open gallery {}: {error}", directory.display()))?;
    let mut entries = Vec::new();
    for file in files {
        let file = file.map_err(|error| format!("Cannot read gallery entry: {error}"))?;
        let path = file.path();
        if !matches!(
            path.extension().and_then(|value| value.to_str()),
            Some("hydra" | "js" | "mjs")
        ) || !file
            .file_type()
            .map_err(|error| format!("Cannot inspect {}: {error}", path.display()))?
            .is_file()
        {
            continue;
        }
        let name = file.file_name().to_string_lossy().into_owned();
        let code = read_text(&path, MAX_SCRIPT_BYTES);
        let fields = metadata(&path);
        let publication_date = fields
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .and_then(|fields| fields.get("date"))
            .and_then(publication_date);
        let ancestry = ancestry::Link::from_metadata(&fields);
        let (search, metadata_error) = search_text(&name, &code, fields);
        entries.push(Entry {
            path,
            search: index.add(search),
            name_lower: name.to_lowercase(),
            name,
            code: code.map(|_| ()),
            metadata_error,
            publication_date,
            ancestry,
        });
    }
    entries.sort_by(|left, right| left.name.cmp(&right.name));
    ancestry::resolve(&mut entries);
    Ok(entries)
}

fn publication_date(value: &serde_json::Value) -> Option<i128> {
    use time::{Date, OffsetDateTime, format_description::well_known::Rfc3339};

    let value = value.as_str()?;
    OffsetDateTime::parse(value, &Rfc3339)
        .or_else(|_| {
            Date::parse(
                value,
                time::macros::format_description!("[year]-[month]-[day]"),
            )
            .map(|date| date.midnight().assume_utc())
        })
        .ok()
        .map(|date| date.unix_timestamp_nanos())
}

fn read_text(path: &Path, limit: u64) -> Result<String, String> {
    use std::io::Read;
    let file = std::fs::File::open(path)
        .map_err(|error| format!("Cannot open {}: {error}", path.display()))?;
    let mut text = String::new();
    file.take(limit + 1)
        .read_to_string(&mut text)
        .map_err(|error| format!("Cannot read {}: {error}", path.display()))?;
    if text.len() as u64 > limit {
        return Err(format!(
            "{} exceeds the {} KiB limit",
            path.display(),
            limit / 1024
        ));
    }
    Ok(text)
}

pub(super) fn metadata(
    path: &Path,
) -> Result<Option<serde_json::Map<String, serde_json::Value>>, String> {
    let path = path.with_extension("json");
    match path.try_exists() {
        Ok(false) => return Ok(None),
        Ok(true) => {}
        Err(error) => return Err(format!("Cannot inspect {}: {error}", path.display())),
    }
    let text = read_text(&path, MAX_METADATA_BYTES)?;
    let value = serde_json::from_str::<serde_json::Value>(&text)
        .map_err(|error| format!("Invalid metadata in {}: {error}", path.display()))?;
    match value {
        serde_json::Value::Object(fields) => Ok(Some(fields)),
        _ => Err(format!(
            "Metadata in {} must be a JSON object",
            path.display()
        )),
    }
}

pub(super) fn load_script(path: &Path, javascript: bool) -> Result<LoadedScript, String> {
    let code = read_text(path, MAX_SCRIPT_BYTES)?;
    let extension = path.extension().and_then(|value| value.to_str());
    Ok(LoadedScript {
        code,
        javascript: javascript || matches!(extension, Some("js" | "mjs")),
        module: extension == Some("mjs"),
    })
}

impl Gallery {
    #[cfg(all(test, feature = "mcp"))]
    pub(super) fn control_fixture(directory: &Path) -> Self {
        Self {
            directory: directory.to_path_buf(),
            entries: Arc::new(scan(directory).unwrap()),
            initialized: true,
            ..Default::default()
        }
    }

    #[cfg(feature = "mcp")]
    pub(super) fn control_directory(&self) -> &Path {
        &self.directory
    }

    #[cfg(feature = "mcp")]
    pub(super) fn control_ready(&mut self, ctx: &egui::Context) -> bool {
        self.poll();
        if !self.initialized {
            self.refresh(ctx);
        }
        self.receiver.is_none()
    }

    #[cfg(feature = "mcp")]
    pub(super) fn control_read(
        &self,
        request: hydra_rust::control::Request,
        javascript: bool,
        sender: std::sync::mpsc::Sender<super::control::GalleryCompletion>,
    ) {
        super::control::gallery_read(request, self.entries.clone(), javascript, sender);
    }

    pub fn release_graphics(&mut self) {
        self.thumbnails.release_graphics();
    }

    pub fn captures_keyboard(&self, ctx: &egui::Context) -> bool {
        self.open
            && (self.pending_load.is_some()
                || self.focus_search
                || !self.was_open
                || ctx.memory(|memory| memory.focused()).map_or_else(
                    || {
                        self.layer.is_some()
                            && ctx.memory(|memory| memory.areas().top_layer_id(egui::Order::Middle))
                                == self.layer
                    },
                    |id| {
                        self.search_id == Some(id)
                            || ctx
                                .read_response(id)
                                .is_some_and(|response| Some(response.layer_id) == self.layer)
                    },
                ))
    }

    pub fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::F2)) {
            self.open = !self.open;
        }
        if !self.captures_keyboard(ctx) {
            return;
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            if self.pending_load.is_some() {
                self.pending_load = None;
            } else {
                self.open = false;
            }
            return;
        }
        if self.pending_load.is_some() {
            return;
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
            self.focus_search = true;
        }
        let focused = ctx.memory(|memory| memory.focused());
        if self.was_open
            && focused
                .is_some_and(|id| self.search_id != Some(id) && !self.navigation_ids.contains(&id))
        {
            return;
        }
        let step = if self.grid { self.grid_columns } else { 1 } as isize;
        for (key, delta) in [
            (egui::Key::ArrowDown, step),
            (egui::Key::ArrowUp, -step),
            (egui::Key::PageDown, step * 10),
            (egui::Key::PageUp, -step * 10),
        ] {
            if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, key)) {
                ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
                self.move_selection(delta);
            }
        }
        if self.grid && focused != self.search_id {
            for (key, delta) in [(egui::Key::ArrowRight, 1), (egui::Key::ArrowLeft, -1)] {
                if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, key)) {
                    ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
                    self.move_selection(delta);
                }
            }
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
            if self.selected.is_none()
                && let Some(index) = self.filtered.first().copied()
            {
                self.select(index);
            }
            if let Some(id) = self.search_id {
                ctx.memory_mut(|memory| memory.surrender_focus(id));
            }
            self.scroll_detail = true;
        }
    }

    fn select(&mut self, index: usize) {
        if self.selected != Some(index) {
            self.selected = Some(index);
            self.selected_code = self.entries[index].read_code();
            self.metadata = metadata(&self.entries[index].path);
            self.parent_history = ancestry::History::new(&self.entries, index);
            self.highlighted = None;
            self.report = None;
            self.scroll_detail = true;
        }
    }

    fn select_ancestor(&mut self, index: usize) {
        if !self.filtered.contains(&index) || self.search_request.is_some() {
            self.query.clear();
            self.collection = Collection::All;
            self.filtered_query = None;
            self.filter();
        }
        self.select(index);
        self.scroll_selection = true;
    }

    fn move_selection(&mut self, delta: isize) {
        if self.filtered.is_empty() {
            return;
        }
        let position = self
            .selected
            .and_then(|selected| self.filtered.iter().position(|index| *index == selected))
            .map_or(0, |position| {
                position
                    .saturating_add_signed(delta)
                    .min(self.filtered.len() - 1)
            });
        self.select(self.filtered[position]);
        self.scroll_selection = true;
    }

    fn report_error(&mut self, error: String) {
        log::error!("{error}");
        self.notification = Some(error.clone());
        self.error = Some(error);
    }

    pub fn take_error(&mut self) -> Option<String> {
        self.notification.take()
    }

    fn load_preferences(&mut self) {
        if self.preferences_loaded {
            return;
        }
        self.preferences_loaded = true;
        match preferences::Preferences::load(&self.preferences_path) {
            Ok(preferences) => {
                self.preferences = preferences;
                self.preferences_writable = true;
            }
            Err(error) => self.report_error(error),
        }
    }

    fn save_preferences(&mut self) {
        let result = if self.preferences_writable {
            self.preferences.save(&self.preferences_path)
        } else {
            Err("Gallery preferences were not loaded. Existing preferences will not be overwritten.".into())
        };
        if let Err(error) = result {
            self.report_error(error);
        }
    }

    fn toggle_favorite(&mut self, index: usize) {
        let path = &self.entries[index].path;
        if !self.preferences.favorites.remove(path) {
            self.preferences.favorites.insert(path.clone());
        }
        self.filtered_query = None;
        self.save_preferences();
    }

    fn queue_load(&mut self, index: usize, javascript: bool) {
        let path = self.entries[index].path.clone();
        match load_script(&path, javascript) {
            Ok(script) => {
                if script.javascript && !cfg!(feature = "javascript") {
                    self.report_error(
                        "This example requires a build with --features javascript.".into(),
                    );
                    return;
                }
                let library_root = if script.javascript {
                    let Some(root) = path.parent() else {
                        self.report_error("Gallery script has no parent directory.".into());
                        return;
                    };
                    Some(root.to_path_buf())
                } else {
                    None
                };
                self.pending_load = Some(Example {
                    script,
                    filename: path,
                    library_root,
                });
            }
            Err(error) => self.report_error(error),
        }
    }

    fn complete_load(&mut self, accepted: bool) -> Option<Example> {
        if !accepted {
            return None;
        }
        let example = self.pending_load.take()?;
        self.preferences.record_load(&example.filename);
        self.filtered_query = None;
        self.save_preferences();
        self.open = false;
        Some(example)
    }

    fn refresh(&mut self, ctx: &egui::Context) {
        let (sender, receiver) = mpsc::channel();
        let directory = self.directory.clone();
        let ctx = ctx.clone();
        match std::thread::Builder::new()
            .name("hydra-gallery".into())
            .spawn(move || {
                let _ = sender.send(scan(&directory));
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.receiver = Some(receiver);
                self.initialized = true;
                self.search_worker = None;
                self.search_request = None;
                self.entries = Arc::default();
                self.selected_code = Ok(String::new());
                self.filtered.clear();
                self.selected = None;
                self.metadata = Ok(None);
                self.parent_history = Default::default();
                self.thumbnails.clear();
                self.highlighted = None;
                self.report = None;
                self.scroll_selection = true;
                self.filtered_query = None;
                self.error = None;
            }
            Err(error) => {
                let error = format!("Cannot start gallery scan: {error}");
                log::error!("{error}");
                self.error = Some(error);
            }
        }
    }

    fn poll(&mut self) {
        self.poll_scan();
        if let Some((id, result)) = self
            .search_worker
            .as_ref()
            .and_then(index::SearchWorker::poll)
            && self.search_request == Some(id)
        {
            self.search_request = None;
            match result {
                Ok(filtered) => self.apply_filtered(filtered, self.query.to_lowercase()),
                Err(error) => self.report_error(error),
            }
        }
    }

    fn poll_scan(&mut self) {
        let result = match self.receiver.as_ref().map(Receiver::try_recv) {
            Some(Ok(result)) => result,
            Some(Err(TryRecvError::Disconnected)) => {
                Err("Gallery scan stopped unexpectedly".into())
            }
            _ => return,
        };
        self.receiver = None;
        match result {
            Ok(entries) => {
                let unreadable = entries.iter().filter(|entry| entry.code.is_err()).count();
                let invalid_metadata = entries
                    .iter()
                    .filter(|entry| entry.metadata_error.is_some())
                    .count();
                if unreadable > 0 || invalid_metadata > 0 {
                    let error = format!(
                        "{unreadable} scripts and {invalid_metadata} metadata files could not be indexed. Select them to see the error."
                    );
                    log::error!("{error}");
                    self.error = Some(error);
                }
                self.search_worker = None;
                self.search_request = None;
                self.entries = Arc::new(entries);
            }
            Err(error) => {
                log::error!("{error}");
                self.error = Some(error);
            }
        }
        self.filtered_query = None;
    }

    fn filter(&mut self) {
        let query = self.query.to_lowercase();
        if self.filtered_query.as_ref() == Some(&query) {
            return;
        }
        let candidates: Vec<_> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| match self.collection {
                Collection::All | Collection::Newest => true,
                Collection::Favorites => self.preferences.favorites.contains(&entry.path),
                Collection::Recent => self.preferences.recent.contains(&entry.path),
            })
            .map(|(index, _)| index)
            .collect();
        if !query.trim().is_empty()
            && candidates
                .iter()
                .any(|index| self.entries[*index].search.asynchronous())
        {
            if self.search_worker.is_none() {
                match index::SearchWorker::new(self.entries.clone()) {
                    Ok(worker) => self.search_worker = Some(worker),
                    Err(error) => {
                        self.report_error(error);
                        return;
                    }
                }
            }
            self.search_request = Some(
                self.search_worker
                    .as_ref()
                    .unwrap()
                    .submit(query.clone(), candidates),
            );
            self.filtered_query = Some(query);
            return;
        }
        if let Some(worker) = &self.search_worker {
            worker.cancel();
        }
        self.search_request = None;
        let filtered = candidates
            .into_iter()
            .filter(|index| {
                query.trim().is_empty() || self.entries[*index].matches(&query).unwrap_or(false)
            })
            .collect();
        self.apply_filtered(filtered, query);
    }

    fn apply_filtered(&mut self, filtered: Vec<usize>, query: String) {
        self.filtered = filtered;
        if self.collection == Collection::Newest {
            self.filtered.sort_by_key(|index| {
                (
                    std::cmp::Reverse(self.entries[*index].publication_date),
                    self.entries[*index].rank(&query),
                    *index,
                )
            });
        } else {
            self.filtered.sort_by_key(|index| {
                (
                    self.entries[*index].rank(&query),
                    if self.collection == Collection::Recent {
                        self.preferences
                            .recent
                            .iter()
                            .position(|path| *path == self.entries[*index].path)
                            .unwrap_or(usize::MAX)
                    } else {
                        0
                    },
                )
            });
        }
        self.filtered_query = Some(query);
        self.scroll_selection = true;
        if self
            .selected
            .is_some_and(|index| !self.filtered.contains(&index))
        {
            self.selected = None;
            self.selected_code = Ok(String::new());
            self.metadata = Ok(None);
            self.parent_history = Default::default();
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        javascript: bool,
        gl: Option<&std::sync::Arc<glow::Context>>,
        editor_empty: bool,
    ) -> Option<Example> {
        self.poll();
        if !self.open {
            self.thumbnails.pause();
            self.pending_load = None;
            self.was_open = false;
            return None;
        }
        self.thumbnails.update(ctx, gl);
        if !self.initialized {
            self.refresh(ctx);
        }
        self.load_preferences();
        self.filter();
        if self.search_request.is_some() {
            ctx.request_repaint();
        }
        let focus_search = std::mem::take(&mut self.focus_search) || !self.was_open;
        let mut open = self.open;
        let mut visible = Vec::new();
        egui::Window::new("Script gallery")
            .open(&mut open)
            .default_size([1050.0, 700.0])
            .min_size([640.0, 400.0])
            .show(ctx, |ui| {
                self.layer = Some(ui.layer_id());
                self.navigation_ids.clear();
                ui.horizontal(|ui| {
                    if ui.add_enabled(self.receiver.is_none(), egui::Button::new("Choose folder")).clicked()
                        && let Some(directory) = rfd::FileDialog::new().set_directory(&self.directory).pick_folder()
                    {
                        self.directory = directory;
                        self.refresh(ctx);
                    }
                    if ui.add_enabled(self.receiver.is_none(), egui::Button::new("Refresh")).clicked() {
                        self.refresh(ctx);
                    }
                });
                ui.label(self.directory.display().to_string());
                ui.horizontal_wrapped(|ui| {
                    ui.label("Search");
                    let search = ui.add(egui::TextEdit::singleline(&mut self.query).id_salt("gallery_search").hint_text("Name, code, author, tags"));
                    self.search_id = Some(search.id);
                    if focus_search { search.request_focus(); }
                    if search.changed() {
                        self.filter();
                    }
                    if ui.button("Clear").clicked() { self.query.clear(); self.filter(); }
                    if ui.selectable_label(!self.grid, "List").clicked() { self.grid = false; self.scroll_selection = true; }
                    if ui.selectable_label(self.grid, "Thumbnails").clicked() { self.grid = true; self.scroll_selection = true; }
                });
                ui.horizontal_wrapped(|ui| {
                    for (collection, name) in [(Collection::All, "All"), (Collection::Newest, "Newest"), (Collection::Favorites, "Favorites"), (Collection::Recent, "Recently loaded")] {
                        if ui.selectable_value(&mut self.collection, collection, name).changed() {
                            self.filtered_query = None;
                            self.filter();
                        }
                    }
                    ui.small("Ctrl/Cmd+F: search | Arrows: select | Enter: details");
                });
                ui.small("Selection generates an isolated preview. Load and evaluate explicitly to run the script in the live scene.");
                if let Some(error) = &self.error {
                    ui.colored_label(egui::Color32::RED, error);
                }
                if self.receiver.is_some() {
                    ui.label("Indexing gallery names, code, and metadata...");
                } else if self.search_request.is_some() {
                    ui.label("Searching gallery code and metadata...");
                } else if self.entries.is_empty() && self.error.is_none() {
                    ui.label("No scripts found. Choose a folder or run scripts/fetch_corpus.py.");
                }
                ui.separator();
                let width = ui.available_width();
                ui.scope(|ui| {
                    egui::SidePanel::left("gallery_browser")
                        .resizable(true).default_width(330.0).width_range(180.0..=(width - 240.0).max(180.0))
                        .show_inside(ui, |ui| self.show_browser(ui, javascript, &mut visible));
                    egui::CentralPanel::default().frame(egui::Frame::NONE)
                        .show_inside(ui, |ui| self.show_details(ui, javascript, &mut visible));
                });
            });
        self.open = open;
        let mut accepted = false;
        if self.open && self.pending_load.is_some() {
            if editor_empty {
                accepted = true;
            } else {
                egui::Modal::new(egui::Id::new("gallery_replace_editor")).show(ctx, |ui| {
                    ui.heading("Replace editor contents?");
                    ui.label("Save or copy your current sketch before replacing it.");
                    ui.label("The selected script will load without running.");
                    if let Some(example) = &self.pending_load {
                        ui.monospace(example.filename.display().to_string());
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Replace editor").clicked() {
                            accepted = true;
                        }
                        if ui.button("Cancel").clicked() {
                            self.pending_load = None;
                        }
                    });
                });
            }
        }
        let loaded = self.complete_load(accepted);
        if self.open && self.pending_load.is_none() {
            if self.thumbnails.schedule(
                &visible,
                self.selected
                    .map(|index| (index, self.entries[index].javascript(javascript))),
                &self.entries,
            ) {
                ctx.request_repaint();
            }
        } else {
            self.thumbnails.pause();
            if !self.open {
                self.pending_load = None;
            }
        }
        self.was_open = self.open;
        loaded
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spilled_indexes_preserve_full_code_search_and_discard_superseded_queries() {
        for disk_budget in [4096, 0] {
            let fixture = Fixture::new();
            std::fs::write(
                fixture.0.join("Alpha.hydra"),
                "osc().modulate(noise()).out()",
            )
            .unwrap();
            std::fs::write(fixture.0.join("beta.hydra"), "noise().out()").unwrap();
            std::fs::write(
                fixture.0.join("beta.json"),
                r#"{"author":"Alice","tags":["blue"]}"#,
            )
            .unwrap();
            std::fs::write(fixture.0.join("broken.hydra"), [0xff]).unwrap();
            let entries =
                scan_with_index(&fixture.0, index::IndexBuilder::new(0, disk_budget)).unwrap();
            assert!(entries.iter().all(|entry| entry.search.asynchronous()));
            let spool_path = match &entries[0].search {
                index::SearchText::Disk { spool, .. } => Some(spool.lock().unwrap().path.clone()),
                _ => None,
            };
            let mut gallery = Gallery {
                entries: entries.into(),
                ..Default::default()
            };
            let wait = |gallery: &mut Gallery| {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while gallery.search_request.is_some() {
                    gallery.poll();
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                assert!(gallery.error.is_none(), "{:?}", gallery.error);
            };
            gallery.query = "ALPHA modulate".into();
            gallery.filter();
            wait(&mut gallery);
            assert_eq!(gallery.filtered, [0]);
            gallery.query = "modulate noise".into();
            gallery.filter();
            gallery.query = "Alice BLUE noise".into();
            gallery.filter();
            wait(&mut gallery);
            assert_eq!(gallery.filtered, [1]);
            std::fs::write(fixture.0.join("beta.hydra"), "solid().out()").unwrap();
            gallery.select(1);
            assert_eq!(gallery.selected_code.as_ref().unwrap(), "solid().out()");
            gallery.query = "broken".into();
            gallery.filter();
            wait(&mut gallery);
            assert_eq!(gallery.filtered, [2]);
            assert!(gallery.entries[2].code.is_err());
            assert!(gallery.selected.is_none());
            assert_eq!(gallery.selected_code.as_ref().unwrap(), "");
            gallery.query = "never-matches".into();
            gallery.filter();
            gallery.query.clear();
            gallery.filter();
            assert_eq!(gallery.filtered, [0, 1, 2]);
            drop(gallery);
            if let Some(path) = spool_path {
                assert!(!path.exists());
            }
        }
    }

    #[test]
    fn f2_opens_and_closes_the_gallery() {
        let ctx = egui::Context::default();
        let mut gallery = Gallery::default();
        for expected_open in [true, false] {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::Key {
                        key: egui::Key::F2,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    ..Default::default()
                },
                |ctx| {
                    gallery.handle_shortcuts(ctx);
                    assert_eq!(gallery.open, expected_open);
                    assert!(!ctx.input(|input| input.key_pressed(egui::Key::F2)));
                },
            );
            let _ = ctx.run(Default::default(), |ctx| {
                gallery.handle_shortcuts(ctx);
                assert_eq!(gallery.open, expected_open);
            });
        }
    }

    #[test]
    fn installed_gallery_candidates_cover_platform_layouts() {
        let linux = gallery_candidates(Some(Path::new("/opt/hydra/bin/hydra")), "linux");
        assert!(linux.contains(&PathBuf::from(
            "/opt/hydra/share/hydra-rust/examples/gallery"
        )));
        assert!(linux.contains(&PathBuf::from("/usr/share/hydra-rust/examples/gallery")));
        assert!(linux.contains(&PathBuf::from(
            "/usr/local/share/hydra-rust/examples/gallery"
        )));
        let macos = gallery_candidates(
            Some(Path::new("/Applications/Hydra.app/Contents/MacOS/hydra")),
            "macos",
        );
        assert!(macos.contains(&PathBuf::from(
            "/Applications/Hydra.app/Contents/Resources/examples/gallery"
        )));
        let windows = gallery_candidates(Some(Path::new("Hydra/hydra.exe")), "windows");
        assert_eq!(windows[0], PathBuf::from("Hydra/examples/gallery"));
        assert!(gallery_candidates(None, "linux").contains(&PathBuf::from("examples/gallery")));
    }

    #[test]
    fn discovery_selects_first_existing_directory_and_falls_back_when_missing() {
        let fixture = Fixture::new();
        let missing = fixture.0.join("missing");
        let installed = fixture.0.join("installed");
        let source = fixture.0.join("source");
        std::fs::create_dir(&installed).unwrap();
        std::fs::create_dir(&source).unwrap();
        assert_eq!(
            find_gallery(vec![missing.clone(), installed.clone(), source]),
            installed
        );
        assert_eq!(
            find_gallery(vec![missing]),
            PathBuf::from("examples/gallery")
        );
    }

    pub(super) struct Fixture(pub(super) PathBuf);

    impl Fixture {
        pub(super) fn new() -> Self {
            static NEXT_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "hydra-gallery-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn gallery(&self) -> Gallery {
            Gallery {
                open: true,
                initialized: true,
                directory: self.0.clone(),
                entries: Arc::new(scan(&self.0).unwrap()),
                preferences_path: self.0.join("preferences.json"),
                preferences_loaded: true,
                preferences_writable: true,
                ..Default::default()
            }
        }

        fn parent_script(&self, name: &str, fields: serde_json::Value) {
            let path = self.0.join(name);
            std::fs::write(&path, format!("// {name}\nsolid().out()")).unwrap();
            std::fs::write(path.with_extension("json"), fields.to_string()).unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn gallery_pairs_metadata_and_handles_missing_or_invalid_files() {
        let fixture = Fixture::new();
        let script = fixture.0.join("example.hydra");
        std::fs::write(&script, "osc().out()").unwrap();
        std::fs::write(
            fixture.0.join("example.json"),
            r#"{"sketch_id":"example","date":"2026-12-07","parent":"","masto_id":null}"#,
        )
        .unwrap();
        std::fs::write(fixture.0.join("other.js"), "noise().out()").unwrap();
        std::fs::write(fixture.0.join("ignored.txt"), "not a script").unwrap();
        let entries = scan(&fixture.0).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "example.hydra");
        let fields = metadata(&entries[0].path).unwrap().unwrap();
        assert_eq!(fields["sketch_id"], "example");
        assert_eq!(fields["date"], "2026-12-07");
        assert!(metadata(&entries[1].path).unwrap().is_none());
        std::fs::write(fixture.0.join("example.json"), "{broken").unwrap();
        assert!(metadata(&script).is_err());
        std::fs::write(fixture.0.join("example.json"), "[]").unwrap();
        assert!(metadata(&script).is_err());
        assert!(scan(&fixture.0.join("missing")).is_err());
        assert_eq!(read_text(&script, 100).unwrap(), "osc().out()");
        assert!(read_text(&script, 2).is_err());
        assert!(read_text(&fixture.0.join("missing.hydra"), 100).is_err());
        let loaded = load_script(&script, false).unwrap();
        assert_eq!(loaded.code, "osc().out()");
        assert!(!loaded.javascript);
        assert!(!loaded.module);
        assert!(load_script(&script, true).unwrap().javascript);
        let loaded = load_script(&entries[1].path, false).unwrap();
        assert_eq!(loaded.code, "noise().out()");
        assert!(loaded.javascript);
        assert!(!loaded.module);
        let module = fixture.0.join("module.mjs");
        std::fs::write(&module, "export const level = 1;").unwrap();
        let loaded = load_script(&module, false).unwrap();
        assert!(loaded.javascript && loaded.module);
        assert!(load_script(&fixture.0.join("missing.hydra"), false).is_err());
    }

    #[test]
    fn parent_history_follows_metadata_ids_and_filename_aliases_from_cached_links() {
        let fixture = Fixture::new();
        fixture.parent_script("oldest.js", serde_json::json!({"sketch_id": "oldest-id"}));
        fixture.parent_script(
            "middle.hydra",
            serde_json::json!({"sketch_id": "middle-id", "parent": "oldest-id"}),
        );
        fixture.parent_script("child.hydra", serde_json::json!({"parent": "middle"}));
        let mut gallery = fixture.gallery();
        std::fs::remove_file(fixture.0.join("middle.json")).unwrap();
        std::fs::remove_file(fixture.0.join("oldest.json")).unwrap();
        gallery.select(0);
        let parents: Vec<_> = gallery
            .parent_history
            .parents
            .iter()
            .map(|parent| (parent.id.as_str(), parent.index.unwrap()))
            .collect();
        assert_eq!(parents, [("middle", 1), ("oldest-id", 2)]);
        assert!(gallery.parent_history.error.is_none());
        gallery.select_ancestor(1);
        assert_eq!(gallery.parent_history.parents[0].id, "oldest-id");
        assert_eq!(gallery.selected, Some(1));
        assert!(gallery.pending_load.is_none());
        assert!(gallery.preferences.recent.is_empty());
    }

    #[test]
    fn parent_history_handles_roots_missing_scripts_cycles_and_invalid_metadata() {
        let fixture = Fixture::new();
        for (name, fields) in [
            ("root.hydra", serde_json::json!({"parent": ""})),
            ("null.hydra", serde_json::json!({"parent": null})),
            (
                "missing.hydra",
                serde_json::json!({"parent": "../../outside"}),
            ),
            ("cycle-a.hydra", serde_json::json!({"parent": "cycle-b"})),
            ("cycle-b.hydra", serde_json::json!({"parent": "cycle-a"})),
            ("self.hydra", serde_json::json!({"parent": "self"})),
            ("invalid.hydra", serde_json::json!({"parent": ["root"]})),
            ("broken.hydra", serde_json::json!({})),
            ("child.hydra", serde_json::json!({"parent": "broken"})),
        ] {
            fixture.parent_script(name, fields);
        }
        std::fs::write(fixture.0.join("bare.js"), "solid().out()").unwrap();
        std::fs::write(fixture.0.join("broken.json"), "{broken").unwrap();
        let entries = scan(&fixture.0).unwrap();
        let history = |name| {
            ancestry::History::new(
                &entries,
                entries.iter().position(|entry| entry.name == name).unwrap(),
            )
        };
        for name in ["root.hydra", "null.hydra", "bare.js"] {
            let history = history(name);
            assert!(history.parents.is_empty());
            assert!(history.error.is_none());
        }
        let missing = history("missing.hydra");
        assert_eq!(missing.parents[0].id, "../../outside");
        assert!(missing.parents[0].index.is_none());
        assert!(missing.error.unwrap().contains("missing"));
        let cycle = history("cycle-a.hydra");
        assert_eq!(cycle.parents.len(), 1);
        assert_eq!(cycle.parents[0].id, "cycle-b");
        assert!(cycle.error.unwrap().contains("cycle"));
        let cycle = history("self.hydra");
        assert!(cycle.parents.is_empty());
        assert!(cycle.error.unwrap().contains("cycle"));
        assert!(
            history("invalid.hydra")
                .error
                .unwrap()
                .contains("string or null")
        );
        let broken = history("child.hydra");
        assert_eq!(broken.parents[0].id, "broken");
        assert!(broken.parents[0].index.is_some());
        assert!(broken.error.unwrap().contains("Invalid metadata"));
    }

    #[test]
    fn clicking_a_parent_id_opens_hidden_ancestor_details_without_loading() {
        let fixture = Fixture::new();
        fixture.parent_script(
            "ancestor.js",
            serde_json::json!({"sketch_id": "ancestor-id"}),
        );
        fixture.parent_script("child.hydra", serde_json::json!({"parent": "ancestor-id"}));
        let mut gallery = fixture.gallery();
        gallery.collection = Collection::Favorites;
        gallery
            .preferences
            .favorites
            .insert(gallery.entries[1].path.clone());
        gallery.query = "child".into();
        gallery.filter();
        gallery.select(1);
        let ctx = egui::Context::default();
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 900.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run(input(), |ctx| {
            assert!(gallery.show(ctx, false, None, false).is_none());
        });
        let output = ctx.run(input(), |ctx| {
            assert!(gallery.show(ctx, false, None, false).is_none());
        });
        let position = output
            .shapes
            .iter()
            .find_map(|shape| {
                if let egui::epaint::Shape::Text(text) = &shape.shape
                    && text.galley.job.text == "ancestor-id"
                {
                    Some(text.pos + text.galley.size() * 0.5)
                } else {
                    None
                }
            })
            .expect("parent identifier should appear as a link");
        let mut click = input();
        click.events = vec![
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
        ];
        let _ = ctx.run(click, |ctx| {
            assert!(gallery.show(ctx, false, None, false).is_none());
        });
        assert_eq!(gallery.selected, Some(0));
        assert!(gallery.collection == Collection::All);
        assert!(gallery.query.is_empty());
        assert_eq!(gallery.filtered, [0, 1]);
        assert!(
            gallery
                .selected_code
                .as_ref()
                .unwrap()
                .contains("ancestor.js")
        );
        assert!(gallery.parent_history.parents.is_empty());
        assert!(gallery.pending_load.is_none());
        assert!(gallery.preferences.recent.is_empty());
        let _ = ctx.run(input(), |ctx| {
            assert!(gallery.show(ctx, false, None, false).is_none());
        });
        assert_eq!(gallery.selected, Some(0));
    }

    #[test]
    fn code_search_combines_filename_and_content_and_keeps_read_errors_visible() {
        let fixture = Fixture::new();
        let code = "osc().modulate(noise()).out()";
        std::fs::write(fixture.0.join("Alpha.hydra"), code).unwrap();
        std::fs::write(fixture.0.join("beta.hydra"), "solid().out()").unwrap();
        std::fs::write(fixture.0.join("broken.hydra"), [0xff]).unwrap();
        let mut gallery = Gallery {
            entries: Arc::new(scan(&fixture.0).unwrap()),
            query: "ALPHA MODULATE".into(),
            ..Default::default()
        };
        gallery.filter();
        assert_eq!(gallery.filtered, [0]);
        assert_eq!(gallery.entries[0].read_code().unwrap(), code);
        gallery.query = "modulate".into();
        gallery.filter();
        assert_eq!(gallery.filtered, [0]);
        gallery.query = "modulate solid".into();
        gallery.filter();
        assert!(gallery.filtered.is_empty());
        gallery.query = "broken".into();
        gallery.filter();
        assert_eq!(gallery.filtered, [2]);
        assert!(gallery.entries[2].code.is_err());
    }

    #[test]
    fn search_ranks_names_before_code_and_includes_authors_and_tags() {
        let fixture = Fixture::new();
        for name in [
            "body.hydra",
            "oscillator.hydra",
            "osc.hydra",
            "tagged.hydra",
        ] {
            std::fs::write(fixture.0.join(name), "osc().out()").unwrap();
        }
        std::fs::write(
            fixture.0.join("tagged.json"),
            r#"{"author":"Alice","tags":["waves","blue"]}"#,
        )
        .unwrap();
        let mut gallery = fixture.gallery();
        gallery.query = "OSC".into();
        gallery.filter();
        let names: Vec<_> = gallery
            .filtered
            .iter()
            .map(|index| gallery.entries[*index].name.as_str())
            .collect();
        assert_eq!(&names[..3], ["osc.hydra", "oscillator.hydra", "body.hydra"]);
        gallery.query = "ALICE waves".into();
        gallery.filter();
        assert_eq!(gallery.filtered.len(), 1);
        assert_eq!(gallery.entries[gallery.filtered[0]].name, "tagged.hydra");
    }

    #[test]
    fn newest_uses_publication_dates_without_changing_loaded_history() {
        let fixture = Fixture::new();
        for (name, fields) in [
            (
                "a-older.hydra",
                serde_json::json!({"date": "2026-09-26T13:18:38.266Z"}),
            ),
            (
                "z-newer.hydra",
                serde_json::json!({"date": "2026-12-22T23:24:19.407Z"}),
            ),
            (
                "m-date-only.hydra",
                serde_json::json!({"date": "2026-12-22"}),
            ),
            ("b-undated.hydra", serde_json::json!({})),
            ("c-invalid.hydra", serde_json::json!({"date": "2026-02-30"})),
            ("d-numeric.hydra", serde_json::json!({"date": 123})),
        ] {
            fixture.parent_script(name, fields);
        }
        std::fs::write(fixture.0.join("z-newer.hydra"), "// a-older\nsolid().out()").unwrap();
        let mut gallery = fixture.gallery();
        let newer = gallery
            .entries
            .iter()
            .position(|entry| entry.name == "z-newer.hydra")
            .unwrap();
        gallery
            .preferences
            .record_load(&gallery.entries[newer].path);
        gallery.preferences.record_load(&gallery.entries[0].path);
        gallery.collection = Collection::Newest;
        gallery.filter();
        let names = |gallery: &Gallery| {
            gallery
                .filtered
                .iter()
                .map(|index| gallery.entries[*index].name.clone())
                .collect::<Vec<_>>()
        };
        let expected = [
            "z-newer.hydra",
            "m-date-only.hydra",
            "a-older.hydra",
            "b-undated.hydra",
            "c-invalid.hydra",
            "d-numeric.hydra",
        ];
        assert_eq!(names(&gallery), expected);
        gallery.query = "solid".into();
        gallery.filter();
        assert_eq!(names(&gallery), expected);
        gallery.query = "a-older".into();
        gallery.filter();
        assert_eq!(names(&gallery), ["z-newer.hydra", "a-older.hydra"]);
        gallery.query = "2026-12-22".into();
        gallery.filter();
        assert_eq!(names(&gallery), ["z-newer.hydra", "m-date-only.hydra"]);
        gallery.collection = Collection::Recent;
        gallery.query.clear();
        gallery.filtered_query = None;
        gallery.filter();
        assert_eq!(names(&gallery), ["a-older.hydra", "z-newer.hydra"]);
    }

    #[test]
    fn newest_normalizes_time_zones_and_fractional_seconds() {
        let fixture = Fixture::new();
        for (name, date) in [
            ("a-offset.hydra", "2026-12-22T01:00:00+02:00"),
            ("b-fraction.hydra", "2026-12-22T00:00:00.1Z"),
            ("c-date-only.hydra", "2026-12-22"),
            ("d-utc.hydra", "2026-12-22T00:00:00.000Z"),
            ("z-fraction.hydra", "2026-12-22T00:00:00.11Z"),
        ] {
            fixture.parent_script(name, serde_json::json!({"date": date}));
        }
        let mut gallery = fixture.gallery();
        gallery.collection = Collection::Newest;
        gallery.filter();
        let names: Vec<_> = gallery
            .filtered
            .iter()
            .map(|index| gallery.entries[*index].name.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "z-fraction.hydra",
                "b-fraction.hydra",
                "c-date-only.hydra",
                "d-utc.hydra",
                "a-offset.hydra",
            ]
        );
    }

    #[test]
    fn favorites_and_recent_filters_use_saved_paths_and_load_order() {
        let fixture = Fixture::new();
        for name in ["alpha.hydra", "beta.hydra"] {
            std::fs::write(fixture.0.join(name), "solid().out()").unwrap();
        }
        let mut gallery = fixture.gallery();
        gallery.toggle_favorite(1);
        gallery.collection = Collection::Favorites;
        gallery.filter();
        assert_eq!(gallery.filtered, [1]);
        gallery.preferences.record_load(&gallery.entries[1].path);
        gallery.preferences.record_load(&gallery.entries[0].path);
        gallery.collection = Collection::Recent;
        gallery.filtered_query = None;
        gallery.filter();
        assert_eq!(gallery.filtered, [0, 1]);
        gallery.preferences.record_load(&gallery.entries[1].path);
        gallery.filtered_query = None;
        gallery.filter();
        assert_eq!(gallery.filtered, [1, 0]);
        gallery.save_preferences();
        let preferences = preferences::Preferences::load(&gallery.preferences_path).unwrap();
        assert!(preferences.favorites.contains(&gallery.entries[1].path));
        assert_eq!(preferences.recent[0], gallery.entries[1].path);
    }

    #[test]
    fn unreadable_preferences_are_reported_and_never_replaced_by_empty_defaults() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("example.hydra"), "osc().out()").unwrap();
        let mut gallery = fixture.gallery();
        gallery.preferences_loaded = false;
        gallery.preferences_writable = false;
        std::fs::write(&gallery.preferences_path, "{broken").unwrap();
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            gallery.show(ctx, false, None, true);
        });
        assert!(
            gallery
                .take_error()
                .unwrap()
                .contains("Invalid gallery preferences")
        );
        gallery.toggle_favorite(0);
        assert!(
            gallery
                .take_error()
                .unwrap()
                .contains("will not be overwritten")
        );
        gallery.queue_load(0, false);
        assert!(gallery.complete_load(true).is_some());
        assert!(gallery.take_error().is_some());
        assert_eq!(
            std::fs::read_to_string(&gallery.preferences_path).unwrap(),
            "{broken"
        );
    }

    #[test]
    fn loading_requires_confirmation_and_cancel_does_not_record_a_recent_script() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("example.hydra"), "osc().out()").unwrap();
        let mut gallery = fixture.gallery();
        let ctx = egui::Context::default();
        gallery.queue_load(0, false);
        let _ = ctx.run(Default::default(), |ctx| {
            assert!(gallery.show(ctx, false, None, false).is_none());
            assert!(gallery.captures_keyboard(ctx));
        });
        assert!(gallery.pending_load.is_some());
        assert!(gallery.preferences.recent.is_empty());
        let _ = ctx.run(key_input(egui::Key::Escape, egui::Modifiers::NONE), |ctx| {
            gallery.handle_shortcuts(ctx)
        });
        assert!(gallery.pending_load.is_none());
        assert!(gallery.open);
        assert!(gallery.preferences.recent.is_empty());
        gallery.queue_load(0, false);
        let example = gallery.complete_load(true).unwrap();
        assert_eq!(example.script.code, "osc().out()");
        assert_eq!(gallery.preferences.recent, [example.filename]);
        assert!(!gallery.open);
        gallery.open = true;
        gallery.queue_load(0, false);
        let _ = ctx.run(Default::default(), |ctx| {
            assert_eq!(
                gallery.show(ctx, false, None, true).unwrap().script.code,
                "osc().out()"
            );
        });
    }

    fn key_input(key: egui::Key, modifiers: egui::Modifiers) -> egui::RawInput {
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
        }
    }

    #[test]
    fn keyboard_navigation_focuses_search_and_opens_details_without_loading() {
        let fixture = Fixture::new();
        for name in ["one.hydra", "two.hydra"] {
            std::fs::write(fixture.0.join(name), "osc().out()").unwrap();
        }
        let mut gallery = fixture.gallery();
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            gallery.show(ctx, false, None, false);
        });
        let search = gallery.search_id.unwrap();
        assert!(ctx.memory(|memory| memory.has_focus(search)));
        for (key, modifiers) in [
            (egui::Key::ArrowDown, egui::Modifiers::NONE),
            (egui::Key::PageDown, egui::Modifiers::NONE),
            (egui::Key::Enter, egui::Modifiers::NONE),
            (egui::Key::F, egui::Modifiers::COMMAND),
        ] {
            let _ = ctx.run(key_input(key, modifiers), |ctx| {
                let focused = ctx.memory(|memory| memory.focused());
                gallery.handle_shortcuts(ctx);
                assert!(
                    !ctx.input(|input| input.key_pressed(key)),
                    "{key:?}: focus={focused:?}, search={:?}, navigation={:?}",
                    gallery.search_id,
                    gallery.navigation_ids
                );
                assert!(gallery.show(ctx, false, None, false).is_none());
            });
        }
        assert_eq!(gallery.selected, Some(1));
        assert!(gallery.pending_load.is_none());
        assert!(gallery.preferences.recent.is_empty());
        assert!(ctx.memory(|memory| memory.has_focus(search)));
        let _ = ctx.run(
            key_input(egui::Key::ArrowUp, egui::Modifiers::NONE),
            |ctx| {
                ctx.memory_mut(|memory| memory.request_focus(egui::Id::new("another_editor")));
                gallery.handle_shortcuts(ctx);
                assert!(ctx.input(|input| input.key_pressed(egui::Key::ArrowUp)));
                assert_eq!(gallery.selected, Some(1));
                assert!(!gallery.captures_keyboard(ctx));
            },
        );
    }

    #[test]
    fn both_gallery_layouts_render_and_highlight_code_without_a_graphics_context() {
        let fixture = Fixture::new();
        for name in ["one.hydra", "two.hydra"] {
            std::fs::write(fixture.0.join(name), "osc().out()").unwrap();
        }
        let mut gallery = fixture.gallery();
        gallery.select(0);
        let ctx = egui::Context::default();
        for grid in [false, true] {
            gallery.grid = grid;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200.0, 900.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    assert!(gallery.show(ctx, false, None, false).is_none());
                },
            );
            assert!(gallery.highlighted.is_some());
            assert!(gallery.browser_height.is_finite() && gallery.browser_height > 0.0);
            assert!(gallery.browser_height < 900.0);
        }
    }

    #[test]
    fn filtered_thumbnail_layout_stays_stable_after_switching_from_list() {
        let fixture = Fixture::new();
        for name in ["bxM1tXpP9d4NSO4i.hydra", "another.hydra"] {
            std::fs::write(fixture.0.join(name), "src(s0).out()").unwrap();
        }
        let mut gallery = fixture.gallery();
        gallery.query = "bxM1tXpP9d4NSO4i".into();
        let ctx = egui::Context::default();
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 900.0),
            )),
            ..Default::default()
        };
        for _ in 0..3 {
            let _ = ctx.run(input(), |ctx| {
                assert!(gallery.show(ctx, false, None, false).is_none());
            });
        }
        assert_eq!(gallery.filtered.len(), 1);
        gallery.grid = true;
        gallery.scroll_selection = true;
        let mut widths = Vec::new();
        for _ in 0..10 {
            let _ = ctx.run(input(), |ctx| {
                assert!(gallery.show(ctx, false, None, false).is_none());
            });
            assert_eq!(gallery.navigation_ids.len(), 2);
            let thumbnail = ctx.read_response(gallery.navigation_ids[0]).unwrap().rect;
            let caption = ctx.read_response(gallery.navigation_ids[1]).unwrap().rect;
            assert!(caption.top() >= thumbnail.bottom());
            widths.push(thumbnail.width());
        }
        assert!(
            widths[3..]
                .iter()
                .all(|width| (width - widths[3]).abs() < 1.0),
            "{widths:?}"
        );
    }

    #[test]
    fn double_clicking_thumbnail_or_caption_loads_through_editor_confirmation() {
        for target in 0..2 {
            for editor_empty in [false, true] {
                let fixture = Fixture::new();
                std::fs::write(fixture.0.join("example.hydra"), "osc().out()").unwrap();
                let mut gallery = fixture.gallery();
                gallery.grid = true;
                let ctx = egui::Context::default();
                for _ in 0..3 {
                    let _ = ctx.run(Default::default(), |ctx| {
                        assert!(gallery.show(ctx, false, None, editor_empty).is_none());
                    });
                }
                let position = ctx
                    .read_response(gallery.navigation_ids[target])
                    .unwrap()
                    .rect
                    .center();
                let mut loaded = None;
                for click in 0..2 {
                    let input = egui::RawInput {
                        time: Some(1.0 + f64::from(click) * 0.1),
                        events: vec![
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
                        ..Default::default()
                    };
                    let _ = ctx.run(input, |ctx| {
                        loaded = gallery.show(ctx, false, None, editor_empty);
                    });
                    assert_eq!(gallery.selected, Some(0));
                    if click == 0 {
                        assert!(loaded.is_none());
                        assert!(gallery.pending_load.is_none());
                        assert!(gallery.preferences.recent.is_empty());
                    }
                }
                if editor_empty {
                    assert_eq!(loaded.unwrap().script.code, "osc().out()");
                    assert!(!gallery.open);
                    assert_eq!(gallery.preferences.recent.len(), 1);
                } else {
                    assert!(loaded.is_none());
                    assert!(gallery.open);
                    assert_eq!(
                        gallery.pending_load.as_ref().unwrap().script.code,
                        "osc().out()"
                    );
                    assert!(gallery.preferences.recent.is_empty());
                }
            }
        }
    }

    #[test]
    fn thumbnail_navigation_preserves_search_caret_and_focused_controls() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("example.hydra"), "osc().out()").unwrap();
        let mut gallery = fixture.gallery();
        gallery.grid = true;
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            gallery.show(ctx, false, None, false);
        });
        let _ = ctx.run(
            key_input(egui::Key::ArrowRight, egui::Modifiers::NONE),
            |ctx| {
                gallery.handle_shortcuts(ctx);
                assert!(ctx.input(|input| input.key_pressed(egui::Key::ArrowRight)));
                assert!(gallery.selected.is_none());
            },
        );
        let mut control = None;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::Area::new(gallery.layer.unwrap().id).show(ctx, |ui| {
                let mut value = 0.0;
                let response = ui.add(egui::Slider::new(&mut value, 0.0..=1.0));
                response.request_focus();
                control = Some(response.id);
            });
        });
        let _ = ctx.run(
            key_input(egui::Key::ArrowRight, egui::Modifiers::NONE),
            |ctx| {
                assert!(ctx.memory(|memory| memory.has_focus(control.unwrap())));
                assert!(gallery.captures_keyboard(ctx));
                gallery.handle_shortcuts(ctx);
                assert!(ctx.input(|input| input.key_pressed(egui::Key::ArrowRight)));
                assert!(gallery.selected.is_none());
            },
        );
    }

    #[cfg(feature = "javascript")]
    #[test]
    fn loaded_modules_keep_their_filename_and_local_library_directory() {
        let fixture = Fixture::new();
        let path = fixture.0.join("module.mjs");
        std::fs::create_dir(fixture.0.join("libraries")).unwrap();
        std::fs::write(
            fixture.0.join("libraries/level.mjs"),
            "export const level=0.25;",
        )
        .unwrap();
        std::fs::write(
            &path,
            "import {level} from './libraries/level.mjs';solid(level).out();",
        )
        .unwrap();
        let mut gallery = fixture.gallery();
        gallery.queue_load(0, false);
        let example = gallery.complete_load(true).unwrap();
        assert!(example.script.javascript && example.script.module);
        assert_eq!(example.filename, path.canonicalize().unwrap());
        assert_eq!(
            example.library_root,
            Some(fixture.0.canonicalize().unwrap())
        );
        let mut runtime =
            hydra_rust::javascript::JavascriptRuntime::new(example.library_root.unwrap()).unwrap();
        assert!(
            runtime
                .eval_module_named(&example.script.code, &example.filename)
                .unwrap()
                .shaders[0]
                .is_some()
        );
    }

    #[cfg(not(feature = "javascript"))]
    #[test]
    fn javascript_loading_reports_the_missing_feature_without_replacing_the_editor() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("example.js"), "osc().out();").unwrap();
        let mut gallery = fixture.gallery();
        gallery.queue_load(0, false);
        assert!(gallery.pending_load.is_none());
        assert!(
            gallery
                .take_error()
                .unwrap()
                .contains("--features javascript")
        );
        assert!(gallery.preferences.recent.is_empty());
    }

    #[test]
    fn filename_filter_is_case_insensitive_and_clears_hidden_selection() {
        let mut gallery = Gallery {
            entries: vec![
                Entry {
                    path: "Alpha.hydra".into(),
                    name: "Alpha.hydra".into(),
                    name_lower: "alpha.hydra".into(),
                    search: index::SearchText::Memory("alpha.hydra".into()),
                    code: Ok(()),
                    metadata_error: None,
                    publication_date: None,
                    ancestry: Default::default(),
                },
                Entry {
                    path: "beta.js".into(),
                    name: "beta.js".into(),
                    name_lower: "beta.js".into(),
                    search: index::SearchText::Memory("beta.js".into()),
                    code: Ok(()),
                    metadata_error: None,
                    publication_date: None,
                    ancestry: Default::default(),
                },
            ]
            .into(),
            query: "ALPHA hydra".into(),
            selected: Some(1),
            ..Default::default()
        };
        gallery.filter();
        assert_eq!(gallery.filtered, [0]);
        assert!(gallery.selected.is_none());
        gallery.query.clear();
        gallery.filter();
        assert_eq!(gallery.filtered, [0, 1]);
    }

    #[test]
    fn refreshing_clears_stale_rows_and_renders_the_scanned_gallery() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("example.hydra"), "solid().out()").unwrap();
        let ctx = egui::Context::default();
        let mut gallery = Gallery {
            open: true,
            directory: fixture.0.clone(),
            entries: scan(&fixture.0).unwrap().into(),
            selected: Some(0),
            preferences_path: fixture.0.join("preferences.json"),
            ..Default::default()
        };
        gallery.filter();
        gallery.refresh(&ctx);
        assert!(gallery.filtered.is_empty());
        assert!(gallery.selected.is_none());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while gallery.receiver.is_some() {
            let _ = ctx.run(Default::default(), |ctx| {
                assert!(gallery.show(ctx, false, None, true).is_none());
            });
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(gallery.error.is_none());
        assert_eq!(gallery.entries.len(), 1);
        assert_eq!(gallery.filtered, [0]);
        gallery.select(0);
        let _ = ctx.run(Default::default(), |ctx| {
            assert!(gallery.show(ctx, false, None, true).is_none());
        });
    }
}
