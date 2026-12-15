# icloud-notes-sync

Rust CloudKit sync engine bundled inside `icloud-notes` (`/usr/lib/icloud-notes/icloud-notes-sync`, off `PATH`), originally derived from [icloud-md](https://github.com/coddingtonbear/icloud-md) 0.6.2 (MIT; see [NOTICE](../NOTICE)). Syncs Apple Notes with a folder of Markdown files over `icloud-session`.

Users should run `icloud notes` ([docs/CLI.md](../docs/CLI.md)), which drives this engine with the window's save guardrails and vault lock. Detailed protocol, crash-safety, and merge invariants live in [docs/DESIGN.md](docs/DESIGN.md).

## Direct invocation (dev and debugging)

```sh
cargo run -q -p icloud-notes-sync -- clone --account <dsid> ~/Notes
cargo run -q -p icloud-notes-sync -- pull | push [--dry-run] [--yes] [--committed] | sync [--committed]
cargo run -q -p icloud-notes-sync -- commit [-m WHY] [--file PATH]... [--dry-run] [--yes]
cargo run -q -p icloud-notes-sync -- --quiet status | vault-info | background [--every SECS]
cargo run -q -p icloud-notes-sync -- history <file> | diff <file> <ref> | restore <file>
```

The Notes app resolves the engine via `$ICLOUD_NOTES_SYNC_BIN`, else `/usr/lib/icloud-notes/icloud-notes-sync`, else `PATH`.

## Contract and vault layout

- **Output/exit:** follows the shared `icloud_session::output` contract (exit `0` ok, `1` failure; JSON envelope when piped, `--quiet` bare `data`, error JSON on last line of stderr; progress on stderr as `icloud-notes:progress:...` in machine modes).
- **`sync`:** push then pull over one connection and one lock; returns `{"push": HALF, "pull": HALF|null, "vault_info": ..., "uncommitted": [...]}` (exits `1` if either half fails; skips pull on auth/network failure).
- **`commit`:** marks local changes for iCloud, as they are now, with the reason (`cmd/commit.rs`, `vault/commits.rs`); no network and no vault lock, so it works beside the Notes window. `push`, `sync` and `background` with `--committed` send only that (a bare `push`/`sync` sends every change); `sync|background --commit PATH [-m WHY]` commits first and adds `"commit": HALF`. Each commit and each pulled change is also a commit in `.icloud-notes/history.git` (`vault/gitlog.rs`, needs `git`).
- **`background`:** offline check (`cmd/background.rs`) deciding whether to run `sync --committed` (when `--every` 15 min elapsed, or after a commit; no network/lock when idle). Records last run in `.icloud-notes/background.json`.
- **Vault locking:** `clone`, `pull`, `push`, `sync`, and `restore` acquire the shared vault flock (`--wait SECS`, default 30; busy -> `vault_busy`); read-only commands (`status`, `push --dry-run`, `history`, `diff`, `vault-info`) take no lock and never migrate; `commit` and whatever changes the committed set hold `commit.lock`.
- **State directory (layout 4):** `.icloud-notes/` holds `state.json`, `base/` (merge bases), `history/` (pruned per record/note to newest 20 snapshots + 1/day for 30 days; kept epochs pin their snapshots), `committed.json` (what waits for a push), `history.git` (the vault's git history), and `conflict-backups/`. Legacy layout 3 (`.icloud-md/`) migrates under lock with a `.icloud-md.bak-<timestamp>` backup and tombstone; see [docs/DESIGN.md](docs/DESIGN.md).
- **Performance:** `state.json`'s `sharedDatabase` cursor skips unchanged shared zones between daily full scans; `records/lookup` batches attachment/media lookups per zone (<=200/req) with up to 4 concurrent downloads.

## Development and tests

```bash
cargo build -p icloud-notes-sync
cargo clippy -p icloud-notes-sync --all-targets -- -D warnings
cargo test -p icloud-notes-sync
ICLOUD_NOTES_SYNC_REGEN=1 cargo test -p icloud-notes-sync   # re-record scenarios and goldens; review git diff
```

- Recorded CLI cassettes & scenarios: [tests/differential/README.md](tests/differential/README.md)
- Real CloudKit payload fixtures: [tests/fixtures/README.md](tests/fixtures/README.md)
- Opt-in live write test (`ICLOUD_NOTES_SYNC_LIVE=1`): [tests/live/README.md](tests/live/README.md)
