# Tasks

## 1. Document carries an ISRC

- [x] 1.1 Add `isrc: Option<String>` to `Entry` in `arms/jam/src/document.rs` (beside `album`, `skip_serializing_if = "Option::is_none"`), derive `Deserialize` on `Entry` and `PlaylistDocument`, and bump `DOCUMENT_VERSION` to 2; verify `cargo test -p octx-jam` passes with the existing document tests updated to include the field.
- [x] 1.2 Verify a `json` run still serialises unchanged for an entry without an ISRC (`cargo test -p octx-jam --test mock`, and check the emitted document has no `isrc` key) so the field is additive, not breaking.
- [x] 1.3 Set `isrc` from `additional_info.isrc` where `arms/jam/src/lb.rs` builds entries (`expand`) and from `arms/jam/src/lastfm.rs` where it has none, leaving it unset when the source does not supply one; verify with a fixture test that an entry carrying an ISRC round-trips into the document.

## 2. Chosic client

- [x] 2.1 Add `chosic_api` to `Config` (`https://www.chosic.com`, honouring `OCTX_JAM_CHOSIC_API`) with a `Config::chosic(path)` join helper; verify with a `config.rs` unit test that the default is the site root and the hook overrides it.
- [x] 2.2 Create `arms/jam/src/chosic.rs` with a `Client` holding `&Http`, the base URL, and a `Mutex<Option<String>>` cookie slot, plus `handshake()` that POSTs `/api/tools/handshake` and records the `Set-Cookie` value; verify with a fixture test that `401 Missing token` triggers exactly one re-handshake and a retry.
- [x] 2.3 Implement `search_artist(name) -> Option<Artist>` and `find_artist(name)` applying the exact normalised-name match (NFKD, combining marks stripped, lowercase, punctuation to spaces, whitespace collapsed); verify with `#[test]` cases covering a case-and-diacritic match, a near-miss that must return `None` (`Godspeed You! Black Emperor`), and `Reneé Rapp`.
- [x] 2.4 Implement `artists_by_id(&[String]) -> HashMap<String, Artist>` over `/api/tools/artists?ids=<csv>`; verify with a fixture test that ids, names and genres map correctly and that a missing id is simply absent.
- [x] 2.5 Implement `recommendations(request) -> Result<Vec<Track>>` sending `seed_artists` (comma-joined ids) or `based_on=genre&genre=<g>` plus `limit`, mapping `id, name, artists[].name, album.name, duration_ms, isrc` into the module's `Track`; verify with a fixture test over a captured two-track response, asserting the mapping and `limit` clamping at 100.
- [x] 2.6 Map the two refusals distinctly: `403` with `error: daily_limit_reached` becomes a `QuotaSpent` error carrying the remedy text, and `400` with `message: empty result` becomes `Empty`; verify with unit tests asserting the two are different variants and that neither is a `429`.
- [x] 2.7 Verify the client never retries a `403`: a fixture mock that answers `daily_limit_reached` twice records exactly one request (`arms/jam/tests/mock.rs`).

## 3. The Chosic-backed discovery source

- [x] 3.1 Rewrite `arms/jam/src/discover.rs`: `Seed` keeps `Account`/`Artist`/`Tag` with `Tag` documented as a genre, and `discover()` takes the `chosic::Client`, the ListenBrainz user, the seed, the count, and the memory keys; verify the module compiles with the Last.fm imports gone (`cargo check -p octx-jam`).
- [x] 3.2 Add `lb::top_artists(http, user, count)` over `/1/stats/user/<u>/artists?count=<n>` and `lb::user_listens` reuse for exclusion, mapping both into the source; verify with fixture tests for `200`, `204` (user with no listens), and `404` (unknown user).
- [x] 3.3 Implement seed resolution: read `MAX_SEEDS = 5` top artists (or the one `--seed-artist`, or the one genre), resolve each through `chosic::find_artist`, drop the misses, and fail with the seeds it tried when none resolves; verify with mock tests for all-resolve, partial-resolve and none-resolve.
- [x] 3.4 Build the exclusion set once per run from `lb::user_listens` plus the memory keys, using the existing lowercased `exclusion_key(artist, title)`; verify with the existing discovery exclusion tests, ported to the mock.
- [x] 3.5 Interleave the returned tracks across seed artists round-robin into at most the requested count, filtering excluded and duplicate tracks; verify with a mock whose two seeds each return candidates and assert entries from both appear.
- [x] 3.6 Replace `no_listening()` with a message naming ListenBrainz, the user, and the three remedies (`jam scrobble`, `--seed-artist`, `--prompt`); verify the existing message test is updated and passes.

## 4. One generation per listener per day

- [x] 4.1 Add a day cache to `arms/jam/src/state.rs`: `discovery-day.json` holding `{version, listener, date, entries}`, with `Day::open(path)`, `get(listener, date) -> Option<Vec<Entry>>` and `put(listener, date, entries)`; verify with unit tests for miss, hit, a date mismatch, and a malformed file reading as a miss without failing.
- [x] 4.2 Wire it into `Command::Discover` in `arms/jam/src/run.rs`: read the cache before generating, use a hit as the document, and cache a generation as soon as it succeeds, so a later run that day spends nothing; verify with mock tests where the second same-day invocation records zero `recommendations` requests while both runs report the same playlist.
- [x] 4.3 Verify an emptied playlist refills from the cache: a mock run that deletes the playlist's contents then reruns records zero `recommendations` requests and re-adds the cached tracks.
- [x] 4.4 Verify `--output json` and `--dry-run` write no playlist and record no delivery, yet share the day's cached generation with a later delivery that day (`arms/jam/tests/discover_cli.rs`).

## 5. Command surface and playlist naming

- [x] 5.1 Drop the Last.fm credential requirement from `discover_document` and `discovery_listener` in `arms/jam/src/run.rs`: seeds and the listener key now come from `--user` or the account's `listenbrainz.user`; verify a mock run with a credential document holding no `lastfm.api_key` completes and no message names the field.
- [x] 5.2 Update `sync::default_playlist` in `arms/jam/src/sync.rs` to `Discovery {date}` and `DISCOVERY_PREFIX` with it, and confirm `is_discovery_playlist` still requires an exact `YYYY-MM-DD` tail; verify with unit tests that `Last.fm Discovery 2024-01-01` is not a discovery playlist and `Discovery 2024-01-01` is.
- [x] 5.3 Update `arms/jam/src/run.rs`'s help and error text and `arms/jam/skill.md` so no text claims Last.fm seeding or a Last.fm-derived playlist name; verify by grepping the arm for `Last.fm Discovery` and reading `jam discover --help`.
- [x] 5.4 Clamp `--count` to 100 in the source and state the ceiling in `--help`; verify with a mock asserting the request's `limit` is 100 when `--count 250` is given.
- [x] 5.5 Report the quota condition from `run.rs`: a `QuotaSpent` error exits non-zero with the allowance and its remedy on stderr, and no playlist is created; verify with a mock test.

## 6. Qobuz resolves by ISRC

- [x] 6.1 Extract the resolution in `arms/jam/src/qobuz.rs` into `resolve(entry)`: try `search_track(entry.isrc)`, accept the hit only when the returned item's `isrc` matches case-insensitively, and otherwise fall back to the artist-and-title search; verify with unit tests for an ISRC hit, an ISRC that returns a different track, an ISRC returning nothing, and an entry with no ISRC.
- [x] 6.2 Verify a failed ISRC request does not fail the entry: a mock answering `500` for the ISRC search still resolves the entry through the title search.
- [x] 6.3 Keep the existing summary counts (resolved, unresolved, added, removed) unchanged and verify the `qobuz.rs` integration tests still pass.

## 7. Retire the Last.fm similarity path

- [x] 7.1 Delete `top_artists`, `similar_artists`, `artist_top_tracks`, `tag_top_tracks` and `existing_tracks` from `arms/jam/src/lastfm.rs` with their fixture tests, keeping `recent_tracks` and the scrobble path; verify `cargo clippy -p octx-jam -- -D warnings` is clean.
- [x] 7.2 Update the module docs in `arms/jam/src/lastfm.rs`, `arms/jam/src/state.rs` and `arms/jam/src/discover.rs` so none still calls Last.fm the discovery source or the memory's motivation "deterministic Last.fm data".
- [x] 7.3 Verify no test still mocks a Last.fm similarity endpoint (`grep -r "similar.get\|artist.getTopTracks\|tag.getTopTracks" arms/jam/tests`) and that `arms/jam/tests/mock.rs` serves only what the remaining sources call.

## 8. Integration checks

- [x] 8.1 Run `cargo fmt --check`, `cargo clippy -p octx-jam -- -D warnings`, and `cargo test -p octx-jam`, and confirm all are clean.
- [x] 8.2 Run an end-to-end happy path against the mock: `jam discover --output qobuz` creates `Discovery <today>`, a rerun changes nothing, and the summary counts are reported (`arms/jam/tests/mock.rs`).
- [x] 8.3 Confirm `jam scrobble --source lastfm --output json` still works with only the Last.fm credential, so nothing outside discovery regressed.

## Workflow follow-up

- Run `openspec archive jam-chosic-discovery` once implementation and integration checks are done, so the delta lands in `openspec/specs/jam-arm/spec.md`.
