use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use super::egui;
use crate::highlight::HydraHighlighter;

#[derive(Clone, Debug, Default)]
pub(super) struct Span {
    text: String,
    strong: bool,
    emphasis: bool,
    code: bool,
    link: Option<String>,
}

#[derive(Debug)]
pub(super) enum Block {
    Paragraph(Vec<Span>),
    Heading { text: Vec<Span>, anchor: String },
    Code { language: String, text: String },
    Table(Vec<Vec<Vec<Span>>>),
    Rule,
}

pub(super) fn anchor(title: &str) -> String {
    title
        .to_lowercase()
        .chars()
        .filter(|ch| ch.is_alphanumeric() || matches!(ch, ' ' | '-' | '_'))
        .collect::<String>()
        .replace(' ', "-")
}

fn flush(blocks: &mut Vec<Block>, text: &mut Vec<Span>) {
    if !text.is_empty() {
        blocks.push(Block::Paragraph(std::mem::take(text)));
    }
}

pub(super) fn parse(markdown: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut text = Vec::new();
    let mut style = Span::default();
    let mut code: Option<(String, String)> = None;
    let mut table = Vec::new();
    let mut row = Vec::new();
    let mut lists = Vec::new();
    for event in Parser::new_ext(
        markdown,
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH,
    ) {
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                flush(&mut blocks, &mut text);
                let language = match kind {
                    CodeBlockKind::Fenced(language) => {
                        language.split_whitespace().next().unwrap_or("").into()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                code = Some((language, String::new()));
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some((language, text)) = code.take() {
                    blocks.push(Block::Code { language, text });
                }
            }
            Event::Text(value) if code.is_some() => {
                code.as_mut().unwrap().1.push_str(&value);
            }
            Event::Text(value) => {
                text.push(Span {
                    text: value.into_string(),
                    ..style.clone()
                });
            }
            Event::Code(value) => text.push(Span {
                text: value.into_string(),
                code: true,
                ..style.clone()
            }),
            Event::Start(Tag::Strong) => style.strong = true,
            Event::End(TagEnd::Strong) => style.strong = false,
            Event::Start(Tag::Emphasis) => style.emphasis = true,
            Event::End(TagEnd::Emphasis) => style.emphasis = false,
            Event::Start(Tag::Link { dest_url, .. }) => style.link = Some(dest_url.into_string()),
            Event::End(TagEnd::Link) => style.link = None,
            Event::Start(Tag::Heading { .. }) => {
                flush(&mut blocks, &mut text);
            }
            Event::End(TagEnd::Heading(_)) => {
                let title: String = text.iter().map(|span| span.text.as_str()).collect();
                blocks.push(Block::Heading {
                    text: std::mem::take(&mut text),
                    anchor: anchor(&title),
                });
            }
            Event::End(TagEnd::Paragraph) => flush(&mut blocks, &mut text),
            Event::Start(Tag::Table(_)) => {
                flush(&mut blocks, &mut text);
                table.clear();
            }
            Event::End(TagEnd::TableCell) => row.push(std::mem::take(&mut text)),
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => {
                table.push(std::mem::take(&mut row));
            }
            Event::End(TagEnd::Table) => blocks.push(Block::Table(std::mem::take(&mut table))),
            Event::Start(Tag::List(number)) => lists.push(number),
            Event::End(TagEnd::List(_)) => {
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                flush(&mut blocks, &mut text);
                let prefix = match lists.last_mut() {
                    Some(Some(number)) => {
                        let prefix = format!("{number}. ");
                        *number += 1;
                        prefix
                    }
                    _ => "- ".into(),
                };
                text.push(Span {
                    text: prefix,
                    ..Default::default()
                });
            }
            Event::End(TagEnd::Item) => flush(&mut blocks, &mut text),
            Event::SoftBreak | Event::HardBreak => text.push(Span {
                text: " ".into(),
                ..style.clone()
            }),
            Event::Rule => {
                flush(&mut blocks, &mut text);
                blocks.push(Block::Rule);
            }
            _ => {}
        }
    }
    flush(&mut blocks, &mut text);
    blocks
}

fn spans(ui: &mut egui::Ui, spans: &[Span], heading: bool, action: &mut Option<String>) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for span in spans {
            let mut text = egui::RichText::new(&span.text);
            if span.strong || heading {
                text = text.strong();
            }
            if span.emphasis {
                text = text.italics();
            }
            if span.code {
                text = text
                    .monospace()
                    .background_color(ui.visuals().code_bg_color);
            }
            if let Some(link) = &span.link {
                if ui.add(egui::Link::new(text)).on_hover_text(link).clicked() {
                    *action = Some(link.clone());
                }
            } else {
                ui.add(egui::Label::new(text).wrap().selectable(true));
            }
        }
    });
}

pub(super) fn show(
    ui: &mut egui::Ui,
    blocks: &[Block],
    highlighter: &HydraHighlighter,
    scroll_to: Option<&str>,
) -> Option<String> {
    let mut action = None;
    for (index, block) in blocks.iter().enumerate() {
        match block {
            Block::Paragraph(text) => {
                spans(ui, text, false, &mut action);
                ui.add_space(4.0);
            }
            Block::Heading { text, anchor } => {
                ui.add_space(8.0);
                let response = ui.scope(|ui| spans(ui, text, true, &mut action)).response;
                if scroll_to == Some(anchor) {
                    response.scroll_to_me(Some(egui::Align::TOP));
                }
            }
            Block::Code { language, text } => {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if !language.is_empty() {
                            ui.small(language);
                        }
                        if ui.small_button("Copy example").clicked() {
                            ui.ctx().copy_text(text.trim_end().into());
                        }
                    });
                    egui::ScrollArea::horizontal()
                        .id_salt(("help_code", index))
                        .show(ui, |ui| {
                            if matches!(
                                language.as_str(),
                                "" | "rust" | "js" | "javascript" | "rhai" | "glsl"
                            ) {
                                let job = highlighter.layout_job(
                                    text.trim_end(),
                                    &egui::TextStyle::Monospace.resolve(ui.style()),
                                    ui.visuals().code_bg_color,
                                );
                                ui.add(egui::Label::new(job).selectable(true));
                            } else {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(text.trim_end()).monospace(),
                                    )
                                    .selectable(true),
                                );
                            }
                        });
                });
            }
            Block::Table(rows) => {
                let columns = rows.first().map_or(1, Vec::len).max(1) as f32;
                let width = ((ui.available_width()
                    - ui.spacing().item_spacing.x * (columns - 1.0))
                    / columns)
                    .max(100.0);
                egui::ScrollArea::horizontal()
                    .id_salt(("help_table_scroll", index))
                    .show(ui, |ui| {
                        egui::Grid::new(("help_table", index))
                            .striped(true)
                            .show(ui, |ui| {
                                for (row_index, row) in rows.iter().enumerate() {
                                    for cell in row {
                                        ui.vertical(|ui| {
                                            ui.set_width(width);
                                            spans(ui, cell, row_index == 0, &mut action);
                                        });
                                    }
                                    ui.end_row();
                                }
                            });
                    });
                ui.add_space(6.0);
            }
            Block::Rule => {
                ui.separator();
            }
        }
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_keeps_table_links_and_ignores_headings_inside_code() {
        let blocks = parse(
            "## Feature: `screen`\n\n[Guide](#sources) and **bold**.\n\n| Method | Example |\n|---|---|\n| `osc` | [Rhai](examples/extensions/blur.hydra) |\n\n```js\n## Not a heading\nosc().out()\n```\n",
        );
        assert!(blocks.iter().any(
            |block| matches!(block, Block::Heading { anchor, .. } if anchor == "feature-screen")
        ));
        assert!(blocks.iter().any(|block| matches!(block, Block::Table(rows) if rows.len() == 2 && rows[1][1][0].link.as_deref() == Some("examples/extensions/blur.hydra"))));
        assert_eq!(
            blocks
                .iter()
                .filter(|block| matches!(block, Block::Heading { .. }))
                .count(),
            1
        );
        assert!(blocks.iter().any(|block| matches!(block, Block::Code { language, text } if language == "js" && text.contains("## Not a heading"))));
    }
}
