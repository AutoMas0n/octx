## MODIFIED Requirements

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

### Requirement: Credential document

The arm SHALL read the credential document at host `jam` and interpret its value as a JSON document of accounts: a required `version`, an optional `default`, and an `accounts` map carrying `listenbrainz.user`/`token` and `qobuz.user_auth_token`. It MUST NOT implement credential storage, decryption, or environment handling.

A `lastfm` block, at the document's top level or on an account, SHALL be ignored rather than rejected, so a document written for an earlier version continues to work.

#### Scenario: A run that needs no field does not read it

- **WHEN** `--user` names a public ListenBrainz account and `--output json` is selected
- **THEN** the run completes without reading or requiring the credential document

#### Scenario: A leftover Last.fm block is not an error

- **WHEN** the document still carries a `lastfm.api_key` or an account's `lastfm.user`
- **THEN** the run proceeds as if that block were absent

### Requirement: Arm contract

The `jam` arm SHALL accept `--help` and `--version`, write its output to stdout and diagnostics to stderr, and exit 0 on success and non-zero on failure. Its help SHALL list every subcommand.

#### Scenario: Help

- **WHEN** `jam --help` is run
- **THEN** the arm prints usage describing its subcommands, sinks, and flags — `recs`, `radio`, `discover`, and `status` — and exits 0

#### Scenario: A removed subcommand is not advertised

- **WHEN** `jam --help` is run
- **THEN** `scrobble` appears in neither the subcommand list nor the usage line
