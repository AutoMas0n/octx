//! The document the arm speaks in.
//!
//! Every source reduces to one playlist document and every sink consumes one,
//! which is what keeps a sink from knowing which source produced its input. It
//! is serialize-only apart from the day cache in `state`, which reads one back.

use serde::{Deserialize, Serialize};

/// Version of the document shapes. Bumped when a consumer must know.
///
/// Version 2 added an optional `isrc` to every playlist entry, so a consumer
/// can match on a recording's ISRC before falling back to artist and title.
/// The day cache in `state` is the one reader of a playlist document, which is
/// why both the entry and the document derive `Deserialize`.
pub const DOCUMENT_VERSION: u32 = 2;

/// Where a playlist document came from, so a consumer can tell which
/// recommendation set it is looking at.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub struct Provenance {
    /// `recs` or `radio`.
    pub source: String,
    /// The ListenBrainz user the recommendations were computed for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// The collaborative-filtering model's identity, when the source named one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// When the model was trained, as a UNIX timestamp.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_updated: Option<i64>,
    /// How many recordings the model holds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_mbid_count: Option<u64>,
    /// The LB Radio prompt, for that source.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// The LB Radio mode, for that source.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

/// One playlist entry: what a sink needs to find the recording, plus the
/// fields a later matching pass would want (carried now so that adding it
/// needs no re-plumbing).
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Entry {
    /// MusicBrainz recording id, when the source supplied one. Sources that
    /// have no identifiers of their own leave this unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recording_mbid: Option<String>,
    /// Track title.
    pub title: String,
    /// Artist credit, as one string.
    pub artist_credit: String,
    /// Release title, when the source supplied one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    /// International Standard Recording Code, when the source supplied one.
    /// It names a recording worldwide, which is why a sink may prefer it over
    /// a search on artist and title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isrc: Option<String>,
    /// Track length in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Recommendation strength, when the source ranked entries.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    /// When the user last listened to it, as a UNIX timestamp.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_listened_at: Option<i64>,
}

/// The normalized playlist document.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PlaylistDocument {
    /// Shape version.
    pub version: u32,
    /// Always `playlist`.
    pub kind: &'static str,
    /// Which source produced this document.
    pub source: Provenance,
    /// The entries, in the source's order.
    pub entries: Vec<Entry>,
}

impl PlaylistDocument {
    /// Wrap entries with their provenance.
    #[must_use]
    pub fn new(source: Provenance, entries: Vec<Entry>) -> Self {
        Self {
            version: DOCUMENT_VERSION,
            kind: "playlist",
            source,
            entries,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_document_serializes_entries_in_order() {
        let doc = PlaylistDocument::new(
            Provenance {
                source: "recs".to_string(),
                user: Some("automason".to_string()),
                model_id: Some("model-1".to_string()),
                last_updated: Some(1_760_000_000),
                total_mbid_count: Some(42),
                ..Provenance::default()
            },
            vec![
                Entry {
                    recording_mbid: Some("a".to_string()),
                    title: "first".to_string(),
                    artist_credit: "one".to_string(),
                    album: None,
                    isrc: None,
                    duration_ms: Some(1000),
                    score: Some(0.5),
                    latest_listened_at: None,
                },
                Entry {
                    recording_mbid: Some("b".to_string()),
                    title: "second".to_string(),
                    artist_credit: "two".to_string(),
                    album: Some("release".to_string()),
                    isrc: Some("USUM71703861".to_string()),
                    duration_ms: None,
                    score: None,
                    latest_listened_at: Some(1_700_000_000),
                },
            ],
        );

        let value: serde_json::Value = serde_json::to_value(&doc).expect("serialize");
        assert_eq!(value["kind"], "playlist");
        assert_eq!(value["source"]["model_id"], "model-1");
        assert_eq!(value["entries"][0]["title"], "first");
        assert_eq!(value["entries"][1]["title"], "second");
        // Absent optional fields stay absent rather than becoming null.
        assert!(value["entries"][0].get("album").is_none());
        assert!(value["entries"][0].get("isrc").is_none());
        assert_eq!(value["entries"][1]["isrc"], "USUM71703861");
    }

    #[test]
    fn an_entry_without_a_recording_mbid_still_carries_its_title_and_artist() {
        let doc = PlaylistDocument::new(
            Provenance {
                source: "discover".to_string(),
                ..Provenance::default()
            },
            vec![Entry {
                recording_mbid: None,
                title: "Bitter".to_string(),
                artist_credit: "Fletcher".to_string(),
                album: None,
                isrc: None,
                duration_ms: None,
                score: None,
                latest_listened_at: None,
            }],
        );

        let value: serde_json::Value = serde_json::to_value(&doc).expect("serialize");
        // A source with no identifiers yields no identifier key at all.
        assert!(value["entries"][0].get("recording_mbid").is_none());
        assert_eq!(value["entries"][0]["title"], "Bitter");
        assert_eq!(value["entries"][0]["artist_credit"], "Fletcher");
    }
}
