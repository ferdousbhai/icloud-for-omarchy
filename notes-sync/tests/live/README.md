# Live push test

`push_itest.sh` performs **real writes** against a live iCloud Notes account via `icloud-session` and verifies every push against a fresh clone in a separate scratch vault. Never runs under `cargo test`.

```bash
cargo build --release -p icloud-notes-sync
ICLOUD_NOTES_SYNC_LIVE=1 ICLOUD_NOTES_SYNC_ITEST_ACCOUNT=<dsid> notes-sync/tests/live/push_itest.sh
```

## Containment

- Runs inside `~/.cache/icloud-apps-test/push-live/run-<runId>/` (refuses any work root under `~/Documents`).
- Confined to one folder (`icloud-notes-sync-itest`); refuses to start if that folder contains any note not prefixed `itest-`. Every created note is titled `itest-<runId> ...`.
- Before every push, `guard.py plan` checks `status --quiet` and `push --dry-run --quiet` agree, every entry is `ready` (except the intentional conflict test requiring `conflict`), all paths/folders stay inside the containment folder with this run's prefix, and every mutation targets a note ID created by this run.
- Deletes only this run's notes; leaves the containment folder intact. `guard.py dedupe` checks for zero untracked duplicate files before each plan.

## Scenarios

1. Create containment folder + formatted note (heading, checklist, emphasis, link); push.
2. Edit (append, bold, toggle checklist); push, pull, verify clean.
3. Create second note, retitle, rename file; push each step.
4. Two vaults: non-overlapping edits merge cleanly on pull; same-line edits yield conflict markers (refused by push).
5. Two vaults: non-overlapping edit pushed without prior pull merges and uploads in one pass.
6. Copy of tracked note file pushes as a new note with its own ID, then deletes.
7. Emptying a note moves it to Recently Deleted.
8. Subfolder create (empty), rename, note move+edit, and folder+note delete verified by fresh clones.
9. Cleanup: delete remaining test notes and verify fresh clones no longer hold them.

After each push, a fresh clone must match note bytes by `apple-note-id` (filenames are ignored in in-body title mode). Logs and `summary.tsv` stay in the run dir.

| Variable | Meaning |
|---|---|
| `ICLOUD_NOTES_SYNC_LIVE=1` | Required opt-in |
| `ICLOUD_NOTES_SYNC_ITEST_ACCOUNT` | Apple ID or dsid (required) |
| `ICLOUD_NOTES_SYNC_ITEST_FOLDER` | Containment folder (default `icloud-notes-sync-itest`) |
| `ICLOUD_NOTES_SYNC_ITEST_WORKROOT` | Scratch root (default `~/.cache/icloud-apps-test/push-live`) |
| `ICLOUD_NOTES_SYNC_BIN` | Engine binary (default `target/release/icloud-notes-sync`) |
