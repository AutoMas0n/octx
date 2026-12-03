## 1. Remove the subcommand surface

- [x] 1.1 Delete the `Scrobble` variant and the `ListenSink` and `ListenSource` enums from `arms/jam/src/cli.rs`, and reword the module and top-level docs for a one-direction arm
- [x] 1.2 Delete the `scrobble` dispatch arm, the `scrobble` method, `identity_user`, and `read_input` from `arms/jam/src/run.rs`
- [x] 1.3 Rewrite `no_model` in `arms/jam/src/run.rs` and `no_listening` in `arms/jam/src/discover.rs` so neither names a subcommand that no longer exists
- [x] 1.4 Assert in `arms/jam/tests/mock.rs` that `--help` lists `recs`, `discover`, `radio`, `status` and that `scrobble --help` fails

## 2. Delete the write-side code

- [x] 2.1 Delete `arms/jam/src/lastfm.rs` and its module declaration, and confirm nothing else imports it
- [x] 2.2 Delete `arms/jam/src/scrobble.rs` — listen identity, the NDJSON reader, and the rejection type — and its module declaration
- [x] 2.3 Delete `submit`, `submit_failure`, and the submit body types from `arms/jam/src/lb.rs`, keeping the reads
- [x] 2.4 Delete `Listen`, `Attribution`, `ListenDocument`, and the Last.fm terms URL from `arms/jam/src/document.rs`
- [x] 2.5 Reduce `arms/jam/src/sink.rs` to the playlist writer

## 3. Narrow what the reads return

- [x] 3.1 Replace `lb::user_listens`'s `Vec<Listen>` with `Vec<Played>`, carrying only the artist and title the exclusion set matches on
- [x] 3.2 Drop the now-unread fields from `LbListen` and `LbTrackMetadata`, and confirm `discover` still builds the same exclusion keys

## 4. Retire the Last.fm credential

- [x] 4.1 Delete `LastfmApp`, `LastfmAccount`, the `lastfm` fields, `lastfm_api_key`, and `lastfm_user` from `arms/jam/src/credentials.rs`
- [x] 4.2 Delete `lastfm_api` and its env hook from `arms/jam/src/config.rs`
- [x] 4.3 Confirm a document that still carries a `lastfm` block parses, in a test

## 5. Dependencies and fixtures

- [x] 5.1 Drop the `uuid` dependency from `arms/jam/Cargo.toml`
- [x] 5.2 Remove the `lastfm` blocks from the credential fixtures in `arms/jam/tests/support/mod.rs` and `arms/jam/tests/mock.rs`
- [x] 5.3 Delete `arms/jam/tests/scrobble.rs`, and rewrite the tests elsewhere that asserted a removed subcommand, sink, or message

## 6. Documentation

- [x] 6.1 Rewrite `arms/jam/skill.md` for a read-only arm: drop the write-side options, examples, and network host, and say that a leftover `lastfm` block is ignored

## 7. Deployment

- [x] 7.1 Remove the two 23:30 `jam scrobble` lines from the Orange Pi's crontab, and keep a backup of the previous crontab
- [x] 7.2 Confirm the remaining `jam discover` and Qobuz token-harvest lines are intact

## 8. Verification

- [x] 8.1 `cargo fmt -p octx-jam` and `cargo clippy -p octx-jam --all-targets -- -D warnings` clean
- [x] 8.2 `cargo test -p octx-jam` green
- [x] 8.3 `openspec validate remove-jam-scrobble --strict` valid
- [x] 8.4 Release, then `octx update` on the Orange Pi, and run one `jam discover --dry-run` per account to prove the arm still works
