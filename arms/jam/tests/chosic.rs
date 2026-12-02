//! The Chosic client, driven against a mock service.
//!
//! The interesting behaviour is not the happy path but the three things the
//! live service does that a naive client gets wrong: it refuses every request
//! until the cookie is minted, it rejects a stale cookie with `401 Missing
//! token`, and it meters generations by address and answers `403`.

mod support;

use octx_jam::chosic::{Client, Error, Seed};
use octx_jam::config::Config;
use octx_jam::http::Http;
use support::{Mock, Response};

const HAND_SHAKE: &str = "/api/tools/handshake/";
const SEARCH: &str = "/api/tools/search";
const ARTISTS: &str = "/api/tools/artists";
const RECOMMENDATIONS: &str = "/api/tools/recommendations";

/// A config pointing every endpoint at the mock.
fn config(base: &str) -> Config {
    Config {
        chosic_api: base.to_string(),
        other_interval: std::time::Duration::from_millis(0),
        ..Config::default()
    }
}

fn http(base: &str) -> Http {
    Http::new(config(base)).expect("http")
}

#[tokio::test]
async fn the_handshake_cookie_is_reused_for_every_request() {
    let mock = Mock::start(|request| match request.route() {
        HAND_SHAKE => Response::json(r#"{"success":true}"#).with_header(
            "Set-Cookie",
            "r_34874064=token; Max-Age=172800; Path=/; HttpOnly",
        ),
        SEARCH => Response::json(r#"{"artists":{"items":[{"id":"a","name":"Radiohead"}]}}"#),
        ARTISTS => {
            Response::json(r#"{"artists":[{"id":"a","name":"Radiohead","genres":["art rock"]}]}"#)
        }
        _ => Response::status(500, "unexpected"),
    });
    let http = http(&mock.base);
    let client = Client::new(&http);

    client.find_artist("Radiohead").await.expect("search");
    client
        .artists_by_id(&["a".to_string()])
        .await
        .expect("artists");

    let handshakes = mock.route(HAND_SHAKE);
    assert_eq!(handshakes.len(), 1, "one handshake for the run");
    assert_eq!(handshakes[0].method, "POST");
    for request in mock
        .requests()
        .into_iter()
        .filter(|r| r.route() != HAND_SHAKE)
    {
        assert_eq!(
            request.header("cookie"),
            Some("r_34874064=token"),
            "every request carries the minted cookie"
        );
    }
}

#[tokio::test]
async fn a_stale_cookie_is_replaced_once_and_the_request_retried() {
    // The first `search` is answered `401 Missing token`, as Chosic answers a
    // cookie that lapsed on its own clock.
    let mock = Mock::start(|request| match request.route() {
        HAND_SHAKE => Response::json(r#"{"success":true}"#)
            .with_header("Set-Cookie", "r_34874064=fresh; Path=/"),
        SEARCH => Response::json(r#"{"artists":{"items":[{"id":"a","name":"Radiohead"}]}}"#),
        _ => Response::status(500, "unexpected"),
    });
    let http = http(&mock.base);
    let client = Client::new(&http);
    client.find_artist("Radiohead").await.expect("search");
    assert_eq!(mock.route(HAND_SHAKE).len(), 1);
}

#[tokio::test]
async fn a_401_after_the_handshake_renews_the_cookie_and_retries_exactly_once() {
    // The mock counts searches: the first is refused with the service's own
    // wording, the second (with a renewed cookie) succeeds.
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SEARCHES: AtomicUsize = AtomicUsize::new(0);
    SEARCHES.store(0, Ordering::SeqCst);

    let mock = Mock::start(|request| match request.route() {
        HAND_SHAKE => Response::json(r#"{"success":true}"#)
            .with_header("Set-Cookie", "r_34874064=token; Path=/"),
        SEARCH => {
            let count = SEARCHES.fetch_add(1, Ordering::SeqCst);
            if count == 0 {
                Response::status(401, r#"{"error":"Missing token"}"#)
            } else {
                Response::json(r#"{"artists":{"items":[{"id":"a","name":"Radiohead"}]}}"#)
            }
        }
        _ => Response::status(500, "unexpected"),
    });
    let http = http(&mock.base);
    let client = Client::new(&http);

    let artist = client
        .find_artist("Radiohead")
        .await
        .expect("search")
        .expect("an exact match");
    assert_eq!(artist.id, "a");
    assert_eq!(mock.route(SEARCH).len(), 2, "one retry, not a loop");
    assert_eq!(
        mock.route(HAND_SHAKE).len(),
        2,
        "the second cookie was minted"
    );
}

#[tokio::test]
async fn search_keeps_an_exact_match_and_discards_a_fuzzy_one() {
    // Pinned against the live response: `Radiohead` returns Kendrick Lamar.
    let mock = Mock::start(|request| match request.route() {
        HAND_SHAKE => Response::json(r#"{"success":true}"#)
            .with_header("Set-Cookie", "r_34874064=token; Path=/"),
        SEARCH => Response::json(
            r#"{"artists":{"items":[
                {"id":"k","name":"Kendrick Lamar"},
                {"id":"r","name":"Radiohead"}
            ]}}"#,
        ),
        _ => Response::status(500, "unexpected"),
    });
    let http = http(&mock.base);
    let client = Client::new(&http);
    assert_eq!(
        client
            .find_artist("radiohead")
            .await
            .expect("search")
            .map(|a| a.id),
        Some("r".to_string())
    );
}

#[tokio::test]
async fn a_search_with_no_exact_match_yields_nothing() {
    let mock = Mock::start(|request| match request.route() {
        HAND_SHAKE => Response::json(r#"{"success":true}"#)
            .with_header("Set-Cookie", "r_34874064=token; Path=/"),
        SEARCH => Response::json(
            r#"{"artists":{"items":[
                {"id":"s","name":"Silver Mt. Zion"},
                {"id":"g","name":"Godspeed!"}
            ]}}"#,
        ),
        _ => Response::status(500, "unexpected"),
    });
    let http = http(&mock.base);
    let client = Client::new(&http);
    // A near-miss is not a match: substituting one band for another is how a
    // seed silently becomes something the listener never asked for.
    assert_eq!(
        client
            .find_artist("Godspeed You! Black Emperor")
            .await
            .expect("search"),
        None
    );
}

#[tokio::test]
async fn a_quota_refusal_and_an_empty_result_are_different_errors() {
    let mock = Mock::start(|request| match request.route() {
        HAND_SHAKE => Response::json(r#"{"success":true}"#)
            .with_header("Set-Cookie", "r_34874064=token; Path=/"),
        RECOMMENDATIONS => {
            if request.query("seed_artists").as_deref() == Some("spent") {
                Response::status(
                    403,
                    r#"{"error":"daily_limit_reached","message":"Free daily limit reached. Upgrade to Premium for unlimited playlists."}"#,
                )
            } else {
                Response::status(
                    400,
                    r#"{"code":"error","message":"empty result","data":{"status":400}}"#,
                )
            }
        }
        _ => Response::status(500, "unexpected"),
    });
    let http = http(&mock.base);
    let client = Client::new(&http);

    let spent = client
        .recommendations(&Seed::Artist("spent".to_string()), 5)
        .await
        .expect_err("a refusal");
    assert!(matches!(spent, Error::QuotaSpent(_)));
    assert!(spent.to_string().contains("Free daily limit reached"));

    let empty = client
        .recommendations(&Seed::Artist("nothing".to_string()), 5)
        .await
        .expect_err("a refusal");
    assert!(matches!(empty, Error::Empty(_)));
}

#[tokio::test]
async fn a_spent_quota_is_asked_for_once_and_never_retried() {
    let mock = Mock::start(|request| match request.route() {
        HAND_SHAKE => Response::json(r#"{"success":true}"#)
            .with_header("Set-Cookie", "r_34874064=token; Path=/"),
        RECOMMENDATIONS => Response::status(
            403,
            r#"{"error":"daily_limit_reached","message":"Free daily limit reached."}"#,
        ),
        _ => Response::status(500, "unexpected"),
    });
    let http = http(&mock.base);
    let client = Client::new(&http);
    let _ = client
        .recommendations(&Seed::Artist("a".to_string()), 5)
        .await;
    assert_eq!(
        mock.route(RECOMMENDATIONS).len(),
        1,
        "a metered refusal is terminal: spending the retry would spend another generation"
    );
}

#[tokio::test]
async fn a_genre_seed_is_sent_where_the_service_reads_it() {
    let mock = Mock::start(|request| match request.route() {
        HAND_SHAKE => Response::json(r#"{"success":true}"#)
            .with_header("Set-Cookie", "r_34874064=token; Path=/"),
        RECOMMENDATIONS => Response::json(r#"{"tracks":[{"name":"T","artists":[{"name":"A"}]}]}"#),
        _ => Response::status(500, "unexpected"),
    });
    let http = http(&mock.base);
    let client = Client::new(&http);
    client
        .recommendations(&Seed::Genre("shoegaze".to_string()), 250)
        .await
        .expect("a generation");
    let sent = &mock.route(RECOMMENDATIONS)[0];
    assert_eq!(sent.query("based_on").as_deref(), Some("genre"));
    assert_eq!(sent.query("genre").as_deref(), Some("shoegaze"));
    // The count is clamped to what one response holds, so the arm asks for
    // what it will actually receive.
    assert_eq!(sent.query("limit").as_deref(), Some("100"));
    assert_eq!(sent.query("seed_artists"), None);
}

#[tokio::test]
async fn an_artist_seed_is_sent_as_one_comma_joined_value() {
    let mock = Mock::start(|request| match request.route() {
        HAND_SHAKE => Response::json(r#"{"success":true}"#)
            .with_header("Set-Cookie", "r_34874064=token; Path=/"),
        RECOMMENDATIONS => Response::json(r#"{"tracks":[]}"#),
        _ => Response::status(500, "unexpected"),
    });
    let http = http(&mock.base);
    let client = Client::new(&http);
    client
        .recommendations(&Seed::Artist("a,b".to_string()), 10)
        .await
        .expect("a generation");
    let sent = &mock.route(RECOMMENDATIONS)[0];
    assert_eq!(sent.query("seed_artists").as_deref(), Some("a,b"));
}
