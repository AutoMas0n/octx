//! The Chosic-backed discovery source, driven against a mock service.
//!
//! These call the library's discovery function directly rather than the binary,
//! because the rules below — the seed cap, the exact-name match, the one
//! generation, the interleave, the exclusion — are the source's own, so they are
//! asserted where they live. What a run writes to a sink is a property of the
//! orchestration and is covered with it.

mod support;

use std::collections::HashSet;
use std::time::Duration;

use support::discovery::{self, Catalog, Track, calls, limits, seed_requests};
use support::{Mock, Response};

use octx_jam::config::Config;
use octx_jam::discover::{self, Discovered, MAX_COUNT, MAX_SEEDS, Seed};
use octx_jam::http::Http;

const USER: &str = "automason";

/// The two fakes a run talks to, and a client pointed at both.
struct Fakes {
    chosic: Mock,
    lb: Mock,
}

impl Fakes {
    fn start(catalog: &Catalog) -> Self {
        Self {
            chosic: catalog.chosic(),
            lb: catalog.listenbrainz(),
        }
    }

    fn http(&self) -> Http {
        let cfg = Config {
            chosic_api: self.chosic.base.clone(),
            lb_api: self.lb.base.clone(),
            other_interval: Duration::ZERO,
            ..Config::default()
        };
        Http::new(cfg).expect("build an HTTP client")
    }
}

/// The titles a discovery result holds, in order.
fn titles(discovered: &Discovered) -> Vec<String> {
    match discovered {
        Discovered::Ready(entries) => entries.iter().map(|entry| entry.title.clone()).collect(),
        Discovered::Nothing => Vec::new(),
    }
}

/// Run the source and return what it produced, kept next to the fake Chosic so
/// a test can assert on what was asked.
async fn run(
    catalog: &Catalog,
    seed: &Seed,
    count: Option<usize>,
    remembered: &HashSet<String>,
) -> (Mock, Discovered) {
    let fakes = Fakes::start(catalog);
    let discovered = discover::discover(&fakes.http(), USER, seed, count, remembered)
        .await
        .expect("run the discovery source");
    (fakes.chosic, discovered)
}

/// A catalogue seeding two artists, each with the given tracks.
fn two_seed_catalog(tracks: &[Track]) -> Catalog {
    Catalog::with(
        &["Seed One", "Seed Two"],
        &[("one", "Seed One"), ("two", "Seed Two")],
        tracks,
    )
}

// ------------------------------------------------------- seeding

#[tokio::test]
async fn the_accounts_top_artists_become_the_seeds() {
    let catalog = two_seed_catalog(&[
        Track::new("Seed One", "One 1"),
        Track::new("Seed Two", "Two 1"),
    ]);

    let (chosic, discovered) = run(&catalog, &Seed::Account, Some(10), &HashSet::new()).await;
    let mut titles = titles(&discovered);
    titles.sort();
    assert_eq!(titles, vec!["One 1", "Two 1"]);

    // One generation for the whole run, carrying both seeds by id.
    assert_eq!(calls(&chosic, discovery::RECOMMENDATIONS), 1);
    assert_eq!(seed_requests(&chosic), vec!["one,two".to_string()]);
}

#[tokio::test]
async fn a_seed_artist_replaces_the_account_and_skips_its_listening() {
    let catalog = Catalog::with(
        &["Someone Else"],
        &[("r", "Reneé Rapp")],
        &[Track::new("Reneé Rapp", "Snow Angel")],
    );

    let (chosic, discovered) = run(
        &catalog,
        &Seed::Artist("Renee Rapp".to_string()),
        Some(10),
        &HashSet::new(),
    )
    .await;
    assert_eq!(titles(&discovered), vec!["Snow Angel"]);
    assert_eq!(seed_requests(&chosic), vec!["r".to_string()]);
}

#[tokio::test]
async fn a_genre_seed_is_sent_as_a_genre_and_needs_no_artist() {
    // A genre runs as a genre: no artist search happens at all.
    let catalog = Catalog {
        spent: false,
        ..Catalog::default()
    };
    let fakes = Fakes::start(&catalog);
    // The fake answers `empty result` for a genre with no candidates, which is
    // the refusal this test wants to observe the shape of.
    let error = discover::discover(
        &fakes.http(),
        USER,
        &Seed::Genre("shoegaze".to_string()),
        Some(10),
        &HashSet::new(),
    )
    .await
    .expect_err("a genre with no candidates reports why");
    assert!(error.to_string().contains("nothing was written"), "{error}");
    assert_eq!(calls(&fakes.chosic, discovery::SEARCH), 0);

    let sent = &fakes.chosic.route(discovery::RECOMMENDATIONS)[0];
    assert_eq!(sent.query("based_on").as_deref(), Some("genre"));
    assert_eq!(sent.query("genre").as_deref(), Some("shoegaze"));
    assert_eq!(sent.query("seed_artists"), None);
}

// -------------------------------------------------- exact-name matching

#[tokio::test]
async fn a_seed_chosic_cannot_match_is_dropped_not_substituted() {
    // Search is fuzzy: it answers Silver Mt. Zion and Godspeed! for a name it
    // does not hold. Seeding from a band the listener never named would be
    // worse than seeding from four of five, so the miss is dropped.
    let catalog = Catalog::with(
        &["Godspeed You! Black Emperor", "Seed One"],
        &[("one", "Seed One"), ("s", "Silver Mt. Zion")],
        &[Track::new("Seed One", "One 1")],
    );

    let (chosic, discovered) = run(&catalog, &Seed::Account, Some(10), &HashSet::new()).await;
    assert_eq!(titles(&discovered), vec!["One 1"]);
    assert_eq!(
        seed_requests(&chosic),
        vec!["one".to_string()],
        "only the matched seed is sent"
    );
}

#[tokio::test]
async fn a_run_whose_seeds_all_miss_names_the_seeds_it_tried() {
    let catalog = Catalog::with(
        &["Godspeed You! Black Emperor"],
        &[("s", "Silver Mt. Zion")],
        &[Track::new("Silver Mt. Zion", "Built Then Burnt")],
    );

    let fakes = Fakes::start(&catalog);
    let error = discover::discover(
        &fakes.http(),
        USER,
        &Seed::Account,
        Some(10),
        &HashSet::new(),
    )
    .await
    .expect_err("nothing to seed from");
    let message = error.to_string();
    assert!(message.contains("Godspeed You! Black Emperor"), "{message}");
    assert!(message.contains("dropped"), "{message}");
    // Nothing metered was spent on a run that had no seed.
    assert_eq!(calls(&fakes.chosic, discovery::RECOMMENDATIONS), 0);
}

#[tokio::test]
async fn a_seed_artist_that_misses_reports_it_rather_than_asking() {
    let catalog = Catalog::with(&[], &[("x", "Someone")], &[Track::new("Someone", "Track")]);
    let fakes = Fakes::start(&catalog);
    let error = discover::discover(
        &fakes.http(),
        USER,
        &Seed::Artist("Nobody At All".to_string()),
        Some(5),
        &HashSet::new(),
    )
    .await
    .expect_err("nothing to seed from");
    assert!(error.to_string().contains("Nobody At All"), "{error}");
    assert_eq!(calls(&fakes.chosic, discovery::RECOMMENDATIONS), 0);
}

// -------------------------------------------------- reading the seeds

/// A ListenBrainz whose artist statistics answer with `status` and `body`.
fn statistics(status: u16, body: &'static str) -> Mock {
    Mock::start(move |request| {
        if request.route().starts_with("/1/stats/user/") {
            return Response::status(status, body);
        }
        Response::status(404, r#"{"error":"no such route"}"#)
    })
}

/// A config pointing ListenBrainz at the mock, for the client-level tests.
fn listenbrainz_config(base: &str) -> Config {
    Config {
        lb_api: base.to_string(),
        other_interval: Duration::ZERO,
        ..Config::default()
    }
}

#[tokio::test]
async fn a_users_most_played_artists_are_read_in_rank_order() {
    let mock = statistics(
        200,
        r#"{"payload":{"artists":[
            {"artist_mbid":"1","artist_name":"Dua Lipa","listen_count":46},
            {"artist_mbid":null,"artist_name":"Zedd","listen_count":34},
            {"artist_mbid":"2","artist_name":"Dua Lipa","listen_count":12},
            {"artist_mbid":"3","artist_name":null,"listen_count":5}
        ]}}"#,
    );
    let http = Http::new(listenbrainz_config(&mock.base)).expect("http");

    let names = octx_jam::lb::top_artists(&http, USER, 5, discover::SEED_RANGE)
        .await
        .expect("read the statistics")
        .expect("a user with listens");

    // Rank order is kept, and a name repeated under two credits is one seed.
    assert_eq!(names, vec!["Dua Lipa".to_string(), "Zedd".to_string()]);
    let request = &mock.route("/1/stats/user/automason/artists")[0];
    assert_eq!(request.query("count").as_deref(), Some("5"));
    assert_eq!(
        request.query("range").as_deref(),
        Some(discover::SEED_RANGE),
        "the window is the one the source asked for"
    );
}

#[tokio::test]
async fn a_user_with_no_listens_answers_nothing_rather_than_failing() {
    // ListenBrainz answers 204 for a user it knows with nothing to report,
    // which is a different thing from an unknown user.
    let mock = statistics(204, "");
    let http = Http::new(listenbrainz_config(&mock.base)).expect("http");
    let names = octx_jam::lb::top_artists(&http, USER, 5, discover::SEED_RANGE)
        .await
        .expect("204 is not an error");
    assert_eq!(names, None);
}

#[tokio::test]
async fn an_unknown_user_is_reported_as_such() {
    let mock = statistics(404, r#"{"code":404,"error":"Cannot find user: nobody"}"#);
    let http = Http::new(listenbrainz_config(&mock.base)).expect("http");
    let error = octx_jam::lb::top_artists(&http, "nobody", 5, discover::SEED_RANGE)
        .await
        .expect_err("an unknown user is an error");
    assert!(error.to_string().contains("nobody"), "{error}");
}

// ------------------------------------------------------- exclusion

#[tokio::test]
async fn an_already_played_candidate_is_excluded() {
    let mut catalog = two_seed_catalog(&[
        Track::new("Seed One", "Known"),
        Track::new("Seed One", "Fresh"),
    ]);
    catalog.listens = vec![("Seed One".to_string(), "Known".to_string())];

    let (_, discovered) = run(&catalog, &Seed::Account, Some(10), &HashSet::new()).await;
    assert_eq!(titles(&discovered), vec!["Fresh"]);
}

#[tokio::test]
async fn the_exclusion_matches_case_insensitively() {
    let mut catalog = two_seed_catalog(&[Track::new("Seed One", "Known Track")]);
    catalog.listens = vec![("seed one".to_string(), "known track".to_string())];

    let (_, discovered) = run(&catalog, &Seed::Account, Some(10), &HashSet::new()).await;
    assert_eq!(discovered, Discovered::Nothing);
}

#[tokio::test]
async fn a_remembered_track_is_not_delivered_again() {
    let catalog = two_seed_catalog(&[
        Track::new("Seed One", "A One"),
        Track::new("Seed Two", "B One"),
    ]);
    let remembered: HashSet<String> = [discover::exclusion_key("Seed One", "A One")]
        .into_iter()
        .collect();

    let (_, discovered) = run(&catalog, &Seed::Account, Some(10), &remembered).await;
    let titles = titles(&discovered);
    assert!(!titles.contains(&"A One".to_string()), "{titles:?}");
    assert!(titles.contains(&"B One".to_string()), "{titles:?}");
}

#[tokio::test]
async fn the_listening_is_read_once_per_run() {
    let catalog = two_seed_catalog(&[Track::new("Seed One", "One 1")]);
    let fakes = Fakes::start(&catalog);
    discover::discover(
        &fakes.http(),
        USER,
        &Seed::Account,
        Some(10),
        &HashSet::new(),
    )
    .await
    .expect("run");
    assert_eq!(
        fakes.lb.route("/1/user/automason/listens").len(),
        1,
        "one exclusion read for the whole run"
    );
}

// ---------------------------------------------------- nothing to give

#[tokio::test]
async fn an_account_with_no_listening_has_nothing_to_seed_from() {
    let catalog = Catalog::default();
    let fakes = Fakes::start(&catalog);
    let discovered = discover::discover(
        &fakes.http(),
        USER,
        &Seed::Account,
        Some(10),
        &HashSet::new(),
    )
    .await
    .expect("run");
    assert_eq!(discovered, Discovered::Nothing);
    // Nothing was metered: no seed was resolved, so nothing was asked.
    assert_eq!(calls(&fakes.chosic, discovery::RECOMMENDATIONS), 0);

    // The message names the service the seeds came from, the user it looked
    // at, and both ways to seed from something else instead.
    let message = discover::no_listening(USER);
    assert!(message.contains("ListenBrainz"), "{message}");
    assert!(message.contains(USER), "{message}");
    for remedy in ["--seed-artist", "--prompt"] {
        assert!(message.contains(remedy), "{message} is missing {remedy}");
    }
}

// -------------------------------------------------------------- caps

#[tokio::test]
async fn the_seed_cap_bounds_the_artists_that_reach_the_generator() {
    // More top artists than the cap allows: a run that ignored it would send
    // every one of them.
    let names: Vec<String> = (0..40).map(|index| format!("Seed {index}")).collect();
    let named: Vec<&str> = names.iter().map(String::as_str).collect();
    let artists: Vec<(String, String)> = (0..40)
        .map(|index| (format!("id{index}"), format!("Seed {index}")))
        .collect();
    let artist_refs: Vec<(&str, &str)> = artists
        .iter()
        .map(|(id, name)| (id.as_str(), name.as_str()))
        .collect();
    let catalog = Catalog::with(&named, &artist_refs, &[Track::new("Seed 0", "Zero")]);

    let (chosic, _) = run(&catalog, &Seed::Account, Some(25), &HashSet::new()).await;
    let sent = &seed_requests(&chosic)[0];
    assert_eq!(
        sent.split(',').count(),
        MAX_SEEDS,
        "one generation may carry at most {MAX_SEEDS} seeds: {sent}"
    );
}

#[tokio::test]
async fn the_count_is_clamped_to_one_generation() {
    let catalog = two_seed_catalog(&[Track::new("Seed One", "One 1")]);
    let (chosic, _) = run(&catalog, &Seed::Account, Some(250), &HashSet::new()).await;
    assert_eq!(limits(&chosic), vec![MAX_COUNT.to_string()]);
}
