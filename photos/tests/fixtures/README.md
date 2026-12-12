# Photos test fixtures

Synthetic JSON fixtures modeled on pyicloud shapes (placeholder IDs and URLs; replace when raw captures are added):

- **Read (`*.json`):** CloudKit `records/query`, `records/lookup`, `zones/list`, and `changes/zone` for private DB `com.apple.photos.cloud`, zone `PrimarySync` (from `picklepete/pyicloud` and `timlaing/pyicloud`). `filenameEnc` and `albumNameEnc` are base64 UTF-8.
- **Indexing (`check_indexing_state_*.json`):** captures the post-Oct 2026 permanent `FAILED` at progress 100 on missing `CPLContainerRelation...` index (`rclone#10429`, `icloud_photos_downloader#1495`) and `RUNNING` at 0.
- **Delete (`write/delete_*`):** `records/modify` moving an asset to Recently Deleted (from `timlaing/pyicloud` sanitized browser captures); `delete_conflict_response.json` is synthesized from CloudKit's per-record error schema.
- **Upload (`write/create_upload_url.json`, `single_file_upload.json`, `put_asset*.json`, `upload_status.json`):** from `timlaing/pyicloud` `tests/fixtures/photos_upload/` (MIT).

## Verified `CPLAsset` detail fields (live inspection, 2026-12-05)

- `isFavorite`, `assetSubtypeV2`, `duration`: `INT64` on every asset (`assetSubtypeV2`: `3` = screenshot, `2` = Live Photo, `0` = other; `duration`: video milliseconds, `0` for stills).
- `extendedDescEnc`: base64 UTF-8 caption, present only when set.
- `keywordsEnc`: base64 binary plist array.
- `locationEnc`: base64 binary plist dict `{lat, lon, alt, horzAcc, vertAcc, course, speed, timestamp}` (all reals), absent when no location.
- `captionEnc` (title): pyicloud field, absent on inspected assets.
- No place names returned; `people` always empty; 100 assets per page. `tests/support/fake_server.rs` serves these shapes filtered by `desiredKeys`.
