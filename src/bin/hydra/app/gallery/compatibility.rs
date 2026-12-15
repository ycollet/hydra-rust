use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;

use super::super::capabilities::feature_enabled;
use super::egui;

#[derive(Default)]
pub(super) struct Report {
    features: BTreeSet<&'static str>,
    browser: BTreeSet<&'static str>,
}

impl Report {
    pub fn inspect(code: &str, javascript: bool) -> Self {
        static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r#"(?s)//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`|[A-Za-z_$][A-Za-z0-9_$]*|[.({]"#
        ).expect("valid gallery token pattern")
        });
        let tokens: Vec<_> = TOKENS
            .find_iter(code)
            .map(|token| token.as_str())
            .filter(|token| !token.starts_with(['/', '\'', '"', '`']))
            .collect();
        let mut report = Self::default();
        if javascript {
            report.features.insert("javascript");
        }
        for (index, token) in tokens.iter().enumerate() {
            let next = tokens.get(index + 1).copied();
            if next == Some("(") {
                let feature = match *token {
                    "initCam" => Some("webcam"),
                    "initScreen" => Some("screen"),
                    "initImage" | "initGif" => Some("image_url"),
                    "initVideo" => Some("video"),
                    "initStream" | "broadcastStream" | "stopBroadcast" => Some("stream"),
                    "note" | "cc" | "aft" | "_note" | "_cc" | "_noteVelocity" | "_aft" => {
                        Some("midi")
                    }
                    _ => None,
                };
                if let Some(feature) = feature {
                    report.features.insert(feature);
                }
                if matches!(*token, "createCanvas" | "createCapture" | "p5") {
                    report.browser.insert("p5/browser canvas");
                }
            }
            if next == Some(".") {
                match *token {
                    "midi" => {
                        report.features.insert("midi");
                    }
                    "_osc" => {
                        report.features.insert("osc");
                    }
                    "a" => {
                        report.features.insert("fft");
                    }
                    "document" => {
                        report.browser.insert("browser document");
                    }
                    "navigator" if tokens.get(index + 2) == Some(&"mediaDevices") => {
                        report.browser.insert("browser media devices");
                    }
                    _ => {}
                }
            }
        }
        report
    }

    pub fn show(&self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            for feature in &self.features {
                let enabled = feature_enabled(feature);
                ui.colored_label(
                    if enabled {
                        ui.visuals().text_color()
                    } else {
                        egui::Color32::YELLOW
                    },
                    format!(
                        "{feature}: {}",
                        if enabled { "enabled" } else { "not built" }
                    ),
                );
            }
        });
        for browser in &self.browser {
            ui.colored_label(
                egui::Color32::YELLOW,
                format!("Browser API detected: {browser}"),
            );
        }
        ui.small("Requirements are best-effort hints, not a compatibility guarantee.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requirements_ignore_comments_and_strings_and_separate_browser_apis() {
        let report = Report::inspect(
            "// initCam()\n/* initScreen() */\nlet x = 'initVideo()'; s0.initImage('x'); midi.cc(1); document.createElement('canvas');",
            true,
        );
        assert_eq!(
            report.features,
            BTreeSet::from(["image_url", "javascript", "midi"])
        );
        assert_eq!(report.browser, BTreeSet::from(["browser document"]));
        let report = Report::inspect("s0.initScreen(); src(s0).out()", false);
        assert_eq!(report.features, BTreeSet::from(["screen"]));
        assert!(report.browser.is_empty());
    }
}
