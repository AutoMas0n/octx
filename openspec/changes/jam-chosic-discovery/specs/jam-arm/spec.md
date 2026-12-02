# Spec Delta

## ADDED Requirements

### Requirement: Chosic recommendation source

The `jam discover` subcommand SHALL derive its candidates from Chosic's recommendation service. It SHALL resolve its seeds to that service's artist identifiers and request recommendations for all of them in one call, rather than one call per seed.

#### Scenario: Recommendations from the account's own listening

- **WHEN** `jam discover --output json` is run for a user with ListenBrainz listening
- **THEN** the arm seeds from that user's most-listened artists and produces entries the service returned for them

#### Scenario: Explicit count

- **WHEN** `jam discover --count 20 --output json` is run
- **THEN** the arm returns at most 20 entries

#### Scenario: A seed artist

- **WHEN** `jam discover --seed-artist "Reneé Rapp" --output json` is run
- **THEN** that artist is the only seed, and the result draws on the artists the service relates to it

#### Scenario: A prompt selects a genre

- **WHEN** `jam discover --prompt shoegaze --output json` is run
- **THEN** the seed is that genre rather than the account's own listening

#### Scenario: A given seed replaces the account default

- **WHEN** a seed artist or a prompt is given
- **THEN** the account's own top artists are not used as seeds

#### Scenario: One request for every seed

- **WHEN** a run resolves four seed artists
- **THEN** it requests recommendations once, naming all four

### Requirement: The count is clamped to the source's maximum

The discovery source SHALL accept an optional count and SHALL clamp it to the largest number of entries the service returns in one response, which is 100, rather than asking for more than the service can give.

#### Scenario: Count above the maximum

- **WHEN** `jam discover --count 250 --output json` is run
- **THEN** the arm asks for 100 entries and returns at most that many

#### Scenario: Count below the maximum

- **WHEN** `jam discover --count 20 --output json` is run
- **THEN** the arm asks for 20 entries

### Requirement: Seed resolution skips rather than guesses

The service's artist search is fuzzy. The arm SHALL accept a search result only when its name matches the seed after normalising case, diacritics, and punctuation, and SHALL drop a seed with no such match rather than substituting a different artist.

#### Scenario: An exact match is accepted

- **WHEN** a seed differs from the service's spelling only in case or diacritics
- **THEN** that artist identifier is used as a seed

#### Scenario: A near miss is dropped

- **WHEN** the search returns only artists whose names differ from the seed
- **THEN** the seed is not used and no other artist is substituted for it

#### Scenario: Some seeds resolve and some do not

- **WHEN** four of five seeds resolve
- **THEN** the run proceeds on the four resolved seeds

#### Scenario: No seed resolves

- **WHEN** none of the candidate seeds resolves
- **THEN** the arm exits non-zero reporting that nothing could be seeded, and writes no playlist

### Requirement: One generation per listener per day

The service returns a different selection for the same seed on every call. The arm SHALL cache the document a generation produced, keyed by the listener and the run's UTC date, and SHALL serve a same-day rerun from that cache instead of generating again.

#### Scenario: A same-day rerun generates nothing

- **WHEN** `jam discover --output qobuz` is run twice within the same UTC date
- **THEN** the second run makes no generation request and targets the same playlist

#### Scenario: A rerun restores an emptied playlist

- **WHEN** the day's playlist is emptied by hand and the same invocation is run again that day
- **THEN** the cached entries refill it, without a generation request

#### Scenario: The next day generates again

- **WHEN** a run happens on the following UTC date
- **THEN** a generation request is made and the cache is replaced

#### Scenario: A generation is cached however the run delivers

- **WHEN** a run generates entries and then delivers them, inspects them as JSON, or rehearses writing them
- **THEN** the cache holds that generation, so a later run that day spends nothing

#### Scenario: Inspection alone writes no playlist

- **WHEN** `jam discover --output json` or `jam discover --output qobuz --dry-run` is run
- **THEN** no playlist is written and the discovery memory records no delivery

#### Scenario: An unreadable cache is not fatal

- **WHEN** the cached document is missing or unreadable
- **THEN** the run generates afresh and reports the condition without failing

#### Scenario: Listeners sharing a machine keep their own generation

- **WHEN** two accounts on one machine each run `jam discover` on the same UTC date
- **THEN** each listener's generation is cached under its own key, and a rerun by either spends no generation

### Requirement: Metered generation quota

The service meters playlist generations and refuses further ones once its daily allowance is spent. The arm SHALL treat that refusal as terminal: it SHALL exit non-zero, name the condition and its remedy, and SHALL NOT retry it or attempt to obtain a fresh allowance by any means.

#### Scenario: The allowance is spent

- **WHEN** the service refuses a generation because its daily allowance is spent
- **THEN** the arm exits non-zero, reports that the allowance is spent, and writes no playlist

#### Scenario: The refusal is not retried

- **WHEN** the service refuses a generation for that reason
- **THEN** the arm makes no further generation request in that run

#### Scenario: The refusal is not a rate limit

- **WHEN** the service refuses a generation because its daily allowance is spent
- **THEN** the arm does not apply its HTTP 429 backoff and retry rule

#### Scenario: An empty result is not a quota refusal

- **WHEN** the service reports that a seed yielded nothing
- **THEN** the arm reports the seed rather than the allowance, and no other seed's result is discarded

### Requirement: Discovery seeds from ListenBrainz

The discovery source SHALL take the account's own listening from ListenBrainz: the user's most-listened artists for the default seed, and the user's recent listens for exclusion. Both SHALL be public reads that need no token. The user SHALL be the run's ListenBrainz user.

#### Scenario: Seeds come from statistics

- **WHEN** the default seed is used
- **THEN** the arm reads the user's top artists from ListenBrainz over the user's all-time listening and seeds from a bounded number of them, because a short window ranks artists by a handful of listens and seeds from noise

#### Scenario: No Last.fm credential is needed

- **WHEN** `jam discover --output json` is run and the credential document carries no `lastfm.api_key`
- **THEN** the run completes without naming that field

#### Scenario: An unknown user

- **WHEN** the ListenBrainz user does not exist
- **THEN** the arm exits non-zero naming the user, and writes no playlist

#### Scenario: An account with no listening

- **WHEN** the user has no listens and no seed was given
- **THEN** the arm exits non-zero reporting that there is nothing to seed from, and writes no playlist

## MODIFIED Requirements

### Requirement: Discovery excludes the account's own listening

The discovery source SHALL NOT include a track the account has already listened to, matched case-insensitively on artist and title. The listening it excludes SHALL be read from the user's recent listens in ListenBrainz.

#### Scenario: An already-scrobbled track is not recommended

- **WHEN** a candidate's artist and title match a track the account has already listened to in ListenBrainz
- **THEN** that candidate is absent from the result

#### Scenario: The account's listening is read once per run

- **WHEN** the discovery source runs
- **THEN** it reads the account's recent listens once and applies that set to every candidate

### Requirement: Discovery results are spread across seed artists

The discovery source SHALL return entries drawn from more than one seed artist when more than one seed yields candidates, so that a result is not dominated by a single artist.

#### Scenario: Result spans seeds

- **WHEN** several seed artists each yield acceptable candidates
- **THEN** the returned entries are drawn from more than one of them

#### Scenario: One seed yields candidates

- **WHEN** only one seed artist yields acceptable candidates
- **THEN** the arm returns the entries it has and does not fail

### Requirement: Normalized playlist document

The arm SHALL reduce every source to a single normalized playlist document: an ordered list of entries each carrying at least a title and an artist credit, plus a recording MBID and an ISRC when the source supplies one. The selected sink SHALL receive this document and SHALL NOT depend on which source produced it.

#### Scenario: Both sources converge on one shape

- **WHEN** the `recs` source and the `radio` source are each run against their endpoints
- **THEN** each produces entries with the same fields and the sinks accept either without source-specific handling

#### Scenario: Entries carry fields for later matching

- **WHEN** an entry is produced
- **THEN** it retains the recording MBID and the ISRC when the source supplied them, plus its title, artist credit, album, and duration

#### Scenario: Document carries provenance

- **WHEN** a source returns an identity for the recommendation set it produced
- **THEN** the document records that provenance, so a consumer can tell which set it is looking at

#### Scenario: A source without MBIDs still produces a document

- **WHEN** the discovery source yields entries that carry no recording MBID
- **THEN** the document is still produced, and the Qobuz sink resolves those entries

### Requirement: Resolve entries to Qobuz tracks

The `--output qobuz` sink SHALL resolve each document entry to a Qobuz track identifier, preferring the entry's ISRC when it carries one and otherwise searching the catalog on artist and title. An entry with no acceptable match SHALL be skipped and reported without aborting the run.

#### Scenario: Match found

- **WHEN** an entry matches a Qobuz track
- **THEN** that track's identifier is included in the run's resolved set

#### Scenario: An ISRC match found

- **WHEN** an entry carries an ISRC that Qobuz holds
- **THEN** that track's identifier is used without an artist-and-title search

#### Scenario: No usable ISRC

- **WHEN** an entry carries no ISRC, or its ISRC matches nothing
- **THEN** the sink falls back to searching on artist and title

#### Scenario: No match found

- **WHEN** an entry has no acceptable Qobuz match by either route
- **THEN** the entry is omitted from the resolved set and reported as unresolved, and the remaining entries are still resolved

### Requirement: Target playlist selection

The Qobuz sink SHALL accept a target playlist by name or identifier and create it when the named playlist does not exist. When no target is given, the arm SHALL use the default name for the selected source, which no two sources share. The discovery default SHALL carry the run's UTC date.

#### Scenario: Existing target

- **WHEN** `--playlist Discovery` names a playlist that exists
- **THEN** the arm syncs into that playlist

#### Scenario: Missing named target

- **WHEN** `--playlist Discovery` names a playlist that does not exist
- **THEN** the arm creates it and syncs into it

#### Scenario: No target given

- **WHEN** `--output qobuz` is used without `--playlist`
- **THEN** the arm targets the default for that source

#### Scenario: Defaults do not collide

- **WHEN** `jam recs --output qobuz` and `jam radio --output qobuz` are run with no `--playlist`
- **THEN** each targets its own default playlist

#### Scenario: Discovery default carries the run's date

- **WHEN** `jam discover --output qobuz` is run with no `--playlist`
- **THEN** the arm targets a playlist whose name carries that run's UTC date, creating it when it does not exist

#### Scenario: Reruns on one day converge on one playlist

- **WHEN** `jam discover --output qobuz` is run twice within the same UTC date
- **THEN** both runs target the same playlist and the second makes no change

#### Scenario: An explicit target overrides the default

- **WHEN** `jam discover --output qobuz --playlist Jams` is run
- **THEN** the arm syncs into `Jams` and adds no date to that name

### Requirement: Discovery playlist retention

After delivering a discovery result, the arm SHALL remove older discovery playlists so that at most a given number remain, keeping the most recent. It SHALL treat a playlist as a discovery playlist only when its name matches the discovery naming pattern exactly, SHALL never remove the playlist it just delivered, and SHALL NOT remove any playlist that does not match. A run configured to keep everything SHALL remove nothing.

#### Scenario: Older playlists are pruned to the limit

- **WHEN** a run delivers a result and more discovery playlists exist than the limit
- **THEN** the oldest are removed so that the limit remains, and the run's own playlist is among those kept

#### Scenario: Discovery playlists named by an earlier release

- **WHEN** the account holds playlists whose names carry the prefix discovery used before this change
- **THEN** they are not removed, because their names do not match the current pattern

#### Scenario: Only discovery playlists are candidates

- **WHEN** the account holds playlists the discovery source did not name, including the `recs` and `radio` defaults
- **THEN** none of them is removed

#### Scenario: Retention can be disabled

- **WHEN** a run is configured to keep every discovery playlist
- **THEN** nothing is removed

#### Scenario: A failed delivery does not prune

- **WHEN** delivery to the sink fails
- **THEN** no playlist is removed

#### Scenario: Fewer playlists than the limit

- **WHEN** fewer discovery playlists exist than the limit
- **THEN** none is removed

## REMOVED Requirements

### Requirement: Last.fm-seeded recommendation source

**Reason**: Last.fm's similarity graph and its fixed per-artist "top tracks" ranking gave the same
small pool every run, so the daily discovery playlist repeated itself week to week. Its expansion
is replaced by Chosic's stochastic recommendations, specified as the Chosic recommendation source
requirement above.

**Migration**: `jam discover` keeps its subcommand, its `--seed-artist`, `--prompt`, `--count`,
`--playlist`, `--keep`, and `--dry-run` flags and its `--output json|qobuz` sinks. What changes is
where candidates come from: seeds and the exclusion set move to ListenBrainz, which needs no
token, so a `lastfm.api_key` is no longer required for `discover` and the `lastfm` credential is
read only by `jam scrobble --source lastfm`. The default playlist name drops the `Last.fm ` prefix,
so the first run after upgrading targets a new `Discovery <date>` playlist; earlier
`Last.fm Discovery <date>` playlists are left in place and are no longer pruning candidates.
