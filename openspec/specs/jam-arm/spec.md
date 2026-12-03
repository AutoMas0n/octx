# jam-arm Specification

## Purpose
Lets a user turn an on-demand ListenBrainz recommendation into a normalized playlist document, and — when they ask for it — materialize the entries that exist in the Qobuz catalog into an idempotent Qobuz playlist. Recommendations are read from a model ListenBrainz builds from listens that an external scrobbler submits; the arm never creates that input, and it never turns an absent input into a destructive write.

## Requirements

### Requirement: On-demand invocation only

The `jam` arm SHALL act only when explicitly invoked with a subcommand — `recs`, `radio`, `discover`, or `status`. It SHALL NOT consume ListenBrainz scheduled or `created_for` playlists, and SHALL NOT run as a daemon, watcher, or scheduler. Any recurring schedule is an external concern that invokes the arm.

The arm SHALL consume listening history and SHALL NOT produce it: it submits no listens to ListenBrainz.

#### Scenario: Invoked with a source subcommand

- **WHEN** `jam` is run with a supported subcommand and an output sink valid for it
- **THEN** it performs that invocation's work and exits

#### Scenario: Invoked with no subcommand

- **WHEN** `jam` is run with no subcommand
- **THEN** it exits non-zero and prints usage listing the available subcommands

#### Scenario: The listen-writing subcommand is gone

- **WHEN** `jam scrobble --output listenbrainz` is run
- **THEN** the arm rejects the subcommand as unrecognized, exits non-zero, and submits nothing

### Requirement: Explicit output selection

The arm SHALL require an output sink on every invocation that produces a document, and SHALL NOT default to one. It SHALL support the sinks `json`, `qobuz`, and `listenbrainz`, and SHALL reject a sink that is not valid for the chosen subcommand. The `status` subcommand SHALL NOT require a sink, because it produces no document.

#### Scenario: No sink selected

- **WHEN** `jam recs` is run without `--output`
- **THEN** the arm exits non-zero and prints usage listing the available sinks

#### Scenario: Unknown sink

- **WHEN** `jam recs --output spotify` is run
- **THEN** the arm exits non-zero and does not make an upstream request

#### Scenario: Status requires no sink

- **WHEN** `jam status` is run without `--output`
- **THEN** the arm reports status rather than failing for a missing sink

#### Scenario: A sink from the other direction is rejected

- **WHEN** `jam recs --output listenbrainz` is run
- **THEN** the arm exits non-zero and makes no request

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

### Requirement: Collaborative-filtering recommendation source

The `jam recs` subcommand SHALL fetch that user's recording recommendations from the collaborative-filtering recommendation endpoint, accepting an optional count. It SHALL require the ListenBrainz credential and SHALL derive the user name from it rather than reading it from storage; the credential identifies the user, and the arm SHALL NOT depend on the endpoint rejecting anonymous reads.

#### Scenario: Default recommendations

- **WHEN** `jam recs --output json` is run with a valid credential
- **THEN** the arm derives the user name from the credential, requests that user's recording recommendations with the default count, and proceeds to normalize them

#### Scenario: Explicit count

- **WHEN** `jam recs --count 50 --output json` is run
- **THEN** the arm requests at most 50 recommendation records from ListenBrainz

#### Scenario: Count is clamped

- **WHEN** a count larger than the endpoint's documented maximum is requested
- **THEN** the arm requests the maximum rather than forwarding an out-of-range value

### Requirement: LB Radio source

The `jam radio` subcommand SHALL require a prompt and a mode of `easy`, `medium`, or `hard`, and SHALL fetch a playlist from the ListenBrainz LB Radio endpoint using them. It SHALL require the ListenBrainz credential.

#### Scenario: Prompt-driven radio

- **WHEN** `jam radio --prompt "artist:(queen)" --mode hard --output json` is run
- **THEN** the arm requests LB Radio for that prompt and mode and proceeds with the returned recordings

#### Scenario: Missing prompt or mode

- **WHEN** `jam radio` is run without `--prompt` or without `--mode`
- **THEN** the arm exits non-zero naming the missing argument and makes no request

### Requirement: A source with nothing to give is not an empty playlist

When a source reports that no recommendations exist for the user — ListenBrainz answering `204 No Content` — or otherwise yields no entries because nothing was available, the arm SHALL exit non-zero before performing any write. It SHALL report the condition and its remedy, SHALL NOT deliver an empty document to any sink, and SHALL NOT retry the request with backoff.

#### Scenario: No model has been generated

- **WHEN** `jam recs --output qobuz --playlist Jams` is run and the recommendation endpoint answers `204`
- **THEN** the arm exits non-zero, explains that ListenBrainz holds no recommendations yet, and the target playlist is left unchanged

#### Scenario: No listening to seed from

- **WHEN** `jam discover --output qobuz` is run for an account whose ListenBrainz user has no listens
- **THEN** the arm exits non-zero, explains that ListenBrainz holds no listening for that user to seed from, names `--seed-artist` and `--prompt` as ways to seed from something else, and writes no playlist

#### Scenario: Empty result is not delivered to stdout

- **WHEN** a source yields no entries because none exist
- **THEN** no playlist document is written to stdout

#### Scenario: Empty result is not a removal instruction

- **WHEN** the Qobuz sink is selected and the source has nothing to give
- **THEN** no track is removed from the target playlist

### Requirement: Diagnostic status subcommand

The `jam status` subcommand SHALL report whether the arm could produce recommendations: whether the ListenBrainz credential is present, the user name derived from it, and whether ListenBrainz currently holds a recommendation model for that user. It SHALL require only the ListenBrainz credential, SHALL make no change to any playlist, and SHALL exit 0 only when a `recs` invocation could succeed.

#### Scenario: Ready

- **WHEN** `jam status` runs with a stored credential and a generated model
- **THEN** it reports readiness, including the model's last-updated time, and exits 0

#### Scenario: No model yet

- **WHEN** `jam status` runs and the recommendation endpoint answers `204`
- **THEN** it reports that ListenBrainz holds no recommendations yet and exits non-zero

#### Scenario: Missing credential

- **WHEN** `jam status` runs with no ListenBrainz credential stored
- **THEN** it exits non-zero naming the credential and the `octx creds add listenbrainz` command

#### Scenario: Status writes nothing

- **WHEN** `jam status` runs
- **THEN** no playlist is created, modified, or removed

### Requirement: Normalize recordings via the player endpoint

For a source that yields recording MBIDs, the arm SHALL convert them into playlist entries with track title and artist credit by calling the ListenBrainz player endpoint. It MUST NOT send more than 50 recording MBIDs in a single player request.

#### Scenario: Small result set

- **WHEN** a source yields 30 recording MBIDs
- **THEN** the arm makes a single player request containing those MBIDs

#### Scenario: Large result set

- **WHEN** a source yields 120 recording MBIDs
- **THEN** the arm makes three player requests, none containing more than 50 MBIDs

#### Scenario: Entry metadata

- **WHEN** a player response is parsed
- **THEN** each entry carries the recording MBID, title, and artist credit from the response

### Requirement: JSON output sink

The `--output json` sink SHALL write the normalized playlist document to stdout in a machine-readable form. It MUST NOT require a Qobuz credential and MUST NOT contact Qobuz.

#### Scenario: Qobuz-free viewing

- **WHEN** `jam radio --prompt "tag:(shoegaze)" --mode easy --output json` is run with only the ListenBrainz credential stored
- **THEN** the arm completes and writes the document to stdout without requesting a Qobuz credential or reaching the Qobuz API

#### Scenario: Document round-trips

- **WHEN** the arm writes the document
- **THEN** stdout parses as JSON and its entries carry the recording MBID, title, and artist credit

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

### Requirement: Idempotent playlist sync

When a source has yielded entries, the Qobuz sink SHALL diff the resolved track identifiers against the current contents of the target playlist and apply only the additions and removals needed to converge. Running the same invocation twice with unchanged upstream data SHALL make no changes on the second run. A source that yields nothing because nothing exists is not covered by this requirement — it is a failure, not an empty resolved set.

#### Scenario: Second identical run is a no-op

- **WHEN** an invocation completes and the same invocation is run again against unchanged ListenBrainz data
- **THEN** the target playlist is unchanged

#### Scenario: Tracks removed upstream

- **WHEN** a previously resolved track is no longer present in the source's current output
- **THEN** the arm removes it from the target playlist

#### Scenario: Converge never runs on an empty source

- **WHEN** the source has nothing to give
- **THEN** convergence is not performed and no track is removed

### Requirement: Ordered, crash-safe convergence

When a source has yielded entries, the Qobuz sink SHALL leave the target playlist ordered by the source's ranking rather than by the order in which mutations occurred, and SHALL apply additions before removals so that an interrupted run cannot leave the playlist thinner than it found it.

#### Scenario: Order follows the source

- **WHEN** a source yields a ranked list and the target playlist already holds some of it
- **THEN** the converged playlist is in the source's order

#### Scenario: Additions precede removals

- **WHEN** a run both adds and removes tracks
- **THEN** the additions are applied first, so a failure between the two leaves extra tracks rather than missing ones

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

### Requirement: Non-mutating preview

The arm SHALL support a dry-run mode that resolves entries and reports the additions and removals it would make without modifying any Qobuz playlist.

#### Scenario: Dry run

- **WHEN** `jam recs --output qobuz --dry-run` is run
- **THEN** the arm reports the intended changes and the target playlist is unchanged

### Requirement: Credential document

The arm SHALL read the credential document at host `jam` and interpret its value as a JSON document of accounts: a required `version`, an optional `default`, and an `accounts` map carrying `listenbrainz.user`/`token` and `qobuz.user_auth_token`. It MUST NOT implement credential storage, decryption, or environment handling.

A `lastfm` block, at the document's top level or on an account, SHALL be ignored rather than rejected, so a document written for an earlier version continues to work.

#### Scenario: A run that needs no field does not read it

- **WHEN** `--user` names a public ListenBrainz account and `--output json` is selected
- **THEN** the run completes without reading or requiring the credential document

#### Scenario: A leftover Last.fm block is not an error

- **WHEN** the document still carries a `lastfm.api_key` or an account's `lastfm.user`
- **THEN** the run proceeds as if that block were absent

### Requirement: Credential document failures

The arm SHALL require only the fields the selected subcommand and sink need, and SHALL fail before any authenticated request — naming the absent field as a path into the document and the `octx creds add jam` command — when the document is absent, is malformed, or lacks a needed field. It MUST NOT print any credential value, including when reporting such a failure.

#### Scenario: Only the needed fields are requested

- **WHEN** the arm runs `--output json` for an account whose entry carries no `qobuz` field
- **THEN** the run completes without requiring one and makes no Qobuz request

#### Scenario: Missing field names its path

- **WHEN** the selected source or sink needs a field the selected account lacks
- **THEN** the arm exits non-zero before any authenticated request, naming the field's path and the `octx creds add jam` command

#### Scenario: No document is stored

- **WHEN** host `jam` is absent from the store
- **THEN** the arm exits non-zero naming the host and the `octx creds add jam` command

#### Scenario: A malformed document is reported, not echoed

- **WHEN** the stored value is not the expected document
- **THEN** the arm exits non-zero naming host `jam` and the failure, and no part of the stored value appears in stdout or stderr

#### Scenario: Credential value never appears in output

- **WHEN** the arm logs or reports its run or a failure
- **THEN** no credential value appears in stdout or stderr

### Requirement: Account selection

The arm SHALL accept `--account <name>` selecting the account a run speaks as. When it is omitted the document's `default` SHALL be used, or the sole account when exactly one exists; several accounts with no default, or a name that is not present, SHALL fail before any request while naming the accounts available. A run SHALL speak for exactly one account, with no fallback between them.

#### Scenario: An explicit account

- **WHEN** `--account wife` is given
- **THEN** the run uses that entry's fields

#### Scenario: The document's default account

- **WHEN** `--account` is omitted and the document names a `default`
- **THEN** that account is used

#### Scenario: A single account needs no default

- **WHEN** `--account` is omitted, exactly one account exists, and no `default` is named
- **THEN** that account is used

#### Scenario: Several accounts and no default

- **WHEN** `--account` is omitted and several accounts exist with none named as default
- **THEN** the arm exits non-zero before any request, naming the accounts available

#### Scenario: An unknown account

- **WHEN** `--account ghost` is given and no such entry exists
- **THEN** the arm exits non-zero naming the requested account and the accounts present

### Requirement: Resilience and reporting

The arm SHALL stay within ListenBrainz's one-request-per-second guidance, SHALL respect the stricter per-token limit the LB Radio endpoint enforces, and SHALL retry requests rejected with HTTP 429 using backoff. A partial resolution or upload failure SHALL be reported and SHALL NOT abort resolution of the remaining entries. The Qobuz sink SHALL report a summary of resolved, unresolved, added, and removed counts. A source's absent-data response is terminal and SHALL NOT be retried.

#### Scenario: Rate limited

- **WHEN** ListenBrainz or Qobuz responds with HTTP 429
- **THEN** the arm backs off and retries rather than failing the run

#### Scenario: LB Radio per-token limit

- **WHEN** LB Radio rejects a request because the token's own request limit was exceeded
- **THEN** the arm backs off and retries rather than failing the run

#### Scenario: Summary output

- **WHEN** a Qobuz sink run completes
- **THEN** the arm reports counts of resolved, unresolved, added, and removed tracks on stderr

#### Scenario: Absent data is not retried

- **WHEN** a source answers with its no-recommendations response
- **THEN** the arm reports it once and exits non-zero without retrying

### Requirement: Arm contract

The `jam` arm SHALL accept `--help` and `--version`, write its output to stdout and diagnostics to stderr, and exit 0 on success and non-zero on failure. Its help SHALL list every subcommand.

#### Scenario: Help

- **WHEN** `jam --help` is run
- **THEN** the arm prints usage describing its subcommands, sinks, and flags — `recs`, `radio`, `discover`, and `status` — and exits 0

#### Scenario: A removed subcommand is not advertised

- **WHEN** `jam --help` is run
- **THEN** `scrobble` appears in neither the subcommand list nor the usage line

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
