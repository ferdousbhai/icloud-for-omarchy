//! `icloud photos`: Apple Photos (`photos/src/cli.rs`).

use crate::schema::Effect::{Delete, Read, Write};
use crate::schema::{App, Record};

const ITEM: &str = "[{id, filename, created, created_unix, kind (\"photo\", \"video\", \"live\", \"screenshot\"), size, width, height, local_path, live_path, thumb_path, favorite, duration | null, title | null, caption | null, keywords: [word], latitude | null, longitude | null}]";

pub const APP: App = App {
    name: "photos",
    base: &["left_icloud", "photos_unavailable", "io", "error"],
    records: &[
        Record::new("photos.status", Read)
            .local()
            .data("{signed_in, sign_in_error, mock, catalog, catalog_exists, assets, albums, downloaded, last_sync, last_sync_unix, incremental_sync_ready, library_dir, cache_dir, settings, download_mode, left}; signed out, the same and exit 1"),
        Record::new("photos.sync", Write).data("{mode (\"full\", \"incremental\"), assets, removed, albums, fell_back}"),
        Record::new("photos.album.list", Read)
            .local()
            .data("[{id, name, count}]")
            .meta("{next_page_token?}"),
        Record::new("photos.list", Read)
            .local()
            .data(ITEM)
            .meta("{next_page_token?, warning?}")
            .errors(&["not_found"]),
        Record::new("photos.search", Read)
            .local()
            .data("[item], as photos.list gives them, with distance_km (--near) and score (--like)")
            .meta("{next_page_token?, warning?}")
            .errors(&["not_found", "place_names_unavailable", "recall_unavailable"]),
        Record::new("photos.previews", Read).data("{fetched, failed, missing, remaining, covered, total}; exit 1 with the data when some failed"),
        Record::new("photos.show", Read)
            .local()
            .data("everything the catalog knows of the item: as in photos.list, and more")
            .errors(&["not_found"]),
        Record::new("photos.export", Read)
            .data("[{id, path, live_path, live_error} | {id, error}], one per id asked for; --thumb: {id, path, cache_path}; exit 1 if any failed")
            .errors(&["not_found"]),
        Record::new("photos.open", Read)
            .data("{id, path, opened: true}; with no id, nothing: the window opens in this command's place")
            .errors(&["not_found"]),
        Record::new("photos.copy", Read).data("{id, path, type}").errors(&["not_found"]),
        Record::new("photos.wallpaper", Write).data("{id, path}").errors(&["not_found"]),
        Record::new("photos.add", Write)
            .data("{files: [{file, asset_id, master_id, duplicate} | {file, error}], uploaded, duplicates, failed, album, album_error, sync, sync_error, not_in_catalog}; exit 1 if any failed"),
        Record::new("photos.delete", Delete)
            .data("[{id, deleted, already, error?}]; exit 1 if any failed")
            .errors(&["not_found", "cancelled"]),
        Record::new("photos.undelete", Write)
            .data("[{id, restored, already, error?}]; exit 1 if any failed")
            .errors(&["not_found"]),
        Record::new("photos.prune", Write).local().data("{removed}: the cached previews removed"),
        Record::new("photos.leave", Write)
            .data("{folder, left_at, downloaded, albums, omacloud_synced, already, warnings}")
            .errors(&["omacloud_missing", "omacloud_not_set_up", "omacloud_folder_off", "download_incomplete", "cancelled"]),
        Record::new("photos.config", Write)
            .local()
            .data("{library_dir, download (\"on-demand\", \"all\"), file, saved}"),
    ],
};
