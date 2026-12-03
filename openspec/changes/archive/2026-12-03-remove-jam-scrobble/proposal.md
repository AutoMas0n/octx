## Why

`jam scrobble` reads listens from Last.fm, NDJSON, or ListenBrainz and submits them
to ListenBrainz. It was built when the arm was the only way to get a Qobuz account's
listening into ListenBrainz, which the recommendation model and the discovery seeds
both read.

That is no longer true. Qobuz is connected to Last.fm directly, and Last.fm scrobbles
to ListenBrainz on its own. The subcommand is now a second, unmaintained path to a
result that already happens, and it has been failing nightly on the deployment that
runs it: `error: Last.fm refused the request (error 33): Pro Required - The owner of
this API key must have an active Pro subscription to call this method`.

A scheduled job that fails every night is worse than no job. The reading of listens
that the arm genuinely needs — the exclusion set in `discover`, and seeding from
top artists — stays; it is the writing that goes.

## What Changes

- **Removed**: the `jam scrobble` subcommand, its `--source`, `--input`, `--limit`,
  and `--output` flags, and the `ListenSink` and `ListenSource` enums.
- **Removed**: the Last.fm client, which existed solely to read the scrobbles
  `scrobble` submitted. The `lastfm` credential fields become unread.
- **Removed**: listen identity derivation and the NDJSON reader, which existed to give
  submitted listens stable identities.
- **Removed**: the normalized listen document, its Last.fm attribution, and the
  ListenBrainz submit call.
- **Unchanged**: `jam discover` still reads the account's own listens from
  ListenBrainz to seed from and to exclude. It now keeps only the artist and title of
  each listen, which is all those two jobs need.
- **Unchanged**: `recs`, `radio`, `status`, the playlist document, both sinks, and the
  Qobuz sync.

The arm becomes read-only with respect to listening history: it consumes listens and
never produces them.

## Impact

- Affected specs: `jam-arm` — the arm contract's subcommand list, and the removal of
  the write-side requirements.
- Affected code: `arms/jam/src/{lastfm,scrobble}.rs` deleted;
  `arms/jam/src/{cli,run,sink,document,lb,credentials,config}.rs` reduced;
  `arms/jam/tests/scrobble.rs` deleted; `uuid` dependency dropped.
- **Deployment**: the Orange Pi crontab runs two `jam scrobble` lines at 23:30 daily.
  They must be removed in the same change, or they fail against a binary that no
  longer has the subcommand. The Qobuz token harvest and the two `jam discover` lines
  are unaffected.
- **No migration for stored data**: a `lastfm` block left in the `jam` credential
  document is ignored rather than rejected, since the document does not deny unknown
  fields.
