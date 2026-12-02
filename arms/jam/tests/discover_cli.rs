//! `jam discover`, driven end to end through the binary against fakes.
//!
//! These prove the wiring rather than the ranking: that the source runs with no
//! Last.fm credential, that one generation is spent per listener per UTC day and
//! every later run that day reuses it, that a spent allowance is reported rather
//! than retried, and that the dated default names one playlist per day.

mod support;

use support::discovery::{self, Catalog, Track, calls, limits, seed_requests};
use support::{Mock, Store, document, jam_with_env};

/// The endpoints a discovery run needs: the fake Chosic, the fake ListenBrainz
/// and a scratch state directory, so a day cache never leaks between tests.
fn endpoints(chosic: &Mock, lb: &Mock, state: &str) -> Vec<(&'static str, String)> {
    vec![
        ("OCTX_JAM_CHOSIC_API", chosic.base.clone()),
        ("OCTX_JAM_LB_API", lb.base.clone()),
        ("OCTX_JAM_STATE_DIR", state.to_string()),
    ]
}

/// An account with a ListenBrainz user and nothing else: no Last.fm key is
/// present in the document's accounts, and discovery must not need one.
fn account() -> String {
    document(
        r#""jesse": {"listenbrainz": {"user": "automason", "token": "lb-jesse-token"}}"#,
        None,
    )
}

/// The catalogue the CLI tests run against.
fn catalog() -> Catalog {
    Catalog::with(
        &["Seed One", "Seed Two"],
        &[("one", "Seed One"), ("two", "Seed Two")],
        &[
            Track::new("Seed One", "One 1"),
            Track::new("Seed One", "One 2"),
            Track::new("Seed Two", "Two 1"),
        ],
    )
}

/// `discover --output json` against a fresh scratch state directory.
fn discover_json(catalog: &Catalog, extra: &[&str]) -> (Mock, Mock, support::Output) {
    let chosic = catalog.chosic();
    let lb = catalog.listenbrainz();
    let dir = tempfile::tempdir().expect("state dir");
    let mut args = vec!["discover", "--output", "json"];
    args.extend_from_slice(extra);
    let store = Store::with_document(Some(&account()));
    let output = jam_with_env(
        &store,
        &endpoints(&chosic, &lb, dir.path().to_str().expect("path")),
        &[],
        &args,
    );
    (chosic, lb, output)
}

#[test]
fn discover_runs_without_a_lastfm_credential() {
    // The document holds a ListenBrainz user and no `lastfm` field at all; a
    // run that still required one would fail before producing a document.
    let (chosic, _, output) = discover_json(&catalog(), &[]);
    output.ok();

    let value = output.json();
    assert_eq!(value["source"]["source"], "discover");
    assert_eq!(value["source"]["user"], "automason");
    assert!(
        value["entries"].as_array().is_some_and(|a| !a.is_empty()),
        "discovery produced no entries: {value}"
    );
    assert_eq!(calls(&chosic, discovery::RECOMMENDATIONS), 1);
}

#[test]
fn a_seed_artist_skips_the_accounts_top_artists() {
    let catalog = Catalog::with(
        &["Someone Else"],
        &[("one", "Seed One"), ("r", "Reneé Rapp")],
        &[Track::new("Reneé Rapp", "Snow Angel")],
    );
    let (chosic, lb, output) = discover_json(&catalog, &["--seed-artist", "Renee Rapp"]);
    output.ok();
    assert_eq!(output.json()["entries"][0]["title"], "Snow Angel");
    assert_eq!(seed_requests(&chosic), vec!["r".to_string()]);
    assert_eq!(
        lb.route("/1/stats/user/automason/artists").len(),
        0,
        "a seed artist must replace the account's top artists"
    );
}

#[test]
fn seed_artist_and_prompt_together_are_rejected_before_any_request() {
    let (chosic, lb, output) = discover_json(
        &catalog(),
        &["--seed-artist", "Reneé Rapp", "--prompt", "shoegaze"],
    );
    output.failed();
    assert!(
        output.stderr.contains("--seed-artist") || output.stderr.contains("--prompt"),
        "{}",
        output.stderr
    );
    assert_eq!(chosic.count(), 0, "no request may precede the check");
    assert_eq!(lb.count(), 0, "no request may precede the check");
}

#[test]
fn a_prompt_seeds_from_a_genre() {
    let catalog = Catalog {
        tracks: vec![Track::new("Grimes", "Genesis")],
        seedable: vec![("g".to_string(), "Grimes".to_string())],
        ..Catalog::default()
    };
    let chosic = catalog.chosic();
    let lb = catalog.listenbrainz();
    let dir = tempfile::tempdir().expect("state dir");
    let store = Store::with_document(Some(&account()));
    let output = jam_with_env(
        &store,
        &endpoints(&chosic, &lb, dir.path().to_str().expect("path")),
        &[],
        &["discover", "--output", "json", "--prompt", "shoegaze"],
    );
    output.ok();
    assert_eq!(output.json()["entries"][0]["title"], "Genesis");
    let sent = &chosic.route(discovery::RECOMMENDATIONS)[0];
    assert_eq!(sent.query("based_on").as_deref(), Some("genre"));
    assert_eq!(sent.query("genre").as_deref(), Some("shoegaze"));
}

#[test]
fn a_shorter_count_is_asked_for_as_given_and_a_longer_one_is_clamped() {
    let (chosic, _, output) = discover_json(&catalog(), &["--count", "250"]);
    output.ok();
    assert_eq!(limits(&chosic), vec!["100".to_string()]);

    let (chosic, _, output) = discover_json(&catalog(), &["--count", "2"]);
    output.ok();
    assert_eq!(limits(&chosic), vec!["2".to_string()]);
}

#[test]
fn a_spent_allowance_is_reported_and_never_retried() {
    let catalog = Catalog {
        spent: true,
        ..catalog()
    };
    let (chosic, _, output) = discover_json(&catalog, &[]);
    output.failed();
    assert!(
        output.stderr.contains("daily limit reached")
            || output.stderr.contains("generation allowance"),
        "{}",
        output.stderr
    );
    assert!(
        output.stderr.contains("recs") || output.stderr.contains("radio"),
        "the error names a source that spends nothing: {}",
        output.stderr
    );
    assert_eq!(
        calls(&chosic, discovery::RECOMMENDATIONS),
        1,
        "a metered refusal is terminal"
    );
}

// ------------------------------------------- one generation per day

#[test]
fn a_second_run_the_same_day_reuses_the_cached_generation() {
    let catalog = catalog();
    let chosic = catalog.chosic();
    let lb = catalog.listenbrainz();
    let dir = tempfile::tempdir().expect("state dir");
    let state = dir.path().to_str().expect("path");
    let store = Store::with_document(Some(&account()));

    let first = jam_with_env(
        &store,
        &endpoints(&chosic, &lb, state),
        &[],
        &["discover", "--output", "json"],
    );
    first.ok();

    let second = jam_with_env(
        &store,
        &endpoints(&chosic, &lb, state),
        &[],
        &["discover", "--output", "json"],
    );
    second.ok();

    assert_eq!(
        calls(&chosic, discovery::RECOMMENDATIONS),
        1,
        "the second run must reuse the day's generation rather than spend another"
    );
    assert_eq!(
        first.json()["entries"],
        second.json()["entries"],
        "a cached run reports the same playlist"
    );
    assert_eq!(
        lb.route("/1/stats/user/automason/artists").len(),
        1,
        "a cache hit reads no seed either"
    );
}

#[test]
fn a_cached_run_of_a_different_day_spends_a_new_generation() {
    // The cache is keyed by the run's UTC date, so a stale day cannot be served.
    let catalog = catalog();
    let chosic = catalog.chosic();
    let lb = catalog.listenbrainz();
    let dir = tempfile::tempdir().expect("state dir");
    let state = dir.path().to_str().expect("path");
    let store = Store::with_document(Some(&account()));

    let first = jam_with_env(
        &store,
        &endpoints(&chosic, &lb, state),
        &[],
        &["discover", "--output", "json"],
    );
    first.ok();
    assert_eq!(calls(&chosic, discovery::RECOMMENDATIONS), 1);

    // Age the cached entry, as a day's passing would: keep the listener and
    // entries, move the date back. Each listener has its own slot.
    let cache = std::path::Path::new(state).join("discovery-day.json");
    let text = std::fs::read_to_string(&cache).expect("read the day cache");
    let mut document: serde_json::Value =
        serde_json::from_str(&text).expect("the day cache is JSON");
    let generation = &mut document["listeners"]["automason"];
    assert!(
        generation["date"].is_string(),
        "the cache records the date it was generated on: {document}"
    );
    generation["date"] = serde_json::Value::String("1970-01-01".to_string());
    std::fs::write(&cache, document.to_string()).expect("age the cache");

    let second = jam_with_env(
        &store,
        &endpoints(&chosic, &lb, state),
        &[],
        &["discover", "--output", "json"],
    );
    second.ok();
    assert_eq!(
        calls(&chosic, discovery::RECOMMENDATIONS),
        2,
        "a new day generates again"
    );
}

#[test]
fn an_inspection_shares_the_days_generation_without_recording_a_delivery() {
    let catalog = catalog();
    let chosic = catalog.chosic();
    let lb = catalog.listenbrainz();
    let dir = tempfile::tempdir().expect("state dir");
    let state = dir.path().to_str().expect("path");
    let store = Store::with_document(Some(&account()));

    // A JSON run: no playlist, no delivery record, but the generation is
    // generated and cached.
    let output = jam_with_env(
        &store,
        &endpoints(&chosic, &lb, state),
        &[],
        &["discover", "--output", "json"],
    );
    output.ok();
    assert!(
        !std::path::Path::new(state)
            .join("discovery-state.json")
            .exists(),
        "an inspection records no delivery"
    );

    // The same day's delivery reuses it rather than spending a second one.
    let output = jam_with_env(
        &store,
        &endpoints(&chosic, &lb, state),
        &[],
        &["discover", "--output", "json"],
    );
    output.ok();
    assert_eq!(calls(&chosic, discovery::RECOMMENDATIONS), 1);
}

// ---------------------------------------------------- playlist naming

#[test]
fn the_dated_default_names_one_playlist_per_utc_day() {
    let name = octx_jam::sync::default_playlist("discover", "2025-10-13");
    assert_eq!(name, "Discovery 2025-10-13");
    assert_eq!(
        name,
        octx_jam::sync::default_playlist("discover", "2025-10-13"),
        "the same date must always derive the same name"
    );
    assert_ne!(
        name,
        octx_jam::sync::default_playlist("discover", "2025-10-14"),
        "a different day must name a different playlist"
    );
}
