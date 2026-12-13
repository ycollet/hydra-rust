use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use super::egui;

mod preview;

const MAX_SCRIPT_BYTES: u64 = 4 * 1024 * 1024;
const MAX_METADATA_BYTES: u64 = 64 * 1024;

struct Entry {
    path: PathBuf,
    name: String,
    search: String,
    code: Result<String, String>,
}

pub(super) struct LoadedScript {
    pub code: String,
    pub javascript: bool,
    pub module: bool,
}

pub(super) struct Gallery {
    preview: preview::Preview,
    preview_selection: Option<(usize, bool)>,
    pub open: bool,
    directory: PathBuf,
    entries: Vec<Entry>,
    receiver: Option<Receiver<Result<Vec<Entry>, String>>>,
    initialized: bool,
    query: String,
    filtered_query: Option<String>,
    filtered: Vec<usize>,
    selected: Option<usize>,
    metadata: Result<Option<serde_json::Map<String, serde_json::Value>>, String>,
    error: Option<String>,
}

impl Default for Gallery {
    fn default() -> Self {
        let executable = std::env::current_exe().ok();
        let directory = find_gallery(gallery_candidates(
            executable.as_deref(),
            std::env::consts::OS,
        ));
        Self {
            preview: Default::default(),
            preview_selection: None,
            open: false,
            directory,
            entries: Vec::new(),
            receiver: None,
            initialized: false,
            query: String::new(),
            filtered_query: None,
            filtered: Vec::new(),
            selected: None,
            metadata: Ok(None),
            error: None,
        }
    }
}

fn gallery_candidates(executable: Option<&Path>, platform: &str) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(directory) = executable.and_then(Path::parent) {
        candidates.push(directory.join("examples/gallery"));
        if let Some(parent) = directory.parent() {
            match platform {
                "macos" => candidates.push(parent.join("Resources/examples/gallery")),
                "linux" => candidates.push(parent.join("share/hydra-rust/examples/gallery")),
                _ => {}
            }
        }
    }
    if platform == "linux" {
        candidates.push("/usr/local/share/hydra-rust/examples/gallery".into());
        candidates.push("/usr/share/hydra-rust/examples/gallery".into());
    }
    candidates.push("examples/gallery".into());
    candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/gallery"));
    candidates
}

fn find_gallery(candidates: Vec<PathBuf>) -> PathBuf {
    candidates
        .into_iter()
        .find(|path| path.is_dir())
        .unwrap_or_else(|| PathBuf::from("examples/gallery"))
}

fn scan(directory: &Path) -> Result<Vec<Entry>, String> {
    let files = std::fs::read_dir(directory)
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
        let mut search = name.to_lowercase();
        if let Ok(code) = &code {
            search.push('\n');
            search.push_str(&code.to_lowercase());
        }
        entries.push(Entry {
            path,
            search,
            name,
            code,
        });
    }
    entries.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(entries)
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

fn metadata(path: &Path) -> Result<Option<serde_json::Map<String, serde_json::Value>>, String> {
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

fn load_script(path: &Path, javascript: bool) -> Result<LoadedScript, String> {
    let code = read_text(path, MAX_SCRIPT_BYTES)?;
    let extension = path.extension().and_then(|value| value.to_str());
    Ok(LoadedScript {
        code,
        javascript: javascript || matches!(extension, Some("js" | "mjs")),
        module: extension == Some("mjs"),
    })
}

impl Gallery {
    pub fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::F2)) {
            self.open = !self.open;
        }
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
                self.entries.clear();
                self.filtered.clear();
                self.selected = None;
                self.metadata = Ok(None);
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
                if unreadable > 0 {
                    let error = format!(
                        "{unreadable} scripts could not be indexed. Select them to see the read error."
                    );
                    log::error!("{error}");
                    self.error = Some(error);
                }
                self.entries = entries;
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
        self.filtered = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                query
                    .split_whitespace()
                    .all(|word| entry.search.contains(word))
            })
            .map(|(index, _)| index)
            .collect();
        self.filtered_query = Some(query);
        if self
            .selected
            .is_some_and(|index| !self.filtered.contains(&index))
        {
            self.selected = None;
            self.metadata = Ok(None);
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        javascript: bool,
        gl: Option<&std::sync::Arc<glow::Context>>,
    ) -> Option<LoadedScript> {
        self.poll();
        if !self.open {
            self.preview.clear();
            self.preview_selection = None;
            return None;
        }
        self.preview.update(ctx, gl);
        if !self.initialized {
            self.refresh(ctx);
        }
        self.filter();
        let mut open = self.open;
        let mut loaded = None;
        egui::Window::new("Script gallery")
            .open(&mut open)
            .default_size([850.0, 580.0])
            .min_size([480.0, 320.0])
            .show(ctx, |ui| {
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
                ui.horizontal(|ui| {
                    ui.label("Search names and code");
                    if ui.text_edit_singleline(&mut self.query).changed() {
                        self.filter();
                    }
                });
                ui.small("Selection generates an isolated preview. Load and evaluate explicitly to run the script in the live scene.");
                if let Some(error) = &self.error {
                    ui.colored_label(egui::Color32::RED, error);
                }
                if self.receiver.is_some() {
                    ui.label("Reading and indexing gallery code...");
                } else if self.entries.is_empty() && self.error.is_none() {
                    ui.label("No scripts found. Choose a folder or run scripts/fetch_corpus.py.");
                }
                ui.separator();
                ui.columns(2, |columns| {
                    columns[0].small(format!("{} scripts", self.filtered.len()));
                    let row_height = columns[0].text_style_height(&egui::TextStyle::Body);
                    egui::ScrollArea::vertical().id_salt("gallery_scripts")
                        .show_rows(&mut columns[0], row_height, self.filtered.len(), |ui, rows| {
                            for row in rows {
                                let index = self.filtered[row];
                                if ui.selectable_label(self.selected == Some(index), &self.entries[index].name).clicked() {
                                    self.selected = Some(index);
                                    self.metadata = metadata(&self.entries[index].path);
                                    self.preview.clear();
                                    self.preview_selection = None;
                                }
                            }
                        });
                    egui::ScrollArea::vertical().id_salt(("gallery_metadata", self.selected))
                        .show(&mut columns[1], |ui| {
                            let Some(index) = self.selected else {
                                ui.label("Select a script to see its metadata.");
                                return;
                            };
                            let entry = &self.entries[index];
                            ui.heading(&entry.name);
                            ui.small("Community scripts may require unsupported browser APIs or optional build features.");
                            if ui.button("Load into editor").clicked() {
                                match load_script(&entry.path, javascript) {
                                    Ok(script) => loaded = Some(script),
                                    Err(error) => {
                                        log::error!("{error}");
                                        self.error = Some(error);
                                    }
                                }
                            }
                            ui.separator();
                            self.preview.show(ui);
                            ui.separator();
                            if let Ok(Some(fields)) = &self.metadata
                                && let Some(value) = fields.get("sketch_id")
                            {
                                ui.strong("sketch_id");
                                ui.label(value.as_str().map_or_else(|| value.to_string(), str::to_owned));
                                ui.add_space(4.0);
                            }
                            ui.strong("Code");
                            match &entry.code {
                                Ok(code) => {
                                    ui.add(egui::Label::new(egui::RichText::new(code).monospace()).wrap().selectable(true));
                                }
                                Err(error) => { ui.colored_label(egui::Color32::RED, error); }
                            }
                            ui.add_space(8.0);
                            match &self.metadata {
                                Ok(Some(fields)) => {
                                    for (key, value) in fields.iter().filter(|(key, _)| key.as_str() != "sketch_id") {
                                        ui.strong(key);
                                        let text = match value {
                                            serde_json::Value::String(text) => text.clone(),
                                            _ => value.to_string(),
                                        };
                                        ui.add(egui::Label::new(text).wrap());
                                        ui.add_space(4.0);
                                    }
                                }
                                Ok(None) => { ui.label("No matching JSON metadata file."); }
                                Err(error) => { ui.colored_label(egui::Color32::RED, error); }
                            }
                        });
                });
            });
        self.open = open && loaded.is_none();
        let selection = self
            .selected
            .filter(|_| self.open)
            .map(|index| (index, javascript));
        if self.preview_selection != selection {
            self.preview_selection = selection;
            if let Some((index, javascript)) = selection {
                let entry = &self.entries[index];
                self.preview.select(&entry.path, &entry.code, javascript);
                ctx.request_repaint();
            } else {
                self.preview.clear();
            }
        }
        loaded
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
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
    fn code_search_combines_filename_and_content_and_keeps_read_errors_visible() {
        let fixture = Fixture::new();
        let code = "osc().modulate(noise()).out()";
        std::fs::write(fixture.0.join("Alpha.hydra"), code).unwrap();
        std::fs::write(fixture.0.join("beta.hydra"), "solid().out()").unwrap();
        std::fs::write(fixture.0.join("broken.hydra"), [0xff]).unwrap();
        let mut gallery = Gallery {
            entries: scan(&fixture.0).unwrap(),
            query: "ALPHA MODULATE".into(),
            ..Default::default()
        };
        gallery.filter();
        assert_eq!(gallery.filtered, [0]);
        assert_eq!(gallery.entries[0].code.as_ref().unwrap(), code);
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
    fn filename_filter_is_case_insensitive_and_clears_hidden_selection() {
        let mut gallery = Gallery {
            entries: vec![
                Entry {
                    path: "Alpha.hydra".into(),
                    name: "Alpha.hydra".into(),
                    search: "alpha.hydra".into(),
                    code: Ok(String::new()),
                },
                Entry {
                    path: "beta.js".into(),
                    name: "beta.js".into(),
                    search: "beta.js".into(),
                    code: Ok(String::new()),
                },
            ],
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
            entries: scan(&fixture.0).unwrap(),
            selected: Some(0),
            ..Default::default()
        };
        gallery.filter();
        gallery.refresh(&ctx);
        assert!(gallery.filtered.is_empty());
        assert!(gallery.selected.is_none());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while gallery.receiver.is_some() {
            let _ = ctx.run(Default::default(), |ctx| {
                assert!(gallery.show(ctx, false, None).is_none());
            });
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(gallery.error.is_none());
        assert_eq!(gallery.entries.len(), 1);
        assert_eq!(gallery.filtered, [0]);
        gallery.selected = Some(0);
        gallery.metadata = metadata(&gallery.entries[0].path);
        let _ = ctx.run(Default::default(), |ctx| {
            assert!(gallery.show(ctx, false, None).is_none());
        });
    }
}
