use std::collections::{HashMap, HashSet};

use super::Entry;

#[derive(Default)]
pub(super) struct Link {
    id: Option<String>,
    parent: Option<String>,
    target: Option<usize>,
    error: Option<String>,
}

impl Link {
    #[cfg(feature = "mcp")]
    pub(super) fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }
    pub fn from_metadata(
        metadata: &Result<Option<serde_json::Map<String, serde_json::Value>>, String>,
    ) -> Self {
        let fields = match metadata {
            Ok(Some(fields)) => fields,
            Ok(None) => return Self::default(),
            Err(error) => {
                return Self {
                    error: Some(error.clone()),
                    ..Self::default()
                };
            }
        };
        let mut link = Self {
            id: fields
                .get("sketch_id")
                .and_then(serde_json::Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned),
            ..Self::default()
        };
        match fields.get("parent") {
            None | Some(serde_json::Value::Null) => {}
            Some(serde_json::Value::String(parent)) => {
                if !parent.trim().is_empty() {
                    link.parent = Some(parent.clone());
                }
            }
            Some(_) => link.error = Some("Parent identifier must be a string or null.".into()),
        }
        link
    }
}

pub(super) fn resolve(entries: &mut [Entry]) {
    let mut ids = HashMap::new();
    for (index, entry) in entries.iter().enumerate() {
        if let Some(id) = &entry.ancestry.id {
            ids.entry(id.as_str()).or_insert(index);
        }
    }
    for (index, entry) in entries.iter().enumerate() {
        if let Some(stem) = entry.path.file_stem().and_then(|stem| stem.to_str()) {
            ids.entry(stem).or_insert(index);
        }
    }
    let targets: Vec<_> = entries
        .iter()
        .map(|entry| {
            entry
                .ancestry
                .parent
                .as_deref()
                .and_then(|parent| ids.get(parent).copied())
        })
        .collect();
    for (entry, target) in entries.iter_mut().zip(targets) {
        entry.ancestry.target = target;
    }
}

pub(in crate::app) struct Ancestor {
    pub id: String,
    pub index: Option<usize>,
}

#[derive(Default)]
pub(in crate::app) struct History {
    pub parents: Vec<Ancestor>,
    pub error: Option<String>,
}

impl History {
    pub fn new(entries: &[Entry], selected: usize) -> Self {
        let mut history = Self::default();
        let mut visited = HashSet::from([selected]);
        let mut current = selected;
        loop {
            let link = &entries[current].ancestry;
            if let Some(error) = &link.error {
                history.error = Some(format!(
                    "History stops at {}: {error}",
                    entries[current].name
                ));
                break;
            }
            let Some(parent) = &link.parent else {
                break;
            };
            if let Some(target) = link.target
                && !visited.insert(target)
            {
                history.error = Some(format!("Parent cycle detected at {parent}."));
                break;
            }
            history.parents.push(Ancestor {
                id: parent.clone(),
                index: link.target,
            });
            let Some(target) = link.target else {
                history.error = Some("History stops at a script missing from this gallery.".into());
                break;
            };
            current = target;
        }
        history
    }
}
