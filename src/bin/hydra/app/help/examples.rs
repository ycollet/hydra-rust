use std::path::PathBuf;

use super::super::{gallery, resources};

pub(in crate::app) struct Example {
    pub script: gallery::LoadedScript,
    pub filename: PathBuf,
    pub library_root: Option<PathBuf>,
}

pub(super) fn load(link: &str, roots: &[PathBuf]) -> Result<Example, String> {
    let filename = resources::example_path(link, roots)?;
    let script = gallery::load_script(&filename, false)?;
    if script.javascript && !cfg!(feature = "javascript") {
        return Err("This example requires a build with --features javascript.".into());
    }
    let library_root = if script.javascript {
        roots
            .iter()
            .filter_map(|root| root.canonicalize().ok())
            .find(|root| filename.starts_with(root.join("javascript")))
            .map(|root| root.join("javascript"))
    } else {
        None
    };
    Ok(Example {
        script,
        filename,
        library_root,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_loading_reads_code_without_evaluating_it() {
        let roots = vec![PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples")];
        let example = load("examples/extensions/blur.hydra", &roots).unwrap();
        assert!(example.script.code.contains("blur"));
        assert!(!example.script.javascript);
        assert!(!example.script.module);
        assert!(example.library_root.is_none());
        let module = load("examples/javascript/module.mjs", &roots);
        if cfg!(feature = "javascript") {
            let module = module.unwrap();
            assert!(module.script.javascript && module.script.module);
            assert!(
                module
                    .library_root
                    .unwrap()
                    .join("libraries/pulse.mjs")
                    .is_file()
            );
        } else {
            assert!(module.err().unwrap().contains("--features javascript"));
        }
    }
}
