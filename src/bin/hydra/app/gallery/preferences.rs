use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const MAX_RECENT: usize = 64;
const MAX_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Preferences {
    pub favorites: BTreeSet<PathBuf>,
    pub recent: Vec<PathBuf>,
}

impl Preferences {
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(format!("Cannot inspect {}: {error}", path.display())),
            Ok(metadata) if !metadata.is_file() => {
                return Err(format!(
                    "Gallery preferences must be a regular file: {}",
                    path.display()
                ));
            }
            Ok(_) => {}
        }
        let text = super::read_text(path, MAX_BYTES)?;
        let mut preferences: Self = serde_json::from_str(&text).map_err(|error| {
            format!("Invalid gallery preferences in {}: {error}", path.display())
        })?;
        let mut seen = BTreeSet::new();
        preferences.recent.retain(|path| seen.insert(path.clone()));
        preferences.recent.truncate(MAX_RECENT);
        Ok(preferences)
    }

    pub fn record_load(&mut self, path: &Path) {
        self.recent.retain(|entry| entry != path);
        self.recent.insert(0, path.to_path_buf());
        self.recent.truncate(MAX_RECENT);
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        use std::io::Write;
        let bytes = serde_json::to_vec_pretty(self).map_err(|error| error.to_string())?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("Gallery preferences exceed the 2 MiB limit.".into());
        }
        let temporary = path.with_extension(format!("json.{}.tmp", std::process::id()));
        let result = (|| {
            let mut file = std::fs::File::create(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            std::fs::rename(&temporary, path)
        })();
        if let Err(error) = result {
            if let Err(cleanup) = std::fs::remove_file(&temporary)
                && cleanup.kind() != std::io::ErrorKind::NotFound
            {
                log::warn!("Cannot remove {}: {cleanup}", temporary.display());
            }
            return Err(format!(
                "Cannot save gallery preferences to {}: {error}",
                path.display()
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favorites_and_bounded_recents_round_trip_without_modifying_scripts() {
        let fixture = super::super::tests::Fixture::new();
        let path = fixture.0.join("preferences.json");
        let script = fixture.0.join("example.hydra");
        std::fs::write(&script, "osc().out()").unwrap();
        let mut preferences = Preferences::load(&path).unwrap();
        preferences.favorites.insert(script.clone());
        for index in 0..100 {
            preferences.record_load(&fixture.0.join(format!("{index}.hydra")));
        }
        preferences.record_load(&script);
        preferences.record_load(&script);
        preferences.save(&path).unwrap();
        let restored = Preferences::load(&path).unwrap();
        assert!(restored.favorites.contains(&script));
        assert_eq!(restored.recent.len(), MAX_RECENT);
        assert_eq!(restored.recent[0], script);
        assert_eq!(
            restored
                .recent
                .iter()
                .filter(|entry| **entry == script)
                .count(),
            1
        );
        assert_eq!(std::fs::read_to_string(&script).unwrap(), "osc().out()");
        std::fs::write(&path, "{broken").unwrap();
        assert!(Preferences::load(&path).is_err());
        assert!(
            preferences
                .save(&fixture.0.join("missing/preferences.json"))
                .is_err()
        );
    }
}
