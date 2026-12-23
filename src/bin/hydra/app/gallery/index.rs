use std::borrow::Cow;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use super::Entry;

pub(super) const MEMORY_BUDGET: usize = 32 * 1024 * 1024;
const DISK_BUDGET: usize = 256 * 1024 * 1024;

pub(super) struct Spool {
    file: Option<File>,
    pub(super) path: PathBuf,
}

impl Spool {
    fn new() -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "hydra-gallery-index-{}-{}-{}.tmp",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|error| error.to_string())?
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| format!("Cannot create gallery index: {error}"))?;
        Ok(Self {
            file: Some(file),
            path,
        })
    }
}

impl Drop for Spool {
    fn drop(&mut self) {
        self.file = None;
        let _ = std::fs::remove_file(&self.path);
    }
}

pub(super) enum SearchText {
    Memory(Box<str>),
    Disk {
        spool: Arc<Mutex<Spool>>,
        offset: u64,
        length: usize,
    },
    File,
}

impl SearchText {
    pub fn asynchronous(&self) -> bool {
        !matches!(self, Self::Memory(_))
    }

    pub fn read<'a>(&'a self, entry: &Entry) -> Result<Cow<'a, str>, String> {
        match self {
            Self::Memory(text) => Ok(Cow::Borrowed(text)),
            Self::Disk {
                spool,
                offset,
                length,
            } => {
                let mut bytes = vec![0; *length];
                let mut spool = spool.lock().unwrap();
                let file = spool.file.as_mut().unwrap();
                file.seek(SeekFrom::Start(*offset))
                    .and_then(|_| file.read_exact(&mut bytes))
                    .map_err(|error| format!("Cannot read gallery index: {error}"))?;
                String::from_utf8(bytes)
                    .map(Cow::Owned)
                    .map_err(|error| error.to_string())
            }
            Self::File => Ok(Cow::Owned(
                super::search_text(
                    &entry.name,
                    &entry.read_code(),
                    super::metadata(&entry.path),
                )
                .0,
            )),
        }
    }
}

pub(super) struct IndexBuilder {
    memory: usize,
    disk: usize,
    memory_limit: usize,
    disk_limit: usize,
    spool: Option<Arc<Mutex<Spool>>>,
}

impl Default for IndexBuilder {
    fn default() -> Self {
        Self::new(MEMORY_BUDGET, DISK_BUDGET)
    }
}

impl IndexBuilder {
    pub fn new(memory_limit: usize, disk_limit: usize) -> Self {
        Self {
            memory: 0,
            disk: 0,
            memory_limit,
            disk_limit,
            spool: None,
        }
    }

    pub fn add(&mut self, text: String) -> SearchText {
        if text.len() <= self.memory_limit.saturating_sub(self.memory) {
            self.memory += text.len();
            return SearchText::Memory(text.into_boxed_str());
        }
        if text.len() > self.disk_limit.saturating_sub(self.disk) {
            return SearchText::File;
        }
        if self.spool.is_none() {
            match Spool::new() {
                Ok(spool) => self.spool = Some(Arc::new(Mutex::new(spool))),
                Err(error) => {
                    log::warn!("{error}; gallery search will read source files");
                    self.disk_limit = 0;
                    return SearchText::File;
                }
            }
        }
        let spool = self.spool.as_ref().unwrap().clone();
        let mut guard = spool.lock().unwrap();
        let file = guard.file.as_mut().unwrap();
        let offset = file
            .seek(SeekFrom::End(0))
            .and_then(|offset| file.write_all(text.as_bytes()).map(|()| offset));
        drop(guard);
        let offset = match offset {
            Ok(offset) => offset,
            Err(error) => {
                log::warn!("Cannot write gallery index: {error}; search will read source files");
                self.disk_limit = 0;
                return SearchText::File;
            }
        };
        self.disk += text.len();
        SearchText::Disk {
            spool,
            offset,
            length: text.len(),
        }
    }
}

struct Request {
    id: u64,
    query: String,
    candidates: Vec<usize>,
}

type SearchResult = (u64, Result<Vec<usize>, String>);

#[derive(Default)]
struct State {
    pending: Option<Request>,
    result: Option<SearchResult>,
    stopped: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    generation: AtomicU64,
}

pub(super) struct SearchWorker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl SearchWorker {
    pub fn new(entries: Arc<Vec<Entry>>) -> Result<Self, String> {
        let shared = Arc::new(Shared::default());
        let worker = shared.clone();
        let thread = std::thread::Builder::new()
            .name("hydra-gallery-search".into())
            .spawn(move || {
                loop {
                    let mut state = worker.state.lock().unwrap();
                    while state.pending.is_none() && !state.stopped {
                        state = worker.wake.wait(state).unwrap();
                    }
                    if state.stopped {
                        break;
                    }
                    let request = state.pending.take().unwrap();
                    drop(state);
                    let mut matches = Vec::new();
                    let mut error = None;
                    for index in request.candidates {
                        if worker.generation.load(Ordering::Acquire) != request.id {
                            break;
                        }
                        match entries[index].matches(&request.query) {
                            Ok(true) => matches.push(index),
                            Ok(false) => {}
                            Err(failure) => {
                                error = Some(failure);
                                break;
                            }
                        }
                    }
                    let mut state = worker.state.lock().unwrap();
                    if !state.stopped && worker.generation.load(Ordering::Acquire) == request.id {
                        state.result = Some((request.id, error.map_or(Ok(matches), Err)));
                    }
                }
            })
            .map_err(|error| format!("Cannot start gallery search: {error}"))?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    pub fn submit(&self, query: String, candidates: Vec<usize>) -> u64 {
        let mut state = self.shared.state.lock().unwrap();
        let id = self.shared.generation.fetch_add(1, Ordering::AcqRel) + 1;
        state.pending = Some(Request {
            id,
            query,
            candidates,
        });
        state.result = None;
        self.shared.wake.notify_one();
        id
    }

    pub fn cancel(&self) {
        let mut state = self.shared.state.lock().unwrap();
        self.shared.generation.fetch_add(1, Ordering::AcqRel);
        state.pending = None;
        state.result = None;
    }

    pub fn poll(&self) -> Option<SearchResult> {
        self.shared.state.lock().unwrap().result.take()
    }
}

impl Drop for SearchWorker {
    fn drop(&mut self) {
        let mut state = self.shared.state.lock().unwrap();
        state.stopped = true;
        self.shared.generation.fetch_add(1, Ordering::AcqRel);
        self.shared.wake.notify_one();
        drop(state);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_memory_and_disk_budgets_apply_across_entries() {
        let mut index = IndexBuilder::new(5, 6);
        assert!(matches!(index.add("123".into()), SearchText::Memory(_)));
        assert!(matches!(index.add("45".into()), SearchText::Memory(_)));
        assert!(matches!(index.add("6789".into()), SearchText::Disk { .. }));
        assert!(matches!(index.add("ab".into()), SearchText::Disk { .. }));
        assert!(matches!(index.add("c".into()), SearchText::File));
    }
}
