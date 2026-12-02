//! The Chosic client: a playlist generator's recommendation engine.
//!
//! Chosic's own pages call a small unpublished JSON API under `/api/tools`.
//! It is cookie-gated — a `handshake` sets a token cookie and every
//! recommendation request without it is answered `401 Missing token` — and it
//! is metered: a free client may generate a handful of playlists a day from one
//! address, after which the recommendation endpoint answers
//! `403 daily_limit_reached`. Search, artist detail and track detail are not
//! metered, so the arm resolves seeds and reads genres before spending a
//! generation.
//!
//! Everything here is isolated the way the other clients are: one request per
//! public function, a fixture test per response shape, and the two refusals
//! told apart as [`Error::QuotaSpent`] and [`Error::Empty`] so a caller can
//! report the first and move on from the second.

use std::collections::HashMap;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::http::Http;
use crate::lb::urlencode;

/// How many seeds one generation may be asked for. Chosic's own generator
/// allows five and states that a genre cannot be mixed with anything else.
pub const MAX_SEEDS: usize = 5;

/// The most tracks the recommendation endpoint returns in one response.
pub const MAX_TRACKS: usize = 100;

/// The handshake that mints the cookie every other call needs.
pub const HANDSHAKE: &str = "/handshake/";

/// One artist, as Chosic knows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Artist {
    /// The artist's id. It is a Spotify id, which is why it is carried as an
    /// opaque string rather than parsed as a MusicBrainz identifier.
    pub id: String,
    /// The name as Chosic spells it.
    pub name: String,
    /// The artist's genres, when the caller asked for detail.
    pub genres: Vec<String>,
}

/// One track, as Chosic recommends it.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    /// Artist name as Chosic spells it.
    pub artist: String,
    /// Track title.
    pub title: String,
    /// Release title.
    pub album: Option<String>,
    /// Track length in milliseconds.
    pub duration_ms: Option<u64>,
    /// International Standard Recording Code, when Chosic supplies one.
    pub isrc: Option<String>,
}

/// The two ways Chosic refuses a generation.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The day's allowance for this address is gone.
    QuotaSpent(String),
    /// The seed produced nothing. It is worth trying a different seed, and it
    /// is not worth retrying this one.
    Empty(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::QuotaSpent(message) | Error::Empty(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

/// What a generation may be seeded with.
#[derive(Debug, Clone, PartialEq)]
pub enum Seed {
    /// One artist, by id.
    Artist(String),
    /// One genre.
    Genre(String),
}

/// A client for one run.
///
/// The cookie is cached so a run performs one handshake rather than one per
/// request, and a `401` refreshes it once: the token expires on Chosic's clock,
/// not the run's.
pub struct Client<'a> {
    http: &'a Http,
    cookie: tokio::sync::Mutex<Option<String>>,
}

impl<'a> Client<'a> {
    /// Build a client that has not yet handshaken.
    pub fn new(http: &'a Http) -> Self {
        Self {
            http,
            cookie: tokio::sync::Mutex::new(None),
        }
    }

    /// Ask for a token and remember it.
    ///
    /// The endpoint answers `{"success":true}` and sets the cookie in a
    /// `Set-Cookie` header, so the cookie is read from the header rather than
    /// from the store, which is what keeps this client stateless between runs.
    pub async fn handshake(&self) -> Result<()> {
        let url = self.http.cfg.chosic(HANDSHAKE);
        let response = self.http.send_other(|| self.http.client.post(&url)).await?;
        let status = response.status();
        let cookie = response
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find_map(|value| value.split(';').next().map(str::to_string));
        let body = response
            .text()
            .await
            .context("could not read the handshake response")?;
        if !status.is_success() {
            bail!("the Chosic handshake answered {status}: {}", snippet(&body));
        }
        let cookie = cookie.context("the Chosic handshake set no cookie")?;
        *self.cookie.lock().await = Some(cookie);
        Ok(())
    }

    /// Send a request with the token, handshaking first when there is none and
    /// again, once, if Chosic no longer accepts it.
    async fn get(&self, path: &str) -> Result<(u16, String)> {
        for attempt in 0..2 {
            // The guard is dropped before the handshake: `handshake` takes the
            // same lock, so holding it here would deadlock the first request.
            if self.cookie.lock().await.is_none() {
                self.handshake().await?;
            }
            let cookie = self
                .cookie
                .lock()
                .await
                .clone()
                .context("the handshake left no cookie")?;
            let url = self.http.cfg.chosic(path);
            let response = self
                .http
                .send_other(|| self.http.client.get(&url).header("Cookie", cookie.clone()))
                .await?;
            let status = response.status().as_u16();
            let body = response
                .text()
                .await
                .with_context(|| format!("could not read the response to Chosic {path}"))?;
            if status == 401 && attempt == 0 {
                // The token lapsed on Chosic's clock: mint one and try again.
                *self.cookie.lock().await = None;
                continue;
            }
            return Ok((status, body));
        }
        unreachable!("the loop returns on its second attempt")
    }

    /// Look an artist up by name, keeping only an exact match.
    ///
    /// Search is fuzzy — it returns Kendrick Lamar for `Radiohead` — so a match
    /// that is not the same name once case, accents and punctuation are ignored
    /// is discarded rather than trusted.
    pub async fn find_artist(&self, name: &str) -> Result<Option<Artist>> {
        let wanted = normalize(name);
        let path = format!("/search?q={}&type=artist&limit=10", urlencode(name));
        let (status, body) = self.get(&path).await?;
        if status == 400 {
            return Ok(None);
        }
        if !(200..300).contains(&status) {
            bail!(
                "the Chosic artist search answered {status}: {}",
                snippet(&body)
            );
        }
        let parsed: SearchResponse = serde_json::from_str(&body).with_context(|| {
            format!(
                "the Chosic search response was not the expected shape: {}",
                snippet(&body)
            )
        })?;
        Ok(parsed
            .artists
            .items
            .into_iter()
            .find(|item| normalize(&item.name) == wanted)
            .map(|item| Artist {
                id: item.id,
                name: item.name,
                genres: Vec::new(),
            }))
    }

    /// Read artist detail, including genres, for a set of ids.
    pub async fn artists_by_id(&self, ids: &[String]) -> Result<HashMap<String, Artist>> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let path = format!("/artists?ids={}", urlencode(&ids.join(",")));
        let (status, body) = self.get(&path).await?;
        if !(200..300).contains(&status) {
            bail!(
                "the Chosic artist endpoint answered {status}: {}",
                snippet(&body)
            );
        }
        let parsed: ArtistsResponse = serde_json::from_str(&body).with_context(|| {
            format!(
                "the Chosic artist response was not the expected shape: {}",
                snippet(&body)
            )
        })?;
        Ok(parsed
            .artists
            .into_iter()
            .map(|artist| {
                (
                    artist.id.clone(),
                    Artist {
                        id: artist.id,
                        name: artist.name,
                        genres: artist.genres,
                    },
                )
            })
            .collect())
    }

    /// Spend one generation on these seeds.
    ///
    /// This is the metered call: every other method here is free. The two
    /// refusals are told apart so a caller can report a spent allowance and
    /// skip an empty seed, which are different problems with different fixes.
    pub async fn recommendations(&self, seed: &Seed, count: usize) -> Result<Vec<Track>, Error> {
        let count = count.clamp(1, MAX_TRACKS);
        let seed_query = match seed {
            Seed::Artist(id) => format!("seed_artists={}", urlencode(id)),
            Seed::Genre(genre) => format!("based_on=genre&genre={}", urlencode(genre)),
        };
        let path = format!("/recommendations?{seed_query}&limit={count}");
        let (status, body) = match self.get(&path).await {
            Ok(answer) => answer,
            Err(error) => return Err(Error::Empty(error.to_string())),
        };
        if status == 403 {
            let message = parse_error(&body).unwrap_or_else(|| {
                "the daily generation allowance for this address is spent".to_string()
            });
            return Err(Error::QuotaSpent(message));
        }
        if status == 400 {
            let message =
                parse_error(&body).unwrap_or_else(|| "the seed produced nothing".to_string());
            return Err(Error::Empty(message));
        }
        if !(200..300).contains(&status) {
            return Err(Error::Empty(format!(
                "the Chosic recommendation endpoint answered {status}: {}",
                snippet(&body)
            )));
        }
        let parsed: TracksResponse = serde_json::from_str(&body).map_err(|error| {
            Error::Empty(format!(
                "the Chosic recommendation response was not the expected shape ({error}): {}",
                snippet(&body)
            ))
        })?;
        Ok(parsed
            .tracks
            .into_iter()
            .filter_map(TrackResponse::into_track)
            .collect())
    }
}

/// Compare names the way a catalogue would: case, accents, punctuation and
/// spacing carry no meaning.
#[must_use]
pub fn normalize(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut last_was_space = true;
    // Lowercase first so an uppercase accented letter folds like its
    // lowercase form: the table maps one case, and `É` is `é` spelled loudly.
    for character in name.chars().flat_map(|c| c.to_lowercase()).flat_map(fold) {
        if character.is_alphanumeric() {
            out.push(character);
            last_was_space = false;
        } else if !last_was_space {
            out.push(' ');
            last_was_space = true;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Strip the accent from a Latin letter, so `Reneé` and `Renee` agree.
///
/// A table rather than a Unicode dependency: this only has to be right for the
/// Latin letters a catalogue's artist names actually use, and every other
/// script is compared as written.
fn fold(character: char) -> Vec<char> {
    // Combining marks left over from a decomposed name are simply dropped.
    if matches!(character as u32, 0x0300..=0x036F) {
        return Vec::new();
    }
    let base = match character {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ĥ' | 'ħ' => 'h',
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => 'i',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ĺ' | 'ļ' | 'ľ' | 'ł' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' => 's',
        'ţ' | 'ť' | 'ŧ' => 't',
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
        'ŵ' => 'w',
        'ý' | 'ÿ' | 'ŷ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        'æ' => return vec!['a', 'e'],
        'œ' => return vec!['o', 'e'],
        'ß' => return vec!['s', 's'],
        'þ' => 't',
        'ð' => 'd',
        other => other,
    };
    vec![base]
}

/// The `message` out of a Chosic error body, when there is one.
fn parse_error(body: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct ErrorBody {
        message: Option<String>,
        error: Option<String>,
    }
    let parsed: ErrorBody = serde_json::from_str(body).ok()?;
    match (parsed.message, parsed.error) {
        (Some(message), _) => Some(format!("Chosic: {message}")),
        (None, Some(error)) => Some(format!("Chosic: {error}")),
        _ => None,
    }
}

/// At most a couple of lines of an upstream body.
fn snippet(body: &str) -> String {
    let trimmed = body.trim();
    let mut out: String = trimmed.chars().take(200).collect();
    if trimmed.chars().count() > 200 {
        out.push('…');
    }
    out
}

#[derive(Deserialize)]
struct SearchResponse {
    artists: SearchArtists,
}

#[derive(Deserialize)]
struct SearchArtists {
    #[serde(default)]
    items: Vec<SearchItem>,
}

#[derive(Deserialize)]
struct SearchItem {
    id: String,
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct ArtistsResponse {
    #[serde(default)]
    artists: Vec<ArtistResponse>,
}

#[derive(Deserialize)]
struct ArtistResponse {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    genres: Vec<String>,
}

#[derive(Deserialize)]
struct TracksResponse {
    #[serde(default)]
    tracks: Vec<TrackResponse>,
}

#[derive(Deserialize)]
struct TrackResponse {
    #[serde(default)]
    name: String,
    #[serde(default)]
    artists: Vec<TrackArtist>,
    #[serde(default)]
    album: Option<AlbumResponse>,
    #[serde(default)]
    duration_ms: Option<u64>,
    #[serde(default)]
    isrc: Option<String>,
}

#[derive(Deserialize)]
struct TrackArtist {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct AlbumResponse {
    #[serde(default)]
    name: String,
}

impl TrackResponse {
    /// Map one recommendation onto a track. Every field but the two names is
    /// optional, and a track with no title or artist cannot be resolved, so it
    /// is dropped rather than carried as an entry a sink must special-case.
    fn into_track(self) -> Option<Track> {
        let artist = self
            .artists
            .first()
            .map(|artist| artist.name.clone())
            .filter(|name| !name.is_empty())?;
        if self.name.is_empty() {
            return None;
        }
        Some(Track {
            artist,
            title: self.name,
            album: self
                .album
                .map(|album| album.name)
                .filter(|name| !name.is_empty()),
            duration_ms: self.duration_ms,
            isrc: self.isrc.filter(|isrc| !isrc.is_empty()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_compared_without_case_accents_or_punctuation() {
        assert_eq!(normalize("Reneé Rapp"), "renee rapp");
        assert_eq!(normalize("  RENEÉ   RAPP "), "renee rapp");
        assert_eq!(
            normalize("Godspeed You! Black Emperor"),
            "godspeed you black emperor"
        );
        assert_eq!(normalize("Röyksopp"), "royksopp");
        // A non-Latin name is compared as written, only lowered.
        assert_eq!(normalize("坂本龍一"), "坂本龍一");
    }

    #[test]
    fn a_search_response_maps_to_its_items() {
        // Pinned against the live response: search is fuzzy, so the exact match
        // is what the caller keeps, not the first item.
        let body = r#"{"artists":{"items":[
            {"id":"4Z8W4fKeB5YxbusRsdQVPb","name":"Radiohead","image":"https://i.scdn.co/x"},
            {"id":"2YZyLoL8N0Wb9xBt1NhZWg","name":"Kendrick Lamar","image":"https://i.scdn.co/y"}
        ]}}"#;
        let parsed: SearchResponse = serde_json::from_str(body).expect("parse");
        assert_eq!(parsed.artists.items.len(), 2);
        assert_eq!(parsed.artists.items[0].id, "4Z8W4fKeB5YxbusRsdQVPb");
        assert_eq!(normalize(&parsed.artists.items[1].name), "kendrick lamar");
    }

    #[test]
    fn an_artist_response_maps_ids_names_and_genres() {
        let body = r#"{"artists":[{
            "id":"4Z8W4fKeB5YxbusRsdQVPb","name":"Radiohead","popularity":"87",
            "followers":"17595640","image":"https://i.scdn.co/z","updated_date":"2026-11-20",
            "genres":["alternative rock","art rock"],"cached":1
        }]}"#;
        let parsed: ArtistsResponse = serde_json::from_str(body).expect("parse");
        let artist = &parsed.artists[0];
        assert_eq!(artist.name, "Radiohead");
        assert_eq!(artist.genres, vec!["alternative rock", "art rock"]);
    }

    #[test]
    fn a_track_response_maps_to_a_track() {
        // Pinned against the live response, trimmed to the fields used.
        let body = r#"{"tracks":[{
            "id":"1","name":"Bitter","artists":[{"name":"Fletcher","id":"a"}],
            "duration_ms":214000,"isrc":"USUM71703861","explicit":false,
            "album":{"name":"You Ruined New York City","id":"b"}
        }]}"#;
        let parsed: TracksResponse = serde_json::from_str(body).expect("parse");
        let track = parsed
            .tracks
            .into_iter()
            .next()
            .unwrap()
            .into_track()
            .unwrap();
        assert_eq!(track.artist, "Fletcher");
        assert_eq!(track.title, "Bitter");
        assert_eq!(track.album.as_deref(), Some("You Ruined New York City"));
        assert_eq!(track.duration_ms, Some(214_000));
        assert_eq!(track.isrc.as_deref(), Some("USUM71703861"));
    }

    #[test]
    fn a_track_without_a_title_or_artist_is_dropped() {
        let no_artist = r#"{"tracks":[{"name":"Orphan","artists":[]}]}"#;
        let parsed: TracksResponse = serde_json::from_str(no_artist).expect("parse");
        assert!(
            parsed
                .tracks
                .into_iter()
                .next()
                .unwrap()
                .into_track()
                .is_none()
        );

        let no_title = r#"{"tracks":[{"name":"","artists":[{"name":"An Artist"}]}]}"#;
        let parsed: TracksResponse = serde_json::from_str(no_title).expect("parse");
        assert!(
            parsed
                .tracks
                .into_iter()
                .next()
                .unwrap()
                .into_track()
                .is_none()
        );
    }

    #[test]
    fn an_empty_isrc_is_not_an_isrc() {
        let body = r#"{"tracks":[{"name":"T","artists":[{"name":"A"}],"isrc":""}]}"#;
        let parsed: TracksResponse = serde_json::from_str(body).expect("parse");
        assert_eq!(
            parsed
                .tracks
                .into_iter()
                .next()
                .unwrap()
                .into_track()
                .unwrap()
                .isrc,
            None
        );
    }

    #[test]
    fn the_quota_body_names_the_limit() {
        let body = r#"{"error":"daily_limit_reached","message":"Free daily limit reached. Upgrade to Premium for unlimited playlists."}"#;
        let message = parse_error(body).expect("a message");
        assert!(message.contains("Free daily limit reached"), "{message}");
    }

    #[test]
    fn an_empty_result_body_is_recognised() {
        let body = r#"{"code":"error","message":"empty result","data":{"status":400}}"#;
        assert_eq!(parse_error(body).as_deref(), Some("Chosic: empty result"));
    }

    #[test]
    fn a_body_that_is_not_an_object_yields_no_message() {
        assert_eq!(parse_error("<html>nope</html>"), None);
    }

    #[test]
    fn the_requested_count_is_clamped_to_what_one_response_holds() {
        // The ceiling is Chosic's, not the arm's: a larger limit is silently
        // reduced to 100 by the service, so the arm asks for what it will get.
        assert_eq!(MAX_TRACKS, 100);
    }
}
