use std::path::{Component, Path, PathBuf};

pub(super) fn example_roots(executable: Option<&Path>, platform: &str) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(directory) = executable.and_then(Path::parent) {
        candidates.push(directory.join("examples"));
        if let Some(parent) = directory.parent() {
            match platform {
                "macos" => candidates.push(parent.join("Resources/examples")),
                "linux" => candidates.push(parent.join("share/hydra-rust/examples")),
                _ => {}
            }
        }
    }
    if platform == "linux" {
        candidates.push("/usr/local/share/hydra-rust/examples".into());
        candidates.push("/usr/share/hydra-rust/examples".into());
    }
    candidates.push("examples".into());
    candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("examples"));
    candidates
}

pub(super) fn example_path(link: &str, roots: &[PathBuf]) -> Result<PathBuf, String> {
    let relative = Path::new(link)
        .strip_prefix("examples")
        .map_err(|_| "Example links must start with examples/".to_owned())?;
    if relative.as_os_str().is_empty()
        || !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        || !matches!(
            relative.extension().and_then(|part| part.to_str()),
            Some("hydra" | "js" | "mjs")
        )
    {
        return Err(format!("Unsupported example link: {link}"));
    }
    for root in roots {
        let candidate = root.join(relative);
        match candidate.try_exists() {
            Ok(false) => continue,
            Err(error) => return Err(format!("Cannot inspect {}: {error}", candidate.display())),
            Ok(true) => {}
        }
        let root = root.canonicalize().map_err(|error| error.to_string())?;
        let candidate = candidate
            .canonicalize()
            .map_err(|error| error.to_string())?;
        if !candidate.starts_with(root) {
            return Err(format!("Example is outside its resource directory: {link}"));
        }
        return Ok(candidate);
    }
    Err(format!(
        "Example not found: {link}. Install the bundled examples or run from the source checkout."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_links_resolve_from_installed_roots_without_allowing_parent_paths() {
        let roots = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("examples")];
        assert!(
            example_path("examples/extensions/blur.hydra", &roots)
                .unwrap()
                .is_file()
        );
        for link in [
            "../Cargo.toml",
            "examples/../examples/extensions/blur.hydra",
            "/examples/extensions/blur.hydra",
            "examples/gallery",
            "examples/check_corpus.rs",
        ] {
            assert!(example_path(link, &roots).is_err(), "{link}");
        }
        assert!(
            example_path("examples/missing.hydra", &roots)
                .unwrap_err()
                .contains("not found")
        );
    }
}
