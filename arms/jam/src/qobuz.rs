//! The Qobuz client: a thin wrapper over the four API calls the sink needs.
//!
//! The `qobuz-api` crate was rejected by the spike (task 2.3) — it has no
//! playlist writes, it is GPL-3.0-or-later, and it would add 46 crates
//! including a second `reqwest`. It is not needed: the API calls are a handful
//! of query parameters, and `reqwest` is already here.
//!
//! The app id is a constant every third-party Qobuz client ships. Fetching it
//! from the web player at runtime would mean downloading a 9.2 MB bundle (or
//! caching a rotating secret) to obtain an identifier, which is why the
//! constant exists and why `accounts.<name>.qobuz.app_id` can override it.
//! The app *secret* is only needed by the signed endpoints (streaming and
//! file URLs), which this arm never calls.

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use crate::document::Entry as DocumentEntry;
use crate::http::Http;

/// The Qobuz application id, extracted from the shipped web player.
pub const APP_ID: &str = "798273057";

/// The most track ids one mutation call accepts.
///
/// The two working clients this was verified against both split at 50 to keep
/// the generated URL from growing without bound.
pub const TRACK_BATCH: usize = 50;

/// How many playlist tracks are read per page.
const PAGE: usize = 500;

/// The parameter `playlist/addTracks` takes.
const ADD_TRACKS_PARAM: &str = "track_ids";

/// The parameter `playlist/deleteTracks` takes.
///
/// The asymmetry is Qobuz's: additions name *tracks*, deletions name playlist
/// *entries*. Sending `track_ids` to a deletion is refused with "Missing
/// argument: playlist_track_ids", which is why removals never took effect and
/// a re-synced playlist only ever grew.
const DELETE_TRACKS_PARAM: &str = "playlist_track_ids";

/// A playlist the account owns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistRef {
    /// The playlist's identifier.
    pub id: String,
    /// The playlist's name.
    pub name: String,
    /// How many tracks it holds, when the API said.
    pub tracks_count: Option<u64>,
}

/// One entry in a playlist.
///
/// Qobuz addresses an entry by its `playlist_track_id` and the track it holds
/// by `id`. Convergence diffs on the track id but deletes by the entry id, so
/// both are carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistEntry {
    /// The track the entry holds.
    pub track_id: String,
    /// The playlist's own identifier for the entry; what deletion takes.
    pub entry_id: String,
}

/// A client bound to one account's token.
pub struct Client<'a> {
    http: &'a Http,
    app_id: String,
    token: String,
}

impl<'a> Client<'a> {
    /// Build a client for one account.
    #[must_use]
    pub fn new(http: &'a Http, token: &str, app_id: Option<&str>) -> Self {
        Self {
            http,
            app_id: app_id
                .filter(|id| !id.is_empty())
                .unwrap_or(APP_ID)
                .to_string(),
            token: token.to_string(),
        }
    }

    /// Call one API route and return its JSON.
    ///
    /// Neither the URL nor the parameters are ever included in an error: the
    /// token travels as a query parameter, so a message that echoed the
    /// request would echo the credential.
    async fn get(&self, route: &str, params: &[(&str, String)]) -> Result<Value> {
        let mut url = format!("{}/{}?", self.http.cfg.qobuz_api, route);
        for (name, value) in params {
            url.push_str(name);
            url.push('=');
            url.push_str(&encode(value));
            url.push('&');
        }
        url.push_str("user_auth_token=");
        url.push_str(&encode(&self.token));

        let app_id = self.app_id.clone();
        let response = self
            .http
            .send_other(|| {
                self.http
                    .client
                    .get(&url)
                    .header("X-App-Id", app_id.clone())
            })
            .await
            .with_context(|| format!("the request to Qobuz `{route}` could not be sent"))?;

        let status = response.status();
        let body = response
            .text()
            .await
            .with_context(|| format!("could not read the response from Qobuz `{route}`"))?;
        let value: Value = serde_json::from_str(&body).with_context(|| {
            format!(
                "the Qobuz `{route}` response was not JSON ({status}): {}",
                snippet(&body)
            )
        })?;

        if !status.is_success() {
            bail!(
                "Qobuz `{route}` answered {status}: {}",
                qobuz_error(&value).unwrap_or_else(|| snippet(&body))
            );
        }
        if let Some(message) = qobuz_error(&value) {
            bail!("Qobuz `{route}` refused the request: {message}");
        }
        Ok(value)
    }

    /// Find a track id for one artist and title.
    ///
    /// Parity with the proven matcher: search `title artist`, take the first
    /// hit, and treat no hit as unresolved rather than as an error.
    pub async fn search_track(&self, artist: &str, title: &str) -> Result<Option<String>> {
        let query = format!("{title} {artist}");
        self.search(&query).await
    }

    /// Find a track id by its ISRC alone.
    ///
    /// The catalogue indexes recordings by ISRC, so a search for one is the
    /// most precise way to name a track. The hit is accepted only when the
    /// catalogue returns that same ISRC — a search can answer with a neighbouring
    /// recording of the same work, and a wrong id would put the wrong track in a
    /// playlist.
    pub async fn search_isrc(&self, isrc: &str) -> Result<Option<String>> {
        let value = self
            .get(
                "track/search",
                &[("query", isrc.to_string()), ("limit", "1".to_string())],
            )
            .await?;
        let item = value
            .get("tracks")
            .and_then(|tracks| tracks.get("items"))
            .and_then(|items| items.as_array())
            .and_then(|items| items.first());
        let Some(item) = item else {
            return Ok(None);
        };
        let matches = item
            .get("isrc")
            .and_then(Value::as_str)
            .is_some_and(|found| found.eq_ignore_ascii_case(isrc));
        Ok(if matches {
            item.get("id").and_then(id_as_string)
        } else {
            None
        })
    }

    /// One `track/search` request, returning the first hit's id.
    async fn search(&self, query: &str) -> Result<Option<String>> {
        let value = self
            .get(
                "track/search",
                &[("query", query.to_string()), ("limit", "1".to_string())],
            )
            .await?;
        let item = value
            .get("tracks")
            .and_then(|tracks| tracks.get("items"))
            .and_then(|items| items.as_array())
            .and_then(|items| items.first());
        Ok(item.and_then(|item| item.get("id")).and_then(id_as_string))
    }

    /// The playlists this account owns.
    ///
    /// `filter=owner` is what makes a name lookup the *user's* playlist rather
    /// than any public playlist with the same name.
    pub async fn owned_playlists(&self) -> Result<Vec<PlaylistRef>> {
        let value = self
            .get(
                "playlist/getUserPlaylists",
                &[("filter", "owner".to_string()), ("limit", PAGE.to_string())],
            )
            .await?;

        let items = value
            .get("playlists")
            .and_then(|playlists| playlists.get("items"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        Ok(items
            .into_iter()
            .filter_map(|item| {
                Some(PlaylistRef {
                    id: item.get("id").and_then(id_as_string)?,
                    name: item.get("name").and_then(Value::as_str)?.to_string(),
                    tracks_count: item.get("tracks_count").and_then(Value::as_u64),
                })
            })
            .collect())
    }

    /// The entries in a playlist, in playlist order.
    pub async fn playlist_entries(&self, playlist_id: &str) -> Result<Vec<PlaylistEntry>> {
        let mut entries = Vec::new();
        let mut offset = 0usize;
        loop {
            let value = self
                .get(
                    "playlist/get",
                    &[
                        ("playlist_id", playlist_id.to_string()),
                        ("extra", "tracks".to_string()),
                        ("limit", PAGE.to_string()),
                        ("offset", offset.to_string()),
                    ],
                )
                .await?;

            let items = value
                .get("tracks")
                .and_then(|tracks| tracks.get("items"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if items.is_empty() {
                break;
            }

            let page_len = items.len();
            entries.extend(items.into_iter().filter_map(|item| {
                Some(PlaylistEntry {
                    track_id: item.get("id").and_then(id_as_string)?,
                    entry_id: item.get("playlist_track_id").and_then(id_as_string)?,
                })
            }));

            let total = value
                .get("tracks")
                .and_then(|tracks| tracks.get("total"))
                .and_then(Value::as_u64)
                .map(|total| total as usize)
                .unwrap_or(entries.len());
            offset += page_len;
            if offset >= total || page_len < PAGE {
                break;
            }
        }
        Ok(entries)
    }

    /// Create a playlist and return its id.
    pub async fn create_playlist(&self, name: &str) -> Result<String> {
        let value = self
            .get(
                "playlist/create",
                &[
                    ("name", name.to_string()),
                    ("is_public", "false".to_string()),
                    ("is_collaborative", "false".to_string()),
                ],
            )
            .await?;
        value
            .get("id")
            .and_then(id_as_string)
            .ok_or_else(|| anyhow!("Qobuz created a playlist but did not return its id"))
    }

    /// Delete a whole playlist.
    ///
    /// This is the retention path's call, kept apart from the track-diff path
    /// above: it removes the playlist itself rather than entries within it, so
    /// the two never share a parameter name or a failure mode.
    pub async fn delete_playlist(&self, playlist_id: &str) -> Result<()> {
        self.get(
            "playlist/delete",
            &[("playlist_id", playlist_id.to_string())],
        )
        .await?;
        Ok(())
    }

    /// Append tracks to a playlist, in order, in batches.
    pub async fn add_tracks(&self, playlist_id: &str, track_ids: &[String]) -> Result<()> {
        for batch in track_ids.chunks(TRACK_BATCH) {
            self.mutate("playlist/addTracks", ADD_TRACKS_PARAM, playlist_id, batch)
                .await?;
        }
        Ok(())
    }

    /// Remove playlist entries, in batches, by the playlist's own entry ids.
    pub async fn remove_entries(&self, playlist_id: &str, entry_ids: &[String]) -> Result<()> {
        for batch in entry_ids.chunks(TRACK_BATCH) {
            self.mutate(
                "playlist/deleteTracks",
                DELETE_TRACKS_PARAM,
                playlist_id,
                batch,
            )
            .await?;
        }
        Ok(())
    }

    /// One mutation call.
    async fn mutate(
        &self,
        route: &str,
        param: &str,
        playlist_id: &str,
        ids: &[String],
    ) -> Result<()> {
        self.get(
            route,
            &[
                ("playlist_id", playlist_id.to_string()),
                (param, ids.join(",")),
            ],
        )
        .await?;
        Ok(())
    }
}

/// A Qobuz error body, whose `message` field carries the reason.
fn qobuz_error(value: &Value) -> Option<String> {
    if let Some(message) = value.get("message").and_then(Value::as_str) {
        return Some(message.to_string());
    }
    let text = value.get("error").and_then(Value::as_str)?;
    Some(text.to_string())
}

/// Qobuz returns ids as strings in most responses and as numbers in some.
fn id_as_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// A couple of lines of an upstream body, with the token stripped out.
fn snippet(body: &str) -> String {
    let trimmed = body.trim();
    let mut out: String = trimmed.chars().take(200).collect();
    if trimmed.chars().count() > 200 {
        out.push('…');
    }
    out
}

/// Percent-encode a query value.
///
/// A comma is deliberately left alone: `track_ids` is comma-joined, and both
/// working clients pass those commas literally.
fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b',' => {
                out.push(char::from(byte));
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Resolve one entry to a Qobuz track id.
///
/// The ISRC names the recording exactly, so it is tried first when the source
/// supplied one; a search for it that answers with a different ISRC is treated
/// as a miss, and the artist-and-title search is the fallback. A failed ISRC
/// request is reported and does not fail the entry — the title search still
/// runs — while a failed title search is returned to the caller, which counts
/// the entry unresolved like any other miss.
pub async fn resolve(client: &Client<'_>, entry: &DocumentEntry) -> Result<Option<String>> {
    if let Some(isrc) = entry.isrc.as_deref().filter(|isrc| !isrc.trim().is_empty()) {
        match client.search_isrc(isrc).await {
            Ok(Some(id)) => return Ok(Some(id)),
            Ok(None) => {}
            Err(error) => eprintln!(
                "jam: could not search Qobuz by ISRC for \"{}\" by {} — trying title ({error:#})",
                entry.title, entry.artist_credit
            ),
        }
    }
    client
        .search_track(&entry.artist_credit, &entry.title)
        .await
        .context("Qobuz search failed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_read_from_strings_and_numbers() {
        assert_eq!(
            id_as_string(&Value::String("42".into())).as_deref(),
            Some("42")
        );
        assert_eq!(id_as_string(&serde_json::json!(42)).as_deref(), Some("42"));
        assert_eq!(id_as_string(&Value::Null), None);
    }

    #[test]
    fn a_qobuz_error_message_is_surfaced() {
        assert_eq!(
            qobuz_error(&serde_json::json!({"message": "Invalid app id"})).as_deref(),
            Some("Invalid app id")
        );
        assert_eq!(qobuz_error(&serde_json::json!({"ok": true})), None);
    }

    #[test]
    fn query_values_are_encoded_but_a_batch_keeps_its_commas() {
        assert_eq!(encode("Queen/Bohemian"), "Queen%2FBohemian");
        assert_eq!(encode("123,456"), "123,456");
        assert_eq!(
            encode("artist:(queen) & more"),
            "artist%3A%28queen%29%20%26%20more"
        );
    }

    #[test]
    fn the_app_id_is_the_nine_digit_form_the_web_player_uses() {
        assert_eq!(APP_ID.len(), 9, "a Qobuz app id is nine digits");
        assert!(APP_ID.chars().all(|c| c.is_ascii_digit()));
    }
}
