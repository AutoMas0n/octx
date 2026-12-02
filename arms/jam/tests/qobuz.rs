//! The Qobuz sink, driven end to end against a mock Qobuz.
//!
//! The mock keeps playlist state so a second run can be observed as a no-op,
//! and records every mutating call so the tests can assert both what changed
//! and in what order. The arm itself is the real binary throughout.

mod support;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use support::discovery::{Catalog as DiscoveryCatalog, Track as DiscoveryTrack};
use support::{Mock, Response, Store, document, jam, jam_with_env, no_requests};

const RECS_ROUTE: &str = "/1/cf/recommendation/user/automason/recording";
const RADIO_ROUTE: &str = "/1/explore/lb-radio";
const PLAYER_ROUTE: &str = "/player/";

/// A radio response in the shape ListenBrainz returns.
fn radio_body() -> String {
    json!({
        "payload": {
            "feedback": "Using seed artist Queen",
            "jspf": { "playlist": { "track": [{
                "title": "Misfire",
                "creator": "Queen",
                "album": "Sheer Heart Attack",
                "duration": "114000",
                "identifier": ["https://musicbrainz.org/recording/1123e365-7b81-4a1f-b876-877c4bc0ca1e"]
            }] } }
        }
    })
    .to_string()
}

/// A recommendation response naming these recordings.
fn recs_body(mbids: &[&str]) -> String {
    json!({
        "payload": {
            "count": mbids.len(),
            "model_id": "0fe09b1a",
            "last_updated": 1_760_000_000,
            "total_mbid_count": 100,
            "mbids": mbids.iter().map(|mbid| json!({
                "recording_mbid": mbid,
                "score": 0.5,
                "latest_listened_at": 1_750_000_000
            })).collect::<Vec<_>>()
        }
    })
    .to_string()
}

/// A player response for whatever MBIDs the request carried.
fn player_body(mbids: &str) -> String {
    let tracks: Vec<Value> = mbids
        .split(',')
        .filter(|mbid| !mbid.is_empty())
        .map(|mbid| {
            json!({
                "title": format!("Track {mbid}"),
                "creator": "An Artist",
                "album": "An Album",
                "duration": "356000",
                "identifier": [format!("https://musicbrainz.org/recording/{mbid}")]
            })
        })
        .collect();
    json!({ "playlist": { "playlist": { "track": tracks } } }).to_string()
}

/// A ListenBrainz that recommends `mbids` and expands whatever it is asked to.
fn listenbrainz(recs: String) -> Mock {
    Mock::start(move |request| match request.route() {
        RECS_ROUTE => Response::json(recs.clone()),
        RADIO_ROUTE => Response::json(radio_body()),
        PLAYER_ROUTE => Response::json(player_body(
            &request.query("recording_mbids").unwrap_or_default(),
        )),
        _ => Response::status(404, r#"{"error":"no such route"}"#),
    })
}

/// One catalog entry the fake Qobuz can resolve.
struct Catalog {
    artist: String,
    title: String,
    id: String,
    isrc: Option<String>,
}

/// One entry the fake Qobuz holds in a playlist.
#[derive(Clone)]
struct Entry {
    track_id: String,
    entry_id: String,
}

/// The mutable state behind the fake Qobuz.
#[derive(Default)]
struct State {
    playlists: Vec<(String, String)>,
    /// Playlist id -> its entries, in playlist order.
    entries: HashMap<String, Vec<Entry>>,
    next_id: u64,
    next_entry_id: u64,
    catalog: Vec<Catalog>,
    adds: Vec<Vec<String>>,
    removes: Vec<Vec<String>>,
    /// Playlist ids passed to `playlist/delete`, in call order.
    deletes: Vec<String>,
}

impl State {
    /// Put a playlist holding these track ids into the fake.
    fn seed_playlist(&mut self, id: &str, name: &str, track_ids: &[&str]) {
        self.playlists.push((id.to_string(), name.to_string()));
        let mut entries = Vec::new();
        for track_id in track_ids {
            entries.push(self.new_entry(track_id));
        }
        self.entries.insert(id.to_string(), entries);
    }

    /// A fresh entry for one track.
    fn new_entry(&mut self, track_id: &str) -> Entry {
        self.next_entry_id += 1;
        Entry {
            track_id: track_id.to_string(),
            entry_id: format!("e{}", self.next_entry_id),
        }
    }
}

/// A handle on the fake Qobuz's state, for assertions.
struct Fake {
    state: Arc<Mutex<State>>,
    rate_limits: Arc<AtomicUsize>,
    fail_title: Arc<Mutex<Option<String>>>,
}

impl Fake {
    /// The track ids in a playlist, by name.
    fn tracks(&self, name: &str) -> Vec<String> {
        let state = self.state.lock().expect("state lock");
        let id = state
            .playlists
            .iter()
            .find(|(_, playlist_name)| playlist_name == name)
            .map(|(id, _)| id.clone());
        id.and_then(|id| state.entries.get(&id).cloned())
            .unwrap_or_default()
            .into_iter()
            .map(|entry| entry.track_id)
            .collect()
    }

    /// The track ids each `addTracks` call carried, in call order.
    fn adds(&self) -> Vec<Vec<String>> {
        self.state.lock().expect("state lock").adds.clone()
    }

    /// The track ids each `deleteTracks` call carried, in call order.
    fn removes(&self) -> Vec<Vec<String>> {
        self.state.lock().expect("state lock").removes.clone()
    }

    /// The playlist ids each `playlist/delete` call carried, in call order.
    fn deleted(&self) -> Vec<String> {
        self.state.lock().expect("state lock").deletes.clone()
    }

    /// Put a playlist into the fake's state directly, bypassing the API, so a
    /// test can arrange what already exists before a run starts.
    fn seed_playlist(&self, id: &str, name: &str, track_ids: &[&str]) {
        self.state
            .lock()
            .expect("state lock")
            .seed_playlist(id, name, track_ids);
    }
}

/// A fake Qobuz that resolves `catalog` and keeps playlist state.
fn qobuz(catalog: Vec<(&str, &str, &str)>) -> (Mock, Fake) {
    qobuz_with_isrcs(
        catalog
            .into_iter()
            .map(|(artist, title, id)| (artist, title, id, None))
            .collect(),
    )
}

/// The same fake, with the ISRC each catalog entry carries.
fn qobuz_with_isrcs(catalog: Vec<(&str, &str, &str, Option<&str>)>) -> (Mock, Fake) {
    let state = Arc::new(Mutex::new(State {
        catalog: catalog
            .into_iter()
            .map(|(artist, title, id, isrc)| Catalog {
                artist: artist.to_string(),
                title: title.to_string(),
                id: id.to_string(),
                isrc: isrc.map(str::to_string),
            })
            .collect(),
        next_id: 1,
        ..State::default()
    }));
    let rate_limits = Arc::new(AtomicUsize::new(0));
    let fail_title: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    let handler_state = Arc::clone(&state);
    let handler_limits = Arc::clone(&rate_limits);
    let handler_fail = Arc::clone(&fail_title);

    let mock = Mock::start(move |request| {
        if handler_limits.load(Ordering::SeqCst) > 0 {
            handler_limits.fetch_sub(1, Ordering::SeqCst);
            return Response::status(429, "{}");
        }
        let mut state = handler_state.lock().expect("state lock");
        match request.route() {
            "/playlist/getUserPlaylists" => {
                let items: Vec<Value> = state
                    .playlists
                    .iter()
                    .map(|(id, name)| json!({ "id": id, "name": name, "tracks_count": 0 }))
                    .collect();
                Response::json(json!({ "playlists": { "items": items } }).to_string())
            }
            "/playlist/get" => {
                let id = request.query("playlist_id").unwrap_or_default();
                let entries = state.entries.get(&id).cloned().unwrap_or_default();
                // Qobuz names the track `id` and the entry `playlist_track_id`.
                let items: Vec<Value> = entries
                    .iter()
                    .map(|entry| {
                        json!({
                            "id": entry.track_id,
                            "playlist_track_id": entry.entry_id,
                        })
                    })
                    .collect();
                Response::json(
                    json!({ "tracks": { "items": items, "total": entries.len() } }).to_string(),
                )
            }
            "/playlist/create" => {
                let id = state.next_id.to_string();
                state.next_id += 1;
                let name = request.query("name").unwrap_or_default();
                state.playlists.push((id.clone(), name));
                state.entries.insert(id.clone(), Vec::new());
                Response::json(json!({ "id": id }).to_string())
            }
            "/playlist/addTracks" => {
                let id = request.query("playlist_id").unwrap_or_default();
                let ids: Vec<String> = split_ids(request.query("track_ids").unwrap_or_default());
                state.adds.push(ids.clone());
                let mut fresh = Vec::with_capacity(ids.len());
                for track_id in &ids {
                    fresh.push(state.new_entry(track_id));
                }
                state.entries.entry(id).or_default().extend(fresh);
                Response::json("{}")
            }
            "/playlist/deleteTracks" => {
                let id = request.query("playlist_id").unwrap_or_default();
                // Deletion names the playlist's own entries, never track ids.
                let ids: Vec<String> =
                    split_ids(request.query("playlist_track_ids").unwrap_or_default());
                state.removes.push(ids.clone());
                if let Some(entries) = state.entries.get_mut(&id) {
                    entries.retain(|entry| !ids.contains(&entry.entry_id));
                }
                Response::json("{}")
            }
            "/playlist/delete" => {
                let id = request.query("playlist_id").unwrap_or_default();
                state.deletes.push(id.clone());
                state
                    .playlists
                    .retain(|(playlist_id, _)| *playlist_id != id);
                state.entries.remove(&id);
                Response::json(r#"{"success":true}"#)
            }
            "/track/search" => {
                let query = request.query("query").unwrap_or_default();
                if let Some(title) = handler_fail.lock().expect("fail lock").as_ref()
                    && query.contains(title.as_str())
                {
                    return Response::status(500, r#"{"message":"boom"}"#);
                }
                // A query is either an ISRC (answered from `isrc`) or a title
                // and artist.
                let hit = state.catalog.iter().find(|entry| {
                    entry
                        .isrc
                        .as_deref()
                        .is_some_and(|isrc| isrc.eq_ignore_ascii_case(&query))
                        || (query.contains(&entry.title) && query.contains(&entry.artist))
                });
                let items: Vec<Value> = hit
                    .map(|entry| {
                        let mut item = json!({ "id": entry.id });
                        if let Some(isrc) = &entry.isrc {
                            item["isrc"] = json!(isrc);
                        }
                        vec![item]
                    })
                    .unwrap_or_default();
                Response::json(json!({ "tracks": { "items": items } }).to_string())
            }
            _ => Response::status(404, r#"{"message":"no such route"}"#),
        }
    });

    (
        mock,
        Fake {
            state,
            rate_limits,
            fail_title,
        },
    )
}

fn split_ids(value: String) -> Vec<String> {
    value
        .split(',')
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect()
}

/// A document whose account carries a Qobuz token.
fn qobuz_account() -> String {
    document(
        r#""jesse": {
            "listenbrainz": {"user": "automason", "token": "lb-jesse-token"},
            "qobuz": {"user_auth_token": "qz-jesse-token"}
        }"#,
        None,
    )
}

fn endpoints(lb: &Mock, qobuz: &Mock) -> Vec<(&'static str, String)> {
    vec![
        ("OCTX_JAM_LB_API", lb.base.clone()),
        ("OCTX_JAM_LB_PLAYER", format!("{}{PLAYER_ROUTE}", lb.base)),
        ("OCTX_JAM_QOBUZ_API", qobuz.base.clone()),
    ]
}

/// A run against a fresh store and the given mocks.
fn run(lb: &Mock, qobuz: &Mock, args: &[&str]) -> support::Output {
    let store = Store::with_document(Some(&qobuz_account()));
    jam(&store, &endpoints(lb, qobuz), args)
}

fn recs_args() -> [&'static str; 3] {
    ["recs", "--output", "qobuz"]
}

// -------------------------------------------------------------- resolution

#[test]
fn a_first_run_creates_and_populates_the_playlist_in_source_order() {
    let lb = listenbrainz(recs_body(&["rec-a", "rec-b"]));
    let (qobuz, fake) = qobuz(vec![
        ("An Artist", "Track rec-a", "101"),
        ("An Artist", "Track rec-b", "102"),
    ]);

    let output = run(&lb, &qobuz, &recs_args());
    output.ok();

    // The default name for `recs`, created because it did not exist.
    assert_eq!(fake.tracks("ListenBrainz Discovery"), vec!["101", "102"]);
    // The summary reports what happened.
    output.stderr_has("resolved 2");
    output.stderr_has("unresolved 0");
    output.stderr_has("added 2");
    output.stderr_has("removed 0");
}

#[test]
fn a_second_identical_run_makes_no_mutations() {
    let lb = listenbrainz(recs_body(&["rec-a", "rec-b"]));
    let (qobuz, fake) = qobuz(vec![
        ("An Artist", "Track rec-a", "101"),
        ("An Artist", "Track rec-b", "102"),
    ]);
    let store = Store::with_document(Some(&qobuz_account()));
    let endpoints = endpoints(&lb, &qobuz);

    support::jam(&store, &endpoints, &recs_args()).ok();
    let adds_after_first = fake.adds().len();
    let removes_after_first = fake.removes().len();

    support::jam(&store, &endpoints, &recs_args()).ok();

    assert_eq!(fake.adds().len(), adds_after_first, "second run added");
    assert_eq!(
        fake.removes().len(),
        removes_after_first,
        "second run removed"
    );
    assert_eq!(fake.tracks("ListenBrainz Discovery"), vec!["101", "102"]);
}

#[test]
fn a_track_no_longer_recommended_is_removed() {
    let lb = listenbrainz(recs_body(&["rec-a"]));
    let (qobuz, fake) = qobuz(vec![("An Artist", "Track rec-a", "101")]);
    // The playlist already holds a track the source no longer recommends.
    {
        let mut state = fake.state.lock().expect("state lock");
        state.seed_playlist("55", "ListenBrainz Discovery", &["999"]);
    }

    let output = run(&lb, &qobuz, &recs_args());
    output.ok();

    assert_eq!(fake.adds(), vec![vec!["101".to_string()]]);
    assert_eq!(fake.removes().len(), 1, "one removal call");
    assert_eq!(fake.removes()[0].len(), 1, "the stale entry is named once");
    assert_eq!(fake.tracks("ListenBrainz Discovery"), vec!["101"]);
    output.stderr_has("removed 1");
}

#[test]
fn removals_name_playlist_entries_not_tracks() {
    // Qobuz refuses `track_ids` on a deletion, so a removal that carried track
    // ids was rejected and the playlist only ever grew. This is that guard.
    let lb = listenbrainz(recs_body(&["rec-a"]));
    let (qobuz, fake) = qobuz(vec![("An Artist", "Track rec-a", "101")]);
    {
        let mut state = fake.state.lock().expect("state lock");
        state.seed_playlist("55", "ListenBrainz Discovery", &["999"]);
    }

    run(&lb, &qobuz, &recs_args()).ok();

    let calls = qobuz.route("/playlist/deleteTracks");
    assert_eq!(calls.len(), 1, "one removal call");
    let call = &calls[0];
    assert!(
        call.query("track_ids").is_none(),
        "track_ids is the wrong parameter for a deletion: {call:?}"
    );
    let ids = call
        .query("playlist_track_ids")
        .expect("a deletion names playlist_track_ids");
    assert!(!ids.is_empty(), "the entry ids must not be empty");
}

#[test]
fn additions_are_applied_before_removals() {
    let lb = listenbrainz(recs_body(&["rec-a"]));
    let (qobuz, fake) = qobuz(vec![("An Artist", "Track rec-a", "101")]);
    {
        let mut state = fake.state.lock().expect("state lock");
        state.seed_playlist("55", "ListenBrainz Discovery", &["999"]);
    }

    run(&lb, &qobuz, &recs_args()).ok();

    let order: Vec<&str> = qobuz
        .requests()
        .into_iter()
        .filter(|request| {
            request.route() == "/playlist/addTracks" || request.route() == "/playlist/deleteTracks"
        })
        .map(|request| {
            if request.route() == "/playlist/addTracks" {
                "add"
            } else {
                "remove"
            }
        })
        .collect();
    assert_eq!(
        order,
        vec!["add", "remove"],
        "additions must precede removals"
    );
}

#[test]
fn a_dry_run_writes_nothing() {
    let lb = listenbrainz(recs_body(&["rec-a"]));
    let (qobuz, fake) = qobuz(vec![("An Artist", "Track rec-a", "101")]);

    let output = run(&lb, &qobuz, &["recs", "--output", "qobuz", "--dry-run"]);
    output.ok();

    assert!(fake.adds().is_empty(), "dry run must not add");
    assert!(fake.removes().is_empty(), "dry run must not remove");
    output.stderr_has("dry run");
}

// ------------------------------------------------------------ target names

#[test]
fn a_missing_named_playlist_is_created() {
    let lb = listenbrainz(recs_body(&["rec-a"]));
    let (qobuz, fake) = qobuz(vec![("An Artist", "Track rec-a", "101")]);

    let output = run(
        &lb,
        &qobuz,
        &["recs", "--output", "qobuz", "--playlist", "Jams"],
    );
    output.ok();

    let creates: Vec<String> = qobuz
        .route("/playlist/create")
        .into_iter()
        .map(|request| request.query("name").unwrap_or_default())
        .collect();
    assert_eq!(creates, vec!["Jams"]);
    assert_eq!(fake.tracks("Jams"), vec!["101"]);
}

#[test]
fn an_existing_named_playlist_is_used_without_creating() {
    let lb = listenbrainz(recs_body(&["rec-a"]));
    let (qobuz, fake) = qobuz(vec![("An Artist", "Track rec-a", "101")]);
    {
        let mut state = fake.state.lock().expect("state lock");
        state.seed_playlist("77", "Jams", &[]);
    }

    run(
        &lb,
        &qobuz,
        &["recs", "--output", "qobuz", "--playlist", "Jams"],
    )
    .ok();

    assert!(qobuz.route("/playlist/create").is_empty());
    let add_ids: Vec<String> = qobuz
        .route("/playlist/addTracks")
        .into_iter()
        .map(|request| request.query("playlist_id").unwrap_or_default())
        .collect();
    assert_eq!(add_ids, vec!["77"]);
}

#[test]
fn a_numeric_target_is_used_as_an_id_without_a_lookup() {
    let lb = listenbrainz(recs_body(&["rec-a"]));
    let (qobuz, _fake) = qobuz(vec![("An Artist", "Track rec-a", "101")]);

    run(
        &lb,
        &qobuz,
        &["recs", "--output", "qobuz", "--playlist", "77"],
    )
    .ok();

    assert!(
        qobuz.route("/playlist/getUserPlaylists").is_empty(),
        "an id needs no name lookup"
    );
    assert!(qobuz.route("/playlist/create").is_empty());
    let add_ids: Vec<String> = qobuz
        .route("/playlist/addTracks")
        .into_iter()
        .map(|request| request.query("playlist_id").unwrap_or_default())
        .collect();
    assert_eq!(add_ids, vec!["77"]);
}

#[test]
fn the_defaults_differ_between_recs_and_radio() {
    let lb = listenbrainz(recs_body(&["rec-a"]));
    let (qobuz, fake) = qobuz(vec![("An Artist", "Track rec-a", "101")]);

    run(&lb, &qobuz, &recs_args()).ok();
    run(
        &lb,
        &qobuz,
        &[
            "radio",
            "--prompt",
            "artist:(queen)",
            "--mode",
            "easy",
            "--output",
            "qobuz",
        ],
    )
    .ok();

    assert_eq!(fake.tracks("ListenBrainz Discovery"), vec!["101"]);
    assert_eq!(fake.tracks("ListenBrainz Radio"), Vec::<String>::new());
}

// -------------------------------------------------------- failure tolerance

#[test]
fn an_unresolved_entry_is_skipped_and_reported_without_aborting() {
    let lb = listenbrainz(recs_body(&["rec-a", "rec-b"]));
    // Only `rec-a` is in the catalog.
    let (qobuz, fake) = qobuz(vec![("An Artist", "Track rec-a", "101")]);

    let output = run(&lb, &qobuz, &recs_args());
    output.ok();

    assert_eq!(fake.tracks("ListenBrainz Discovery"), vec!["101"]);
    output.stderr_has("unresolved 1");
    output.stderr_has("Track rec-b");
}

#[test]
fn a_failed_search_does_not_abort_the_remaining_entries() {
    let lb = listenbrainz(recs_body(&["rec-a", "rec-b"]));
    let (qobuz, fake) = qobuz(vec![
        ("An Artist", "Track rec-a", "101"),
        ("An Artist", "Track rec-b", "102"),
    ]);
    *fake.fail_title.lock().expect("fail lock") = Some("Track rec-a".to_string());

    let output = run(&lb, &qobuz, &recs_args());
    output.ok();

    // The failing entry is skipped and reported; the other is still added.
    assert_eq!(fake.tracks("ListenBrainz Discovery"), vec!["102"]);
    output.stderr_has("could not search Qobuz");
    output.stderr_has("unresolved 1");
}

#[test]
fn a_rate_limited_request_is_retried() {
    let lb = listenbrainz(recs_body(&["rec-a"]));
    let (qobuz, fake) = qobuz(vec![("An Artist", "Track rec-a", "101")]);
    fake.rate_limits.store(1, Ordering::SeqCst);

    let output = run(&lb, &qobuz, &recs_args());
    output.ok();
    assert_eq!(fake.tracks("ListenBrainz Discovery"), vec!["101"]);
}

// ------------------------------------------------------------- empty source

#[test]
fn an_empty_source_never_touches_the_playlist() {
    let lb = Mock::start(|_request| Response::no_content());
    let qobuz = no_requests();
    let store = Store::with_document(Some(&qobuz_account()));

    let output = jam(&store, &endpoints(&lb, &qobuz), &recs_args());
    output.failed();
    assert!(
        output.stderr.contains("no recommendations"),
        "{}",
        output.stderr
    );
    assert_eq!(qobuz.count(), 0, "an empty source must not reach Qobuz");
}

#[test]
fn an_empty_source_writes_no_document() {
    let lb = Mock::start(|_request| Response::no_content());
    let qobuz = no_requests();
    let store = Store::with_document(Some(&qobuz_account()));

    let output = jam(
        &store,
        &endpoints(&lb, &qobuz),
        &["recs", "--output", "json"],
    );
    output.failed();
    assert_eq!(output.stdout, "", "nothing may be written to stdout");
}

#[test]
fn the_qobuz_credential_is_required_and_named_before_any_request() {
    let lb = listenbrainz(recs_body(&["rec-a"]));
    let qobuz = no_requests();
    // The account can read recommendations but carries no Qobuz token.
    let store = Store::with_document(Some(&document(
        r#""jesse": {"listenbrainz": {"user": "automason", "token": "lb-jesse-token"}}"#,
        None,
    )));

    let output = jam(&store, &endpoints(&lb, &qobuz), &recs_args());
    output.failed();
    assert!(
        output.stderr.contains("qobuz.user_auth_token"),
        "{}",
        output.stderr
    );
    assert!(
        output.stderr.contains("octx creds add jam"),
        "{}",
        output.stderr
    );
    assert_eq!(qobuz.count(), 0, "no Qobuz request without a credential");
}

// ------------------------------------------------------- entries without MBIDs

// The sink is reached through its public surface here rather than the binary:
// no subcommand produces an entry without a recording MBID yet, so the
// contract that resolution never depended on one is asserted where it lives.

#[tokio::test]
async fn an_entry_without_an_mbid_resolves_by_artist_and_title() {
    let (qobuz, fake) = qobuz(vec![("Fletcher", "Bitter", "101")]);

    let cfg = octx_jam::config::Config {
        qobuz_api: qobuz.base.clone(),
        ..octx_jam::config::Config::default()
    };
    let http = octx_jam::http::Http::new(cfg).expect("build an HTTP client");
    let client = octx_jam::qobuz::Client::new(&http, "qz-token", None);

    let entries = vec![octx_jam::document::Entry {
        recording_mbid: None,
        title: "Bitter".to_string(),
        artist_credit: "Fletcher".to_string(),
        album: None,
        isrc: None,
        duration_ms: None,
        score: None,
        latest_listened_at: None,
    }];

    octx_jam::sync::sync(
        &client,
        &entries,
        Some("Jams"),
        "discover",
        "2025-10-13",
        false,
    )
    .await
    .expect("sync an entry with no MBID");

    // The search carried the artist and title, and the track was resolved.
    let searches = qobuz.route("/track/search");
    assert_eq!(searches.len(), 1, "one search per entry");
    let query = searches[0].query("query").unwrap_or_default();
    assert!(query.contains("Fletcher"), "{query}");
    assert!(query.contains("Bitter"), "{query}");
    assert_eq!(fake.tracks("Jams"), vec!["101"]);
}

// -------------------------------------------------- resolving by ISRC

/// A Qobuz that answers one dialogue: `by_isrc` for a query that looks like an
/// ISRC, `by_title` for anything else.
fn isrc_qobuz(by_isrc: Value, by_title: Value) -> Mock {
    Mock::start(move |request| match request.route() {
        "/playlist/getUserPlaylists" => Response::json(r#"{"playlists":{"items":[]}}"#),
        "/playlist/create" => Response::json(r#"{"id":"p1"}"#),
        "/playlist/get" => Response::json(r#"{"tracks":{"items":[],"total":0}}"#),
        "/track/search" => {
            let query = request.query("query").unwrap_or_default();
            if query
                .chars()
                .next()
                .is_some_and(|first| first.is_ascii_uppercase())
                && !query.contains(' ')
            {
                Response::json(by_isrc.to_string())
            } else {
                Response::json(by_title.to_string())
            }
        }
        "/playlist/addTracks" => Response::json("{}"),
        "/playlist/delete" => Response::json(r#"{"success":true}"#),
        _ => Response::status(404, r#"{"message":"no such route"}"#),
    })
}

/// A `track/search` body holding one item.
fn search_body(id: &str, isrc: Option<&str>) -> Value {
    let mut item = json!({ "id": id });
    if let Some(isrc) = isrc {
        item["isrc"] = json!(isrc);
    }
    json!({ "tracks": { "items": [item] } })
}

/// An entry naming a recording by ISRC, and by artist and title.
fn isrc_entry(isrc: Option<&str>) -> octx_jam::document::Entry {
    octx_jam::document::Entry {
        recording_mbid: None,
        title: "Bitter".to_string(),
        artist_credit: "Fletcher".to_string(),
        album: None,
        isrc: isrc.map(str::to_string),
        duration_ms: None,
        score: None,
        latest_listened_at: None,
    }
}

/// Resolve one entry through the sink and report the track ids a playlist of
/// that name ended up holding.
async fn resolve_one(qobuz: &Mock, entry: octx_jam::document::Entry) -> Vec<String> {
    let cfg = octx_jam::config::Config {
        qobuz_api: qobuz.base.clone(),
        ..octx_jam::config::Config::default()
    };
    let http = octx_jam::http::Http::new(cfg).expect("build an HTTP client");
    let client = octx_jam::qobuz::Client::new(&http, "qz-token", None);
    octx_jam::sync::sync(
        &client,
        &[entry],
        Some("Jams"),
        "discover",
        "2025-10-13",
        false,
    )
    .await
    .expect("sync one entry");
    qobuz
        .route("/playlist/addTracks")
        .first()
        .map(|request| {
            request
                .query("track_ids")
                .unwrap_or_default()
                .split(',')
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn an_isrc_names_the_recording_before_the_title_does() {
    // The ISRC search answers with the exact recording; no title search runs.
    let qobuz = isrc_qobuz(
        search_body("iso-101", Some("GBUM71029604")),
        search_body("title-999", None),
    );

    let tracks = resolve_one(&qobuz, isrc_entry(Some("GBUM71029604"))).await;
    assert_eq!(tracks, vec!["iso-101".to_string()]);

    let searches = qobuz.route("/track/search");
    assert_eq!(searches.len(), 1, "the ISRC hit needs no title search");
    assert_eq!(searches[0].query("query").as_deref(), Some("GBUM71029604"));
}

#[tokio::test]
async fn an_isrc_search_answering_a_different_recording_falls_back() {
    // A search can answer with a neighbouring recording of the same work.
    // Taking that id would put the wrong track in the playlist, so the exact
    // ISRC is required and the title search decides instead.
    let qobuz = isrc_qobuz(
        search_body("iso-101", Some("ZZZZ00000000")),
        search_body("title-999", None),
    );

    let tracks = resolve_one(&qobuz, isrc_entry(Some("GBUM71029604"))).await;
    assert_eq!(tracks, vec!["title-999".to_string()]);

    let searches = qobuz.route("/track/search");
    assert_eq!(
        searches.len(),
        2,
        "the ISRC miss falls through to the title"
    );
    assert_eq!(
        searches[1].query("query").as_deref(),
        Some("Bitter Fletcher")
    );
}

#[tokio::test]
async fn an_isrc_search_with_no_hit_falls_back_to_the_title() {
    let qobuz = isrc_qobuz(
        json!({ "tracks": { "items": [] } }),
        search_body("title-999", None),
    );

    let tracks = resolve_one(&qobuz, isrc_entry(Some("GBUM71029604"))).await;
    assert_eq!(tracks, vec!["title-999".to_string()]);
    assert_eq!(qobuz.route("/track/search").len(), 2);
}

#[tokio::test]
async fn a_failed_isrc_search_still_resolves_the_entry() {
    // A 500 on the ISRC search must not sink the entry: the title search still
    // runs and the entry still lands.
    let qobuz = Mock::start(move |request| match request.route() {
        "/playlist/getUserPlaylists" => Response::json(r#"{"playlists":{"items":[]}}"#),
        "/playlist/create" => Response::json(r#"{"id":"p1"}"#),
        "/playlist/get" => Response::json(r#"{"tracks":{"items":[],"total":0}}"#),
        "/track/search" => {
            let query = request.query("query").unwrap_or_default();
            if query == "GBUM71029604" {
                Response::status(500, r#"{"message":"boom"}"#)
            } else {
                Response::json(search_body("title-999", None).to_string())
            }
        }
        "/playlist/addTracks" => Response::json("{}"),
        _ => Response::status(404, r#"{"message":"no such route"}"#),
    });

    let tracks = resolve_one(&qobuz, isrc_entry(Some("GBUM71029604"))).await;
    assert_eq!(tracks, vec!["title-999".to_string()]);
}

#[tokio::test]
async fn a_blank_isrc_asks_only_the_title_search() {
    // A blank ISRC is no ISRC: the title search is the only one asked for.
    let qobuz = isrc_qobuz(
        search_body("iso-101", Some("GBUM71029604")),
        search_body("title-999", None),
    );

    let tracks = resolve_one(&qobuz, isrc_entry(Some("  "))).await;
    assert_eq!(tracks, vec!["title-999".to_string()]);
    let searches = qobuz.route("/track/search");
    assert_eq!(searches.len(), 1);
    assert_eq!(
        searches[0].query("query").as_deref(),
        Some("Bitter Fletcher")
    );
}

// ------------------------------------------------------ deleting a playlist

/// A refusal from Qobuz, in the shape the API actually uses: a 200 whose body
/// carries the reason rather than a failing status.
fn refusal(message: &str) -> Response {
    Response::json(json!({ "message": message }).to_string())
}

#[tokio::test]
async fn deleting_a_playlist_names_the_playlist_and_not_its_tracks() {
    let qobuz = Mock::start(|request| match request.route() {
        "/playlist/delete" => Response::json(r#"{"success":true}"#),
        _ => Response::status(404, r#"{"message":"no such route"}"#),
    });

    let cfg = octx_jam::config::Config {
        qobuz_api: qobuz.base.clone(),
        ..octx_jam::config::Config::default()
    };
    let http = octx_jam::http::Http::new(cfg).expect("build an HTTP client");
    let client = octx_jam::qobuz::Client::new(&http, "qz-jesse-token", None);

    client
        .delete_playlist("12424573344")
        .await
        .expect("delete a playlist");

    // One request, carrying the playlist's own id — never a list of entries.
    let requests = qobuz.route("/playlist/delete");
    assert_eq!(requests.len(), 1, "one request per delete");
    let request = &requests[0];
    assert_eq!(
        request.query("playlist_id").as_deref(),
        Some("12424573344"),
        "the playlist id travels as playlist_id"
    );
    assert_eq!(
        request.query("playlist_track_ids"),
        None,
        "deleting a playlist must not send entry ids"
    );
    assert_eq!(
        request.query("playlist_tracks_ids"),
        None,
        "deleting a playlist must not send the misspelled entry parameter"
    );
    assert_eq!(
        request.query("user_auth_token").as_deref(),
        Some("qz-jesse-token"),
        "the delete carries the account's token"
    );
}

#[tokio::test]
async fn a_refused_delete_reports_the_route_without_echoing_the_token() {
    let qobuz = Mock::start(|_| refusal("Invalid app id"));

    let cfg = octx_jam::config::Config {
        qobuz_api: qobuz.base.clone(),
        ..octx_jam::config::Config::default()
    };
    let http = octx_jam::http::Http::new(cfg).expect("build an HTTP client");
    let client = octx_jam::qobuz::Client::new(&http, "qz-jesse-token", None);

    let error = client
        .delete_playlist("12424573344")
        .await
        .expect_err("a refusal is an error");

    // The operator learns which call failed and why, and nothing else.
    let message = format!("{error:#}");
    assert!(message.contains("playlist/delete"), "{message}");
    assert!(message.contains("Invalid app id"), "{message}");
    assert!(!message.contains("qz-jesse-token"), "{message}");
}

// ---------------------------------------------------- discovery retention
//
// The retention rule only ever applies to the `discover` source, and only after
// a delivery has already succeeded. These drive the real binary end to end, with
// a mock Chosic supplying the candidates, a mock ListenBrainz the seeds and the
// mock Qobuz holding what already exists, so the rule is observed as an
// operator would see it.

/// An account with a ListenBrainz user and a Qobuz token — enough for a
/// discovery delivery to Qobuz, and no Last.fm credential anywhere.
fn discover_qobuz_account() -> String {
    document(
        r#""jesse": {
            "listenbrainz": {"user": "automason", "token": "lb-jesse-token"},
            "qobuz": {"user_auth_token": "qz-jesse-token"}
        }"#,
        None,
    )
}

/// The catalogue one discovery delivery draws from: a single seed artist with a
/// single candidate, which the mock Qobuz below can resolve.
fn discover_catalog() -> DiscoveryCatalog {
    DiscoveryCatalog::with(
        &["Seed One"],
        &[("one", "Seed One")],
        &[DiscoveryTrack::new("Seed One", "Seed One Track")],
    )
}

/// The endpoints a discovery run needs, with its own scratch state directory so
/// no day cache is shared between tests.
fn discover_endpoints(
    catalog: &DiscoveryCatalog,
    qobuz: &Mock,
    state: &str,
) -> (Vec<(&'static str, String)>, Mock, Mock) {
    let chosic = catalog.chosic();
    let lb = catalog.listenbrainz();
    let endpoints = vec![
        ("OCTX_JAM_CHOSIC_API", chosic.base.clone()),
        ("OCTX_JAM_LB_API", lb.base.clone()),
        ("OCTX_JAM_QOBUZ_API", qobuz.base.clone()),
        ("OCTX_JAM_STATE_DIR", state.to_string()),
    ];
    (endpoints, chosic, lb)
}

/// Run one discovery delivery that is expected to succeed.
fn run_discovery(qobuz: &Mock, state: &str, args: &[&str]) {
    let (endpoints, _chosic, _lb) = discover_endpoints(&discover_catalog(), qobuz, state);
    let store = Store::with_document(Some(&discover_qobuz_account()));
    let output = jam_with_env(&store, &endpoints, &[], args);
    output.ok();
}

#[test]
fn pruning_keeps_the_newest_ten_discovery_playlists() {
    // Every entry the fixed catalogue yields must resolve, so the delivery
    // succeeds and the retention step is reached.
    let (qobuz, fake) = qobuz(vec![("Seed One", "Seed One Track", "101")]);

    // Eleven older discovery playlists. Their dates sort before any real run's,
    // so with the run's own playlist added there are twelve and two must go.
    for day in 1..=11u32 {
        fake.seed_playlist(
            &format!("old-{day:02}"),
            &format!("Discovery 1970-01-{day:02}"),
            &["901"],
        );
    }
    // Neither the fixed defaults, a legacy Last.fm-named playlist nor an
    // unrelated playlist is a candidate.
    fake.seed_playlist("recs", "ListenBrainz Discovery", &["902"]);
    fake.seed_playlist("radio", "ListenBrainz Radio", &["903"]);
    fake.seed_playlist("legacy", "Last.fm Discovery 1970-01-01", &["904"]);
    fake.seed_playlist("mine", "Road Trip", &["905"]);

    let dir = tempfile::tempdir().expect("state dir");
    run_discovery(
        &qobuz,
        dir.path().to_str().expect("path"),
        &["discover", "--output", "qobuz"],
    );

    // The two oldest are gone, and only those two.
    assert_eq!(
        fake.deleted(),
        vec!["old-02".to_string(), "old-01".to_string()],
        "the two oldest discovery playlists must be the only ones removed"
    );

    // The newest nine survive alongside the run's own playlist.
    for day in 3..=11u32 {
        assert!(
            !fake.deleted().contains(&format!("old-{day:02}")),
            "old-{day:02} must survive"
        );
    }

    // The run's own playlist — named for today — is never removed.
    assert!(
        !fake.deleted().iter().any(|id| !id.starts_with("old-")),
        "only dated discovery playlists may be removed"
    );

    // The fixed defaults and the unrelated playlists are untouched, including
    // one left over from the Last.fm-backed source.
    assert_eq!(fake.tracks("ListenBrainz Discovery"), vec!["902"]);
    assert_eq!(fake.tracks("ListenBrainz Radio"), vec!["903"]);
    assert_eq!(
        fake.tracks("Last.fm Discovery 1970-01-01"),
        vec!["904"],
        "a playlist the older source named is no longer a retention candidate"
    );
    assert_eq!(fake.tracks("Road Trip"), vec!["905"]);
}

#[test]
fn keep_everything_skips_pruning_entirely() {
    let (qobuz, fake) = qobuz(vec![("Seed One", "Seed One Track", "101")]);

    // Far more than ten discovery playlists exist, so pruning would otherwise
    // remove several.
    for day in 1..=20u32 {
        fake.seed_playlist(
            &format!("old-{day:02}"),
            &format!("Discovery 1970-01-{day:02}"),
            &["901"],
        );
    }

    let dir = tempfile::tempdir().expect("state dir");
    run_discovery(
        &qobuz,
        dir.path().to_str().expect("path"),
        &["discover", "--output", "qobuz", "--keep"],
    );

    // `--keep` means no delete is even attempted.
    assert!(
        fake.deleted().is_empty(),
        "`--keep` must leave every playlist in place: {:?}",
        fake.deleted()
    );
    assert!(
        qobuz.route("/playlist/delete").is_empty(),
        "`--keep` must not send a delete request at all"
    );
}

#[test]
fn a_failed_delivery_never_prunes() {
    // A Qobuz whose playlist creation fails: the run stops before writing, so
    // retention must not run either.
    let qobuz = Mock::start(|request| match request.route() {
        "/playlist/getUserPlaylists" => Response::json(
            json!({
                "playlists": { "items": [
                    {"id": "old-01", "name": "Discovery 1970-01-01", "tracks_count": 0},
                    {"id": "old-02", "name": "Discovery 1970-01-02", "tracks_count": 0}
                ]}
            })
            .to_string(),
        ),
        "/playlist/create" => Response::status(500, r#"{"message":"boom"}"#),
        _ => Response::status(404, r#"{"error":"no such route"}"#),
    });

    let dir = tempfile::tempdir().expect("state dir");
    let (endpoints, _chosic, _lb) = discover_endpoints(
        &discover_catalog(),
        &qobuz,
        dir.path().to_str().expect("path"),
    );
    let store = Store::with_document(Some(&discover_qobuz_account()));
    let output = jam_with_env(&store, &endpoints, &[], &["discover", "--output", "qobuz"]);
    output.failed();

    // A failed delivery leaves every playlist in place: no delete is attempted.
    assert!(
        qobuz.route("/playlist/delete").is_empty(),
        "a failed delivery must never prune"
    );
}
