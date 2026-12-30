mod app;
mod highlight;
mod perf_index;

use std::path::PathBuf;

use eframe::egui;

/// Parsed CLI flags. `-i/--input` is a named alternative to the historical
/// bare positional argument (`hydra some.hydra`), kept working for
/// backward compatibility - the first unrecognized bare argument is used
/// as `input` if no flag has already set it.
#[derive(Debug, Default, PartialEq, Eq)]
struct CliArgs {
    jack: bool,
    javascript: bool,
    library_root: Option<PathBuf>,
    input: Option<PathBuf>,
    bank_save: Option<PathBuf>,
    bank_load: Option<PathBuf>,
    slot_save: Option<PathBuf>,
    slot_load: Option<PathBuf>,
    mcp_port: Option<String>,
    perf_index: Option<PathBuf>,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> CliArgs {
    let mut out = CliArgs::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--jack" => out.jack = true,
            "--javascript" => out.javascript = true,
            "--perf-index" => {
                out.perf_index = Some(args.next().map(PathBuf::from).unwrap_or_default());
            }
            "--mcp" => out.mcp_port = Some("42857".into()),
            "--mcp-port" => out.mcp_port = Some(args.next().unwrap_or_default()),
            "--library-root" => {
                out.library_root = Some(args.next().map(PathBuf::from).unwrap_or_default());
            }
            "-i" | "--input" => out.input = args.next().map(PathBuf::from),
            "-bs" | "--bank-save" => out.bank_save = args.next().map(PathBuf::from),
            "-bl" | "--bank-load" => out.bank_load = args.next().map(PathBuf::from),
            "-ss" | "--slot-save" => out.slot_save = args.next().map(PathBuf::from),
            "-sl" | "--slot-load" => out.slot_load = args.next().map(PathBuf::from),
            other if out.input.is_none() => out.input = Some(PathBuf::from(other)),
            _ => {}
        }
    }
    out
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger::init();

    let cli = parse_args(std::env::args().skip(1));
    let performance = cli
        .perf_index
        .as_deref()
        .map(perf_index::Config::load)
        .transpose()
        .map_err(std::io::Error::other)?;
    if performance.is_some()
        && (cli.input.is_some()
            || cli.library_root.is_some()
            || cli.bank_load.is_some()
            || cli.bank_save.is_some()
            || cli.slot_load.is_some()
            || cli.slot_save.is_some()
            || cli.mcp_port.is_some()
            || cli.jack)
    {
        return Err(std::io::Error::other(
            "--perf-index uses isolated built-in workloads; do not combine it with file, device, or session controls",
        )
        .into());
    }
    if let Some(port) = &cli.mcp_port {
        if !cfg!(feature = "mcp") {
            return Err(std::io::Error::other("--mcp requires a build with --features mcp").into());
        }
        if port.parse::<u16>().ok().is_none_or(|port| port == 0) {
            return Err(std::io::Error::other("--mcp-port requires a port from 1 to 65535").into());
        }
    }
    if cli
        .library_root
        .as_ref()
        .is_some_and(|path| path.as_os_str().is_empty())
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "--library-root requires a directory argument",
        )
        .into());
    }
    if (cli.javascript || cli.library_root.is_some()) && !cfg!(feature = "javascript") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "--javascript and --library-root require a build with --features javascript",
        )
        .into());
    }
    if cli.jack && !cfg!(all(feature = "jack", target_os = "linux")) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "--jack requires a Linux build with --features jack",
        )
        .into());
    }
    #[cfg(feature = "nsm")]
    let managed = if performance.is_some() {
        None
    } else {
        app::open_nsm()?
    };

    #[cfg(feature = "audio")]
    let audio_manager = if cli.jack {
        #[cfg(feature = "nsm")]
        let client_name = managed.as_ref().map(|session| session.client_id());
        #[cfg(not(feature = "nsm"))]
        let client_name: Option<&str> = None;
        hydra_rust::audio::AudioManager::with_jack(client_name.unwrap_or("hydra"))?
    } else {
        hydra_rust::audio::AudioManager::new()
    };

    let icon = image::load_from_memory_with_format(
        include_bytes!("../../../assets/hydra.png"),
        image::ImageFormat::Png,
    )?
    .into_rgba8();
    let icon = egui::IconData {
        width: icon.width(),
        height: icon.height(),
        rgba: icon.into_raw(),
    };
    let viewport = if let Some(config) = &performance {
        egui::ViewportBuilder::default()
            .with_inner_size(config.size.map(|size| size as f32))
            .with_resizable(false)
    } else {
        egui::ViewportBuilder::default()
            .with_maximized(true)
            .with_min_inner_size([400.0, 300.0])
    };
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: viewport.with_title("Hydra").with_icon(icon),
        ..Default::default()
    };

    eframe::run_native(
        "Hydra",
        options,
        Box::new(move |cc| {
            Ok(Box::new(app::HydraApp::new(
                cc,
                cli,
                performance,
                #[cfg(feature = "audio")]
                audio_manager,
                #[cfg(feature = "nsm")]
                managed,
            )))
        }),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(strs: &[&str]) -> Vec<String> {
        strs.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn no_args_is_all_none() {
        assert_eq!(parse_args(s(&[])), CliArgs::default());
    }

    #[test]
    fn performance_configuration_requires_an_explicit_path() {
        assert_eq!(
            parse_args(s(&["--perf-index", "config.json"])).perf_index,
            Some(PathBuf::from("config.json"))
        );
        assert_eq!(
            parse_args(s(&["--perf-index"])).perf_index,
            Some(PathBuf::new())
        );
    }

    #[test]
    fn jack_flag_does_not_consume_the_script_argument() {
        for args in [
            s(&["--jack", "some.hydra"]),
            s(&["some.hydra", "--jack"]),
            s(&["--jack", "-i", "some.hydra"]),
        ] {
            assert_eq!(
                parse_args(args),
                CliArgs {
                    jack: true,
                    input: Some("some.hydra".into()),
                    ..Default::default()
                }
            );
        }
    }

    #[test]
    fn javascript_options_do_not_consume_the_input_path() {
        let args = parse_args(s(&[
            "--javascript",
            "--library-root",
            "libraries",
            "sketch.js",
        ]));
        assert!(args.javascript);
        assert_eq!(args.library_root, Some("libraries".into()));
        assert_eq!(args.input, Some("sketch.js".into()));
    }

    #[test]
    fn missing_library_root_is_detectable() {
        let args = parse_args(s(&["--library-root"]));
        assert_eq!(args.library_root, Some(PathBuf::new()));
    }

    #[test]
    fn mcp_flags_preserve_script_arguments_and_missing_ports() {
        let args = parse_args(s(&["--mcp", "sketch.js"]));
        assert_eq!(args.mcp_port.as_deref(), Some("42857"));
        assert_eq!(args.input, Some("sketch.js".into()));
        assert_eq!(
            parse_args(s(&["--mcp-port", "43123"])).mcp_port.as_deref(),
            Some("43123")
        );
        assert_eq!(parse_args(s(&["--mcp-port"])).mcp_port.as_deref(), Some(""));
    }

    #[test]
    fn bare_positional_argument_sets_input() {
        assert_eq!(
            parse_args(s(&["some.hydra"])),
            CliArgs {
                input: Some("some.hydra".into()),
                ..Default::default()
            }
        );
    }

    #[test]
    fn named_input_flag_short_and_long() {
        assert_eq!(
            parse_args(s(&["-i", "a.hydra"])).input,
            Some(PathBuf::from("a.hydra"))
        );
        assert_eq!(
            parse_args(s(&["--input", "a.hydra"])).input,
            Some(PathBuf::from("a.hydra"))
        );
    }

    #[test]
    fn bank_save_and_load_flags() {
        let args = parse_args(s(&["-bs", "out.bhr", "-bl", "in.bhr"]));
        assert_eq!(args.bank_save, Some(PathBuf::from("out.bhr")));
        assert_eq!(args.bank_load, Some(PathBuf::from("in.bhr")));
    }

    #[test]
    fn long_bank_flags() {
        let args = parse_args(s(&["--bank-save", "out.bhr", "--bank-load", "in.bhr"]));
        assert_eq!(args.bank_save, Some(PathBuf::from("out.bhr")));
        assert_eq!(args.bank_load, Some(PathBuf::from("in.bhr")));
    }

    #[test]
    fn only_the_first_bare_argument_becomes_input() {
        // a second bare argument (not a recognized flag) is silently
        // ignored rather than overwriting an already-set input.
        let args = parse_args(s(&["first.hydra", "second.hydra"]));
        assert_eq!(args.input, Some(PathBuf::from("first.hydra")));
    }

    #[test]
    fn flags_can_be_combined_with_a_bare_positional_input() {
        let args = parse_args(s(&["-bl", "in.bhr", "some.hydra"]));
        assert_eq!(args.bank_load, Some(PathBuf::from("in.bhr")));
        assert_eq!(args.input, Some(PathBuf::from("some.hydra")));
    }

    #[test]
    fn slot_save_and_load_flags() {
        let args = parse_args(s(&["-ss", "out.shr", "-sl", "in.shr"]));
        assert_eq!(args.slot_save, Some(PathBuf::from("out.shr")));
        assert_eq!(args.slot_load, Some(PathBuf::from("in.shr")));
    }

    #[test]
    fn long_slot_flags() {
        let args = parse_args(s(&["--slot-save", "out.shr", "--slot-load", "in.shr"]));
        assert_eq!(args.slot_save, Some(PathBuf::from("out.shr")));
        assert_eq!(args.slot_load, Some(PathBuf::from("in.shr")));
    }

    #[test]
    fn bank_and_slot_flags_are_independent() {
        let args = parse_args(s(&["-bl", "bank.bhr", "-sl", "slot.shr"]));
        assert_eq!(args.bank_load, Some(PathBuf::from("bank.bhr")));
        assert_eq!(args.slot_load, Some(PathBuf::from("slot.shr")));
    }
}
