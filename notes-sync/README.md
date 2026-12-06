# icloud-notes-sync

The sync engine inside the [icloud-notes](../notes/README.md) package: your
iCloud Notes as a folder of Markdown files, synced both ways, in Rust, with
[icloud-session](../session) for the Apple sign-in. It was originally
derived from [icloud-md](https://github.com/coddingtonbear/icloud-md) 0.6.2
by Adam Coddington (MIT; see [NOTICE](../NOTICE)) and has gone its own way
since.

It implements clone, pull, status, push (with `--dry-run`), sync, history,
diff and restore, over the note codec (protobuf, the Notes document model,
tables, attachments), the Markdown renderer and parser, diff3 merging and
the CloudKit client. The tests are unit suites (many first derived from
icloud-md's), golden corpora, recorded CloudKit sessions replayed end to
end, and recorded CLI scenarios that require the same exit codes, output,
requests and vault files as when they were recorded. A live write test runs
against a real account on request only (see below). How it behaves where
that isn't obvious, and why, is in [docs/DESIGN.md](docs/DESIGN.md).

It is not a command of its own. The package installs it off PATH, at
`/usr/lib/icloud-notes/icloud-notes-sync`, and the Notes window, its
background sync and the `icloud notes` command run it (`icloud notes sync [--only pull|push]`,
`sync --only push --dry-run`, `clone`, `history [--records]`, `diff`,
`revert`; see [docs/CLI.md](../docs/CLI.md)). Up to notes-sync-v0.2.0 it
was a package of its own, `icloud-notes-sync`; icloud-notes now replaces
it, and the engine is released with icloud-notes, not on its own.

Run directly, for development or debugging, it takes these commands (from a
checkout, `cargo run -q -p icloud-notes-sync -- <command>`, or the
installed `/usr/lib/icloud-notes/icloud-notes-sync <command>`):

```console
$ icloud-notes-sync clone --account <dsid> ~/Notes
$ icloud-notes-sync pull
$ icloud-notes-sync --quiet status
$ icloud-notes-sync push
$ icloud-notes-sync sync
$ icloud-notes-sync history <file>
$ icloud-notes-sync diff <file> <id>|<from>..<to>
$ icloud-notes-sync restore <file>
$ icloud-notes-sync --quiet vault-info
$ icloud-notes-sync --quiet background [--every SECS]
```

Exit codes are Omarchy's, as in every iCloud tool
([docs/CLI.md](../docs/CLI.md)): 0 on success (`status`, `push --dry-run`
and `diff` report their changes in the result), 1 on any failure. The
error's `code` says which failure it was:

| kind | codes |
|---|---|
| error | `internal`, `io` (a file or disk failure), `error` (a failure icloud-sessiond itself reported; icloud-session's errors read as in every iCloud tool), `vault_busy`, `vault_lock`, `vault_needs_update`, `vault_from_newer_tool`, `unsupported_vault_layout`, `corrupt_state_file`, `version_content_unavailable`, `cloudkit_request_failed` for an HTTP 4xx (iCloud refused the request) |
| usage | `usage`, `ambiguous_tracked_file`, `already_cloned_directory`, `too_many_deletions` (most of the vault's note files are gone: nothing is pushed until `push --yes` or `sync --yes`) |
| not signed in, or the vault isn't set up for this account | `sign_in_required` (sign in with icloud-sessiond), `session_rejected` (iCloud keeps answering 401/421 although icloud-sessiond still holds the sign-in: sign in again), `not_cloned_directory`, `unbound_account`, `account_mismatch`, `requested_account_mismatch`, `notes_unavailable` |
| not found | `untracked_file`, `unknown_version_snapshot`, `cloudkit_zone_fetch_failed` for a `ZONE_NOT_FOUND` zone |
| a service unavailable | `offline`, `network`, `session_service` (icloud-sessiond unreachable), `keyring_unavailable`, `bad_response` (an answer that cannot be read), `cloudkit_request_failed` (an HTTP 5xx or a transport failure), `cloudkit_zone_fetch_failed` |

Output follows the contract every iCloud tool shares
([icloud_session::output](../session/src/output.rs)): text on a terminal;
when piped, or with `--json`, the envelope `{"ok":true,"data":…,"summary":"…"}`;
`--quiet` prints only `data` (the command's result: what the Notes app
reads); `--styled` forces text; `--count` prints how many entries
(`status`, `push`, `pull` changes, `history`, `vault-info` notes) and
`--ids-only` their files (`status`, `push`, `restore`) or snapshot ids
(`history`). The flags combine: ids-only > count > quiet > json > styled. In
those machine modes stdout is exactly one JSON document, and status lines
and progress go to stderr. A failure is
`{"ok":false,"error":{"code":"sign_in_required","message":…,"hint":…}}`
on one line of stderr in a machine mode, its last line (`code` is the
error's class in snake case; `hint`, when present, says how to fix it), and
`error: …` / `hint: …` on stderr in text mode: stdout only ever holds a
result.

`sync` is for the Notes app: push, then pull, in one run
over one connection (one icloud-sessiond `Session()` call, one TLS
connection, one lock). Each half is exactly `push` and `pull`; the pull runs
unless the push found the sign-in gone or refused (`session_rejected`) or iCloud out of reach. Its data
is `{"push": HALF, "pull": HALF|null, "vault_info": …}` even when a half
failed, HALF being `{ok, exit_code, result, lines}` (the command's own data
and its human report) or `{ok, exit_code, error}` (`{code, message,
hint?}`); a failed half is reported only there, with no separate error
object; each half's `exit_code` is 0 or 1. It exits 1 when either half
failed, else 0. No network is the error `offline` (nothing reachable at all:
icloud-sessiond says so at once) or `network`.

clone, pull, push, sync and restore take the vault's lock, the one the Notes app
holds while it is open (`--wait SECS` to wait for it; busy is the error
`vault_busy`); status, history, diff and push --dry-run only read and
take none.

A vault keeps the engine's state in `.icloud-notes/` (vault layout 4):
`state.json`, `base/` (each note's last-synced body, the merge base),
`history/` and the app's `conflict-backups/`. A vault from an older engine
(or icloud-md) keeps them in `.icloud-md/` (layout 3). Read-only commands
read it there; the first command that takes the lock moves it to
`.icloud-notes/`, after copying `.icloud-md/` to `.icloud-md.bak-<UTC time>`
(kept: delete it once you are happy), and leaves a tombstone
`.icloud-md/state.json` that makes an older engine refuse the vault as
written by a newer version. Note files are not touched. See
docs/DESIGN.md §1.

History lives in `.icloud-notes/history/<record>/` (one JSON snapshot of a
note's or table's CloudKit text per version that pull or push saw) and
`.icloud-notes/history/<note>/epochs/` (one entry per run that changed the
note, naming the snapshot current for each of its records). It is kept
bounded: each record keeps its newest 20 snapshots, plus the newest one of
each day for the last 30 days, and each note its epochs by the same rule;
a snapshot a kept epoch names is never dropped. Pruning happens when a
version is recorded, and touches only that note's directories. Recording
reads only the latest snapshot's file. status and push --dry-run record no
history. `vault-info` prints what the app reads from the vault's state,
`stateDir` included. `background` is what the Notes app runs every
minute, from its window while it is open and from its systemd timer while
it is closed: one decision (`cmd/background.rs`) and then a `sync`, or
nothing. It syncs when the last sync is `--every` old (default 15
minutes), or sooner for local changes made since the last sync started,
never while one of them is younger than 10 seconds; a change a sync left
behind (refused, or the sync failed) waits for the next due sync or a new
edit. The local check is the plan `push --dry-run` makes, stopped where it
would first connect to iCloud (`local_changes` in `cmd/push.rs` takes no
connector at all), so a run with nothing due needs no sign-in, no network
and no lock and writes nothing. A due sync first asks icloud-sessiond
whether anyone is signed in, and skips when not. Every sync (`sync` or
`background`) records when it started and whether it worked in
`background.json` beside the state. In the vault Notes syncs (`~/Documents/Notes`),
use `icloud notes` (see [docs/CLI.md](../docs/CLI.md)).

The app finds the engine at `$ICLOUD_NOTES_SYNC_BIN` when that is set (the
Qt tests point it at a stub; point it at `target/debug/icloud-notes-sync`
to run the app against a development build), else at
`/usr/lib/icloud-notes/icloud-notes-sync`, else as `icloud-notes-sync` on
PATH.

state.json's `sharedDatabase` records where the shared-database listing
left off, so a pull walks only the shared zones that changed (and lists them
all from scratch at least daily, or when the key is missing). A pull or
clone looks up the attachments of all its notes in one `records/lookup`
walk per zone and record type, and downloads up to four attachment files at
once. Both are in docs/DESIGN.md §1. In a machine mode (`--json`,
`--quiet`, piped, ...), progress goes to stderr as
`icloud-notes:progress:...` lines.

## Development

```bash
cargo build -p icloud-notes-sync
cargo clippy -p icloud-notes-sync --all-targets
cargo test -p icloud-notes-sync
```

The recorded CLI scenarios (cassettes, expected results, and how to
re-record them) are described in
[tests/differential/README.md](tests/differential/README.md). Every test with
recorded expectations (scenarios, `tests/golden/`, the real-fixture goldens)
rewrites them from the current code with

```bash
ICLOUD_NOTES_SYNC_REGEN=1 cargo test -p icloud-notes-sync
```

after which `git diff` shows what changed - review it before committing.

A live write test against a real iCloud account, confined to one test
folder and checked against a fresh clone, lives in
[tests/live/](tests/live/README.md). It only runs with
`ICLOUD_NOTES_SYNC_LIVE=1`.

## License

MIT, see [LICENSE](../LICENSE). Originally derived from icloud-md (MIT, Adam
Coddington) and node-diff3 (MIT); see [NOTICE](../NOTICE).
