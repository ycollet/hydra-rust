use std::sync::Arc;

use super::{Gallery, egui, thumbnails};

pub(super) struct CodeView {
    index: usize,
    font: egui::FontId,
    background: egui::Color32,
    galley: Arc<egui::Galley>,
}

impl Gallery {
    pub(super) fn show_browser(
        &mut self,
        ui: &mut egui::Ui,
        javascript: bool,
        visible: &mut Vec<thumbnails::Key>,
    ) {
        ui.small(format!("{} scripts in this folder", self.filtered.len()));
        if self.filtered.is_empty() && self.receiver.is_none() {
            ui.label("No matching scripts in this folder.");
        }
        let spacing = ui.spacing().item_spacing;
        self.grid_columns = if self.grid {
            ((ui.available_width() + spacing.x) / 140.0)
                .floor()
                .clamp(1.0, 6.0) as usize
        } else {
            1
        };
        let width = ((ui.available_width() - spacing.x * (self.grid_columns - 1) as f32)
            / self.grid_columns as f32)
            .max(1.0);
        let row_height = if self.grid {
            width + 34.0
        } else {
            ui.spacing().interact_size.y.max(
                ui.text_style_height(&egui::TextStyle::Body) + 2.0 * ui.spacing().button_padding.y,
            )
        };
        let rows = self.filtered.len().div_ceil(self.grid_columns);
        self.browser_height = ui.available_height();
        let mut scroll = egui::ScrollArea::vertical().id_salt(("gallery_scripts", self.grid));
        if std::mem::take(&mut self.scroll_selection) {
            let top = self
                .selected
                .and_then(|selected| self.filtered.iter().position(|index| *index == selected))
                .map_or(0.0, |position| {
                    (position / self.grid_columns) as f32 * (row_height + spacing.y)
                });
            let offset = if self.selected.is_none() || top < self.browser_offset {
                top
            } else {
                self.browser_offset
                    .max(top + row_height + spacing.y - self.browser_height)
            };
            scroll = scroll.vertical_scroll_offset(offset);
        }
        let output = scroll.show_rows(ui, row_height, rows, |ui, rows| {
            for row in rows {
                if self.grid {
                    ui.horizontal(|ui| {
                        let width = ((ui.available_width()
                            - spacing.x * (self.grid_columns - 1) as f32)
                            / self.grid_columns as f32)
                            .max(1.0);
                        for column in 0..self.grid_columns {
                            let Some(&index) = self.filtered.get(row * self.grid_columns + column)
                            else {
                                break;
                            };
                            self.show_tile(ui, index, javascript, width, row_height, visible);
                        }
                    });
                } else {
                    let index = self.filtered[row];
                    let entry = &self.entries[index];
                    let name = if self.preferences.favorites.contains(&entry.path) {
                        format!("* {}", entry.name)
                    } else {
                        entry.name.clone()
                    };
                    let response = ui.add(
                        egui::Button::selectable(self.selected == Some(index), name)
                            .truncate()
                            .min_size(egui::vec2(ui.available_width(), row_height)),
                    );
                    if response.clicked() {
                        self.select(index);
                    }
                }
            }
        });
        self.browser_offset = output.state.offset.y;
        self.browser_height = output.inner_rect.height();
    }

    fn show_tile(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        javascript: bool,
        width: f32,
        height: f32,
        visible: &mut Vec<thumbnails::Key>,
    ) {
        ui.push_id(index, |ui| {
            let layout = egui::Layout::top_down(egui::Align::Min);
            ui.allocate_ui_with_layout(egui::vec2(width, height), layout, |ui| {
                ui.set_min_size(egui::vec2(width, height));
                let key = (index, self.entries[index].javascript(javascript));
                let size = (width - 4.0).max(1.0);
                let (rect, response) =
                    ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::click());
                self.navigation_ids.push(response.id);
                if ui.is_rect_visible(rect) {
                    visible.push(key);
                    ui.painter()
                        .rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
                    match self.thumbnails.get(key) {
                        Some(Ok(texture)) => {
                            ui.painter().image(
                                texture.id(),
                                rect,
                                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                                egui::Color32::WHITE,
                            );
                        }
                        Some(Err(error)) => {
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                error.short_label(),
                                egui::FontId::proportional(11.0),
                                egui::Color32::YELLOW,
                            );
                            response.clone().on_hover_text(error.label());
                        }
                        None => {
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                "Preview queued",
                                egui::FontId::proportional(11.0),
                                ui.visuals().weak_text_color(),
                            );
                        }
                    }
                    if self.selected == Some(index) {
                        ui.painter().rect_stroke(
                            rect,
                            3.0,
                            ui.visuals().selection.stroke,
                            egui::StrokeKind::Inside,
                        );
                    }
                }
                let entry = &self.entries[index];
                let name = if self.preferences.favorites.contains(&entry.path) {
                    format!("* {}", entry.name)
                } else {
                    entry.name.clone()
                };
                let label = ui
                    .add(
                        egui::Label::new(name)
                            .truncate()
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_text(&entry.name);
                self.navigation_ids.push(label.id);
                if response.clicked() || label.clicked() {
                    self.select(index);
                }
                if response.double_clicked() || label.double_clicked() {
                    self.queue_load(index, javascript);
                }
            });
        });
    }

    pub(super) fn show_details(
        &mut self,
        ui: &mut egui::Ui,
        javascript: bool,
        visible: &mut Vec<thumbnails::Key>,
    ) {
        let Some(index) = self.selected else {
            ui.label("Select a script to see its preview, code, and metadata.");
            return;
        };
        let mut scroll = egui::ScrollArea::vertical().id_salt(("gallery_details", index));
        if std::mem::take(&mut self.scroll_detail) {
            scroll = scroll.vertical_scroll_offset(0.0);
        }
        let mut ancestor = None;
        scroll.show(ui, |ui| {
            ui.heading(&self.entries[index].name);
            ui.horizontal_wrapped(|ui| {
                let favorite = self.preferences.favorites.contains(&self.entries[index].path);
                if ui.button(if favorite { "Unfavorite" } else { "Favorite" }).clicked() {
                    self.toggle_favorite(index);
                }
                if ui.button("Load into editor").clicked() { self.queue_load(index, javascript); }
                if ui.add_enabled(self.selected_code.is_ok(), egui::Button::new("Copy code")).clicked()
                    && let Ok(code) = &self.selected_code
                {
                    ui.ctx().copy_text(code.clone());
                }
            });
            let javascript = self.entries[index].javascript(javascript);
            if self.report.as_ref().is_none_or(|(entry, mode, _)| *entry != index || *mode != javascript) {
                self.report = Some((index, javascript, self.selected_code.as_ref()
                    .map_or_else(|_| super::compatibility::Report::default(), |code| super::compatibility::Report::inspect(code, javascript))));
            }
            if let Some((_, _, report)) = &self.report { report.show(ui); }
            ui.separator();
            egui::CollapsingHeader::new("Parent history").default_open(true).show(ui, |ui| {
                ancestor = self.show_parent_history(ui);
            });
            ui.separator();
            egui::CollapsingHeader::new("Static preview").default_open(true).show(ui, |ui| {
                ui.add(egui::Slider::new(&mut self.preview_size, 128.0..=640.0).text("Display size"));
                self.show_preview(ui, index, javascript, visible);
                ui.small("256x256 image: eight frames at one second, centered mouse, and no live inputs.");
            });
            ui.separator();
            egui::CollapsingHeader::new("Code").default_open(true).show(ui, |ui| {
                self.show_code(ui, index);
            });
            egui::CollapsingHeader::new("Metadata").default_open(false).show(ui, |ui| {
                match &self.metadata {
                    Ok(Some(fields)) => {
                        for (key, value) in fields {
                            ui.strong(key);
                            let text = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
                            ui.add(egui::Label::new(text).wrap());
                            ui.add_space(4.0);
                        }
                    }
                    Ok(None) => { ui.label("No matching JSON metadata file."); }
                    Err(error) => { ui.colored_label(egui::Color32::YELLOW, error); }
                }
            });
        });
        if let Some(index) = ancestor {
            self.select_ancestor(index);
        }
    }

    fn show_parent_history(&mut self, ui: &mut egui::Ui) -> Option<usize> {
        let mut selected = None;
        if self.parent_history.parents.is_empty() && self.parent_history.error.is_none() {
            ui.label("No parent recorded.");
        } else if !self.parent_history.parents.is_empty() {
            ui.small("Nearest parent first. Click an identifier to open its gallery details.");
            let row_height = ui.spacing().interact_size.y;
            egui::ScrollArea::vertical()
                .id_salt("gallery_parent_history")
                .max_height(180.0)
                .show_rows(
                    ui,
                    row_height,
                    self.parent_history.parents.len(),
                    |ui, rows| {
                        for row in rows {
                            let parent = &self.parent_history.parents[row];
                            ui.horizontal(|ui| {
                                ui.label(format!("{}.", row + 1));
                                if let Some(index) = parent.index {
                                    let response = ui
                                        .link(&parent.id)
                                        .on_hover_text(&self.entries[index].name);
                                    self.navigation_ids.push(response.id);
                                    if response.clicked() {
                                        selected = Some(index);
                                    }
                                } else {
                                    ui.label(&parent.id);
                                    ui.weak("Not in this gallery.");
                                }
                            });
                        }
                    },
                );
        }
        if let Some(error) = &self.parent_history.error {
            ui.colored_label(egui::Color32::YELLOW, error);
        }
        selected
    }

    fn show_preview(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        javascript: bool,
        visible: &mut Vec<thumbnails::Key>,
    ) {
        let key = (index, javascript);
        let mut retry = false;
        match self.thumbnails.get(key) {
            Some(Ok(texture)) => {
                let size = ui.available_width().min(self.preview_size);
                let response = ui.image((texture.id(), egui::vec2(size, size)));
                if ui.is_rect_visible(response.rect) {
                    visible.push(key);
                }
            }
            Some(Err(error)) => {
                let response = ui.colored_label(egui::Color32::YELLOW, error.label());
                if ui.is_rect_visible(response.rect) {
                    visible.push(key);
                }
                retry = ui.button("Retry preview").clicked();
            }
            None => {
                let text = if self.thumbnails.pending(key) {
                    "Generating isolated preview..."
                } else {
                    "Preview queued..."
                };
                let response = ui.label(text);
                if ui.is_rect_visible(response.rect) {
                    visible.push(key);
                }
            }
        }
        if retry {
            self.thumbnails.retry(key);
        }
    }

    fn show_code(&mut self, ui: &mut egui::Ui, index: usize) {
        let code = match &self.selected_code {
            Ok(code) => code,
            Err(error) => {
                ui.colored_label(egui::Color32::RED, error);
                return;
            }
        };
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        let background = ui.visuals().code_bg_color;
        if self.highlighted.as_ref().is_none_or(|cached| {
            cached.index != index || cached.font != font || cached.background != background
        }) {
            let mut job = self.highlighter.layout_job(code, &font, background);
            job.wrap.max_width = f32::INFINITY;
            let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
            self.highlighted = Some(CodeView {
                index,
                font,
                background,
                galley,
            });
        }
        if let Some(cached) = &self.highlighted {
            egui::ScrollArea::horizontal()
                .id_salt("gallery_code")
                .show(ui, |ui| {
                    ui.add(egui::Label::new(cached.galley.clone()).selectable(true));
                });
        }
    }
}
