# Photos (icloud-photos)

iCloud Photos for Omarchy: browse your library by month and album, download
originals, upload photos and videos, and move photos to Recently Deleted.

## Requirements

- An Apple ID with **Advanced Data Protection turned off** (off by default)
  and **Access iCloud Data on the Web turned on**, the same as for Notes. On
  iPhone/iPad: Settings → your name → iCloud → Advanced Data Protection.
- The shared iCloud sign-in, `icloud-sessiond` in the icloud package (installed with the app). Sign
  in once, from Notes or from the banner this app shows, and every iCloud app
  on the machine uses that sign-in.

## Install

On Omarchy (or any Arch Linux), the installer trusts the package-signing
key, adds the signed `[icloud-for-omarchy]` repository (all the iCloud
apps and what they share), and installs the app:

```bash
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v0.18.0/install.sh &&
  echo "60544d906478b2b1884f80a234bad2833bbac8a69d9172abe50b7a8addb1aa61  $f" | sha256sum -c && bash "$f" icloud-photos'
```

Root downloads the installer to a file of its own, checks it is the file this
page was written for (its SHA-256), and runs that same file, so nothing
unchecked runs as root, and nothing can change it in between. Updates then
arrive with `omarchy update`. The installer is [`install.sh`](../install.sh)
at the root of this repository, told to install just this app. It also
installs an Omarchy `pre-refresh-pacman` hook so `omarchy refresh pacman`
keeps the repository. See the root [README](../README.md#install) for
uninstalling.

To build and run from source instead (needs gtk4 and Rust, and
the icloud-sessiond daemon installed, as [session/](../session/README.md)
describes), from the repository root:

```bash
bin/build icloud-photos
target/release/icloud photos open  # the window; target/release/icloud photos --help for the commands
```

## Everyday use

- **Browse**: All Photos and your albums on the left, photos grouped by month
  on the right, newest first. Thumbnails are iCloud's own small previews,
  fetched as you scroll; nothing is decoded or resized on this machine.
- **View**: click a photo. Left/Right (or the arrows, or a swipe) move
  between photos. The viewer shows iCloud's large preview; Live Photos and
  videos are marked.
- **Download** (`Ctrl+S` in the viewer) saves the original to
  `~/Pictures/<year>/<month>/`, keeping Apple's file name (a second
  `IMG_0001.HEIC` from the same month becomes `IMG_0001 (2).HEIC`). A Live
  Photo brings its video half along as the matching `.MOV`. A download never
  replaces a file already there, and the app never deletes, renames or
  uploads anything in the folder that it did not download (your screenshots,
  for one).
- **Open** (`Ctrl+O`) downloads the original if needed and opens it in your
  default app. Videos play this way.
- **Delete** (`Del`) moves the photo to Recently Deleted in iCloud, on every
  device, recoverable there for about 30 days. The downloaded original, if
  any, stays on disk. **Undo** on the toast that follows brings it back.
- **Copy Image** (`Ctrl+C`, or the ⋮ menu) puts the photo on the clipboard,
  so it pastes as an image anywhere; a HEIC photo is copied from iCloud's
  JPEG rendition.
- **Set as Wallpaper** (the ⋮ menu, on Omarchy) makes the photo your
  background with `omarchy-theme-bg-set`. A photo you haven't downloaded is
  kept in `~/.local/share/icloud-photos/wallpaper/`, which holds only the
  current one.
- **Upload** (`Ctrl+U`, the + button, or drop files on the window) sends
  photos and videos to your library, with a progress dialog. A file iCloud
  already has is reported as such, not uploaded twice.
- **Sync** runs on launch, when you come back to the window after a couple of
  minutes, every 10 minutes while the window is on screen (not while it is
  minimised or on another workspace), and on `Ctrl+R`.
- **Preferences** (`Ctrl+,`): the folder for originals, and whether originals
  download on demand (default) or all of them in the background.
- When you are signed out (here or from any other iCloud app), a banner
  offers **Sign In**, which opens Apple's sign-in page in a window of its
  own; syncing resumes on its own once you are signed in.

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

The window follows Omarchy's language (Setup > Region > Language) as it
runs, dates and numbers included; album and file names stay as they are.
Only English ships for now. Closing the window while an upload, a delete or
an Undo is on its way lets it finish first; the app ends once it is done.

## Command line

`icloud photos` (the icloud package's command) is the command line: `icloud photos open` opens the window (it runs
`icloud-photos-app`, which this package keeps in `/usr/lib/icloud-photos/`; the desktop entry runs
`icloud photos open`); `icloud photos <verb>` runs without GTK or a
display, over the same sign-in, catalog, cache and library folder as the
app.

```console
$ icloud photos open                     # the window
$ icloud photos open ID                  # one photo, in your default app (ID as list gives it)
$ icloud photos status
$ icloud photos sync
$ icloud photos album list
$ icloud photos list --album ID --since 2026-08-01 --limit 20
$ icloud photos search --favorite --kind video --since 2026-07-01
$ icloud photos search harbour --near 38.72,-9.14 --radius 25   # words of the caption, 25 km around a point
$ icloud photos search --like "red bicycle" --limit 10          # by what is in the picture (asks Recall)
$ icloud photos previews                 # fetch the previews the cache lacks, so --like covers every item
$ icloud photos export ID... --out ~/Downloads/holiday
$ icloud photos add IMG_0001.HEIC --album ID
$ icloud photos delete ID --yes          # to Recently Deleted
$ icloud photos undelete ID
$ icloud photos export --thumb ID       # iCloud's thumbnail, into the cache
```

`search` finds items by what iCloud says of them: when they were taken
(`--since`, `--before`), their kind (`--kind photo|video|live|screenshot`),
`--favorite`, an album (`--album`, by id or name), where they were taken
(`--near LAT,LON`, within `--radius` kilometres, 10 unless given; or
`--near "Ubud, Bali"`, a place's name, which Lastbook looks up offline
where it is installed, the summary saying which place it used) and the
words of their file name, title, caption and keywords. It reads the catalog,
so `sync` first for what is new; the first sync after an update that brought
`search` lists the whole library once. iCloud's web service sends
coordinates and no place's name, and no index of what pictures show or who
is in them. For what a picture shows, `--like "red bicycle"` asks
[Recall](../README.md#optional-recall-search), where it is installed and
running, which of the previews already in the cache look like the words,
as the window's search field does; the summary says how many items that
covered, and `icloud photos previews` fetches the previews the cache lacks
when you want them all covered.

`icloud photos VERB --help` describes one command and its JSON. Every
command, the output modes (text on a terminal, JSON when piped), the exit
and error codes and the JSON shapes are in the
[command-line reference](https://github.com/ferdousbhai/icloud-for-omarchy/blob/main/docs/CLI.md).

## Your files

| what | where |
|---|---|
| originals you downloaded | `~/Pictures/<year>/<month>/` (the folder is changeable in Preferences) |
| catalog (what is in your library) | `~/.local/share/icloud-photos/catalog.db` |
| thumbnails and viewer previews | `~/.cache/icloud-photos/{thumbs,medium}/` |
| preferences | `~/.config/icloud-photos/settings.json` |

Deleting the cache or the catalog is safe: the next sync fetches them again.
Originals already in the folder are not downloaded a second time: a file
with the photo's name and exactly the size iCloud reports is taken to be
its download and recorded again. A file of that name with any other size is
left alone, and the download goes beside it as `IMG_0001 (2).HEIC`.
A download that was cut off (the app quit, the machine went down) can leave
a hidden `.icloud-photos-….part` file in a `<year>/<month>` folder; these
are removed, a day old, the next time downloads start.

**Upgrading**: originals used to go to
`~/Pictures/icloud-photos/`. The first start after the update (app or
command line) moves what is there up into `~/Pictures/`, by renaming only
(nothing is copied or replaced), and updates the catalog to match. Where a
folder already exists in `~/Pictures` (a year folder, say) the two are
merged; a file whose name is already taken stays in
`~/Pictures/icloud-photos/` and is listed on stderr. The old folder is
removed once empty. A library folder you chose yourself in Preferences is
left where it is. After that first start, `~/Pictures/icloud-photos/` is a
folder like any other and can be chosen again.

## Leaving iCloud for Omacloud

Optional: nothing offers it, no window has a button for it, and at a terminal it asks you to type `leave`. Elsewhere it needs `--yes`, which an agent passes only when you asked to leave iCloud for this app.

`icloud photos leave` makes the library folder (`~/Pictures`) your photos,
for good, on this computer: every original and Live Photo video is
downloaded into it, and [Omacloud](https://omacloud.computer) carries the
folder to your other computers and its web page. Omacloud must be installed,
set up and syncing `~/Pictures` first (`omacloud folders add ~/Pictures`);
otherwise `leave` says which command to run and changes nothing.

```console
$ icloud photos leave
Leave iCloud for Photos? Every original not here yet, 1559 items (about 6.2 GB), is downloaded into /home/you/Pictures, ...
Type leave to hand Photos to Omacloud, anything else to stop: leave
```

- A download that fails stops it, and nothing is left; run it again and it
  picks up where it stopped.
- Each album becomes a list of files, `~/Pictures/Albums/<album>.txt`,
  newest first, written fresh each time `leave` runs.
- Afterwards the window only shows where the photos are, with Open Folder,
  and every command that would reach iCloud refuses (`left_icloud`).
- iCloud keeps its copy as it is, and an iPhone keeps sending new photos to
  iCloud, not to Omacloud.
- Unlike Notes, Reminders and iCloud Drive, Photos puts no `.nosync` file in
  its folder: it only ever downloaded copies, so Omacloud may sync
  `~/Pictures` from the start.

`icloud leave` does this for every iCloud app at once.

## What has and has not been checked against Apple

Everything here talks to Apple's private web endpoints, which are not
documented. The request and response shapes come from pyicloud
(picklepete/pyicloud and timlaing/pyicloud), not from captures made for this
app; `tests/fixtures/README.md` says where each fixture came from. Unless an
item says it was verified live, it has not been run against a real account:

- **Reading** (`records/query` on `com.apple.photos.cloud`, zone
  `PrimarySync`: albums, the asset list, album members, master lookups):
  pyicloud's long-standing shapes. The most likely to work as is.
- **The indexing check** (`CheckIndexingState`, asked before a full
  listing): a full listing waits until it says FINISHED, asking again for
  about half a minute before giving up, as a listing of a library still being
  indexed may miss items. One answer counts as FINISHED: FAILED for want of a
  `CPLContainerRelation…` index this app does not query, which some accounts
  have given since October 2026 instead of ever finishing, while icloud.com
  and icloudpd's listing (by the same indexes) showed the whole library.
- **Incremental sync** (`changes/zone` with a sync token kept in the
  catalog's `meta` table): unverified for PrimarySync from the web. When it
  errors in any way other than a lapsed sign-in, the app falls back to a
  full listing and stores a fresh token, so a wrong guess costs time, not
  data.
- **Delete** (`records/modify`, `isDeleted = 1` on the CPLAsset with its
  current change tag): matches a sanitised browser capture published with
  timlaing/pyicloud.
- **The "already deleted" check** (`CloudKit::is_deleted`, a
  `records/lookup` of the asset record when the catalog has an item as
  deleted): unverified, as the lookup has only been checked for masters.
  Only a clear answer counts; on an unclear one the delete fails as it did
  before the check was asked.
- **Adding to an album** (`upload --album`, command line only):
  `records/modify` creating a `CPLContainerRelation` named
  `<asset>-IN-<album>`, the shape the album listing returns. Verified live:
  on 2026-09-30 an upload with `--album` landed in that album on a real
  account. (No capture of icloud.com doing it has been made.)
- **Upload**: the four-step `photosupload` flow (`createUploadUrl`, bytes
  to the reserved content URL, `putAsset`, `uploadStatus`) ported from
  timlaing/pyicloud, whose fixtures say they matched a live account. The
  older single-request `uploadimagews` endpoint used by the icloudpd fork
  has answered 410 Gone since 2026-08-25 and is not used. Verified live on
  2026-09-30 (`icloud photos add --album`).

## Limitations

- Shared albums, Shared Library, Hidden and Recently Deleted are not shown.
  Hidden photos are left out of All Photos, as on icloud.com.
- Folders of albums are flattened: their albums appear in the list, the
  folders themselves do not.
- No editing, favourites, album management, or moving photos between albums
  (the command line can only add new uploads to an existing album).
- HEIC originals download fine but show in the viewer through iCloud's JPEG
  preview.

## Development

Run the app without an Apple account against the fake CloudKit server,
which serves 120 generated photos in three albums and keeps a change log so
deletes and uploads come back through incremental sync:

```bash
cargo run --example fake_cloudkit -- --port 8765            # add --signed-out to test the banner
ICLOUD_SESSION_MOCK=1 ICLOUD_SESSION_MOCK_URL=http://127.0.0.1:8765 cargo run --bin icloud-photos-app
```

The command line works the same way, and `--data-dir` keeps it away from
your own files:

```bash
export ICLOUD_SESSION_MOCK=1 ICLOUD_SESSION_MOCK_URL=http://127.0.0.1:8765
cargo run -p icloud -- photos --data-dir /tmp/photos-dev sync
cargo run -p icloud -- photos --data-dir /tmp/photos-dev list --limit 3 --quiet
```

`ICLOUD_SESSION_MOCK=1` is icloud-session's mock mode: no D-Bus, and every
web service resolves to `ICLOUD_SESSION_MOCK_URL`. The banner's Sign In
(and `icloud auth sign-in`) posts to the fake's `/mock/reauthenticate`. Point `HOME` (or the `XDG_*` variables)
somewhere else to keep the dev catalog and downloads out of your own.

Layout:

- `src/cloudkit.rs` CloudKit requests and record parsing
- `src/sync.rs` full listing and incremental `changes/zone`
- `src/catalog.rs` the SQLite catalog
- `src/thumbs.rs` downloads (thumbnails, previews, originals) on a small pool
- `src/upload.rs` upload (verified live, see above)
- `src/transport.rs` the HTTP seam every module above goes through
- `src/session.rs` the only file that uses the `icloud-session` client
- `src/ui/` the GTK 4 app, with omui's look, widgets and Omarchy theme, started by
  `src/app.rs` (`icloud-photos-app`); its strings, in English, in `src/i18n/en.json`
- `src/cli.rs` the commands (no GTK), over the same library code, mounted as `icloud photos` by the icloud
  crate (`cli/`), which runs `icloud-photos-app` for `open` (`ICLOUD_PHOTOS_APP=path` points it at another build)
- `data/icloud-photos.desktop`, `data/icloud-photos.svg` the desktop entry and
  icon, named, like the package and the window's app id, `icloud-photos`

`cargo test -p icloud-photos` runs the test suite (fixtures in `tests/fixtures/`, plus
an end-to-end run against the fake server); `cargo test -p icloud --test photos` runs
the built `icloud photos` against it for every command; the root `bin/check` runs
it with clippy and every other crate's tests.
`bin/qa photos` drives the window through `dev/qa/*.jsonl` on the fake server,
headless (omui's scripted QA; `bin/check` runs it), and writes their pictures to
`target/qa/photos/`: the library, the shortcuts overlay, a file chooser that
will not open (omui's scripted `picker` failure), the viewer and a delete
with its Undo, a switch of language (`language.jsonl`, to a made-up one and to
right to left), and the window closed while a delete is on its way
(`close.jsonl`, checked by `close.after`). `dev/preview.sh <out-dir> [theme-dir ...]` takes pictures
of the window on the fake server in a nested Hyprland, with a private home,
session bus and Omarchy theme: the grid, the viewer, the preferences, About, an
upload at work, a delete and its Undo toast, and the sign-in banner.

## Releasing

Released with the other packages from the repository root; see the root
[README](../README.md#releasing). Releases are tagged `v<version>`; the older
`photos-v<version>` tags are historical.
