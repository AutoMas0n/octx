//! The discovery memory, and the day's cached generation.
//!
//! Two small documents live here, both under the octx data directory.
//!
//! The *memory* (`discovery-state.json`) records what a run actually delivered
//! to a listener and hands those tracks back as exclusion keys for later runs, so
//! one delivery does not simply repeat in the next. It is written only when a
//! playlist landed.
//!
//! The *day cache* (`discovery-day.json`) holds the entries one generation
//! produced, keyed by the listener and the run's UTC date. The recommendation
//! service is metered per address per day and its output is stochastic, so a
//! second run on the same day must reuse the first one's generation rather than
//! spend a second one on a different set of tracks.
//!
//! Both are deliberately outside the release-owned `storage/` mirror, which
//! `octx sync` replaces wholesale. Every read is best-effort: a missing or
//! malformed document reads as absent and the next save replaces it, so a
//! corrupt state file never fails a run.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::discover;
use crate::document::Entry;

/// The file name the memory is written under.
pub const FILE: &str = "discovery-state.json";

/// The file name the day's generation is cached under.
pub const DAY_FILE: &str = "discovery-day.json";

/// The document version this build writes.
pub const VERSION: u32 = 1;

/// How many recent deliveries one listener's memory keeps.
///
/// The window is what makes a run rotate rather than remember forever: once a
/// listener has received this many tracks, the oldest drop out and may be
/// recommended again.
pub const WINDOW: usize = 200;

/// The discovery memory for one state directory.
///
/// Reading and writing are both lazy: opening the memory touches no disk, the
/// document is read on first use, and a save is a separate call so a run that
/// never delivers writes nothing. Interior mutability keeps the type usable
/// behind a shared reference, matching the run's read-mostly context.
pub struct Memory {
    path: PathBuf,
    doc: RefCell<Document>,
    loaded: Cell<bool>,
}

impl Memory {
    /// Point the memory at `path` without reading it.
    #[must_use]
    pub fn open(path: PathBuf) -> Self {
        Self {
            path,
            doc: RefCell::new(Document::empty()),
            loaded: Cell::new(false),
        }
    }

    /// The exclusion keys recently delivered to `listener`.
    ///
    /// The keys match `discover`'s exclusion key exactly, so the source and the
    /// memory agree on what a repeat is.
    #[must_use]
    pub fn recent_keys(&self, listener: &str) -> HashSet<String> {
        self.load();
        self.doc
            .borrow()
            .listeners
            .get(listener)
            .map(|served| {
                served
                    .iter()
                    .map(|entry| discover::exclusion_key(&entry.artist, &entry.title))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Remember that `entries` were delivered to `listener`.
    ///
    /// The listener's memory keeps at most [`WINDOW`] of the most recent
    /// deliveries; the oldest are dropped once it grows past that.
    pub fn record(&self, listener: &str, entries: &[Entry]) {
        self.load();
        let mut doc = self.doc.borrow_mut();
        let served = doc.listeners.entry(listener.to_string()).or_default();
        let now = now_unix();
        for entry in entries {
            served.push(Served {
                artist: entry.artist_credit.clone(),
                title: entry.title.clone(),
                served_at: now,
            });
        }
        if served.len() > WINDOW {
            let excess = served.len() - WINDOW;
            served.drain(0..excess);
        }
    }

    /// Write the memory, creating its directory when it is absent.
    ///
    /// The document is written to a sibling temporary file and renamed into
    /// place, so a crash mid-write cannot leave a half-written document behind.
    pub fn save(&self) -> Result<()> {
        self.load();
        // Stamp the current version, so a document written by an older build is
        // upgraded when it is next saved.
        self.doc.borrow_mut().version = VERSION;
        write_document(&self.path, &*self.doc.borrow())
    }

    /// Read the document once. A missing or malformed file reads as empty, so a
    /// corrupt memory never fails a run and the next save replaces it.
    fn load(&self) {
        if self.loaded.replace(true) {
            return;
        }
        let Ok(bytes) = std::fs::read(&self.path) else {
            return;
        };
        if let Ok(doc) = serde_json::from_slice::<Document>(&bytes) {
            *self.doc.borrow_mut() = doc;
        }
    }
}

/// The day's generation, as cached on disk.
///
/// One document holds one generation per listener: the UTC date each belongs
/// to, and the entries themselves. Keying by listener matters when several
/// accounts share one machine — a single slot would let one listener's run
/// overwrite another's, and the first listener's rerun that day would spend a
/// second generation. Within a listener the date is not a key: a generation for
/// yesterday is a miss, because only the current day's is worth keeping.
pub struct Day {
    path: PathBuf,
    doc: RefCell<Cached>,
    loaded: Cell<bool>,
}

impl Day {
    /// Point the cache at `path` without reading it.
    #[must_use]
    pub fn open(path: PathBuf) -> Self {
        Self {
            path,
            doc: RefCell::new(Cached::empty()),
            loaded: Cell::new(false),
        }
    }

    /// The entries cached for `listener` on `date`, when both agree.
    ///
    /// Anything else is a miss: today's generation for another listener,
    /// yesterday's, or a document that does not parse. A miss is not an error —
    /// the caller generates rather than fails.
    #[must_use]
    pub fn get(&self, listener: &str, date: &str) -> Option<Vec<Entry>> {
        self.load();
        let doc = self.doc.borrow();
        let generation = doc.listeners.get(listener)?;
        if generation.date.as_deref() != Some(date) {
            return None;
        }
        Some(generation.entries.clone())
    }

    /// Remember the entries one generation produced for `listener` on `date`.
    ///
    /// Writing replaces that listener's cached generation and no other's, so a
    /// machine running several accounts keeps each day's generation for each.
    /// Generations belonging to any other date are dropped on the way out: they
    /// can no longer be reused, so keeping them would only grow the file.
    pub fn put(&self, listener: &str, date: &str, entries: &[Entry]) -> Result<()> {
        self.load();
        {
            let mut doc = self.doc.borrow_mut();
            doc.version = VERSION;
            doc.listeners
                .retain(|_, generation| generation.date.as_deref() == Some(date));
            doc.listeners.insert(
                listener.to_string(),
                Generation {
                    date: Some(date.to_string()),
                    entries: entries.to_vec(),
                },
            );
        }
        write_document(&self.path, &*self.doc.borrow())
    }

    /// Read the document once. A missing or malformed file reads as absent.
    fn load(&self) {
        if self.loaded.replace(true) {
            return;
        }
        let Ok(bytes) = std::fs::read(&self.path) else {
            return;
        };
        if let Ok(doc) = serde_json::from_slice::<Cached>(&bytes) {
            *self.doc.borrow_mut() = doc;
        }
    }
}

/// The document the day cache is written as.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Cached {
    /// Shape version.
    #[serde(default)]
    version: u32,
    /// Each listener's newest generation, keyed by listener.
    #[serde(default)]
    listeners: BTreeMap<String, Generation>,
}

/// One listener's generation: what was produced and the day it belongs to.
#[derive(Debug, Serialize, Deserialize)]
struct Generation {
    /// The UTC date the generation belongs to, as `YYYY-MM-DD`.
    #[serde(default)]
    date: Option<String>,
    /// The entries, in the order the sink should write them.
    #[serde(default)]
    entries: Vec<Entry>,
}

impl Cached {
    fn empty() -> Self {
        Self {
            version: VERSION,
            listeners: BTreeMap::new(),
        }
    }
}

/// The document the memory is written as.
#[derive(Debug, Serialize, Deserialize)]
struct Document {
    /// Shape version.
    version: u32,
    /// Delivered tracks per listener, oldest first.
    #[serde(default)]
    listeners: BTreeMap<String, Vec<Served>>,
}

impl Document {
    fn empty() -> Self {
        Self {
            version: VERSION,
            listeners: BTreeMap::new(),
        }
    }
}

/// One track a run delivered, and when.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Served {
    /// Artist credit, as delivered.
    artist: String,
    /// Track title, as delivered.
    title: String,
    /// When it was delivered, as a UNIX timestamp.
    served_at: i64,
}

/// Write a document atomically, creating its directory when it is absent.
///
/// The bytes go to a sibling temporary file and are renamed into place, so a
/// crash mid-write cannot leave a half-written document behind.
fn write_document<T: Serialize>(path: &std::path::Path, doc: &T) -> Result<()> {
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("could not create {}", dir.display()))?;
    }
    let bytes = serde_json::to_vec_pretty(doc).context("could not serialize the state document")?;
    let tmp = temp_path(path);
    std::fs::write(&tmp, &bytes).with_context(|| format!("could not write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("could not replace {}", path.display()))?;
    Ok(())
}

/// A sibling temporary path for the atomic write.
fn temp_path(path: &std::path::Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "discovery-state".to_string());
    path.with_file_name(format!("{name}.tmp.{}", std::process::id()))
}

/// The current time as a UNIX timestamp, or `0` when the clock is before 1970.
fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(artist: &str, title: &str) -> Entry {
        Entry {
            recording_mbid: None,
            title: title.to_string(),
            artist_credit: artist.to_string(),
            album: None,
            isrc: None,
            duration_ms: None,
            score: None,
            latest_listened_at: None,
        }
    }

    #[test]
    fn a_missing_document_reads_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let memory = Memory::open(dir.path().join(FILE));
        assert!(memory.recent_keys("nobody").is_empty());
    }

    #[test]
    fn memory_is_keyed_per_listener() {
        let dir = tempfile::tempdir().unwrap();
        let memory = Memory::open(dir.path().join(FILE));
        memory.record("alice", &[entry("A", "a1")]);

        assert!(
            memory
                .recent_keys("alice")
                .contains(&discover::exclusion_key("A", "a1"))
        );
        assert!(memory.recent_keys("bob").is_empty());
    }

    #[test]
    fn the_window_evicts_the_oldest_deliveries() {
        let dir = tempfile::tempdir().unwrap();
        let memory = Memory::open(dir.path().join(FILE));
        // One past the window, so exactly the first must drop.
        let entries: Vec<Entry> = (0..=WINDOW)
            .map(|index| entry("A", &format!("t{index}")))
            .collect();
        memory.record("alice", &entries);

        let keys = memory.recent_keys("alice");
        assert_eq!(keys.len(), WINDOW);
        assert!(!keys.contains(&discover::exclusion_key("A", "t0")));
        assert!(keys.contains(&discover::exclusion_key("A", &format!("t{WINDOW}"))));
    }

    #[test]
    fn a_malformed_document_reads_as_empty_and_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        std::fs::write(&path, b"{ this is not json").unwrap();

        let memory = Memory::open(path.clone());
        assert!(memory.recent_keys("alice").is_empty());

        memory.record("alice", &[entry("A", "a1")]);
        memory.save().unwrap();

        // The next reader sees a valid document carrying the version.
        let bytes = std::fs::read(&path).unwrap();
        let doc: Document = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(doc.version, VERSION);
        assert!(doc.listeners.contains_key("alice"));
    }

    #[test]
    fn a_saved_document_carries_its_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let memory = Memory::open(path.clone());
        memory.record("alice", &[entry("A", "a1")]);
        memory.save().unwrap();

        let bytes = std::fs::read(&path).unwrap();
        let doc: Document = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(doc.version, VERSION);
    }

    #[test]
    fn saving_creates_a_missing_directory() {
        let dir = tempfile::tempdir().unwrap();
        // A path whose parent does not exist yet.
        let path = dir.path().join("nested").join("deeper").join(FILE);
        let memory = Memory::open(path.clone());
        memory.record("alice", &[entry("A", "a1")]);
        memory.save().unwrap();
        assert!(path.exists(), "the document should have been written");
    }

    #[test]
    fn a_round_trip_survives_a_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        {
            let memory = Memory::open(path.clone());
            memory.record("alice", &[entry("A", "a1"), entry("B", "b1")]);
            memory.save().unwrap();
        }
        let reopened = Memory::open(path);
        let keys = reopened.recent_keys("alice");
        assert!(keys.contains(&discover::exclusion_key("A", "a1")));
        assert!(keys.contains(&discover::exclusion_key("B", "b1")));
    }

    #[test]
    fn a_missing_day_reads_as_no_generation() {
        let dir = tempfile::tempdir().unwrap();
        let day = Day::open(dir.path().join(DAY_FILE));
        assert!(day.get("alice", "2026-12-01").is_none());
    }

    #[test]
    fn a_cached_generation_is_handed_back_for_its_own_listener_and_date() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DAY_FILE);
        let day = Day::open(path.clone());
        day.put("alice", "2026-12-01", &[entry("A", "a1")]).unwrap();

        let reopened = Day::open(path);
        let entries = reopened
            .get("alice", "2026-12-01")
            .expect("the day's generation");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title, "a1");
    }

    #[test]
    fn another_listener_or_date_is_a_miss() {
        let dir = tempfile::tempdir().unwrap();
        let day = Day::open(dir.path().join(DAY_FILE));
        day.put("alice", "2026-12-01", &[entry("A", "a1")]).unwrap();

        assert!(day.get("bob", "2026-12-01").is_none());
        assert!(day.get("alice", "2026-12-02").is_none());
    }

    #[test]
    fn one_listeners_generation_does_not_overwrite_anothers() {
        // Two accounts share one machine, so each keeps its own slot: without
        // that, sam's run would evict jesse's and jesse's rerun that day would
        // spend a second generation.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DAY_FILE);
        let day = Day::open(path.clone());
        day.put("alice", "2026-12-01", &[entry("A", "a1")]).unwrap();
        day.put("bob", "2026-12-01", &[entry("B", "b1")]).unwrap();

        let reopened = Day::open(path);
        assert_eq!(reopened.get("alice", "2026-12-01").unwrap()[0].title, "a1");
        assert_eq!(reopened.get("bob", "2026-12-01").unwrap()[0].title, "b1");
    }

    #[test]
    fn a_new_day_drops_every_listeners_stale_generation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DAY_FILE);
        let day = Day::open(path.clone());
        day.put("alice", "2026-12-01", &[entry("A", "a1")]).unwrap();
        day.put("bob", "2026-12-01", &[entry("B", "b1")]).unwrap();
        // Alice generates on the new day; Bob's yesterday slot is no longer
        // reusable, so it goes rather than lingering in the file.
        day.put("alice", "2026-12-02", &[entry("C", "c1")]).unwrap();

        let reopened = Day::open(path);
        assert!(reopened.get("alice", "2026-12-02").is_some());
        assert!(reopened.get("bob", "2026-12-01").is_none());
    }

    #[test]
    fn a_malformed_day_reads_as_a_miss_without_failing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DAY_FILE);
        std::fs::write(&path, b"{ not json").unwrap();

        let day = Day::open(path.clone());
        assert!(day.get("alice", "2026-12-01").is_none());

        // The next write replaces it, and the reader after that sees it.
        day.put("alice", "2026-12-01", &[entry("A", "a1")]).unwrap();
        assert!(Day::open(path).get("alice", "2026-12-01").is_some());
    }

    #[test]
    fn a_new_generation_replaces_the_cached_one() {
        let dir = tempfile::tempdir().unwrap();
        let day = Day::open(dir.path().join(DAY_FILE));
        day.put("alice", "2026-12-01", &[entry("A", "a1")]).unwrap();
        day.put("alice", "2026-12-02", &[entry("B", "b1")]).unwrap();

        assert!(day.get("alice", "2026-12-01").is_none());
        let entries = day.get("alice", "2026-12-02").expect("the new day");
        assert_eq!(entries[0].title, "b1");
    }
}
