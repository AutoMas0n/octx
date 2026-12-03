//! Orchestration: subcommand → source → document → sink.
//!
//! Two rules shape the control flow here. A credential is read only when a run
//! actually needs a field from the document, so a public ListenBrainz read with
//! an explicit `--user` never touches the store. And a source with nothing to
//! give is a failure on the read side — it must never reach a sink, because a
//! sink's job is to converge and converging on nothing empties the playlist.

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, bail};
use octx_creds::{Store, machine_id};

use crate::cli::{Cli, Command, Mode, PlaylistSink};
use crate::config::Config;
use crate::credentials::{self, Selected};
use crate::document::{PlaylistDocument, Provenance};
use crate::http::Http;
use crate::{discover, lb, qobuz, sink, state, sync};

/// Run one invocation.
pub async fn run(cli: Cli, cfg: Config) -> Result<()> {
    let http = Http::new(cfg.clone())?;
    let store = open_store(&cfg)?;
    let Cli {
        account,
        user,
        command,
    } = cli;

    let context = Ctx {
        http: &http,
        store: &store,
        account: account.as_deref(),
        user: user.as_deref(),
        // The date is read once here and passed down, so a run that crosses
        // midnight UTC still targets the one playlist it started on.
        date: today(),
    };

    match command {
        Command::Recs {
            count,
            output,
            playlist,
            dry_run,
        } => {
            let document = context.recs_document(count).await?;
            // `recs` has no retention step, so keep-everything is moot.
            context
                .deliver_playlist(document, output, playlist.as_deref(), dry_run, true)
                .await
        }
        Command::Radio {
            prompt,
            mode,
            output,
            playlist,
            dry_run,
        } => {
            let document = context.radio_document(&prompt, mode).await?;
            context
                .deliver_playlist(document, output, playlist.as_deref(), dry_run, true)
                .await
        }
        Command::Discover {
            count,
            output,
            playlist,
            seed_artist,
            prompt,
            keep,
            dry_run,
        } => {
            // The memory is read before selection and written only after a
            // playlist actually lands, so a rehearsal records no delivery. The
            // day cache is the opposite: a generation is spent whether or not
            // anything is written, so a generation that succeeds is cached at
            // once and every later run today reuses it.
            let listener = context.discovery_listener().await?;
            let memory = state::Memory::open(cfg.state_dir.join(state::FILE));
            let day = state::Day::open(cfg.state_dir.join(state::DAY_FILE));
            let remembered = memory.recent_keys(&listener);

            let generated = match day.get(&listener, &context.date) {
                Some(entries) => entries,
                None => {
                    let document = context
                        .discover_document(
                            &listener,
                            count,
                            seed_artist.as_deref(),
                            prompt.as_deref(),
                            &remembered,
                        )
                        .await?;
                    let entries = document.entries.clone();
                    if let Err(error) = day.put(&listener, &context.date, &entries) {
                        eprintln!("jam: the day's generation was not cached: {error}");
                    }
                    entries
                }
            };

            let document = PlaylistDocument::new(
                Provenance {
                    source: "discover".to_string(),
                    user: Some(listener.clone()),
                    ..Provenance::default()
                },
                generated.clone(),
            );
            context
                .deliver_playlist(document, output, playlist.as_deref(), dry_run, keep)
                .await?;
            // A delivery is only remembered when it landed: a dry run and a
            // JSON dump leave the memory untouched. A memory failure never
            // fails a run whose playlist already delivered.
            if output == PlaylistSink::Qobuz && !dry_run {
                memory.record(&listener, &generated);
                if let Err(error) = memory.save() {
                    eprintln!("jam: the discovery memory was not updated: {error}");
                }
            }
            Ok(())
        }
        Command::Status => context.status().await,
    }
}

/// The run's date in UTC, as `YYYY-MM-DD`, for the dated discovery default.
fn today() -> String {
    chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now())
        .format("%Y-%m-%d")
        .to_string()
}

/// Open the credential store, honouring the test hook when one was set.
fn open_store(cfg: &Config) -> Result<Store> {
    match &cfg.store_dir {
        Some(dir) => {
            let identity = machine_id().context("could not determine this machine's identity")?;
            Ok(Store::open(dir, identity))
        }
        None => Store::open_default().context("could not open the credential store"),
    }
}

/// What every subcommand needs to reach the outside world.
struct Ctx<'a> {
    http: &'a Http,
    store: &'a Store,
    account: Option<&'a str>,
    user: Option<&'a str>,
    /// The run's UTC date, computed once so every name derives from it.
    date: String,
}

impl Ctx<'_> {
    /// The credential document and its selected account, loaded once.
    ///
    /// Reached only by a run that needs a field: a public read with `--user`
    /// and no sink credential never calls it.
    fn selected<'a>(&self, slot: &'a mut Option<Selected>) -> Result<&'a Selected> {
        if slot.is_none() {
            *slot = Some(credentials::load_selected(self.store, self.account)?);
        }
        slot.as_ref().ok_or_else(|| {
            anyhow::anyhow!("internal error: the credential document was not loaded")
        })
    }

    /// The ListenBrainz user a discovery run speaks as: `--user`, else the
    /// selected account's ListenBrainz user. Resolved before selection so the
    /// memory can be read under the same key the run will write.
    async fn discovery_listener(&self) -> Result<String> {
        if let Some(user) = self.user {
            return Ok(user.to_string());
        }
        let mut slot = None;
        let selected = self.selected(&mut slot)?;
        if let Some(user) = selected.listenbrainz_user() {
            return Ok(user.to_string());
        }
        self.listenbrainz_user(selected).await
    }

    /// The ListenBrainz user name for a run: the recorded name, else derived
    /// from that account's token. Reading recommendations is public, so the
    /// token's only job here is naming the user when the document does not.
    async fn listenbrainz_user(&self, selected: &Selected) -> Result<String> {
        if let Some(user) = selected.listenbrainz_user() {
            return Ok(user.to_string());
        }
        let Some(token) = selected.listenbrainz_token() else {
            bail!(
                "the credential document at host `jam` carries no ListenBrainz account name for \
                 account `{name}`\n  it needs either `{user_path}` or `{token_path}`, to derive the \
                 name from\n  add one with `octx creds add jam`",
                name = selected.name,
                user_path = selected.path("listenbrainz.user"),
                token_path = selected.path("listenbrainz.token"),
            );
        };
        lb::validate_token(self.http, token).await
    }

    /// The read side: a source, normalized into a playlist document.
    async fn recs_document(&self, count: Option<usize>) -> Result<PlaylistDocument> {
        let mut slot = None;
        // A public read with `--user` needs no credential at all.
        let user = match self.user {
            Some(user) => user.to_string(),
            None => {
                let selected = self.selected(&mut slot)?;
                self.listenbrainz_user(selected).await?
            }
        };

        match lb::recs(self.http, &user, count).await? {
            lb::Recs::Ready {
                recommendations,
                model_id,
                last_updated,
                total_mbid_count,
            } => {
                if recommendations.is_empty() {
                    bail!("{}", no_model(&user));
                }
                let mbids: Vec<String> = recommendations
                    .iter()
                    .map(|item| item.recording_mbid.clone())
                    .collect();
                let mut entries = lb::expand(self.http, &mbids).await?;

                // Carry the ranking, and keep the playlist in it: the
                // recommendation order is the order the sink writes.
                let ranking: HashMap<&str, (Option<f64>, Option<i64>)> = recommendations
                    .iter()
                    .map(|item| {
                        (
                            item.recording_mbid.as_str(),
                            (item.score, item.latest_listened_at),
                        )
                    })
                    .collect();
                for entry in &mut entries {
                    let ranked = entry
                        .recording_mbid
                        .as_deref()
                        .and_then(|mbid| ranking.get(mbid));
                    if let Some((score, latest)) = ranked {
                        entry.score = *score;
                        entry.latest_listened_at = *latest;
                    }
                }
                let rank: HashMap<&str, usize> = recommendations
                    .iter()
                    .enumerate()
                    .map(|(index, item)| (item.recording_mbid.as_str(), index))
                    .collect();
                entries.sort_by_key(|entry| {
                    entry
                        .recording_mbid
                        .as_deref()
                        .and_then(|mbid| rank.get(mbid))
                        .copied()
                        .unwrap_or(usize::MAX)
                });

                Ok(PlaylistDocument::new(
                    Provenance {
                        source: "recs".to_string(),
                        user: Some(user),
                        model_id,
                        last_updated,
                        total_mbid_count,
                        prompt: None,
                        mode: None,
                    },
                    entries,
                ))
            }
            lb::Recs::NoModel { .. } => bail!("{}", no_model(&user)),
            lb::Recs::UnknownUser => bail!(
                "ListenBrainz does not know the user `{user}`\n  check the ListenBrainz account \
                 name in the credential document (`{user}`) and in `--user`"
            ),
        }
    }

    /// The read side, from Chosic's recommendation service.
    ///
    /// The seeds are the listener's own most-played artists from ListenBrainz,
    /// or one artist or genre the caller named. This source reads no service
    /// credential: ListenBrainz answers seeds and the listener's own listening
    /// publicly, and Chosic's generator is reached without a key.
    async fn discover_document(
        &self,
        user: &str,
        count: Option<usize>,
        seed_artist: Option<&str>,
        prompt: Option<&str>,
        remembered: &HashSet<String>,
    ) -> Result<PlaylistDocument> {
        let seed = match (seed_artist, prompt) {
            (Some(artist), None) => discover::Seed::Artist(artist.to_string()),
            (None, Some(genre)) => discover::Seed::Genre(genre.to_string()),
            (None, None) => discover::Seed::Account,
            (Some(_), Some(_)) => bail!(
                "`--seed-artist` and `--prompt` cannot both be given\n  \
                 a run seeds from one thing: an artist, a genre, or the account"
            ),
        };

        let entries = match discover::discover(self.http, user, &seed, count, remembered).await? {
            discover::Discovered::Ready(entries) if !entries.is_empty() => entries,
            // Nothing to seed from, or every seed came back empty: the same
            // remedy applies, and no sink may be reached.
            _ => bail!("{}", discover::no_listening(user)),
        };

        Ok(PlaylistDocument::new(
            Provenance {
                source: "discover".to_string(),
                user: Some(user.to_string()),
                ..Provenance::default()
            },
            entries,
        ))
    }

    /// The read side, from LB Radio.
    async fn radio_document(&self, prompt: &str, mode: Mode) -> Result<PlaylistDocument> {
        let mut slot = None;
        let selected = self.selected(&mut slot)?;
        // LB Radio is the one read that genuinely needs a token.
        let token = selected
            .require(selected.listenbrainz_token(), "listenbrainz.token")?
            .to_string();

        let entries = lb::radio(self.http, &token, prompt, mode.as_str()).await?;
        if entries.is_empty() {
            bail!(
                "LB Radio returned no recordings for that prompt and mode, so there is nothing to \
                 write\n  the prompt may match nothing in ListenBrainz's data; nothing was written"
            );
        }

        Ok(PlaylistDocument::new(
            Provenance {
                source: "radio".to_string(),
                user: selected.listenbrainz_user().map(str::to_string),
                prompt: Some(prompt.to_string()),
                mode: Some(mode.as_str().to_string()),
                ..Provenance::default()
            },
            entries,
        ))
    }

    /// The readiness check, so a failure can be avoided rather than reported.
    async fn status(&self) -> Result<()> {
        let mut slot = None;
        let selected = self.selected(&mut slot)?;
        let user = self.listenbrainz_user(selected).await?;

        println!("credential: ok (host `jam`, account `{}`)", selected.name);
        println!("user: {user}");

        match lb::recs(self.http, &user, Some(1)).await? {
            lb::Recs::Ready {
                last_updated,
                total_mbid_count,
                ..
            } => {
                println!(
                    "model: ready (trained {}, {} recording{})",
                    format_time(last_updated),
                    total_mbid_count
                        .map(|count| count.to_string())
                        .unwrap_or_else(|| "an unknown number of".to_string()),
                    if total_mbid_count == Some(1) { "" } else { "s" }
                );
                Ok(())
            }
            lb::Recs::NoModel { .. } => {
                println!("model: none");
                bail!("{}", no_model(&user))
            }
            lb::Recs::UnknownUser => bail!("ListenBrainz does not know the user `{user}`"),
        }
    }

    /// Hand a playlist document to the sink the caller selected.
    ///
    /// `keep_all` is the discovery retention switch: when it is set, no older
    /// discovery playlist is removed. It is ignored by sinks and sources that
    /// have no retention step.
    async fn deliver_playlist(
        &self,
        document: PlaylistDocument,
        sink: PlaylistSink,
        requested: Option<&str>,
        dry_run: bool,
        keep_all: bool,
    ) -> Result<()> {
        match sink {
            PlaylistSink::Json => sink::write_playlist(&document),
            PlaylistSink::Qobuz => {
                // The sink's credential is read before the first Qobuz request.
                let mut slot = None;
                let selected = self.selected(&mut slot)?;
                let token = selected
                    .require(selected.qobuz_token(), "qobuz.user_auth_token")?
                    .to_string();
                let app_id = selected.qobuz_app_id().map(str::to_string);
                let client = qobuz::Client::new(self.http, &token, app_id.as_deref());
                let summary = sync::sync(
                    &client,
                    &document.entries,
                    requested,
                    &document.source.source,
                    &self.date,
                    dry_run,
                )
                .await?;
                eprintln!("jam: {}", summary.line());

                // Retention runs only for the discovery source, only after the
                // delivery above succeeded, and never on a dry run — a failed
                // or rehearsed run must not remove a single playlist.
                if document.source.source == "discover" && !keep_all && !dry_run {
                    let removed = sync::prune(&client, &summary.playlist_id, sync::KEEP).await?;
                    if removed > 0 {
                        eprintln!(
                            "jam: removed {removed} older discovery playlist{}, newest {} kept",
                            if removed == 1 { "" } else { "s" },
                            sync::KEEP
                        );
                    }
                }
                Ok(())
            }
        }
    }
}

/// The message for a source that has nothing to give.
fn no_model(user: &str) -> String {
    format!(
        "ListenBrainz holds no recommendations for `{user}`\n  the collaborative-filtering model \
         is trained from listens ListenBrainz has received, so it has nothing to recommend until \
         listens have been submitted for that user\n  nothing was written — run `jam status` to \
         check again later"
    )
}

/// Format a UNIX timestamp for the status report.
fn format_time(seconds: Option<i64>) -> String {
    match seconds.and_then(|seconds| chrono::DateTime::from_timestamp(seconds, 0)) {
        Some(when) => when.format("%Y-%m-%d %H:%M UTC").to_string(),
        None => "at an unknown time".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_no_model_message_says_what_to_do() {
        let message = no_model("automason");
        assert!(message.contains("automason"), "{message}");
        assert!(message.contains("jam status"), "{message}");
        assert!(message.contains("nothing was written"), "{message}");
    }

    #[test]
    fn timestamps_are_formatted_or_explained() {
        assert_eq!(format_time(Some(0)), "1970-01-01 00:00 UTC");
        assert_eq!(format_time(None), "at an unknown time");
    }
}
