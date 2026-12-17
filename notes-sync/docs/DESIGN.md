# notes-sync design notes

Non-obvious protocol invariants, crash-safety mechanisms, and divergences from [icloud-md](https://github.com/coddingtonbear/icloud-md) 0.6.2 (which this engine was originally ported from; see [NOTICE](../../NOTICE)). Regression tests live in `tests/integration/` and `tests/crash_points.rs`; regenerate recorded expectations with `ICLOUD_NOTES_SYNC_REGEN=1 cargo test -p icloud-notes-sync`.

## 1. Behaviour decisions

### Where notes go in the vault

- Folders map to directories (`src/vault/layout.rs`, `build_folder_tree`); shared folders live under a top-level directory named for the sharer.
- The default folder (`DefaultFolder-CloudKit`) is the vault root itself: `dirName: ""` (the only entry allowed an empty `dirName`, `src/vault/state.rs`), attachments in root `attachments/`, never renamed/deleted/created. Top-level folder directories cannot claim `attachments`, `.icloud-notes`, or `.icloud-md`.
- **Pre-0.18 `Notes/` migration:** older vaults have `dirName: "Notes"`. No explicit migration runs: the next pull relocates tracked notes to vault root (`reconcile_note_placements`) and lifts untracked files/attachments/subfolders (`lift_old_default_folder_dir` in `src/cmd/pull.rs`), keeping colliding files in place with a warning. Crashed relocations resume via `apple-note-id` lookup (`moved_note_file`). Tests: `tests/integration/vault_layout.rs`, `tests/crash_points.rs`.

### The vault and its state directory (layout 4)

Engine state lives in `.icloud-notes/` (`src/vault/state.rs`): `state.json`, `base/<recordName>.md`, `history/`, and `conflict-backups/`.
Legacy `.icloud-md/` (layout 3) migrates only under the vault lock (`src/vault/migrate.rs`):
1. Copy `.icloud-md/` to `.icloud-md.bak-<UTC>` via `.partial` + rename (skipped if `.icloud-notes/` already exists; backup stays for user cleanup).
2. Move `base/`, `history/`, and `conflict-backups/` into `.icloud-notes/` (merging if partial).
3. Atomically write `.icloud-notes/state.json` (`layoutVersion: 4`) = commit point.
4. Replace `.icloud-md/state.json` with tombstone `{"layoutVersion":4,"movedTo":".icloud-notes"}` so older engines refuse it cleanly instead of treating the vault as uncloned (re-verified on every locked open).

Read-only commands (`status`, `push --dry-run`, `history`, `diff`, `vault-info`) never migrate; they read layout 3 in place and fail layout 2 with `vault_needs_update` (locked commands migrate 2 -> 3 -> 4). `state.json` preserves unknown top-level keys on rewrite.

### The vault lock, and vault-info

Mutating commands (`clone`, `pull`, `push`, `sync`, `restore`) acquire an exclusive flock on `$XDG_RUNTIME_DIR/icloud-notes-<FNV-1a-64(canonical_vault)>.lock` (beside the vault if no runtime dir; shared with `notes/src/lock.rs`). Waits up to `--wait SECS` (30 s) for another engine run, fails immediately with `vault_busy` if held by the Notes window. Callers holding the lock pass it via `ICLOUD_NOTES_LOCK_FD` (verified against the vault's lock inode before reuse). `vault-info` exposes layout/state metadata so `notes/` never parses `state.json` directly.

### Commits: what goes to iCloud, and the git history

Pull is automatic, push is deliberate. `commit` (`src/cmd/commit.rs`) writes `.icloud-notes/committed.json` (`vault/commits.rs`): record name (or `new:<file>`) -> the version committed (file, text, folder title). A `--committed` push plans every local change as before and keeps those whose version is still the committed one, so a note edited again after its commit waits for another commit; folders a kept note needs go with it, and a deleted folder goes once everything that was in it has. After a push or pull the set is settled: what iCloud has is dropped, and a committed note that a pull merged into is committed as merged.

- **Two locks:** the Notes window holds the vault lock for as long as it is open, and an agent must be able to commit meanwhile. So `commit` takes only `commit.lock`, which push, pull and restore hold as well, from before they plan to after they settle. Order is always vault lock, then `commit.lock`. Both writers of `committed.json` are behind it.
- **`history.git`** (`vault/gitlog.rs`): a bare repository written only with `git fast-import`, with no worktree, hooks, remote or user git configuration. HEAD's tree is the vault's notes as last committed or synced. A commit adds the committed texts; a pull (and a plain push) then compares HEAD with the `base/` copies and adds one commit per changed note, by `iCloud` and dated by the note's modification date, leaving out notes committed and not sent. The first run imports the snapshots `history/` still holds. It is a record only: nothing is ever read back from it, so without `git`, or with a broken repository, a commit or sync still works and warns.
- The per-note snapshots in `history/` stay: merges, epochs and `diff` use them.
- **What Apple Notes can't hold** (`md/check.rs`): `md/parse.rs` is the only judge. It reads on past a construct it has to refuse and collects each with its line and what to write instead; a push is refused when there is any, and `check` (`cmd/check.rs`) lists them all without a connection. The text is read as a push reads it, with one placeholder line for each table, and lines are counted in the note as it is here. A commit with such a note is made all the same, so the history keeps it, and lists it in `refused` at once. Nothing is rewritten: only the writer knows what a rule or a deep heading was for.
- **Mass deletion** is asked about when it is committed, so a `--committed` push does not ask again.
- Tests: `tests/integration/cmd_commit.rs`, `md/check.rs`, `cli_lock.rs` (`background_decides_with_no_lock_and_no_network`).

### sync, progress, and network errors

`sync` (`src/cmd/sync.rs`) runs push then pull over one `SharedConnector` and one lock. Pull runs unless push failed with auth or network error. If push refuses a move because the note changed remotely, pull merges it into the moved file and a second push sends the move in the same `sync`. Returns `{push, pull, vault_info, uncommitted}` and exits `1` if either half failed. Machine-mode progress prints `icloud-notes:progress:<fetch|process-start|process|process-done>` on stderr.

### Notes whose text is a separate asset

Large notes (CRDT edit history bloat) store their body in `TextDataAsset` instead of inline `TextDataEncrypted`:
- **Read:** `note_desired_keys` requests `TextDataAsset`; `Database::inline_asset_bodies` downloads and injects bytes into `TextDataEncrypted` after every zone walk, shared backfill, and `lookup_records`.
- **Write (verified live 2026-11-11):** `Database::upload_asset` requests an upload URL from `assets/upload` (`{zoneID, tokens:[{recordType, recordName, fieldName}]}`), POSTs raw bytes (`application/octet-stream`, no cookies), receives `{singleFile:{fileChecksum, size, wrappingKey, referenceChecksum, receipt}}`, and writes that object as `TextDataAsset` in `records/modify`. Inline notes are never converted to asset notes.
- **Relocation/trash (`doc::encode::build_note_relocation_fields`):** sends neither `TextDataAsset` nor `TextDataEncrypted` (clearing `TextDataAsset` fails CloudKit's "must have either" invariant).
- Tests: `tests/integration/cloudkit_asset_body.rs`, `tests/integration/doc_encode.rs`, `asset-*` cassettes.

### Records listed twice by CloudKit

Live clones (~1 in 9 on a 118-note account) saw `changes/zone` repeat a record across pages, creating untracked `X 2.md` duplicates. `cloudkit::client::dedupe_zone_records` deduplicates per zone before lookup backfill and asset inlining: keeps one entry per `recordName` at its first position, picking the higher `modified.timestamp` if both exist and differ, else the later listing order (never compares opaque `recordChangeTag`). `fetch_shared_zone_ids` deduplicates shared zones similarly. Push treats any file carrying an already-tracked `apple-note-id` alongside its intact original as an intentional copy (creates a new note), so fetch-side dedup is mandatory. Tests: `tests/integration/cloudkit_dedupe.rs`, `dup-clone`.

### A run that fails or is killed part way

Notes stops in-flight syncs on window close, so mid-run kills are normal. Core crash-recovery invariants:

- **Incremental checkpoints:** `pull` checkpoints `state.json` every 25 notes (with old sync tokens) and on error; `push` persists `state.json` after every executed entry; `clone` persists state as soon as >=1 note is written (with no sync tokens).
- **Untouched leftover files (`cmd::left_untouched`, `cmd::remove_left_files`):** clone/pull writes a note's `base/` copy BEFORE its `.md` file and removes `base/` on untrack. An untracked `.md` whose ID is untracked and whose body matches its `base/` copy (with standard frontmatter only) is provably an unedited leftover from a killed run; clone/pull removes it before writing the current note (preventing duplicate creation), while edited leftovers stay untouched beside the new file. `push` looks up any untracked file carrying an untracked `apple-note-id`: if live in iCloud it skips with a warning for pull to adopt; if deleted remotely and untouched it removes the file. Pull also clears untouched leftovers in stale/revoked directories (`pull::remove_left_in_stale_dirs`; edited files in revoked shares go to `unshared`).
- **`pendingDirs`:** pull records newly planned folder/sharer directories in `state.json` before creating them and clears `pendingDirs` once layout completes. A push seeing `pendingDirs` refuses to send anything until pull finishes (preventing partially pulled dirs from uploading as new empty folders).
- **`pendingCreates` (`cmd::push::settle_pending_creates`):** before creating a note, folder, or adding attachments, push records the pre-generated record names in `state.json`'s `pendingCreates`. Next push looks them up first: existing records are adopted (and any duplicate file pulled in between is cleaned up if untouched), missing ones proceed normally; lookup errors fail push (`cloudkit_request_failed`) to avoid duplicate creation. Attachment additions use atomic `records/modify`, so finding one announced `Attachment` adopts all of them (`adopt_pushed_text`, `push::announced_attachments`).
- **`base/.<recordName>.sent` (`vault::base::merge_base`):** push saves the sent text before `records/modify` (cleared on state save). If killed after CloudKit accepted the edit or move, next push/pull recognizes the remote text matches `.sent` and merges later local edits cleanly without spurious conflicts (`push::moved_there_unchanged` handles interrupted moves).
- **Interrupted downloads & temp files:** notes with queued downloads checkpoint without checksum/changeTag (`cmd::redo_downloads`). Downloads never overwrite untracked user files in `attachments/` (`claim_untracked_attachment_names`), except untouched leftovers of a killed clone/pull. Every locked pull/push sweeps dead-PID temp files (`vault::local::remove_stale_temporaries_in_vault`: `.<pid>.<n>.tmp` and `.<name>.<pid>.<n>.tmp`, never `.syncthing.*.tmp`).
- **Tests:** `tests/crash_points.rs` aborts the binary at every durable write and HTTP boundary (`src/crash.rs`, debug-only `ICLOUD_NOTES_SYNC_CRASH_AT`, `ICLOUD_NOTES_SYNC_CRASH_TRACE`, `ICLOUD_NOTES_SYNC_DOWNLOADS_IN_LINE=1`) and verifies convergence with zero duplicates or data loss. Also `tests/integration/cmd_pull_interrupted.rs`, `cmd_push_interrupted.rs`, `cmd_push_guards.rs`, `cmd_clone.rs`.

### Local deletes, renames and new files win over a pull

- Deleting a tracked file pushes to Recently Deleted even if the remote change tag moved (remote edit survives in Recently Deleted). Pull leaves a missing tracked file absent (updating base/tag and logging a note) unless an untracked file carries its `apple-note-id` (local move/rename: pull merges remote edits into the moved file and migrates attachments).
- Remote folder renames rename the whole local directory (`pull::rename_folder_dirs`, `retarget_tracked_paths`) under `pendingDirs`. Pull never overwrites untracked files (`renameat2` `RENAME_NOREPLACE`, `vault::local::rename_no_replace`); colliding notes/attachments get ` 2` suffixes and attachment links update before moving files.
- Locally deleted/renamed folders are not recreated by pull (`pull::folder_dirs_deleted_here`) unless a brand-new remote note lands in them or the folder still holds unsyncable (locked/undecodable) remote notes.
- iCloud refuses to delete a folder that is any record's CloudKit `parent`. Moves and trashes send `parent` with `Folder`; notes moved before 0.20 kept the old one, so `push::reparent_notes` corrects those just before the folder's delete. A delete that keeps failing is costly: push and pull each list the whole private zone while a folder directory is missing here.
- Tests: `tests/integration/cmd_local_delete.rs`, `vault_folders.rs`, `cmd_push_folder_delete.rs`, `tests/crash_points.rs`.

### What a push never takes on trust

- **Lookup errors != `NOT_FOUND`:** any non-`NOT_FOUND` per-record error from `records/lookup` refuses that entry (`Refusal::LookupFailed`, `Refusal::DeleteLookupFailed`, `PrepareRefusal::LookupFailed`) rather than assuming deletion. Exception: whole-zone HTTP 404 on a shared zone means revoked share (`Refusal::CreateInGoneShare`).
- **Copies:** missing tracked notes are never paired with an untracked file carrying a DIFFERENT tracked note's `apple-note-id`.
- **Mid-push edits:** merged updates (`RemoteMerge`) verify the file still matches `planned_frontmatter`/`planned_text` immediately before sending (never batched); if changed, skip with `skipped: true` rather than failing or overwriting.
- Tests: `tests/integration/cmd_push_guards.rs`, `cmd_push_attach.rs`, `cmd_local_delete.rs`.

### Notes removed from iCloud

`cmd::pull::handle_remote_deletion` removes files (and local attachments, even across unpushed renames) when unchanged against `base/`. Locally edited files of deleted notes lose `apple-note-id` and re-upload as new notes. Locally edited files of revoked shares keep their ID and are listed in `state.json`'s `unshared` (push skips them with a warning; removing `apple-note-id` claims them as private notes). Tests: `tests/integration/cmd_local_delete.rs`, `cmd_pull.rs`, `shared-pull-revoked`.

### Most of the vault's files gone

`push::too_many_deletions` aborts a commit (or a push of everything) before anything is sent if planned deletions (missing/empty tracked own notes; shared notes excluded) are **>3 AND >50%** of tracked own notes (`too_many_deletions`, exit 1; pull still runs in `sync`). Override with `commit --yes` (`push --yes`, `sync --yes`). Tests: `tests/integration/cmd_push_guards.rs`.

### A tracked note this build can no longer decode

Tracked notes that become `UnsyncableReason::Undecodable` remain tracked (file + base untouched, changeTag updated, `readOnlyReason` set) instead of being untracked and re-uploaded as duplicates. Local deletes still trash them; future decodable revisions resume syncing. Tests: `tests/integration/cmd_pull_interrupted.rs`.

### Bounded history, and previews that record none

`src/vault/history.rs` and `epoch.rs` list filenames (`<ms>-<seq>-<shortId>.json`) and read only the latest file (or matching shortId). Each write prunes that note to newest 20 snapshots (`HISTORY_KEEP_RECENT`) + newest per UTC day within 30 days (`HISTORY_RETENTION_DAYS`), pinning any snapshot referenced by a kept epoch. Corrupt snapshot files are skipped with a notice instead of failing listings. `status` and `push --dry-run` execute inside `history::without_recording`. Tests: `tests/integration/vault_history.rs`, `tiny-status`, `tiny-push-dry-run`.

### Push honours what was done to the files

- Duplicate files with existing `apple-note-id` create new notes; emptying a file trashes it; remote changes merge in memory and push in one pass; folder create/rename/delete map to CloudKit folder records (folder delete verifies full private zone holds no untracked/locked notes: `FolderChangedRemotely` / `FolderHoldsUnsyncableNotes`).
- Tests: `tests/integration/cmd_push.rs`, `cmd_push_folder_delete.rs`, `vault_folders.rs`, `doc_embed_push.rs`.

### Replica order

A note's text (`topotext.String`) numbers its replicas by their place in its clock table, and Apple's apps always write that table in UUID byte order. They also read it so: a run's replica number is taken as a place in the *sorted* table, whatever the order in the file. `doc::document::ensure_replica` therefore leaves the table sorted on every edit, the runs renumbered.

- **Until 0.21.8 our entry went last.** Unless our UUID sorted last, Apple devices credited characters to the wrong replica in every note of theirs edited here.
- **Measured on an iPhone, 2026-12-17** (its log, syncing such notes): one `Topotext text clock is too low` for each run past the counter of the replica it is misread as (36 and 11 predicted and logged in two notes); then either the text merged double (when shifted IDs were disjoint from local IDs), or `graph has two characters with the same id` (`TopoText Code=-2`) with the phone saving its own copy as a new note (when a shifted run started strictly inside an unsplit local run), or a merge that never ends, which stops all of Notes' sync on that device at every launch.
- **A note saved by a phone after such an edit** (2026-11-17) has the replicas swapped exactly so, and its text in it more than once.
- Text decoded here is right either way, so nothing shows on this side.
- **Sorting a table that is already in iCloud out of order is not enough** (`repair_replica_order`, from `ensure_replica` too). A device that merged the note while it was out of order holds its characters under the wrong names, and one that did not holds them under the right ones; whichever the note is sent with, the other kind of device shows the text twice. (Seen 2026-12-17: the phone put 626 characters of an older copy back into a note, and saved that to iCloud.) So every character is deleted under every name a device may have it by (cut at every run boundary across all readings), and the text is written anew by this tool's replica, the attribute runs untouched.
- **Chaining cut pieces of the same replica** (`write_anew` / `should_chain`): hanging every cut tombstone piece directly off the origin fails on Apple devices that still hold an unsplit run covering several pieces, because RGA visits higher-clock siblings first, missing Apple's start-`TopoID` lookup and triggering `TopoText Code=-2` ("two characters with the same id"). Clock-adjacent pieces `p1 -> p2` (`p1.end == p2.start`) of the same replica are therefore chained whenever `p1` precedes `p2` in at least one reading and `p2` never precedes `p1` in any reading; distinct replicas and reversed same-replica edits stay unordered so no merge can introduce a graph cycle.
- **Notes already in iCloud** (`cmd::replica_order`): the first `sync` of a vault in which both halves worked looks up every note, Recently Deleted too, and sends those out of order again so: only `TextDataEncrypted` (or `TextDataAsset` for asset-backed notes), no edit, no commit, the same modification date. `state.json`'s `replicaOrderLeft` lists the notes still to look at (absent: all; a conflict or an unanswered lookup stays for the next sync; any other refusal does not).
- A table document's own clock table has the same rule (`table_edit::normalize_topotext_order`).
- Tests: `tests/integration/doc_document.rs`, `cmd_replica_order.rs`, `roundtrip_property.rs` (every document it makes).

### Metadata-only remote updates

Apple devices routinely re-save a note's CloudKit metadata (for example adding `parent`, `PaperStyleType`, `AttachmentViewType`, or moving folders), bumping `recordChangeTag` without changing `TextDataEncrypted`. Because `push` stores the user's unescaped Markdown in `base/` while `md::render` escapes literal `~` and `` ` ``, `cmd::remote_body_matches_base` checks whether a remote record's content still matches `base/` (by matching the tracked version's `TextDataEncrypted` snapshot, exact rendered body, or parsed Apple Notes text and formatting when no embeds changed). When only metadata changed, `pull` updates tracking and folder placement without rewriting clean files or running `diff3` on dirty ones, and `push` sends local edits directly against the live change tag without a spurious merge. Tests: `tests/integration/cmd_pull.rs`.

### New notes listed without their text

`cmd::pull::backfill_new_note_bodies` looks up live private notes delivered by `changes/zone` without `TextDataEncrypted` (one `records/lookup` + `inline_asset_bodies`) in both `pull` and `clone`. If any remain bodyless, they are skipped with a warning and the private `syncToken` is NOT advanced (not saved in `clone`), so the next pull retries them. Tests: `tests/integration/cli_differential.rs` (`bodyless_*`), `cmd_clone.rs`.

### Note documents compressed with flate2

`doc::text::compress_note_document` uses `flate2` (`zlib-rs`, RFC 1950 zlib stream, level 6); Apple accepts any valid zlib/gzip stream. Tests: `tests/integration/doc_deflate.rs`.

### Attachments: one lookup per zone, downloads overlapped

- `vault::attachments::AttachmentRecords::prefetch` batches all `Attachment` lookups per zone (<=200/req), then all `Media` lookups (2 walks/zone instead of 2N). Non-`NOT_FOUND` per-record lookup errors leave that note untouched and hold back the zone's sync token (`AttachmentRecords::lookup_failure`).
- `cloudkit::client::DownloadQueue` overlaps up to 4 downloads on live `icloud-session` transports (`ReplayTransport` runs serially for determinism) and drains before folder moves or final state writes.
- Tests: `tests/integration/cli_differential.rs` (`attach_*`), `cloudkit_downloads.rs`, `cmd_pull_interrupted.rs`.

### Adding an attachment

Untracked links to regular files directly inside `<note-dir>/attachments/` (no symlinks, `..`, subdirs; non-empty; <=100 MB `MAX_NEW_ATTACHMENT_BYTES`; matching `attachment_link_spellings`; private zones only) trigger upload (`doc::embeds::plan_embed_representations`, `cmd::push::resolve_new_attachments`).

CloudKit shape (measured live 2026-11-11 for PNG):
- `Media` record (`parent` = note): `Asset`, `FilenameEncrypted` (b64), `MinimumSupportedNotesVersion: 0`, `Deleted: 0`.
- `Attachment` record (uppercase UUID, `parent` = note): `UTI`, `UTIEncrypted`, `TitleEncrypted`, `Media` & `Note` references (`action: "VALIDATE"`, `zoneName: "Notes"`), `FileSize`, `CreationDate`, `LastModificationDate`, `MinimumSupportedNotesVersion: 0`, `Deleted: 0`, `Orientation: 0`, `ImageFilterType: 0`, full cropping quad (`0..1` doubles), plus `Width`/`Height` for images. Previews/OCR omitted.
- Document: apply text diff first without new placeholders, then insert U+FFFC via `doc::document::insert_attachment_placeholder` so diffing never steals an adjacent attachment's character.
- Execution (`send_with_attachment_changes`): upload each asset via `assets/upload`, then send ONE `records/modify` with `atomic: true` containing note + tables + `Media` + `Attachment` creates.
- **Unverified live:** `assets/upload` targeting a newly created `Media` record, untyped JSON doubles, cropping quad on non-images, and Apple rendering attachments without `PreviewImages`.
- Tests: `tests/integration/doc_attach.rs`, `cmd_push_attach.rs`, `attach-push*`.

### Adding a table

A table block that is none of the note's own becomes a table of the note. `doc::embeds::plan_embed_representations` counts the blocks against the note's table slots; with more blocks than slots, `md::table::match_tables` pairs the blocks of the text as iCloud has it (base copy, or the remote text of a merge) with those here, in order, by what their cells have in common. The rest are new (`new_tables`). A wrong guess loses nothing: every table ends up as it is here either way.

- **Document** (`doc/table_new.rs`): byte for byte Apple's own first save of the same grid (two real ones, but for the type names its web client repeats), so later edits by anyone start from what they expect. Each string's text starts at clock 0.
- **Text:** the U+FFFC is inserted as an attachment's is. A table right below a list item or a quote gets the blank line the renderer writes there too (`MarkdownTableBlock::below_item`).
- **Refused, with the line** (`md/check.rs`, asked by the push and by `check`): a row with another number of cells, a table right beside another, and one the text beside it takes in (a `---` right below makes a heading of it). Shared notes get no tables from here.
- **Records:** one `Attachment` (uppercase UUID, `parent` = note, `build_table_create_fields`) in the note's atomic `records/modify`; `pendingCreates[].tables` lets a run cut off after it settle.
- **Verified live 2026-12-17:** iCloud takes the request, a fresh clone reads the note back as it was written, and iCloud.com shows the table, edits its cells and adds rows. `MinimumSupportedNotesVersion: 2` and the title `Table` are what its own `Attachment` records carry.
- **iCloud.com saves an edited table as a second version** of the versioned document, after an empty one, its own tables too. `doc/text.rs` reads the one version that has data, and an edit from here keeps the empty one.
- Tests: `tests/integration/doc_table_new.rs`, `cmd_push_tables.rs`, `roundtrip_property.rs` (adds tables at random).

### Removing an attachment

When a tracked attachment's link disappears completely from a private note (`!has_attachment_link_to`; changed/moved links remain refused), `EmbedRepresentation::removed_slots` removes it (`cmd::push::prepare_embed_candidate`):
- **Measured on iPhone (2026-11-13):** Apple sets `Deleted: 1` on both `Attachment` and `Media` records (does not hard-delete) and removes U+FFFC from the note.
- Lookup verifies `Attachment`/`Media` types and that `Attachment.Note` points to this note before mutating.
- Document build deletes removed U+FFFC placeholders first (`doc::document::delete_attachment_placeholder`, reverse offset order), applies text edit, then inserts new placeholders.
- Atomic `records/modify` (`atomic: true`) updates note + tables + `Deleted: 1` on `Attachment`/`Media` + any new attachments. On success, untracks and `safe_unlink`s the file unless referenced by another note in the same directory.
- Pull always runs attachment reconciliation if the note still tracks attachments/tables (even when the new text has zero embeds).
- **Unverified live:** sending `Deleted: 1` alone without other fields, and `FirstAttachmentThumbnail`/`FirstAttachmentUTIEncrypted` handling beyond `null`.
- Tests: `tests/integration/doc_embed_push.rs`, `doc_attach.rs`, `cmd_push_attach.rs`, `detach-push*`, `detach-pull`.

### Shared zones: the shared-database listing resumes

`state.json`'s `sharedDatabase` (`{syncToken, zones: [{zoneName, ownerRecordName}], listedAt}`) resumes `changes/database` when `< SHARED_FULL_LISTING_INTERVAL_MS` (24 h) old (`Database::fetch_shared_note_records_since`):
- Walks only zones reported by incremental `changes/database` (or lacking a zone syncToken); drops `deleted`/`purged` zones; returns unchanged zones with their stored tokens so pull keeps them live.
- Skipped zones (`ZONE_NOT_FOUND`, bodyless notes) hold back the database cursor so they retry next pull.
- Falls back to full listing if cursor is missing/malformed, >=24 h old (catches missed revocations), or rejected by HTTP error.
- Tests: `tests/integration/cli_differential.rs` (`shared_pull_*`), `cloudkit_shared_zones.rs`, `vault_state.rs`.
