//! A fake Chosic and ListenBrainz, sized for the discovery tests.
//!
//! The discovery source reads ListenBrainz for its seeds and its exclusion set
//! and Chosic for its candidates, so a test needs both answering. Keeping the
//! two fakes here means the three discovery test files agree on the shapes,
//! which is the whole point: every one of them is pinned against a live body.

#![allow(dead_code)]

use serde_json::{Value, json};

use super::{Mock, Response};

/// The path the handshake answers on, cookie and all.
pub const HANDSHAKE: &str = "/api/tools/handshake/";
/// The path a name search answers on.
pub const SEARCH: &str = "/api/tools/search";
/// The path the metered generation answers on.
pub const RECOMMENDATIONS: &str = "/api/tools/recommendations";

/// One candidate a generation can return.
#[derive(Debug, Clone)]
pub struct Track {
    /// The artist credit.
    pub artist: String,
    /// The track title.
    pub title: String,
    /// The ISRC, when the catalogue knows one.
    pub isrc: Option<String>,
}

impl Track {
    /// A candidate with no ISRC.
    pub fn new(artist: &str, title: &str) -> Self {
        Self {
            artist: artist.to_string(),
            title: title.to_string(),
            isrc: None,
        }
    }

    /// A candidate carrying an ISRC.
    pub fn with_isrc(artist: &str, title: &str, isrc: &str) -> Self {
        Self {
            isrc: Some(isrc.to_string()),
            ..Self::new(artist, title)
        }
    }
}

/// What the two fakes serve.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    /// The artists ListenBrainz reports as most played, most-played first.
    pub top_artists: Vec<String>,
    /// The artists Chosic's search knows, as `(id, name)`.
    pub artists: Vec<(String, String)>,
    /// The artists a generation may return, as `(id, name)`.
    pub seedable: Vec<(String, String)>,
    /// The candidates a generation returns.
    pub tracks: Vec<Track>,
    /// The tracks ListenBrainz reports as already played.
    pub listens: Vec<(String, String)>,
    /// Whether the day's generation allowance is spent.
    pub spent: bool,
}

impl Catalog {
    /// A catalogue with the given played tracks and candidates.
    pub fn with(top_artists: &[&str], artists: &[(&str, &str)], tracks: &[Track]) -> Self {
        Self {
            top_artists: top_artists.iter().map(|name| name.to_string()).collect(),
            artists: artists
                .iter()
                .map(|(id, name)| (id.to_string(), name.to_string()))
                .collect(),
            seedable: artists
                .iter()
                .map(|(id, name)| (id.to_string(), name.to_string()))
                .collect(),
            tracks: tracks.to_vec(),
            ..Self::default()
        }
    }

    /// The catalogue as a mock Chosic.
    pub fn chosic(&self) -> Mock {
        let catalog = self.clone();
        Mock::start(move |request| match request.route() {
            HANDSHAKE => Response::json(r#"{"success":true}"#).with_header(
                "Set-Cookie",
                "r_34874064=token; Max-Age=172800; Path=/; HttpOnly",
            ),
            SEARCH => {
                // Search is fuzzy: it answers with everything it has and lets
                // the client keep the exact match, which is how the live
                // service behaves and what makes a drop testable.
                let items: Vec<Value> = catalog
                    .artists
                    .iter()
                    .map(|(id, name)| json!({ "id": id, "name": name }))
                    .collect();
                Response::json(json!({ "artists": { "items": items } }).to_string())
            }
            RECOMMENDATIONS => {
                if catalog.spent {
                    return Response::status(
                        403,
                        r#"{"error":"daily_limit_reached","message":"Free daily limit reached. Upgrade to Premium for unlimited playlists."}"#,
                    );
                }
                let seeds: Vec<String> = request
                    .query("seed_artists")
                    .unwrap_or_default()
                    .split(',')
                    .map(str::to_string)
                    .collect();
                let limit = request
                    .query("limit")
                    .and_then(|limit| limit.parse::<usize>().ok())
                    .unwrap_or(usize::MAX);
                // A genre generation carries no seed artists, so it is not
                // narrowed by them: every candidate is fair game.
                let by_genre = request.query("based_on").as_deref() == Some("genre");
                let items: Vec<Value> = catalog
                    .tracks
                    .iter()
                    .filter(|track| {
                        if by_genre {
                            return true;
                        }
                        let artist = catalog
                            .seedable
                            .iter()
                            .find(|(_, name)| name == &track.artist)
                            .map(|(id, _)| id.clone());
                        artist.is_some_and(|id| seeds.contains(&id))
                    })
                    .take(limit)
                    .map(|track| {
                        let mut item = json!({
                            "id": format!("t-{}-{}", track.artist, track.title),
                            "name": track.title,
                            "artists": [{ "name": track.artist }],
                            "duration_ms": 214_000u64,
                        });
                        if let Some(isrc) = &track.isrc {
                            item["isrc"] = json!(isrc);
                        }
                        item
                    })
                    .collect();
                if items.is_empty() {
                    return Response::status(
                        400,
                        r#"{"code":"error","message":"empty result","data":{"status":400}}"#,
                    );
                }
                Response::json(json!({ "tracks": items }).to_string())
            }
            _ => Response::status(404, r#"{"error":"no such route"}"#),
        })
    }

    /// The catalogue as a mock ListenBrainz.
    pub fn listenbrainz(&self) -> Mock {
        let catalog = self.clone();
        Mock::start(move |request| {
            let path = request.route().to_string();
            if path.starts_with("/1/stats/user/") {
                if catalog.top_artists.is_empty() {
                    return Response::no_content();
                }
                let count = request
                    .query("count")
                    .and_then(|count| count.parse::<usize>().ok())
                    .unwrap_or(usize::MAX);
                let artists: Vec<Value> = catalog
                    .top_artists
                    .iter()
                    .take(count)
                    .map(|name| json!({ "artist_name": name, "artist_mbid": null, "listen_count": 5 }))
                    .collect();
                return Response::json(json!({ "payload": { "artists": artists } }).to_string());
            }
            if path.starts_with("/1/user/") && path.ends_with("/listens") {
                let listens: Vec<Value> = catalog
                    .listens
                    .iter()
                    .map(|(artist, title)| {
                        json!({
                            "listened_at": 1_760_013_000i64,
                            "track_metadata": { "artist_name": artist, "track_name": title }
                        })
                    })
                    .collect();
                return Response::json(json!({ "payload": { "listens": listens } }).to_string());
            }
            Response::status(404, r#"{"error":"no such route"}"#)
        })
    }
}

/// How many times the mock was asked for one route.
pub fn calls(mock: &Mock, route: &str) -> usize {
    mock.route(route).len()
}

/// The `seed_artists` each generation asked for, in order.
pub fn seed_requests(mock: &Mock) -> Vec<String> {
    mock.route(RECOMMENDATIONS)
        .into_iter()
        .filter_map(|request| request.query("seed_artists"))
        .collect()
}

/// The limit each generation asked for, in order.
pub fn limits(mock: &Mock) -> Vec<String> {
    mock.route(RECOMMENDATIONS)
        .into_iter()
        .filter_map(|request| request.query("limit"))
        .collect()
}
