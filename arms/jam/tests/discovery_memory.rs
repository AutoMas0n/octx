//! The discovery memory, driven end to end through the binary.
//!
//! These prove the wiring around `state.rs`: that only a materialized Qobuz
//! delivery is remembered, that a rehearsal or a JSON dump spends nothing, that
//! the next day's run excludes what the last one delivered, and that an emptied
//! playlist refills from the day's cache without a second generation.
//!
//! The day cache sits in front of the memory, so each test that wants a *new*
//! generation moves the cached date back rather than pretending a day passed.

mod support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::json;
use support::discovery::{Catalog, RECOMMENDATIONS, Track, calls};
use support::{Mock, Response, Store, document, jam_with_env};

const DAY_FILE: &str = "discovery-day.json";
const MEMORY_FILE: &str = "discovery-state.json";

/// An account with a ListenBrainz user and a Qobuz token — enough for a
/// discovery delivery to Qobuz, and no Last.fm credential anywhere.
fn account() -> String {
    document(
        r#""jesse": {"listenbrainz": {"user": "automason", "token": "lb-jesse-token"},
                     "qobuz": {"user_auth_token": "qz-jesse-token"}}"#,
        None,
    )
}

/// A catalogue whose seed artist has two candidates, so a small run leaves one
/// for the next run to deliver.
fn catalog() -> Catalog {
    Catalog::with(
        &["Seed One"],
        &[("one", "Seed One")],
        &[
            Track::new("Seed One", "Seed One Track 1"),
            Track::new("Seed One", "Seed One Track 2"),
        ],
    )
}

/// What the fake Qobuz holds: playlist names, and the entries each carries.
#[derive(Default)]
struct State {
    /// `(id, name)`, in creation order.
    playlists: Vec<(String, String)>,
    /// Playlist id -> `(track_id, title)`, in playlist order.
    entries: HashMap<String, Vec<(String, String)>>,
    next_id: u64,
}

/// A handle on the fake Qobuz's state.
type Fake = Arc<Mutex<State>>;

impl State {
    /// The first playlist's entries, whichever source wrote it.
    fn only_playlist(&self) -> Option<&Vec<(String, String)>> {
        let (id, _) = self.playlists.first()?;
        self.entries.get(id)
    }
}

/// A Qobuz that resolves any search to a track id derived from the query, and
/// keeps playlist state so convergence can be observed.
fn qobuz() -> (Mock, Fake) {
    let state: Fake = Arc::new(Mutex::new(State {
        next_id: 1,
        ..State::default()
    }));
    let handler = Arc::clone(&state);

    let mock = Mock::start(move |request| {
        let mut state = handler.lock().expect("state lock");
        match request.route() {
            "/playlist/getUserPlaylists" => {
                let items: Vec<serde_json::Value> = state
                    .playlists
                    .iter()
                    .map(|(id, name)| json!({"id": id, "name": name, "tracks_count": 0}))
                    .collect();
                Response::json(json!({"playlists": {"items": items}}).to_string())
            }
            "/playlist/create" => {
                let id = format!("p{}", state.next_id);
                state.next_id += 1;
                let name = request.query("name").unwrap_or_default();
                state.playlists.push((id.clone(), name));
                state.entries.insert(id.clone(), Vec::new());
                Response::json(json!({"id": id}).to_string())
            }
            "/playlist/get" => {
                let id = request.query("playlist_id").unwrap_or_default();
                let entries = state.entries.get(&id).cloned().unwrap_or_default();
                let items: Vec<serde_json::Value> = entries
                    .iter()
                    .enumerate()
                    .map(|(index, (track_id, _))| {
                        json!({
                            "id": track_id,
                            "playlist_track_id": format!("{id}-e{index}"),
                        })
                    })
                    .collect();
                Response::json(
                    json!({"tracks": {"items": items, "total": entries.len()}}).to_string(),
                )
            }
            "/playlist/addTracks" => {
                let id = request.query("playlist_id").unwrap_or_default();
                let ids = request.query("track_ids").unwrap_or_default();
                if let Some(entries) = state.entries.get_mut(&id) {
                    for track_id in ids.split(',').filter(|id| !id.is_empty()) {
                        // The id encodes the search query, so the title is
                        // recoverable for assertions.
                        let title = track_id.trim_start_matches("t-").to_string();
                        entries.push((track_id.to_string(), title));
                    }
                }
                Response::json("{}")
            }
            "/playlist/deleteTracks" => {
                let playlist = request.query("playlist_id").unwrap_or_default();
                let removed = request.query("playlist_track_ids").unwrap_or_default();
                if let Some(entries) = state.entries.get_mut(&playlist) {
                    let doomed: Vec<String> = removed.split(',').map(str::to_string).collect();
                    let kept: Vec<(String, String)> = entries
                        .iter()
                        .enumerate()
                        .filter(|(index, _)| !doomed.contains(&format!("{playlist}-e{index}")))
                        .map(|(_, entry)| entry.clone())
                        .collect();
                    *entries = kept;
                }
                Response::json("{}")
            }
            "/playlist/delete" => {
                let id = request.query("playlist_id").unwrap_or_default();
                state
                    .playlists
                    .retain(|(playlist_id, _)| *playlist_id != id);
                state.entries.remove(&id);
                Response::json(r#"{"success":true}"#)
            }
            "/track/search" => {
                let query = request.query("query").unwrap_or_default();
                let title = query.split(" Seed One").next().unwrap_or_default();
                Response::json(
                    json!({"tracks": {"items": [{"id": format!("t-{title}")}]}}).to_string(),
                )
            }
            _ => Response::status(404, r#"{"message":"no such route"}"#),
        }
    });

    (mock, state)
}

/// A Qobuz whose track resolution fails, so a delivery cannot complete.
fn qobuz_failing() -> Mock {
    Mock::start(|request| match request.route() {
        "/playlist/getUserPlaylists" => Response::json(r#"{"playlists":{"items":[]}}"#),
        "/playlist/create" => Response::json(r#"{"id":"p1"}"#),
        "/track/search" => Response::status(500, r#"{"message":"boom"}"#),
        _ => Response::status(404, r#"{"message":"no such route"}"#),
    })
}

/// Move the cached generation back a day, so the next run generates again.
fn next_day(state_dir: &str) {
    let cache = std::path::Path::new(state_dir).join(DAY_FILE);
    let Ok(text) = std::fs::read_to_string(&cache) else {
        return;
    };
    let mut document: serde_json::Value = serde_json::from_str(&text).expect("day cache is JSON");
    // Each listener has its own slot in the cache.
    document["listeners"]["automason"]["date"] = json!("1970-01-01");
    std::fs::write(&cache, document.to_string()).expect("write the aged cache");
}

/// The titles the one discovery playlist ends up holding.
fn playlist_titles(state: &Fake) -> Vec<String> {
    state
        .lock()
        .expect("state lock")
        .only_playlist()
        .map(|entries| entries.iter().map(|(_, title)| title.clone()).collect())
        .unwrap_or_default()
}

/// Empty every playlist, as a listener clearing one would.
fn empty_every_playlist(state: &Fake) {
    let mut state = state.lock().expect("state lock");
    for entries in state.entries.values_mut() {
        entries.clear();
    }
}

/// Run a discovery command against one scratch state directory, returning the
/// output and the memory path it was pointed at.
fn run(
    chosic: &Mock,
    lb: &Mock,
    qobuz: &Mock,
    state_dir: &str,
    args: &[&str],
) -> (support::Output, std::path::PathBuf) {
    let store = Store::with_document(Some(&account()));
    let output = jam_with_env(
        &store,
        &[
            ("OCTX_JAM_CHOSIC_API", chosic.base.clone()),
            ("OCTX_JAM_LB_API", lb.base.clone()),
            ("OCTX_JAM_QOBUZ_API", qobuz.base.clone()),
            ("OCTX_JAM_STATE_DIR", state_dir.to_string()),
        ],
        &[],
        args,
    );
    let memory = std::path::Path::new(state_dir).join(MEMORY_FILE);
    (output, memory)
}

/// The titles a JSON document holds, in order.
fn titles(output: &support::Output) -> Vec<String> {
    output.json()["entries"]
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .map(|entry| entry["title"].as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn a_qobuz_delivery_records_but_a_json_run_does_not() {
    let catalog = catalog();
    let chosic = catalog.chosic();
    let lb = catalog.listenbrainz();
    let (qobuz, _) = qobuz();
    let dir = tempfile::tempdir().expect("state dir");
    let state = dir.path().to_str().expect("path");

    // A JSON run writes to stdout only; nothing may be remembered.
    let (output, memory) = run(
        &chosic,
        &lb,
        &qobuz,
        state,
        &["discover", "--output", "json"],
    );
    output.ok();
    assert!(!memory.exists(), "a JSON run must not record");

    // A Qobuz delivery lands a playlist, so it is remembered.
    let (output, memory) = run(
        &chosic,
        &lb,
        &qobuz,
        state,
        &["discover", "--output", "qobuz"],
    );
    output.ok();
    assert!(memory.exists(), "a Qobuz run must record");
}

#[test]
fn a_dry_run_records_nothing() {
    let catalog = catalog();
    let chosic = catalog.chosic();
    let lb = catalog.listenbrainz();
    let (qobuz, _) = qobuz();
    let dir = tempfile::tempdir().expect("state dir");
    let state = dir.path().to_str().expect("path");

    let (output, memory) = run(
        &chosic,
        &lb,
        &qobuz,
        state,
        &["discover", "--output", "qobuz", "--dry-run"],
    );
    output.ok();
    assert!(!memory.exists(), "a dry run must not record");
}

#[test]
fn a_second_run_excludes_what_the_first_delivered() {
    let catalog = catalog();
    let chosic = catalog.chosic();
    let lb = catalog.listenbrainz();
    let (qobuz, _) = qobuz();
    let dir = tempfile::tempdir().expect("state dir");
    let state = dir.path().to_str().expect("path");

    // The first run delivers the first candidate.
    let (output, _) = run(
        &chosic,
        &lb,
        &qobuz,
        state,
        &["discover", "--output", "qobuz", "--count", "1"],
    );
    output.ok();

    // The next day draws on a candidate the first did not deliver. The fake
    // generation narrows to `limit` before the exclusion runs, so the second
    // run asks for both and must still drop the delivered one.
    next_day(state);
    let (output, _) = run(
        &chosic,
        &lb,
        &qobuz,
        state,
        &["discover", "--output", "json", "--count", "2"],
    );
    output.ok();
    assert_eq!(
        titles(&output),
        vec!["Seed One Track 2".to_string()],
        "the second run should rotate past what the first delivered"
    );
}

#[test]
fn an_emptied_playlist_refills_from_the_days_cache() {
    // Convergence belongs to the sink and the cache must not get in its way: a
    // listener who wipes the playlist and reruns that same day gets the same
    // tracks back without spending a second generation.
    let catalog = catalog();
    let chosic = catalog.chosic();
    let lb = catalog.listenbrainz();
    let (qobuz, fake) = qobuz();
    let dir = tempfile::tempdir().expect("state dir");
    let state = dir.path().to_str().expect("path");

    let (output, _) = run(
        &chosic,
        &lb,
        &qobuz,
        state,
        &["discover", "--output", "qobuz"],
    );
    output.ok();
    let delivered = playlist_titles(&fake);
    assert_eq!(delivered.len(), 2, "{delivered:?}");
    assert_eq!(calls(&chosic, RECOMMENDATIONS), 1);

    empty_every_playlist(&fake);
    assert!(playlist_titles(&fake).is_empty());

    let (output, _) = run(
        &chosic,
        &lb,
        &qobuz,
        state,
        &["discover", "--output", "qobuz"],
    );
    output.ok();

    assert_eq!(
        playlist_titles(&fake),
        delivered,
        "the cached entries must be written back, in the cached order"
    );
    assert_eq!(
        calls(&chosic, RECOMMENDATIONS),
        1,
        "refilling a playlist must spend no generation"
    );
}

#[test]
fn a_failed_delivery_records_nothing() {
    let catalog = catalog();
    let chosic = catalog.chosic();
    let lb = catalog.listenbrainz();
    let qobuz = qobuz_failing();
    let dir = tempfile::tempdir().expect("state dir");
    let state = dir.path().to_str().expect("path");

    let (output, memory) = run(
        &chosic,
        &lb,
        &qobuz,
        state,
        &["discover", "--output", "qobuz"],
    );
    output.failed();
    assert!(!memory.exists(), "a failed sync must not record");
}

#[test]
fn a_memory_write_failure_does_not_fail_a_delivered_run() {
    let catalog = catalog();
    let chosic = catalog.chosic();
    let lb = catalog.listenbrainz();
    let (qobuz, _) = qobuz();
    let dir = tempfile::tempdir().expect("state dir");
    // A file where a directory is expected: the state cannot be written.
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, b"not a directory").expect("write blocker");
    let state = blocker.to_str().expect("path");

    let (output, _) = run(
        &chosic,
        &lb,
        &qobuz,
        state,
        &["discover", "--output", "qobuz"],
    );
    output.ok(); // the playlist landed, so the run succeeds despite the state
}

#[test]
fn a_missing_state_directory_is_created() {
    let catalog = catalog();
    let chosic = catalog.chosic();
    let lb = catalog.listenbrainz();
    let (qobuz, _) = qobuz();
    let dir = tempfile::tempdir().expect("state dir");
    // A directory that does not exist yet.
    let nested = dir.path().join("does").join("not").join("exist");
    let state = nested.to_str().expect("path");

    let (output, memory) = run(
        &chosic,
        &lb,
        &qobuz,
        state,
        &["discover", "--output", "qobuz"],
    );
    output.ok();
    assert!(memory.exists(), "the memory should have been written");
    assert!(
        std::path::Path::new(state).join(DAY_FILE).exists(),
        "the day's generation should have been cached"
    );
}
