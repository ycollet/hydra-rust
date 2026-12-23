use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;

use super::{Entry, egui, preview};

const CAPACITY: usize = 128;
pub(super) type Key = (usize, bool);

#[derive(Default)]
pub(super) struct Thumbnails {
    worker: preview::Preview,
    active: Option<Key>,
    cache: VecDeque<(Key, preview::Outcome)>,
    wanted: Vec<Key>,
}

impl Thumbnails {
    pub fn release_graphics(&mut self) {
        self.clear();
        self.worker.release_graphics();
    }

    pub fn clear(&mut self) {
        self.worker.clear();
        self.active = None;
        self.cache.clear();
        self.wanted.clear();
    }

    pub fn pause(&mut self) {
        self.worker.clear();
        self.active = None;
    }

    pub fn update(&mut self, ctx: &egui::Context, gl: Option<&Arc<glow::Context>>) {
        self.worker.update(ctx, gl);
        if let Some(result) = self.worker.take_result()
            && let Some(key) = self.active.take()
        {
            self.insert(key, result);
        }
    }

    fn insert(&mut self, key: Key, result: preview::Outcome) {
        self.cache.retain(|(cached, _)| *cached != key);
        self.cache.push_back((key, result));
        if self.cache.len() > CAPACITY {
            let oldest = self
                .cache
                .iter()
                .position(|(key, _)| !self.wanted.contains(key))
                .unwrap_or(0);
            self.cache.remove(oldest);
        }
    }

    pub fn get(&mut self, key: Key) -> Option<&preview::Outcome> {
        let index = self.cache.iter().position(|(cached, _)| *cached == key)?;
        let entry = self.cache.remove(index)?;
        self.cache.push_back(entry);
        self.cache.back().map(|(_, result)| result)
    }

    fn wanted(visible: &[Key], selected: Option<Key>) -> Vec<Key> {
        let mut seen = BTreeSet::new();
        selected
            .filter(|key| visible.contains(key))
            .into_iter()
            .chain(visible.iter().copied())
            .filter(|key| seen.insert(*key))
            .take(CAPACITY)
            .collect()
    }

    fn next(&self) -> Option<Key> {
        self.wanted
            .iter()
            .copied()
            .find(|key| !self.cache.iter().any(|(cached, _)| cached == key))
    }

    pub fn schedule(&mut self, visible: &[Key], selected: Option<Key>, entries: &[Entry]) -> bool {
        self.wanted = Self::wanted(visible, selected);
        let next = self.next();
        if self.active.is_some_and(|active| {
            !self.wanted.contains(&active)
                || (next == selected && next.is_some_and(|key| key != active))
        }) {
            self.pause();
        }
        if self.active.is_none()
            && let Some(key @ (index, javascript)) = next
        {
            self.worker
                .select(&entries[index].path, &entries[index].code, javascript);
            self.active = Some(key);
        }
        self.active.is_some()
    }

    pub fn retry(&mut self, key: Key) {
        self.cache.retain(|(cached, _)| *cached != key);
        if self.active == Some(key) {
            self.pause();
        }
    }

    pub fn pending(&self, key: Key) -> bool {
        self.active == Some(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnails_prioritize_visible_selection_and_evict_least_recently_used_results() {
        let mut thumbnails = Thumbnails::default();
        assert_eq!(
            Thumbnails::wanted(&[(1, false), (2, false)], Some((2, false))),
            [(2, false), (1, false)]
        );
        assert_eq!(
            Thumbnails::wanted(&[(1, false)], Some((2, false))),
            [(1, false)]
        );
        assert!(Thumbnails::wanted(&[], Some((2, false))).is_empty());
        for index in 0..CAPACITY {
            thumbnails.insert((index, false), Err(preview::PreviewError::ExternalSource));
        }
        assert!(thumbnails.get((0, false)).is_some());
        thumbnails.insert((CAPACITY, false), Err(preview::PreviewError::Limit));
        assert_eq!(thumbnails.cache.len(), CAPACITY);
        assert!(thumbnails.get((1, false)).is_none());
        assert!(thumbnails.get((0, false)).is_some());
        thumbnails.retry((0, false));
        assert!(thumbnails.get((0, false)).is_none());
        thumbnails.wanted = Thumbnails::wanted(&[(0, true)], None);
        assert_eq!(thumbnails.next(), Some((0, true)));
        thumbnails.clear();
        assert!(thumbnails.cache.is_empty());
    }

    #[test]
    fn oversized_viewports_do_not_regenerate_evicted_visible_previews_forever() {
        let visible: Vec<_> = (0..CAPACITY * 2).map(|index| (index, false)).collect();
        let mut thumbnails = Thumbnails {
            wanted: Thumbnails::wanted(&visible, Some((CAPACITY * 2 - 1, false))),
            ..Default::default()
        };
        assert_eq!(thumbnails.wanted[0], (CAPACITY * 2 - 1, false));
        for key in thumbnails.wanted.clone() {
            thumbnails.insert(key, Err(preview::PreviewError::ExternalSource));
        }
        thumbnails.insert((CAPACITY, false), Err(preview::PreviewError::Limit));
        assert!(thumbnails.next().is_none());
        assert_eq!(thumbnails.cache.len(), CAPACITY);
    }

    #[test]
    fn visible_previews_are_generated_once_and_offscreen_work_is_cancelled() {
        let fixture = super::super::tests::Fixture::new();
        for name in ["one.hydra", "two.hydra"] {
            std::fs::write(fixture.0.join(name), "src(s0).out()").unwrap();
        }
        let entries = super::super::scan(&fixture.0).unwrap();
        let ctx = egui::Context::default();
        let mut thumbnails = Thumbnails::default();
        assert!(thumbnails.schedule(&[(0, false)], Some((1, false)), &entries));
        assert_eq!(thumbnails.active, Some((0, false)));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while thumbnails.active.is_some() {
            thumbnails.update(&ctx, None);
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(matches!(
            thumbnails.get((0, false)),
            Some(Err(preview::PreviewError::Rendering(_)))
        ));
        assert!(!thumbnails.schedule(&[(0, false)], None, &entries));
        assert!(thumbnails.schedule(&[(1, false)], None, &entries));
        assert!(!thumbnails.schedule(&[], None, &entries));
        assert!(thumbnails.active.is_none());
    }
}
