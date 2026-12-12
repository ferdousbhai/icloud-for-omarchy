# Recorded CLI scenarios

End-to-end regression tests (`tests/integration/cli_differential.rs`) running `icloud-notes-sync` against recorded CloudKit cassettes with pinned clock/randomness, comparing exit code, `--quiet` stdout/stderr JSON, CloudKit request log, vault files, and mtimes against `expected/<scenario>/`. (Directory is named `differential` from the original icloud-md port; tests now record directly from this crate.)

```bash
cargo test -p icloud-notes-sync --test integration cli_differential
ICLOUD_NOTES_SYNC_DIFF_ONLY=tiny-clone,tiny-push cargo test -p icloud-notes-sync --test integration cli_differential
```

Named assertions (`dup_clone_*`, `bodyless_*`, `attach_*`, `detach_push_*`, `shared_pull_*`, layout migrations `tiny-migrate-v2`/`v3`, `tiny-status-v2`/`v3`) guard against re-recordings quietly masking regressions.

## Re-recording

```bash
ICLOUD_NOTES_SYNC_REGEN=1 cargo test -p icloud-notes-sync --test integration cli_differential
git diff tests/differential/expected   # review before committing
cargo test -p icloud-notes-sync --test integration cli_differential
```

Rewrites `expected/<name>/` (`exit`, `stdout.json`, `error.json`, `requests.json`, `vault/` with `<generator>`, `mtimes.json`) in `scenarios.json` order so `vaultFrom` dependencies stay consistent. `ICLOUD_NOTES_SYNC_REGEN=1 cargo test -p icloud-notes-sync` regenerates all recorded tests and goldens.

## Scenarios and determinism

`scenarios.json` keys: `name`, `cassette`, `args` (`@VAULT@`, `@OUT@`), `vaultFrom`, `edits` (`write`, `append`, `replace`, `delete`, `renameTo`, `json`), `cwd`, `now` (frozen ms), `setupMtimeMs`, `compare` (subset of `exit`, `stdout`, `requests`, `vault`, `mtimes`).

The harness isolates `HOME`/`XDG_RUNTIME_DIR` in a temp dir and sets `ICLOUD_NOTES_SYNC_CASSETTE`, `ICLOUD_NOTES_SYNC_REQUEST_LOG`, `ICLOUD_NOTES_SYNC_NOW`, and `ICLOUD_NOTES_SYNC_DETERMINISTIC=1`.

### Determinism

Under `ICLOUD_NOTES_SYNC_DETERMINISTIC=1`, `vault::rt` produces deterministic outputs:
- UUIDs: 1-based `00000000-0000-4000-8000-<n:012x>`.
- `random_bytes(k)`: 1-based `(m + j) & 0xff`.
- `ReplayTransport` has no shared downloader, so attachment downloads run serially in queue order.

Draws through `vault::rt`: snapshot/epoch IDs, folder/note/replica create IDs, attachment/media UUIDs, and reconcile paragraph UUIDs. Changing draw order/count changes recorded requests and history files.

## Cassette format (v1) and request log

Types: `cloudkit::transport::{Cassette, Interaction, CassetteRequest, CassetteResponse, RequestLog, LoggedRequest}`.

- **Cassette (`cassettes/*.json`):** `{version: 1, account: {dsid, appleId}, ckdatabasewsUrl?, interactions: [{request: {method, path | url, body?}, response: {status?, body | bodyBase64}, repeat?}]}`. Matches the first unused interaction with identical method + path/URL (and JSON-equal `body` when specified). Unmatched requests return HTTP 599.
- **Request log (`requests.json`):** `{requests: [{method, service ("ckdatabasews"|"other"), path, query, body?, matched}]}`. Strips volatile query params (`clientId`, `clientBuildNumber`, `clientMasteringNumber`, `dsid`, `requestId`) and sorts remaining keys.

## Cassette inventory

- **Core:** `tiny-clone`, `tiny-lookup`, `tiny-pull-noop`, `tiny-pull-update`, `tiny-push`, `tiny-push-create`, `tiny-push-delete`, `tiny-sync`.
- **CloudKit edge cases:** `dup-clone` (repeated record across pages), `bodyless-pull` / `bodyless-pull-unfilled`, `bodyless-clone` / `bodyless-clone-unfilled`.
- **Asset bodies:** `asset-clone`, `asset-clone-download-failed`, `asset-lookup`, `asset-pull-update`, `asset-push`.
- **Attachments:** `attach-clone`, `attach-pull` (batched lookups), `attach-push`, `detach-push`, `detach-pull`.
- **Shared zones:** `shared-pull-unchanged`, `shared-pull-revoked`, `shared-full-listing` (token rejected / old state / stale cursor).
