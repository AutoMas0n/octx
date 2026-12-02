//! A stateful fake Qobuz, for tests that care about what a playlist ends up
//! holding rather than about one request.
//!
//! `support::Mock` answers whatever a handler says; this one remembers. It holds
//! playlists and their entries so a second run can be observed converging on
//! the same set, an emptied playlist can be refilled, and a cache hit can be
//! seen writing the same tracks back.

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::json;

use super::{Mock, Response};

/// What the fake Qobuz holds.
#[derive(Default)]
pub struct State {
    /// `(id, name)`, in creation order.
    playlists: Vec<(String, String)>,
    /// Playlist id -> `(track_id, title)`, in playlist order.
    entries: HashMap<String, Vec<(String, String)>>,
    next_id: u64,
}

impl State {
    /// Every playlist's name, in creation order.
    pub fn names(&self) -> Vec<String> {
        self.playlists
            .iter()
            .map(|(_, name)| name.clone())
            .collect()
    }

    /// The entries of the playlist with this exact name.
    pub fn entries_of(&self, name: &str) -> Vec<(String, String)> {
        self.playlists
            .iter()
            .find(|(_, playlist)| playlist == name)
            .and_then(|(id, _)| self.entries.get(id))
            .cloned()
            .unwrap_or_default()
    }

    /// The first playlist's entries, whichever source wrote it.
    pub fn only_entries(&self) -> Vec<(String, String)> {
        self.playlists
            .first()
            .and_then(|(id, _)| self.entries.get(id))
            .cloned()
            .unwrap_or_default()
    }

    /// Empty every playlist, as a listener clearing one would.
    pub fn empty_everything(&mut self) {
        for entries in self.entries.values_mut() {
            entries.clear();
        }
    }
}

/// A handle on the fake Qobuz's state.
#[derive(Clone)]
pub struct Fake(Arc<Mutex<State>>);

impl Fake {
    /// The titles the playlist with this name holds, in order.
    pub fn titles_of(&self, name: &str) -> Vec<String> {
        self.0
            .lock()
            .expect("state lock")
            .entries_of(name)
            .into_iter()
            .map(|(_, title)| title)
            .collect()
    }

    /// The titles the first playlist holds, in order.
    pub fn titles(&self) -> Vec<String> {
        self.0
            .lock()
            .expect("state lock")
            .only_entries()
            .into_iter()
            .map(|(_, title)| title)
            .collect()
    }

    /// Every playlist's name, in creation order.
    pub fn names(&self) -> Vec<String> {
        self.0.lock().expect("state lock").names()
    }

    /// Empty every playlist.
    pub fn empty_everything(&self) {
        self.0.lock().expect("state lock").empty_everything();
    }
}

/// A Qobuz that resolves any search to a track id derived from the query, and
/// keeps playlist state so convergence can be observed.
///
/// The id encodes the title the title-search query began with, so an assertion
/// can recover what a playlist actually holds without a second qualified search.
pub fn playlists() -> (Mock, Fake) {
    let state: Arc<Mutex<State>> = Arc::new(Mutex::new(State {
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
                    .map(|(id, name)| json!({ "id": id, "name": name, "tracks_count": 0 }))
                    .collect();
                Response::json(json!({ "playlists": { "items": items } }).to_string())
            }
            "/playlist/create" => {
                let id = format!("p{}", state.next_id);
                state.next_id += 1;
                let name = request.query("name").unwrap_or_default();
                state.playlists.push((id.clone(), name));
                state.entries.insert(id.clone(), Vec::new());
                Response::json(json!({ "id": id }).to_string())
            }
            "/playlist/get" => {
                let id = request.query("playlist_id").unwrap_or_default();
                let entries = state.entries.get(&id).cloned().unwrap_or_default();
                // Qobuz names the track `id` and the entry `playlist_track_id`.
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
                    json!({ "tracks": { "items": items, "total": entries.len() } }).to_string(),
                )
            }
            "/playlist/addTracks" => {
                let id = request.query("playlist_id").unwrap_or_default();
                let ids = request.query("track_ids").unwrap_or_default();
                if let Some(entries) = state.entries.get_mut(&id) {
                    for track_id in ids.split(',').filter(|track| !track.is_empty()) {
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
                    json!({ "tracks": { "items": [{ "id": format!("t-{title}") }] } }).to_string(),
                )
            }
            _ => Response::status(404, r#"{"message":"no such route"}"#),
        }
    });

    (mock, Fake(state))
}
