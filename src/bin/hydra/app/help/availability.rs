use super::egui;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Languages {
    Both,
    Rhai,
    Javascript,
}

#[derive(Debug)]
pub(super) struct Availability {
    languages: Languages,
    desktop_only: bool,
    features: Vec<&'static str>,
    note: Option<&'static str>,
}

pub(super) fn feature_enabled(feature: &str) -> bool {
    [
        ("javascript", cfg!(feature = "javascript")),
        ("webcam", cfg!(feature = "webcam")),
        ("screen", cfg!(feature = "screen")),
        ("audio", cfg!(feature = "audio")),
        ("fft", cfg!(feature = "fft")),
        ("image_url", cfg!(feature = "image_url")),
        ("midi", cfg!(feature = "midi")),
        ("osc", cfg!(feature = "osc")),
        ("video", cfg!(feature = "video")),
        ("stream", cfg!(feature = "stream")),
        ("nsm", cfg!(feature = "nsm")),
    ]
    .into_iter()
    .any(|(name, enabled)| name == feature && enabled)
}

impl Availability {
    pub(super) fn for_entry(title: &str, category: &str) -> Self {
        let name = title.split('(').next().unwrap_or(title);
        let mut result = Self {
            languages: Languages::Both,
            desktop_only: category == "Standalone application",
            features: Vec::new(),
            note: None,
        };
        if title == "JavaScript scripting"
            || title == "Native feature parity"
            || title == "Native device controls"
            || matches!(
                category,
                "EXTENSION / Source initialization" | "EXTENSION / Shader and text helpers"
            )
        {
            result.languages = Languages::Javascript;
            result.desktop_only = true;
        } else if matches!(title, "Reactive values" | "Math functions")
            || (category == "EXTENSION / Feature: `midi`" && !name.starts_with("midi."))
            || matches!(name, "midi.channel" | "midi.input")
            || title.starts_with("midi.start({")
        {
            result.languages = Languages::Rhai;
        }
        let feature_guide = std::iter::once(title)
            .chain(category.rsplit(" / ").take(1))
            .find_map(|topic| {
                topic
                    .strip_prefix("Feature: `")
                    .and_then(|topic| topic.strip_suffix('`'))
            });
        let feature = match name {
            "initCam" => Some("webcam"),
            "initScreen" => Some("screen"),
            "initImage" | "initGif" => Some("image_url"),
            "initVideo" => Some("video"),
            "initStream" | "broadcastStream" | "stopBroadcast" => Some("stream"),
            "Audio onset and beat reactivity" => Some("audio"),
            "NSM sessions" => Some("nsm"),
            _ if name.starts_with("a.") => Some("fft"),
            _ if name.starts_with("midi.") || name == "note" || name == "cc" => Some("midi"),
            _ if name.starts_with("_osc.") || name.starts_with("osc.") || name == "sendRegion" => {
                Some("osc")
            }
            _ => None,
        }
        .or(match feature_guide {
            Some("webcam") => Some("webcam"),
            Some("screen") => Some("screen"),
            Some("audio") => Some("audio"),
            Some("image_url") => Some("image_url"),
            Some("midi") => Some("midi"),
            Some("osc") => Some("osc"),
            Some("video") => Some("video"),
            Some("stream") => Some("stream"),
            _ => None,
        });
        if let Some(feature) = feature {
            result.features.push(feature);
            if matches!(
                feature,
                "webcam" | "screen" | "image_url" | "video" | "stream" | "osc"
            ) {
                result.desktop_only = true;
            }
            if matches!(feature, "video" | "stream") {
                result.note = Some("FFmpeg must be installed.");
            } else if feature == "audio" {
                result.note = Some("The plugin uses host audio instead of desktop capture.");
            } else if feature == "midi" {
                result.note =
                    Some("The plugin receives MIDI from its host, without a desktop monitor.");
            }
        }
        if matches!(
            title,
            "Screenshots" | "Performance workspace" | "Keyboard shortcuts"
        ) || name == "screencap"
            || name == "region"
            || matches!(
                name,
                "midi.start" | "midi.pause" | "midi.show" | "midi.hide" | "a.show" | "a.hide"
            )
        {
            result.desktop_only = true;
        }
        if title == "Native rendering extensions" {
            result.note = Some("Region controls and region OSC output require the standalone app.");
        }
        result
    }

    pub(super) fn show(&self, ui: &mut egui::Ui, javascript: bool) {
        ui.horizontal_wrapped(|ui| {
            let languages = match self.languages {
                Languages::Both => "Rhai + JavaScript",
                Languages::Rhai => "Rhai",
                Languages::Javascript => "JavaScript",
            };
            ui.small(languages);
            ui.small(if self.desktop_only {
                "Standalone only"
            } else {
                "Standalone + plugin (Rhai)"
            });
            let mode_supported = !matches!(
                (self.languages, javascript),
                (Languages::Rhai, true) | (Languages::Javascript, false)
            );
            if !mode_supported {
                ui.colored_label(egui::Color32::YELLOW, "Different scripting mode");
            }
            for feature in self
                .features
                .iter()
                .copied()
                .chain((self.languages != Languages::Rhai).then_some("javascript"))
            {
                let enabled = feature_enabled(feature);
                let label = format!(
                    "{feature}: {}",
                    if enabled { "enabled" } else { "not built" }
                );
                ui.colored_label(
                    if enabled {
                        ui.visuals().text_color()
                    } else {
                        egui::Color32::YELLOW
                    },
                    label,
                );
            }
        });
        if let Some(note) = self.note {
            ui.small(note);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badges_distinguish_core_sources_optional_devices_and_interpreters() {
        let core = Availability::for_entry("osc", "LANGUAGE / Sources");
        assert!(core.features.is_empty());
        assert!(!core.desktop_only);
        let screen =
            Availability::for_entry("initScreen(index=0)", "EXTENSION / Source initialization");
        assert_eq!(screen.features, ["screen"]);
        assert!(screen.desktop_only);
        let video = Availability::for_entry("Feature: `video`", "EXTENSION");
        assert_eq!(video.features, ["video"]);
        assert!(video.note.unwrap().contains("FFmpeg"));
        let js = Availability::for_entry("JavaScript scripting", "LANGUAGE");
        assert_eq!(js.languages, Languages::Javascript);
        assert!(js.desktop_only);
        let camera =
            Availability::for_entry("initCam(index=0)", "EXTENSION / Source initialization");
        assert_eq!(camera.languages, Languages::Javascript);
        let aftertouch = Availability::for_entry("aft()", "EXTENSION / Feature: `midi`");
        assert_eq!(aftertouch.features, ["midi"]);
        assert_eq!(aftertouch.languages, Languages::Rhai);
    }
}
