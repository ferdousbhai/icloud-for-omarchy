# iCloud Photos, Drive & Find My

## Photos: `icloud photos`

`sync` · `album list` · `list [--album ID] [--since DATE] [--kind photo|video|live|screenshot] [--limit N]` · `search [WORDS...] [--since DATE] [--before DATE] [--kind K] [--favorite] [--album ID|NAME] [--near LAT,LON|PLACE [--radius KM]] [--like WORDS] [--limit N]` · `show ID` · `export ID...|--all [--medium] [--out DIR]` · `export --thumb ID` · `open ID` · `add FILE... [--album ID] [--no-sync]` · `delete ID... --yes` · `undelete ID...` · `copy ID` · `wallpaper ID` · `previews [--limit N]` · `config` · `status`. Unknown id (`not_found`): `sync` first.

- `search` queries the local catalog (no network; `sync` first). `--near` takes `LAT,LON` or a place name (resolved offline via `lastbook place`; check `summary` for disambiguation; on `place_names_unavailable`/`not_found`, pass coordinates). Default `--radius` is 10 km.
- `--like WORDS` asks Recall to rank cached thumbnails (default 20, each with `score`; inspect candidates with `export --thumb ID`). If `summary` reports partial coverage, inform the user `icloud photos previews` downloads remaining thumbnails. On `recall_unavailable`, relay `hint`; never start/configure Recall. No face/person recognition.

Limits: no Shared Albums, Shared Library, Hidden, Recently Deleted, editing, favouriting, or album CRUD (`add --album` targets existing albums only). Local state: `~/Pictures`, `~/.local/share/icloud-photos`, `~/.cache/icloud-photos`. Catalog updates only on `sync`.

## Find My: `icloud findmy`

`list [--locate] [--coords]` (`list --cached`: no network, includes `as_of`) · `show NAME|ID [--cached]` · `open ID` · `locate NAME|ID [--wait 30]` · `sound NAME|ID --yes` · `lost-mode NAME|ID --phone P --message M --yes` · `history NAME|ID [--since 24h]` · `prune`. `NAME` matches case-insensitive unique substrings (`ambiguous` -> use id). Show coordinates only when asked; never run `sound` or `lost-mode` without explicit request.

Limits: Apple ID devices only (no AirTags/items, People tab, Erase Device, directions). Stores 30-day trail (`history.db`) and last coord-free device list in `~/.local/share/icloud-findmy`. Fresh fixes wake devices (`locate`, `list --locate`).

## iCloud Drive: `icloud drive`

Files live in `~/iCloud Drive` (use normal file tools to read/write). `search WORDS [--in FOLDER]`, `list [FOLDER] [--recursive] [--limit N]`, `show PATH` read local folder + last cloud listing offline (`path` relative to folder is the id; `downloaded: false` means cloud-only or excluded with `reason`). `open PATH` opens in default app, downloading that single file first if cloud-only (only when asked). `status`, `sync [--dry-run] [--yes]`, `start`, `stop`. Ask before `start` (first sync downloads the whole Drive). Edits sync within ~1 min; deletes go to Recently Deleted. On `too_many_deletions`, show `sync --dry-run` and run `sync --yes` only with approval.

Limits: skips app folders, packages (Pages/Numbers/Keynote bundles), dotfiles, symlinks, case-colliding names, shared folders, and sharing. `start` needs `icloud-drive`. Remote changes arrive every 30 s while running.
