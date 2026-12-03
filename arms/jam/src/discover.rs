//! The Chosic-backed discovery source.
//!
//! `jam discover` answers from Chosic's playlist generator rather than from
//! Last.fm's similarity graph. The listener's most-played artists come from
//! ListenBrainz, Chosic resolves each name to an artist id, and one generation
//! — the only metered call Chosic has — turns those seeds into candidates.
//! Anything the listener has already played, or recently received from a
//! discovery run, is excluded, and the candidates are drawn round-robin across
//! artists so that no single artist can fill the result.
//!
//! Two properties of this source shape the code: a seed that Chosic's fuzzy
//! search cannot match exactly is dropped rather than substituted, and the
//! service's daily allowance is reported as a refusal rather than retried.

use std::collections::HashSet;

use anyhow::{Result, bail};

use crate::chosic::{self, Client, Error as ChosicError, Seed as ChosicSeed, Track};
use crate::document::Entry;
use crate::http::Http;
use crate::lb;

/// How many seeds one run resolves, at most. Chosic's own generator allows
/// five and states that a genre cannot be mixed with anything else.
pub const MAX_SEEDS: usize = 5;

/// How many already-played tracks are read for exclusion, at most.
pub const MAX_KNOWN: usize = 200;

/// Entries asked for when the caller names no count.
pub const DEFAULT_COUNT: usize = 25;

/// The most entries a caller may ask for: one Chosic response holds no more.
pub const MAX_COUNT: usize = chosic::MAX_TRACKS;

/// The statistics window the seed artists are read from.
///
/// All-time rather than a recent window: ListenBrainz reports the counts behind
/// a window, and a month of light listening is dominated by whichever artist
/// happened to be played a handful of times, so a short window seeds from noise
/// rather than from taste. A listener whose taste genuinely moves still sees it
/// move here, because the counts it ranks by keep accumulating.
pub const SEED_RANGE: &str = "all_time";

/// What a run seeds from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seed {
    /// The artists the listener plays most, from ListenBrainz.
    Account,
    /// One artist, named by the listener.
    Artist(String),
    /// One genre, named by the listener.
    Genre(String),
}

/// What a discovery run produced.
#[derive(Debug, Clone, PartialEq)]
pub enum Discovered {
    /// Entries, in the order the sink should write them.
    Ready(Vec<Entry>),
    /// Nothing was available to recommend.
    Nothing,
}

/// Why a run had nothing to seed from, and what to do about it.
#[must_use]
pub fn no_listening(user: &str) -> String {
    format!(
        "ListenBrainz has no listening to seed from for `{user}`, so there is nothing to write\n  \
         this source seeds from the artists the listener plays most; once listens are being \
         submitted for that user this works on its own, or pass `--seed-artist` or `--prompt` \
         to seed from something else"
    )
}

/// Why a run could not match a seed, and what to do about it.
fn no_seed_match(seeds: &[String]) -> String {
    format!(
        "Chosic's catalogue matched none of these artists exactly, so there is nothing to seed \
         from: {}\n  \
         its search is fuzzy, so a name it cannot match is dropped rather than replaced with a \
         similar artist; pass `--seed-artist` with a name Chosic knows, or `--prompt` with a genre",
        seeds.join(", ")
    )
}

/// Expand a seed into entries, in the order the sink should write them.
///
/// One generation is spent per run: the resolved seeds are joined into a single
/// `seed_artists` value, and a genre goes as a genre. The candidates come back
/// mixed, so they are bucketed by artist and drawn round-robin — that is what
/// keeps one prolific artist from filling the playlist. Every candidate is
/// filtered through one exclusion set, read once here rather than per
/// candidate.
pub async fn discover(
    http: &Http,
    user: &str,
    seed: &Seed,
    count: Option<usize>,
    remembered: &HashSet<String>,
) -> Result<Discovered> {
    let wanted = count.unwrap_or(DEFAULT_COUNT).clamp(1, MAX_COUNT);
    let client = Client::new(http);

    let (generator_seed, seeds) = match seed {
        Seed::Genre(genre) => (ChosicSeed::Genre(genre.clone()), Vec::new()),
        Seed::Artist(artist) => {
            let seeds = vec![artist.clone()];
            let ids = resolve(&client, &seeds).await?;
            (ChosicSeed::Artist(ids.join(",")), seeds)
        }
        Seed::Account => {
            let Some(seeds) = lb::top_artists(http, user, MAX_SEEDS, SEED_RANGE).await? else {
                return Ok(Discovered::Nothing);
            };
            if seeds.is_empty() {
                return Ok(Discovered::Nothing);
            }
            let ids = resolve(&client, &seeds).await?;
            (ChosicSeed::Artist(ids.join(",")), seeds)
        }
    };

    // One exclusion read for the whole run, before any candidate is looked at.
    let known = known_set(http, user, remembered).await?;

    let tracks = client
        .recommendations(&generator_seed, wanted)
        .await
        .map_err(|error| match error {
            // A spent allowance is terminal: retrying it would spend battery
            // to reach the same answer, and the allowance is per address per
            // day, so nothing about this run can change it.
            ChosicError::QuotaSpent(message) => anyhow::anyhow!(
                "{message}\n  \
                 Chosic allows a handful of playlist generations per address per day and this one \
                 is spent; nothing was written. Try again after the allowance resets, or use \
                 `jam recs` or `jam radio`, which do not spend a generation"
            ),
            // An empty result is worth reporting as an empty seed, which reads
            // differently from a spent allowance.
            ChosicError::Empty(message) => anyhow::anyhow!(
                "Chosic returned nothing for this seed: {message}\n  \
                 nothing was written"
            ),
        })?;

    let entries = interleave(&tracks, &known, wanted);
    let _ = seeds;
    Ok(if entries.is_empty() {
        Discovered::Nothing
    } else {
        Discovered::Ready(entries)
    })
}

/// Resolve seed names to Chosic artist ids, dropping the ones it cannot match.
///
/// A miss is dropped, never substituted: Chosic's search answers `Silver Mt.
/// Zion` and `Explosions in the Sky` for `Godspeed You! Black Emperor`, and
/// seeding from a band the listener never named is worse than seeding from four
/// of five.
async fn resolve(client: &Client<'_>, seeds: &[String]) -> Result<Vec<String>> {
    let mut ids = Vec::with_capacity(seeds.len());
    for name in seeds {
        if let Some(artist) = client.find_artist(name).await? {
            ids.push(artist.id);
        }
    }
    if ids.is_empty() {
        bail!("{}", no_seed_match(seeds));
    }
    Ok(ids)
}

/// The tracks to exclude: the listener's own recent plays, plus what a recent
/// discovery run already delivered, keyed for case-insensitive matching on
/// artist and title.
async fn known_set(
    http: &Http,
    user: &str,
    remembered: &HashSet<String>,
) -> Result<HashSet<String>> {
    let listens = lb::user_listens(http, user, Some(MAX_KNOWN)).await?;
    let mut known: HashSet<String> = listens
        .into_iter()
        .map(|listen| exclusion_key(&listen.artist, &listen.title))
        .collect();
    known.extend(remembered.iter().cloned());
    Ok(known)
}

/// Draw candidates across buckets, round-robin.
///
/// One bucket per artist, in the order the artists first appear, so an artist
/// that holds many acceptable candidates cannot fill the result on its own. A
/// candidate is dropped when it is already played, already delivered recently,
/// or already drawn — all matched case-insensitively on artist and title.
fn interleave(tracks: &[Track], known: &HashSet<String>, count: usize) -> Vec<Entry> {
    let mut buckets: Vec<Vec<&Track>> = Vec::new();
    let mut index_of: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for track in tracks {
        let key = exclusion_key(&track.artist, &track.title);
        if known.contains(&key) {
            continue;
        }
        let artist = track.artist.to_lowercase();
        let index = *index_of.entry(artist).or_insert_with(|| {
            buckets.push(Vec::new());
            buckets.len() - 1
        });
        buckets[index].push(track);
    }

    let mut drawn: HashSet<String> = HashSet::new();
    let mut entries = Vec::with_capacity(count);
    let mut round = 0usize;
    let mut progressed = true;

    while entries.len() < count && progressed {
        progressed = false;
        for bucket in &buckets {
            if entries.len() >= count {
                break;
            }
            let Some(track) = bucket.get(round) else {
                continue;
            };
            progressed = true;
            let key = exclusion_key(&track.artist, &track.title);
            if !drawn.insert(key) {
                continue;
            }
            entries.push(entry(track));
        }
        round += 1;
    }

    entries
}

/// The key exclusion and deduplication match on: artist and title, folded to
/// one case so that a catalogue's spelling differences cannot let a repeat
/// through.
///
/// The discovery memory ([`crate::state`]) keys on the same value, so the source
/// and the memory always agree on what counts as the same track.
#[must_use]
pub fn exclusion_key(artist: &str, title: &str) -> String {
    format!("{}\t{}", artist.to_lowercase(), title.to_lowercase())
}

/// One candidate, as a playlist entry.
///
/// The identifiers a source offers travel with it: Chosic supplies an ISRC for
/// most tracks, and a sink that can use one is better off than a sink guessing
/// from two names.
fn entry(track: &Track) -> Entry {
    Entry {
        recording_mbid: None,
        title: track.title.clone(),
        artist_credit: track.artist.clone(),
        album: track.album.clone(),
        isrc: track.isrc.clone(),
        duration_ms: track.duration_ms,
        score: None,
        latest_listened_at: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(artist: &str, title: &str) -> Track {
        Track {
            artist: artist.to_string(),
            title: title.to_string(),
            album: None,
            duration_ms: None,
            isrc: None,
        }
    }

    #[test]
    fn the_exclusion_key_folds_case() {
        assert_eq!(
            exclusion_key("Chappell Roan", "Good Luck, Babe!"),
            exclusion_key("chappell roan", "good luck, babe!")
        );
    }

    #[test]
    fn the_draw_spreads_across_artists() {
        // One artist alone could fill the result; the draw must not let it.
        let tracks = vec![
            track("A", "a1"),
            track("A", "a2"),
            track("A", "a3"),
            track("B", "b1"),
        ];
        let entries = interleave(&tracks, &HashSet::new(), 3);
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.title.as_str())
                .collect::<Vec<_>>(),
            vec!["a1", "b1", "a2"]
        );
    }

    #[test]
    fn the_draw_skips_known_and_repeated_tracks() {
        let known: HashSet<String> = [exclusion_key("A", "a1")].into_iter().collect();
        let tracks = vec![
            track("A", "a1"),
            track("A", "a2"),
            // The same track, spelled differently by the catalogue.
            track("a", "A2"),
        ];
        let entries = interleave(&tracks, &known, 5);
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.title.as_str())
                .collect::<Vec<_>>(),
            vec!["a2"]
        );
    }

    #[test]
    fn an_entry_carries_the_identifiers_the_source_offered() {
        let mut source = track("Fletcher", "Bitter");
        source.isrc = Some("USUM71703861".to_string());
        source.album = Some("You Ruined New York City".to_string());
        source.duration_ms = Some(214_000);
        let entry = entry(&source);
        assert_eq!(entry.recording_mbid, None);
        assert_eq!(entry.isrc.as_deref(), Some("USUM71703861"));
        assert_eq!(entry.album.as_deref(), Some("You Ruined New York City"));
        assert_eq!(entry.artist_credit, "Fletcher");
        assert_eq!(entry.title, "Bitter");
    }

    #[test]
    fn the_no_listening_message_names_listenbrainz_and_the_remedies() {
        let message = no_listening("automason");
        assert!(message.contains("ListenBrainz"), "{message}");
        assert!(message.contains("automason"), "{message}");
        assert!(message.contains("--seed-artist"), "{message}");
        assert!(message.contains("--prompt"), "{message}");
    }

    #[test]
    fn the_no_match_message_names_the_seeds_it_tried() {
        let message = no_seed_match(&["Godspeed You! Black Emperor".to_string()]);
        assert!(message.contains("Godspeed You! Black Emperor"), "{message}");
        assert!(message.contains("dropped"), "{message}");
    }

    #[test]
    fn the_count_ceiling_is_one_response() {
        assert_eq!(MAX_COUNT, 100);
        assert_eq!(DEFAULT_COUNT, 25);
    }
}
