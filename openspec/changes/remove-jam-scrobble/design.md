# Design

## Context

See `proposal.md` for why. The constraints that shape the approach:

- **The exclusion set needs two fields per listen.** `discover` uses a listen only to
  answer "has this artist already been played?" and "what are this account's most-played
  artists?". Artist and title carry both. Timestamp, album, duration, and the stable
  identity carry neither, and existed only so a submitted listen could be de-duplicated
  on ListenBrainz's side.
- **Listen identity was load-bearing in exactly one place.** A v5 UUID over user,
  timestamp, artist, and title, derived so re-reading the whole input every run needed
  no offset or state file. With no submission there is nothing to de-duplicate against,
  so the namespace, the function, and the `uuid` dependency all go.
- **Three readers of the removed code, not one.** `lb.rs` derived an identity as a
  fallback for a missing upstream `recording_msid`; `run.rs` read NDJSON through the
  parser. Both are submit-side, so both go with it.
- **The credential document does not deny unknown fields.** A `lastfm` block left in a
  deployed document therefore parses fine once the field is removed, which is what makes
  this a no-migration change for the Pi.

## Decisions

- **Delete rather than deprecate.** A `scrobble` that prints "use Last.fm" and exits
  non-zero would keep the subcommand in `--help`, keep the Last.fm client compiled, keep
  the listen document in the binary, and still need the crontab lines removed. The
  saving of leaving it is a worse error message for a command nobody should run.

- **`user_listens` survives, narrowed to a `Played { artist, title }`.** The alternative
  was to keep the listen document and simply stop writing it, which would leave a
  serialize-only type with a `version`, a `kind`, an optional attribution chain, and a
  submit-shaped identity that nothing consumes. Narrowing the return type to the two
  fields actually read makes the remaining contract obvious and lets
  `LbListen`/`LbTrackMetadata` drop three fields.

- **`Attribution` and `LASTFM_TERMS_URL` go with the document.** They existed because
  Last.fm's terms require a credit on any public copy of its data. The arm no longer
  copies Last.fm data — the `discover` seeds are ListenBrainz's and the candidates are
  Chosic's — so carrying the notice would be a stale obligation, not compliance.

- **A `lastfm` credential field is ignored, not rejected.** The document has no
  `deny_unknown_fields`, so removal needs no coordinated credential rewrite on any
  machine that is already deployed. Verified by the Pi's own account document, which
  still carries `lastfm.api_key` and both `lastfm.user` values.

- **The failure messages stop naming the removed command.** `no_model` and
  `no_listening` both told the reader to run `jam scrobble`. They now say listens must
  arrive from elsewhere, without naming a subcommand that does not exist.

## Risks

- **A schedule calling the removed subcommand fails loudly, once.** The Pi's crontab has
  two `jam scrobble` lines; they are removed in the same change. Nothing else in the
  deployment calls it. A stale scheduled line elsewhere would surface as clap's
  "unrecognized subcommand" on the next run, which is unambiguous rather than silent.

- **The exclusion set is slightly narrower.** It used to compare a listen's timestamp,
  album, and duration too — in the removed document, not in the query. The exclusion
  match was always case-insensitive artist-plus-title, so nothing observable changes.

- **`jam status` still reports on the recommendation model, not on listen arrival.** A
  user whose listens have stopped arriving sees `204` and the existing "no model"
  guidance, which no longer points at a way to fix it from this arm. That is correct —
  the fix is outside the arm — but it is a support question the message cannot answer.
