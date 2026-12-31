# Photos (icloud-photos)

GTK4 iCloud Photos window (`icloud-photos`) and CLI (`icloud photos`, in `icloud`) to browse by month and album, download originals to `~/Pictures/<year>/<month>/`, upload photos/videos, and move items to Recently Deleted (with undo). Shares the `icloud auth` session.

## Requirements and install

Needs an Apple ID with Advanced Data Protection off and Access iCloud Data on the Web on.

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.23.1/install.sh &&
  echo "2240b11d90239bf7d1d59ccc5bef34621121b7e0dcfbee5adf3c4e93f16de217  $f" | sha256sum -c && bash "$f" icloud-photos'
```

See the root [README](../README.md#install) for installer details and uninstalling. From source: `bin/build icloud-photos && target/release/icloud photos open`.

## The window

- Sidebar lists **All Photos** and albums (album folders flattened); grid groups by month, newest first, fetching iCloud thumbnails on scroll.
- Viewer displays iCloud's large JPEG preview (including for HEIC), marks videos/Live Photos, downloads originals (`Ctrl+S`, including Live Photo `.MOV`), opens in default app (`Ctrl+O`), copies JPEG to clipboard (`Ctrl+C`), sets Omarchy wallpaper, and deletes to Recently Deleted (`Delete`, with Undo toast).
- Upload via `Ctrl+U`, `+`, or drag-and-drop (duplicates reported without re-uploading).
- Syncs on launch, return after >2 min away, every 10 min on screen, and on `Ctrl+R`. Closing during an active upload/delete/undo waits for completion.

### Keyboard shortcuts

| Key | Does | Where |
|---|---|---|
| `Ctrl+R` / `F5` | Sync with iCloud | Anywhere |
| `Ctrl+U` | Upload photos and videos | Anywhere |
| `Ctrl+,` | Preferences | Anywhere |
| `?` / `F1` | Show the keyboard shortcuts (`?` types in the search field) | Anywhere |
| `Left` / `Right` | Previous / next photo (not while typing) | Viewer |
| `Ctrl+S` | Download the original | Viewer |
| `Ctrl+O` | Open the original in your default app | Viewer |
| `Ctrl+C` | Copy the image | Viewer |
| `Delete` | Move to Recently Deleted, after a question (not while typing) | Viewer |
| `Escape` / `Alt+Left` | Back to the grid | Viewer |
| `Ctrl+W` | Close the window | Anywhere |
| `Ctrl+Q` | Quit | Anywhere |

## Command line

```sh
icloud photos open [ID]
icloud photos status | sync [--full]
icloud photos search [WORDS...] [--favorite] [--kind K] [--album ID|NAME] [--since D] [--before D] [--limit N]
icloud photos search harbour --near "Ubud, Bali" --radius 25   # or --near 38.72,-9.14
icloud photos search --like "red bicycle" --limit 10           # semantic search over cached thumbs (Recall)
icloud photos previews [--limit N]                             # fetch missing thumbnails for --like
icloud photos export ID... [--medium] [--out DIR] | export --all | export --thumb ID
icloud photos add IMG_0001.HEIC [--album ID] [--no-sync]
icloud photos delete ID --yes | undelete ID | copy ID | wallpaper ID | prune | leave | config
```

`search` queries the local SQLite catalog offline (`sync` first); `assets`, `albums`, and `album_assets` in `~/.local/share/icloud-photos/catalog.db` can also be queried directly via `sqlite3 -readonly -json`. `--near NAME` resolves place names offline via `lastbook place` (5 s timeout; check `summary` for disambiguation). `--like` queries [Recall](../README.md#optional-recall-search) over cached thumbnails only. Full reference: [docs/CLI.md](../docs/CLI.md).

## Your files

| Data | Location |
|---|---|
| Downloaded originals | `~/Pictures/<year>/<month>/` (configurable in Preferences) |
| SQLite catalog | `~/.local/share/icloud-photos/catalog.db` |
| Cached thumbnails & previews | `~/.cache/icloud-photos/{thumbs,medium}/` |
| Settings | `~/.config/icloud-photos/settings.json` |

Deleting the catalog or cache is safe (next `sync` rebuilds). Downloads never overwrite existing files (`IMG_0001 (2).HEIC` if size differs; reused if exact match); stale `.icloud-photos-*.part` files >24 h old clean up automatically. Legacy `~/Pictures/icloud-photos/` migrates up into `~/Pictures/` by rename on first start.

**Leaving iCloud (`icloud photos leave`):** optional, CLI-only. Requires [Omacloud](https://omacloud.computer) syncing `~/Pictures`. Downloads every missing original/Live Photo video (resumable on failure), writes `~/Pictures/Albums/<album>.txt`, records `left-icloud.json`, and runs `omacloud sync`. Never drops `.nosync` (Photos never two-way synced).

## Apple API verification status

Shapes come from pyicloud (`tests/fixtures/README.md` records provenance):
- **Verified live:** reading (`records/query` on `com.apple.photos.cloud` / `PrimarySync`), `CPLAsset` detail fields (`2026-12-05`), 4-step `photosupload` (`createUploadUrl`, content POST, `putAsset`, `uploadStatus`; replaces retired `uploadimagews` 410 Gone) and `add --album` (`CPLContainerRelation` `<asset>-IN-<album>`, verified `2026-09-30`).
- **Indexing workaround:** `CheckIndexingState` waits up to ~30 s; accounts returning permanent `FAILED` on missing `CPLContainerRelation...` index (seen since Oct 2026) are treated as `FINISHED`.
- **Unverified / fallback-safe:** `changes/zone` incremental sync (falls back to full listing on any non-auth error), `records/modify` delete (`isDeleted = 1`, from pyicloud browser capture), and `CloudKit::is_deleted` lookup check (only unambiguous answers count).

## Limits

- **Missing:** Shared Albums, Shared Library, Hidden, Recently Deleted, editing, favouriting, album CRUD, moving photos between albums (`add --album` adds uploads to existing albums only), and face/people search.
- **Display:** album folders are flattened; HEIC renders via JPEG preview; no push updates (catalog reflects last `sync`).

## Development

Modules: `cloudkit.rs`, `bplist.rs`, `sync.rs`, `catalog.rs`, `thumbs.rs`, `upload.rs`, `place.rs`, `recall.rs`, `transport.rs`, `session.rs`, `cli.rs`, `app.rs` + `ui/`.

```bash
cargo run -p icloud-photos --example fake_cloudkit -- --port 8765 &
ICLOUD_SESSION_MOCK=1 ICLOUD_SESSION_MOCK_URL=http://127.0.0.1:8765 cargo run -p icloud-photos --bin icloud-photos-app
cargo test -p icloud-photos && cargo test -p icloud --test photos
bin/qa photos   # headless QA (dev/qa/*.jsonl; needs feature icloud-photos/qa)
```
