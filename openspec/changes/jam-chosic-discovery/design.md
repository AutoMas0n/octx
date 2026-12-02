# Design

## Context

See `proposal.md` for why. The constraints that shape the approach:

- **Chosic's endpoints are undocumented.** They are the ones its own browser code calls
  (`/api/tools/handshake`, `/api/tools/search`, `/api/tools/recommendations`,
  `/api/tools/artists`). They answer JSON, they sit behind Cloudflare, and they are not listed in
  `robots.txt`.
- **The handshake is a cookie.** `POST /api/tools/handshake` answers `200 {"success":true}` and sets
  an unremarkable HttpOnly cookie; without it the other endpoints answer
  `401 Missing token`. The site's own code re-handshakes once when it sees that.
- **Artists are identified by their Spotify id.** `/api/tools/search?type=artist` returns
  `{"artists":{"items":[{id,name,image}]}}`. Search is fuzzy and will happily return a different
  artist.
- **`/api/tools/recommendations` is the only metered call.** It is metered **per client address**,
  not per session: a fresh handshake from the same address is refused too. Free allowance is five
  generations a day, answered as `403 {"error":"daily_limit_reached"}`. `/search`, `/artists` and
  `/tracks` are unmetered.
- **The output is stochastic.** The same seed returns a disjoint set of tracks on the next call, and
  two genre runs shared no tracks at all.
- **Mixing rules.** At most five seeds per call; a genre seed cannot be mixed with artist or track
  seeds.
- **`jam` currently answers discovery from Last.fm** (`arms/jam/src/discover.rs`), with a
  deterministic expansion and a `state::Memory` rotation window that exists only because the
  expansion is deterministic.
- **ListenBrainz is public.** `/1/stats/user/<u>/artists` and `/1/user/<u>/listens` need no token
  and answer the two things the source needs: the user's top artists, and the tracks to exclude.

## Goals / Non-Goals

**Goals:**

- One Chosic generation per listener per UTC day, reused by every later run that day.
- A same-day rerun converges on the day's playlist and spends nothing.
- Seeds never silently become a different artist than the one asked for.
- The metered call's quota is reported as what it is, never retried or worked around.
- `Entry` can carry an ISRC so the Qobuz sink has a second way to find a track.

**Non-Goals:**

- Any Chosic premium/API-key path, quota evasion, or allowance extension. Five generations a day is
  treated as a hard limit.
- Multiple Chosic accounts or parallel generations.
- Re-implementing Chosic's own filters (`hide_explicit`, `mood`, year ranges, `track_popularity`).
  The request sends seeds and a limit only.
- Removing the Last.fm *credential*: `jam scrobble --source lastfm` still reads it.
- Migrating or deleting the playlists the previous naming scheme produced.

## Decisions

**A new `chosic.rs` module owns the three endpoints, the handshake cookie, and the response
mapping.** It exposes a client holding `&Http`, an optional cookie, and the base URL, plus
`search_artist`, `artists_by_id`, `recommendations`. Rationale: every other service in the arm is
isolated the same way (`lb.rs`, `lastfm.rs`, `qobuz.rs`), and the handshake's retry-once rule is
state that belongs with the endpoints, not in `run.rs`. Alternatives considered: reuse `lastfm.rs`
and delete it (rejects: the two disagree on identifiers, on metering, and on failure meaning), or
put the calls in `discover.rs` (rejects: `discover.rs` would then own transport, which no other
source module does).

**Seeds resolve only on an exact normalised name match, and a miss is dropped.** Normalisation is
NFKD, combining marks stripped, lowercased, punctuation to spaces, whitespace collapsed. Rationale:
the fuzzy search returns `Silver Mt. Zion`, `Godspeed!` and `Explosions in the Sky` for
`Godspeed You! Black Emperor`. Substituting the first hit would silently change the seed, which is
worse than seeding from four of five artists. Alternative considered: accept the first hit (rejects:
smart-quotes the user's own top artist behind their back).

**Seeds come from ListenBrainz, and the account's own listening is read from ListenBrainz's recent
listens.** Rationale: `discover` needs only Last.fm *today*, and making a discovery run depend on a
shared Last.fm key for seeds and on the account's Last.fm scrobbles for exclusion is what forces the
Last.fm user/session. ListenBrainz answers both publicly, and it is the same user `recs` and `radio`
already speak for, so a run has one identity instead of two. Alternative considered: keep Last.fm
for the exclusion set (rejects: the exclusion set is the account's *own* listening, which
ListenBrainz holds for the very listens the arm submits).

**The day's generation is cached, keyed by listener and UTC date.** A `state.rs`-style document
`discovery-day.json` holds `{version, listener, date, entries}`. A run reads it before generating;
a hit for today's date skips generation entirely; a miss generates and the generation is
cached as soon as it succeeds. Rationale: with a stochastic source, the alternative to a cache is
that a rerun rewrites the day's playlist *and* spends one of five daily generations on doing so —
which also breaks the "rerun converges on nothing" property the sink already provides. Alternative
considered: key the cache on a hash of the request (rejects: an explicit `--playlist` or a different
`--count` would then generate again and spend another generation on the same day; the day is the
unit the source meters in).

**The cache is written when a generation succeeds, not when a delivery lands.** A generation is
spent whether or not the entries reach a sink, so caching only a delivered generation would let an
inspection spend one of five and then let the day's real run spend a second on a different set of
tracks — the inspection would silently change what the day's playlist holds. What stays tied to the
delivery is the discovery memory (`discovery-state.json`), which records what was actually written;
a JSON dump or a dry run still records nothing there.

**The quota refusal is terminal and is not treated as a `429`.** `http.rs` retries `429`
automatically; Chosic's refusal is a different status and a different meaning (spend, not pacing).
The client maps `403` with `error: daily_limit_reached` to a distinct error carrying the remedy, and
the arm exits non-zero without writing. Rationale: retrying an exhausted quota spends battery and
seconds to reach the same answer, and the existing "absent data is terminal" rule in the spec already
says a source's own refusal is final.

**`--count` clamps to 100.** Upstream caps `limit` at 100 (a request for 250 returns 100), so asking
for more only invites a mismatch between what was asked for and what arrives.

**The Chosic request sends seeds and a limit only.** `hide_explicit`, `hide_same_artist`, mood and
year filters are deliberately unset, so the two call shapes are `seed_artists=<ids>&limit=<n>` and
`based_on=genre&genre=<g>&limit=<n>`. Rationale: fewer parameters means fewer ways for the
undocumented surface to change under us.

**Entries gain `isrc: Option<String>` and `DOCUMENT_VERSION` becomes 2.** Chosic's track objects
carry `isrc`; ListenBrainz listens carry it in `additional_info`. Rationale: an ISRC identifies a
recording worldwide, while `title + artist` search is a guess. `Entry` derives `Deserialize` as well
as `Serialize` so the day cache can store and reload entries.

**The Qobuz sink tries the ISRC first, and treats that attempt as best-effort.** A `track/search`
whose result item carries an `isrc` equal (case-insensitively) to the entry's is accepted; a
mismatch, an empty result, or a failed request falls through to the existing artist-and-title
search. Rationale: ISRC handling in Qobuz's public API is not documented, so a failure there must not
fail an entry that the title search would have matched.

**The default discovery playlist is `Discovery YYYY-MM-DD`.** The `Last.fm ` prefix goes away with
the source. `sync::is_discovery_playlist` matches the new prefix and still requires an exact
`YYYY-MM-DD` tail, so the previous scheme's playlists are neither targets nor pruning candidates —
they stay where the user left them.

**`state::Memory` stays, keyed by the ListenBrainz user.** The cache prevents regeneration; the
memory prevents the *next* day's generation from repeating what was recently served. They answer
different questions and neither replaces the other. Its doc comments lose their "deterministic
source" wording.

**`lastfm.rs` loses `top_artists`, `similar_artists`, `artist_top_tracks`, `tag_top_tracks`, and
`existing_tracks`.** Nothing else uses them once the source is Chosic-backed. `recent_tracks` and
the scrobble path stay, together with the Last.fm credential.

**`--prompt` means a genre.** Chosic has no free-text prompt; its genre vocabulary is the tag list
at `/data/all_genres.json`. A prompt is passed as `based_on=genre&genre=<value>` and an unknown
value comes back as `400 empty result`, reported like any other empty seed.

## Risks / Trade-offs

- **Undocumented endpoints can change without notice** → every response shape gets a fixture test in
  `chosic.rs`, so a change fails loudly with the offending body rather than producing a thin
  playlist, matching how `lb.rs` and `lastfm.rs` are tested.
- **Cloudflare may challenge a non-browser client** → the client sends the arm's own user agent and
  treats a `403` that is *not* `daily_limit_reached` as an error naming the status, so a block is
  reported as a block rather than as an empty result. If challenges begin, the fix belongs in
  `chosic.rs` alone.
- **Five generations a day against an IP** → the day cache is the mitigation, and a spent quota is
  reported once. A household with several listeners shares one allowance; the second listener's
  first run of the day may therefore fail, which the message states.
- **Seeds read all-time statistics, not a recent window.** ListenBrainz reports listen counts per
  window; a month of light listening put a single 13-listen artist at the top and then artists with
  one or two listens, and Chosic answered a seed set of noise with period crooners. All-time
  ranking reflects taste and still moves as counts accumulate.
- **Static seeds plus a stochastic source can still repeat** → the existing memory window keeps
  recently served tracks out for `WINDOW = 200` deliveries.
- **A dropped seed can thin the result** → when every seed misses, the run fails with a message
  naming the seeds it tried, rather than writing a playlist of whatever came back.
- **ISRC search on Qobuz is unverified** → it is best-effort, and the mock tests cover both the hit
  and the fall-through, so an unsupported endpoint costs one wasted request per entry, never a
  failed run.

## Migration Plan

1. Add `isrc` to `Entry` and bump `DOCUMENT_VERSION` to 2. Documents are read only by the arm's own
   sinks and by nothing else, so version 1 documents remain valid for the sources that produce them.
2. Land `chosic.rs` with its fixture tests.
3. Switch `discover.rs` to the Chosic source; delete the Last.fm similarity functions.
4. Rename the default playlist and update `is_discovery_playlist`.
5. Update `arms/jam/skill.md` and `--help` text.

Rollback is a revert: the previous Last.fm source, its functions, and the old default name all come
back together, and the day cache file is simply left unread. Nothing is deleted from any account, and
the playlists the new scheme wrote remain as ordinary playlists.

## Open Questions

None.
