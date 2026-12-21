use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use super::model::{Recipe, Settings};

const MAX_ENTRIES: usize = 128;
const MAX_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Entry {
    pub id: u64,
    pub code: String,
    pub javascript: bool,
    pub settings: Settings,
    pub recipe: Recipe,
    pub favorite: bool,
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Archive {
    pub entries: Vec<Entry>,
    #[serde(skip)]
    path: Option<PathBuf>,
    #[serde(skip)]
    loaded: bool,
    #[serde(skip)]
    writable: bool,
    #[serde(skip)]
    pub dirty: bool,
}

impl Archive {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path: Some(path),
            ..Default::default()
        }
    }

    pub fn load(&mut self) -> Result<(), String> {
        if self.loaded {
            return Ok(());
        }
        self.loaded = true;
        let Some(path) = &self.path else {
            self.writable = true;
            return Ok(());
        };
        let metadata = match std::fs::metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.writable = true;
                return Ok(());
            }
            Err(error) => return Err(format!("Cannot inspect generator history: {error}")),
            Ok(metadata) => metadata,
        };
        if !metadata.is_file() || metadata.len() > MAX_BYTES {
            return Err("Generator history must be a regular file smaller than 4 MiB.".into());
        }
        let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
        use std::io::Read;
        let mut text = String::new();
        file.take(MAX_BYTES + 1)
            .read_to_string(&mut text)
            .map_err(|error| error.to_string())?;
        if text.len() as u64 > MAX_BYTES {
            return Err("Generator history exceeds 4 MiB.".into());
        }
        let archive: Self = serde_json::from_str(&text)
            .map_err(|error| format!("Invalid generator history: {error}"))?;
        if archive.entries.len() > MAX_ENTRIES {
            return Err("Generator history exceeds 128 entries.".into());
        }
        let mut ids = std::collections::BTreeSet::new();
        for entry in &archive.entries {
            if !ids.insert(entry.id) || entry.code != entry.recipe.code() {
                return Err("Invalid or duplicate generator history entry.".into());
            }
            let mut generator = super::Generator::default();
            entry.settings.apply(&mut generator)?;
            entry.recipe.validate(&generator)?;
        }
        self.entries = archive.entries;
        self.writable = true;
        Ok(())
    }

    pub fn record(&mut self, mut entry: Entry) -> Result<u64, String> {
        entry.id = self
            .entries
            .iter()
            .map(|entry| entry.id)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or("Generator history identifiers exhausted.")?;
        if self.entries.len() == MAX_ENTRIES {
            let Some(index) = self.entries.iter().rposition(|entry| !entry.favorite) else {
                return Err("History contains 128 favorites. Unfavorite one before generating another saved result.".into());
            };
            self.entries.remove(index);
        }
        let id = entry.id;
        self.entries.insert(0, entry);
        self.dirty = true;
        Ok(id)
    }

    pub fn save(&mut self) -> Result<(), String> {
        self.dirty = false;
        if !self.writable {
            return Err(
                "Existing generator history could not be loaded and will not be overwritten."
                    .into(),
            );
        }
        let Some(path) = &self.path else {
            return Ok(());
        };
        let bytes = serde_json::to_vec_pretty(self).map_err(|error| error.to_string())?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("Generator history exceeds 4 MiB.".into());
        }
        use std::io::Write;
        let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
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
                log::warn!("Cannot remove generator history temporary file: {cleanup}");
            }
            return Err(format!(
                "Cannot save generator history to {}: {error}",
                path.display()
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(seed: u64) -> Entry {
        let generator = super::super::Generator {
            seed,
            ..Default::default()
        };
        let recipe = generator.recipe().unwrap();
        Entry {
            id: 0,
            code: recipe.code(),
            javascript: false,
            settings: Settings::capture(&generator),
            recipe,
            favorite: false,
        }
    }

    #[test]
    fn bounded_history_preserves_favorites_and_rejects_an_all_favorite_archive() {
        let mut archive = Archive::default();
        archive.record(entry(1)).unwrap();
        archive.entries[0].favorite = true;
        for seed in 2..200 {
            archive.record(entry(seed)).unwrap();
        }
        assert_eq!(archive.entries.len(), MAX_ENTRIES);
        assert!(
            archive
                .entries
                .iter()
                .any(|entry| entry.id == 1 && entry.favorite)
        );
        archive
            .entries
            .iter_mut()
            .for_each(|entry| entry.favorite = true);
        assert!(archive.record(entry(200)).is_err());
        assert_eq!(archive.entries.len(), MAX_ENTRIES);
    }

    struct FileFixture(PathBuf);
    impl Drop for FileFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn history_round_trips_settings_recipes_and_favorites_and_protects_corrupt_files() {
        let path = std::env::temp_dir().join(format!(
            "hydra-generator-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let fixture = FileFixture(path.clone());
        let mut archive = Archive::new(path.clone());
        archive.load().unwrap();
        archive.record(entry(42)).unwrap();
        archive.entries[0].favorite = true;
        archive.save().unwrap();
        let mut restored = Archive::new(path.clone());
        restored.load().unwrap();
        let saved = &restored.entries[0];
        assert!(saved.favorite);
        let mut generator = super::super::Generator::default();
        saved.settings.apply(&mut generator).unwrap();
        assert_eq!(generator.seed, 42);
        assert_eq!(generator.recipe().unwrap().code(), saved.code);
        std::fs::write(&path, "{broken").unwrap();
        let mut corrupt = Archive::new(path);
        assert!(corrupt.load().is_err());
        corrupt.record(entry(99)).unwrap();
        assert!(corrupt.save().is_err());
        assert_eq!(std::fs::read_to_string(&fixture.0).unwrap(), "{broken");
    }
}
