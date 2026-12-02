# Proposal

## Why

`jam discover` is supposed to give the account a fresh daily playlist, but its seed pool is
stable and its expansion is deterministic: the account's all-time Last.fm top artists, the artists
Last.fm calls similar to those, and those artists' fixed "top tracks" ranking. The rotation memory
added by `jam-discovery-variety` only hides the problem — it excludes what earlier runs delivered,
so a small stable pool is now shuffled and re-served instead of honestly repeated. The result is a
weekly playlist that feels the same every time.

Chosic's Similar Songs Finder answers the same question from a much larger and, crucially,
stochastic pool: the identical seed returns a different set of tracks on every call, and it fans
out across artists itself. Swapping the engine keeps the intent — seeds from the account's own
listening, exclusion of what it already plays, one dated playlist per day, idempotent convergence,
dry-run, retention — and removes the reason the output went stale.

## What Changes

- **`discover` is re-backed by Chosic instead of Last.fm.** The Last.fm similarity stack
  (`top_artists`, `similar_artists`, `artist_top_tracks`, `tag_top_tracks`) stops being a
  recommendation source. A run now resolves up to five seed artists to Chosic artist ids and asks
  Chosic for recommendations in a single call.
- **Seeds and exclusion come from ListenBrainz, not Last.fm.** Top artists come from
  ListenBrainz's public statistics for the account's user and the exclusion set from that user's
  recent listens. Both are public reads that need no token, so `discover` no longer needs
  `lastfm.api_key`. Last.fm remains only for `jam scrobble --source lastfm`.
- **A seed that cannot be resolved is skipped, never guessed.** Chosic's artist search is fuzzy; a
  name that does not match after normalisation is dropped and the run continues on the seeds that
  did resolve.
- **One generation per listener per day, cached.** Because Chosic's output is stochastic, a
  same-day rerun would otherwise rewrite the day's playlist and spend another metered generation.
  The day's generated document is cached and reused, so a rerun converges on nothing and a
  `--dry-run` costs no generation.
- **The free quota is reported, not evaded.** Chosic meters playlist generations per client
  address (five per day) and answers `403 daily_limit_reached`. The arm fails with that condition
  and its remedy, and never retries it.
- **BREAKING**: the default discovery playlist name loses its `Last.fm ` prefix —
  `Discovery YYYY-MM-DD`. Existing `Last.fm Discovery *` playlists are left alone; they simply
  stop being pruning candidates.
- **Entries gain an ISRC**, when the source supplies one, and the Qobuz sink prefers it over
  artist-and-title matching. The document version is bumped.
- **`--count` clamps to the source's cap of 100** rather than spending more metered generations.

## Capabilities

### New Capabilities

None. The behavior belongs to the existing `jam-arm` capability.

### Modified Capabilities

- `jam-arm`: the discovery source is re-specified around Chosic rather than Last.fm — its seeds,
  its exclusion set, its per-day generation cache, its quota failure, its playlist naming, and the
  document's ISRC field with ISRC-first resolution.

## Impact

- `arms/jam/src/discover.rs` — replaced source: ListenBrainz seeds, Chosic recommendation call,
  seed resolution, exclusion against ListenBrainz listens, `--count` clamping, tagged entries.
- New `arms/jam/src/chosic.rs` — handshake, artist search, recommendations, and the response
  mapping.
- New day-generation cache beside the existing discovery memory (`arms/jam/src/state.rs` or a
  sibling module) under `{data_dir}/octx/jam`.
- `arms/jam/src/document.rs` — optional `isrc` on `Entry`, provenance naming the generating
  service; `DOCUMENT_VERSION` bumped.
- `arms/jam/src/qobuz.rs` — resolve by ISRC first, artist and title as the fallback.
- `arms/jam/src/lastfm.rs` — the similarity functions are removed; the scrobble source stays.
- `arms/jam/src/config.rs` — Chosic endpoints and a test hook.
- `arms/jam/src/sync.rs` — the discovery playlist prefix and its default name.
- `arms/jam/src/cli.rs`, `arms/jam/skill.md` — help text no longer promises Last.fm seeding.
- Tests: `arms/jam/tests/discover.rs`, `arms/jam/tests/discover_cli.rs`,
  `arms/jam/tests/discovery_memory.rs`, and the mock support in `arms/jam/tests/support/mod.rs`.
- `openspec/specs/jam-arm/spec.md` — the delta in this change, synced on archive.
