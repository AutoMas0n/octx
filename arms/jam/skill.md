---
name: jam-octx
description: Turns ListenBrainz and Chosic recommendations into a playlist document and Qobuz playlist.
---

# jam

## Description
Turns recommendations into a playlist document — and, when asked, into an idempotent Qobuz playlist. `recs` and `radio` read ListenBrainz; `discover` answers from Chosic's playlist generator, seeded by the account's own ListenBrainz listening. Every source reduces to the same document, and every sink consumes one. It runs once per invocation and carries no scheduler.

The arm is read-only with respect to listening history: it never submits listens to ListenBrainz. Connect Qobuz to Last.fm directly and let Last.fm scrobble to ListenBrainz, or submit listens some other way; the arm consumes that history to seed and to exclude, and produces no part of it.

The Qobuz target is **jam-owned**: the sink converges the playlist on the source's current output, so a track that is no longer recommended, a hand-added track, or a hand-reordering is removed or overwritten on the next run. Point `--playlist` at a dedicated playlist, not one you edit by hand.

## Usage
```
octx x jam recs   [--count N] [--playlist <name|id>] [--dry-run] --output <json|qobuz>
octx x jam radio  --prompt PROMPT --mode <easy|medium|hard> [--playlist <name|id>] [--dry-run] --output <json|qobuz>
octx x jam discover [--count N] [--playlist <name|id>] [--seed-artist ARTIST | --prompt TAG] [--keep] [--dry-run] --output <json|qobuz>
octx x jam status
```

Global options apply to every subcommand: `--account <name>`, `--user <name>`, `--help`, `--version`.

## Options
### Read side (`recs`, `radio`)
- `--count N` — recordings to request from the collaborative-filtering endpoint (default 25, clamped to its maximum of 1000). `recs` only.
- `--prompt PROMPT` — ListenBrainz prompt language, for example `artist:(queen)` or `tag:(shoegaze)`. Required by `radio`.
- `--mode <easy|medium|hard>` — how adventurous the radio picks are. Required by `radio`.
- `--playlist <name|id>` — target Qobuz playlist. A name is resolved against the account's own playlists and created when missing; a numeric value is used as the playlist id without a lookup. Ignored by `--output json`.
- `--dry-run` — resolve and report the intended additions and removals without writing. `--output qobuz` only.
- `--output <json|qobuz>` — where the playlist document goes. Required.

### Discovery (`discover`)
- `--count N` — entries to ask for (default 25, clamped to its maximum of 100).
- `--seed-artist ARTIST` — seed from this one artist instead of the account's own listening. The name must match Chosic's spelling apart from case, accents and punctuation; a name it cannot match is dropped rather than replaced with a similar artist. Conflicts with `--prompt`.
- `--prompt GENRE` — seed from this genre instead of the account's own listening. Conflicts with `--seed-artist`.
- `--playlist <name|id>` — target Qobuz playlist, as for the read side, except the default is `Discovery YYYY-MM-DD` (the run's UTC date), so a same-day re-run converges on one playlist and each day gets its own. Ignored by `--output json`.
- `--keep` — leave every existing discovery playlist in place. Without it, a successful `--output qobuz` delivery removes all but the newest ten `Discovery YYYY-MM-DD` playlists; no other playlist is ever a candidate, and `Last.fm Discovery *` playlists from earlier builds are left alone.
- `--dry-run` — resolve and report without writing, and without pruning. `--output qobuz` only.
- `--output <json|qobuz>` — where the playlist document goes. Required.

`discover` seeds from the account's most-played artists in ListenBrainz, resolves each to a Chosic artist, and asks Chosic's playlist generator for recommendations once for all of them together. It needs no credential of its own: seeds and the listening to exclude are public ListenBrainz reads.

Chosic meters generations per address per day — five a day, free — so the generation is cached for the listener and UTC date at `{data_dir}/octx/jam/discovery-day.json`, and every later run that day reuses it instead of spending another. Only the first run of a day spends a generation; `--output json` and `--dry-run` reuse the same cache, and write neither a playlist nor a delivery record. When the allowance is spent, the run exits non-zero naming that fact and writes nothing — it is never retried. `jam recs` and `jam radio` do not spend a generation.

`discover` also excludes what the account has already played *and* what a recent run already delivered, so the daily playlist rotates instead of repeating itself. A successful `--output qobuz` delivery records what it wrote to a per-listener memory at `{data_dir}/octx/jam/discovery-state.json` (the most recent 200 deliveries per listener); a `--dry-run` or `--output json` run records no delivery. Delete that file to start fresh. Candidates are drawn round-robin across artists, so no single artist fills a playlist.

### Global
- `--account <name>` — the account the run speaks as. Defaults to the document's `default`, or the sole account when exactly one exists. There is no fallback between accounts.
- `--user <name>` — the user name for the source that needs one, instead of the account's. A public `recs` read with `--user` needs no credential at all.
- `--help`, `--version` — standard.

## Examples
- `octx x jam recs --output json` — print the recommendations for the default account's ListenBrainz user; needs no Qobuz credential
- `octx x jam recs --count 50 --output qobuz` — sync 50 recommendations into the default `ListenBrainz Discovery` playlist
- `octx x jam radio --prompt "artist:(queen)" --mode hard --output qobuz --playlist "Radio Jams"` — fill `Radio Jams` from an LB Radio prompt
- `octx x jam recs --output qobuz --dry-run` — report what a sync would add and remove without touching the playlist
- `octx x jam discover --output qobuz` — build today's `Discovery YYYY-MM-DD` playlist from the account's ListenBrainz listening, pruning older discovery playlists to ten
- `octx x jam discover --seed-artist "Reneé Rapp" --count 40 --output qobuz` — seed from one artist instead of the account's own listening
- `octx x jam discover --prompt shoegaze --output json` — print tracks for a genre without touching Qobuz
- `octx x jam status` — check whether a `recs` run could succeed before scheduling one

## Credentials
One host, `jam`, holds a JSON account document. Add or replace it with:

```
octx creds add jam
```

The document's shape:

```json
{
  "version": 1,
  "default": "jesse",
  "accounts": {
    "jesse": {
      "listenbrainz": { "user": "automason", "token": "<lb token>" },
      "qobuz": { "user_auth_token": "<qobuz token>", "app_id": "<optional override>" }
    }
  }
}
```

- `listenbrainz.user`/`token` and `qobuz.user_auth_token` belong to one account. A `lastfm` block left behind by an earlier build is ignored, not an error.
- `--account <name>` selects the entry; without it the document's `default` is used, or the sole account. Several accounts with no default, or an unknown name, fail while naming the accounts present.
- Only the fields a run needs are read: `--output json` never reads the Qobuz fields, and a public `recs --user` read reads nothing at all. No credential value is ever printed.

## Prerequisites
- **The ListenBrainz account must already have listens.** `recs` reads a collaborative-filtering model ListenBrainz trains from listens an external scrobbler submits, and `discover` seeds from the account's most-played artists; `jam` cannot create that input, so a user with no listening history has neither. Submit listens through another route — Last.fm with Qobuz connected is the simplest. ListenBrainz only rebuilds that model on its own daily run (currently 02:01 UTC), so an account with listens submitted since the last one keeps answering `204` for up to a day — that is the model catching up, not a fault.
- **A credential document at host `jam`** (above) with the account fields the run needs: `listenbrainz.user`/`token` for `recs`, `radio`, and `status`; `qobuz.user_auth_token` for `--output qobuz`. `discover` reads a ListenBrainz user and no other service credential.
- **A Qobuz account** whose `user_auth_token` is in the document, for `--output qobuz`. The catalog and playlist endpoints are what the sink talks to.
- **Network access** to `api.listenbrainz.org`, `listenbrainz.org/player`, `www.qobuz.com`, and `www.chosic.com` (for `discover`).
- **An external scheduler** (cron, a systemd timer, or `termux-job-scheduler`) for recurring runs. The arm runs once per invocation and carries no timer; schedule one command per account, one target playlist per line. Guard a scheduled `recs` with `octx x jam status` so it skips rather than fails while no model exists, and run the first one with `--dry-run`.

## Failure modes
- **No subcommand** — exits non-zero and prints usage listing `recs`, `radio`, `discover`, and `status`.
- **A document-producing subcommand without `--output`**, or with a sink invalid for it — exits non-zero before any request. `status` needs no sink.
- **The credential document is absent, malformed, or lacks a needed field** — exits non-zero naming the field's path (for example `accounts.wife.qobuz.user_auth_token`) and host `jam`, and never echoing a value. Add the field with `octx creds add jam`.
- **Several accounts and no `default`, or an unknown `--account`** — exits non-zero naming the accounts present; nothing is requested.
- **The recommendation endpoint answers `204`, or a source otherwise yields nothing** — exits non-zero with guidance and writes nothing. A source with nothing to give is never treated as an empty playlist, so no track is removed and no document reaches stdout. This is normal both for a user with no listening history yet and for one whose listens landed since ListenBrainz's last daily model rebuild — check `octx x jam status` again after that run before concluding anything is wrong.
- **`radio` without `--prompt` or `--mode`** — exits non-zero naming the missing argument.
- **`discover` with no listening to seed from** — exits non-zero with guidance naming ListenBrainz; the account has no top artists there, so pass `--seed-artist` or `--prompt`, or get listens flowing there first. Nothing is written.
- **`discover` with a seed Chosic cannot match** — a seed whose name does not match an artist in Chosic's catalogue is dropped rather than replaced with a similar one; when every seed drops, the run exits non-zero naming the seeds it tried, and nothing is written.
- **Chosic's daily generation allowance is spent** — exits non-zero naming the allowance and its remedy, and writes nothing. It is not retried, and it is not the HTTP `429` backoff path. A generation that succeeded earlier the same day is cached, so a later run that day reuses it and spends nothing.
- **`discover` with `--seed-artist` and `--prompt` together** — exits non-zero before any request; the two seeds are mutually exclusive.
- **`--output qobuz` for an account with no `qobuz.user_auth_token`** — exits non-zero naming that field before any Qobuz request.
- **A Qobuz request is rate-limited (`429`)** — the arm backs off and retries; if retries are exhausted it exits non-zero reporting the Qobuz error. An entry whose catalog search fails is reported and skipped, and the rest of the run continues.
