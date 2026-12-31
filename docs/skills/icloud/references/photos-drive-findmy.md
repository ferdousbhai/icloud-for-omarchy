# iCloud Photos, Drive & Find My

## Photos: `catalog.db` + `icloud photos`

`sync` · `search [WORDS...] [--since DATE] [--before DATE] [--kind photo|video|live|screenshot] [--favorite] [--album ID|NAME] [--near LAT,LON|PLACE [--radius KM]] [--like WORDS] [--limit N]` · `export ID...|--all [--medium] [--out DIR]` · `export --thumb ID` · `open ID` · `add FILE... [--album ID] [--no-sync]` · `delete ID... --yes` · `undelete ID...` · `copy ID` · `wallpaper ID` · `previews [--limit N]` · `prune` · `config` · `status`. Unknown id (`not_found`): `sync` first.

- **Direct SQLite queries (`~/.local/share/icloud-photos/catalog.db`):** inspect albums, counts, or asset metadata directly without custom CLI wrappers:
  ```bash
  sqlite3 -readonly -json ~/.local/share/icloud-photos/catalog.db \
    "SELECT id, name FROM albums ORDER BY position"
  sqlite3 -readonly -json ~/.local/share/icloud-photos/catalog.db \
    "SELECT id, filename, created, kind, favorite, local_path, lat, lon FROM assets WHERE deleted=0 ORDER BY created DESC LIMIT 25"
  ```
  Tables: `assets(id, master_id, filename, created, size, w, h, kind, is_live, local_path, thumb_path, medium_path, deleted, favorite, duration_ms, title, caption, keywords, lat, lon, ...)`, `albums(id, name, position)`, `album_assets(album_id, asset_id)`.
- **Semantic & place `search`:** queries local catalog + Recall/Lastbook offline (`sync` first). `--near` takes `LAT,LON` or a place name (`lastbook place`, default `--radius 10` km). `--like WORDS` asks Recall to rank cached thumbnails (inspect with `export --thumb ID`; `icloud photos previews` downloads remaining thumbnails).

Limits: no Shared Albums, Shared Library, Hidden, Recently Deleted, editing, favouriting, or album CRUD (`add --album` targets existing albums only).

## Find My: `history.db` + `icloud findmy`

`list [--locate] [--coords]` (`list --cached`: no network, includes `as_of`) · `show NAME|ID [--cached]` · `open ID` · `locate NAME|ID [--wait 30]` · `sound NAME|ID --yes` · `lost-mode NAME|ID --phone P --message M --yes` · `prune`. `NAME` matches case-insensitive unique substrings (`ambiguous` -> use id). Show coordinates only when asked; never run `sound` or `lost-mode` without explicit request.

- **Location trail SQLite (`~/.local/share/icloud-findmy/history.db`):**
  ```bash
  sqlite3 -readonly -json ~/.local/share/icloud-findmy/history.db \
    "SELECT device_id, ts, lat, lon, accuracy, battery FROM history ORDER BY ts DESC LIMIT 50"
  ```

Limits: Apple ID devices only (no AirTags/items, People tab, Erase Device, directions). Stores 30-day trail (`history.db`) and last coord-free device list (`devices.json`) in `~/.local/share/icloud-findmy`.

## iCloud Drive: `~/iCloud Drive` + `icloud drive`

Files live directly in `~/iCloud Drive` — list, search, read, and edit them with standard filesystem tools (`ls`, `fd`, `rg`, read/edit). Use `icloud drive` for sync lifecycle and single-file on-demand download:
`status` · `sync [--dry-run] [--yes]` · `open PATH` (opens in default app, downloading that single file first if cloud-only; only when asked) · `start` · `stop` · `leave`. Ask before `start` (first sync downloads the whole Drive). Edits sync within ~1 min; deletes go to Recently Deleted.

Limits: skips app folders, packages (Pages/Numbers/Keynote bundles), dotfiles, symlinks, case-colliding names, shared folders, and sharing.
