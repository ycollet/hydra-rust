use std::sync::{Arc, Mutex, mpsc};

use hydra_rust::control::{Command, Frame, Language, Request};
use serde_json::{Value, json};

use super::{HydraApp, NUM_BANKS, ScriptLanguage, egui, gallery, storage};

pub(super) struct Capture {
    request: Request,
    pub result: Arc<Mutex<Option<Result<Frame, String>>>>,
}

pub(super) enum GalleryReply {
    Read(Value),
    Load(super::help::Example),
}

pub(super) type GalleryCompletion = (Request, Result<GalleryReply, String>);

impl HydraApp {
    pub(super) fn poll_control(&mut self, ctx: &egui::Context) {
        if self
            .control_evaluation
            .as_ref()
            .is_some_and(|(id, request)| request.cancelled() || *id != self.evaluation_id)
        {
            let (id, request) = self.control_evaluation.take().unwrap();
            if id == self.evaluation_id {
                self.evaluator.cancel(id);
                self.evaluation_reset_buffers = None;
            }
            request.respond(Err("Evaluation was cancelled or superseded".into()));
        }
        if let Some(capture) = self.control_capture.take() {
            let result = capture.result.lock().unwrap().take();
            if capture.request.cancelled() || result.is_some() {
                if let Some(renderer) = &mut self.renderer {
                    renderer.cancel_control_capture();
                }
                match result {
                    Some(Ok(frame)) => capture.request.respond_frame(frame),
                    Some(Err(error)) => capture.request.respond(Err(error)),
                    None => {}
                }
            } else {
                self.control_capture = Some(capture);
            }
        }
        while let Ok((request, result)) = self.control_gallery.1.try_recv() {
            if request.cancelled() {
                continue;
            }
            match result {
                Ok(GalleryReply::Read(value)) => request.respond(Ok(value)),
                Ok(GalleryReply::Load(example)) => {
                    self.load_example(example);
                    request.respond(Ok(json!({"staged": true, "evaluated": false})));
                }
                Err(error) => request.respond(Err(error)),
            }
        }
        if !self.control_gallery_waiting.is_empty() && self.gallery.control_ready(ctx) {
            for request in self.control_gallery_waiting.drain(..) {
                if !request.cancelled() {
                    self.gallery.control_read(
                        request,
                        self.javascript,
                        self.control_gallery.0.clone(),
                    );
                }
            }
        }
        self.control_gallery_waiting
            .retain(|request| !request.cancelled());
        for _ in 0..4 {
            let Some(request) = self
                .control
                .as_ref()
                .and_then(hydra_rust::control::Server::poll)
            else {
                break;
            };
            if !request.cancelled() {
                self.handle_control(request, ctx);
            }
        }
    }

    pub(super) fn finish_control_evaluation(&mut self, id: u64, accepted: bool) {
        if self
            .control_evaluation
            .as_ref()
            .is_some_and(|(request, _)| *request == id)
        {
            let (_, request) = self.control_evaluation.take().unwrap();
            if accepted {
                request.respond(Ok(json!({"evaluation_id": id, "accepted": true})));
            } else {
                request.respond(Err(self.error.as_ref().map_or_else(
                    || "Evaluation was rejected".into(),
                    |(error, _)| error.clone(),
                )));
            }
        }
    }

    fn status(&self) -> Value {
        json!({
            "running": self.renderer.is_some(),
            "language": if self.javascript { "javascript" } else { "rhai" },
            "module": self.module_mode(),
            "staged": self.pending_confirmation,
            "control_evaluation_pending": self.control_evaluation.is_some(),
            "speed": self.renderer.as_ref().map(|renderer| renderer.playback_speed()),
            "time": self.renderer.as_ref().map(|renderer| renderer.playback_time()),
            "tempo": self.tempo,
            "resolution": self.renderer.as_ref().map(|renderer| renderer.resolution()),
            "parameters": self.parameters,
            "parameter_values": self.parameter_values,
            "bank": self.current_bank + 1,
            "slot": self.active_slot.map(|slot| slot + 1),
            "error": self.error.as_ref().map(|(error, _)| error),
            "gallery_directory": self.gallery.control_directory(),
            "javascript_available": cfg!(feature = "javascript"),
        })
    }

    fn start_control_evaluation(&mut self, request: Request, reset_buffers: bool) {
        if self.control_evaluation.is_some() {
            request.respond(Err("An MCP evaluation is already pending".into()));
        } else if self.renderer.is_none() {
            request.respond(Err("The graphics renderer is not available".into()));
        } else if self.javascript && !cfg!(feature = "javascript") {
            request.respond(Err(
                "JavaScript requires a build with --features javascript".into(),
            ));
        } else {
            self.evaluate_code_with_reset(&self.code.clone(), reset_buffers);
            self.control_evaluation = Some((self.evaluation_id, request));
        }
    }

    fn handle_control(&mut self, mut request: Request, ctx: &egui::Context) {
        let command = std::mem::replace(&mut request.command, Command::GetStatus);
        let result = match command {
            Command::GetStatus => Ok(self.status()),
            Command::GetScript => Ok(json!({
                "code": self.code, "language": if self.javascript { "javascript" } else { "rhai" },
                "module": self.module_mode(), "staged": self.pending_confirmation,
            })),
            Command::SetScript {
                code,
                language,
                module,
            } => {
                let javascript = language.map_or(self.javascript, |language| {
                    matches!(language, Language::Javascript)
                });
                if code.len() as u64 > hydra_rust::background_eval::MAX_SOURCE_BYTES {
                    Err("Script exceeds the 4 MiB limit".into())
                } else if javascript && !cfg!(feature = "javascript") {
                    Err("JavaScript requires a build with --features javascript".into())
                } else if module && !javascript {
                    Err("Modules require JavaScript mode".into())
                } else {
                    if let Some(slot) = self.active_slot {
                        self.save_slot(slot);
                    }
                    self.code = code;
                    self.javascript = javascript;
                    self.javascript_module = module;
                    self.current_file = None;
                    self.example_file = None;
                    self.example_library_root = None;
                    self.active_slot = None;
                    self.editor_visible = true;
                    self.pending_confirmation = true;
                    Ok(json!({"staged": true, "evaluated": false}))
                }
            }
            Command::Evaluate { reset_buffers } => {
                self.start_control_evaluation(request, reset_buffers);
                return;
            }
            Command::SetParameter { name, value } => (|| {
                let parameter = self
                    .parameters
                    .iter()
                    .find(|parameter| parameter.name == name)
                    .ok_or_else(|| format!("Unknown parameter: {name}"))?;
                let mut values = self.parameter_values.clone();
                values.set(parameter, value)?;
                let renderer = self
                    .renderer
                    .as_mut()
                    .ok_or("The graphics renderer is not available")?;
                renderer.set_parameter_values(&values)?;
                self.parameter_values = values;
                if self.parameter_preset.is_none()
                    && let Some(slot) = self.active_slot
                {
                    self.save_slot(slot);
                }
                Ok(json!({"name": name, "value": value}))
            })(),
            Command::SetPlayback { speed, tempo } => (|| {
                if speed.is_none() && tempo.is_none() {
                    return Err("Provide speed or tempo".into());
                }
                if tempo.is_some_and(|tempo| !tempo.is_finite() || !(1.0..=300.0).contains(&tempo))
                {
                    return Err("Tempo must be between 1 and 300".into());
                }
                let renderer = self
                    .renderer
                    .as_mut()
                    .ok_or("The graphics renderer is not available")?;
                if let Some(speed) = speed {
                    renderer.set_playback_speed(speed)?;
                }
                if let Some(tempo) = tempo {
                    self.tempo = tempo;
                }
                Ok(json!({"speed": renderer.playback_speed(), "tempo": self.tempo}))
            })(),
            Command::ListScenes => {
                let scenes: Vec<_> = self.banks.iter().enumerate().flat_map(|(bank, entries)| {
                    entries.slots.iter().enumerate().filter_map(move |(slot, scene)| {
                        scene.as_ref().map(|scene| json!({
                            "bank": bank + 1, "slot": slot + 1, "language": scene.language,
                            "module": scene.module, "parameters": scene.parameters, "code_bytes": scene.code.len(),
                        }))
                    })
                }).collect();
                Ok(json!({"scenes": scenes}))
            }
            Command::RecallScene { bank, slot } => {
                if !(1..=NUM_BANKS).contains(&bank)
                    || !(1..=storage::SLOTS_PER_BANK).contains(&slot)
                {
                    Err("Scene requires a bank from 1 to 4 and a slot from 1 to 16".into())
                } else if self.control_evaluation.is_some() {
                    Err("An MCP evaluation is already pending".into())
                } else if self.renderer.is_none() {
                    Err("The graphics renderer is not available".into())
                } else if let Some(scene) = &self.banks[bank - 1].slots[slot - 1] {
                    if scene.language == Some(ScriptLanguage::Javascript)
                        && !cfg!(feature = "javascript")
                    {
                        Err("This scene requires a build with --features javascript".into())
                    } else {
                        if let Some(index) = self.active_slot {
                            self.save_slot(index);
                        }
                        self.current_bank = bank - 1;
                        self.recall_slot(slot - 1);
                        self.control_evaluation = Some((self.evaluation_id, request));
                        return;
                    }
                } else {
                    Err("The requested scene slot is empty".into())
                }
            }
            Command::CaptureFrame { max_size } => {
                if !(16..=512).contains(&max_size) {
                    Err("Capture size must be between 16 and 512".into())
                } else if self.control_capture.is_some() {
                    Err("An MCP capture is already pending".into())
                } else if let Some(renderer) = &mut self.renderer {
                    let [width, height] = renderer.resolution();
                    let longest = width.max(height).max(1);
                    let size = [width, height].map(|dimension| {
                        ((u64::from(dimension) * u64::from(max_size)) / u64::from(longest)).max(1)
                            as u32
                    });
                    renderer.cancel_control_capture();
                    match renderer.prepare_control_capture(size) {
                        Ok(()) => {
                            self.control_capture = Some(Capture {
                                request,
                                result: Arc::default(),
                            });
                            return;
                        }
                        Err(error) => Err(error),
                    }
                } else {
                    Err("The graphics renderer is not available".into())
                }
            }
            command @ (Command::ListGallery { .. }
            | Command::GetGalleryScript { .. }
            | Command::LoadGalleryScript { .. }) => {
                request.command = command;
                if self.gallery.control_ready(ctx) {
                    self.gallery.control_read(
                        request,
                        self.javascript,
                        self.control_gallery.0.clone(),
                    );
                } else if matches!(request.command, Command::ListGallery { .. }) {
                    request.respond(Ok(json!({"loading": true, "scripts": []})));
                } else {
                    self.control_gallery_waiting.push(request);
                }
                return;
            }
        };
        request.respond(result);
    }
}

pub(super) fn gallery_read(
    request: Request,
    entries: Arc<Vec<gallery::Entry>>,
    javascript: bool,
    sender: mpsc::Sender<GalleryCompletion>,
) {
    let _ = std::thread::Builder::new().name("hydra-control-gallery".into()).spawn(move || {
        let result = (|| {
            match &request.command {
                Command::ListGallery { query, offset, limit } => {
                    if query.len() > 512 || !(1..=100).contains(limit) {
                        return Err("Gallery queries require at most 512 bytes and a limit from 1 to 100".into());
                    }

                    let query = query.to_lowercase();
                    let mut matches = Vec::new();
                    for (index, entry) in entries.iter().enumerate() {
                        if request.cancelled() { return Err("Gallery query cancelled".into()); }
                        if query.trim().is_empty() || entry.matches(&query).unwrap_or(false) {
                            matches.push(index);
                        }
                    }
                    matches.sort_by_key(|index| entries[*index].rank(&query));
                    let scripts: Vec<_> = matches.iter().skip(*offset).take(*limit).map(|index| {
                        let entry = &entries[*index];
                        json!({"id": entry.control_id(), "filename": entry.name, "error": entry.metadata_error})
                    }).collect();
                    Ok(GalleryReply::Read(json!({"loading": false, "total": matches.len(), "scripts": scripts})))
                }
                Command::GetGalleryScript { id } | Command::LoadGalleryScript { id } => {
                    let index = entries.iter().position(|entry| entry.control_id() == id)
                        .or_else(|| entries.iter().position(|entry| entry.name == *id
                            || entry.path.file_stem().is_some_and(|stem| stem == id.as_str())))
                        .ok_or_else(|| format!("Gallery script not found: {id}"))?;
                    let entry = &entries[index];
                    let script = gallery::load_script(&entry.path, javascript)?;
                    if matches!(request.command, Command::LoadGalleryScript { .. }) {
                        if script.javascript && !cfg!(feature = "javascript") {
                            return Err("This example requires a build with --features javascript".into());
                        }
                        let library_root = script.javascript.then(|| entry.path.parent().unwrap().to_path_buf());
                        Ok(GalleryReply::Load(super::help::Example {
                            script, filename: entry.path.clone(), library_root,
                        }))
                    } else {
                        let history = gallery::ancestry::History::new(&entries, index);
                        let parents: Vec<_> = history.parents.iter().map(|parent| json!({
                            "id": parent.id, "available": parent.index.is_some(),
                        })).collect();
                        let metadata = gallery::metadata(&entry.path)?;
                        Ok(GalleryReply::Read(json!({
                            "id": entry.control_id(), "filename": entry.name, "code": script.code,
                            "language": if script.javascript { "javascript" } else { "rhai" },
                            "module": script.module, "metadata": metadata,
                            "parents": parents, "history_error": history.error,
                        })))
                    }
                }
                _ => Err("Invalid gallery command".into()),
            }
        })();
        let _ = sender.send((request, result));
    });
}

#[cfg(all(test, target_os = "macos", not(feature = "audio")))]
mod tests;
