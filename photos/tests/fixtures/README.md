# Fixtures

None of these were captured from icloud.com by this project yet. They are
hand-built in the shapes pyicloud documents, with placeholder ids and URLs:

- Read side (`*.json` here): CloudKit `records/query`, `records/lookup`,
  `zones/list` and `changes/zone` responses for the private database
  `com.apple.photos.cloud`, zone `PrimarySync`, shaped after
  picklepete/pyicloud `services/photos.py` and timlaing/pyicloud
  `tests/fixtures/photos_*`. `filenameEnc` / `albumNameEnc` are base64 UTF-8.
- `check_indexing_state_failed.json` and `_running.json`: what accounts whose
  indexing never finishes have answered since October 2026, in the shape
  captured in rclone/rclone#10429 (FAILED at progress 100 for want of a
  `CPLContainerRelation…` index, the text three times over as
  icloud_photos_downloader#1495 saw it; RUNNING at 0 between), ids made up.
- `write/delete_*`: the records/modify request and response for moving an
  asset to Recently Deleted, adapted from timlaing/pyicloud
  `photos_browser_mutations/photo_delete_*` (sanitised browser captures).
  `delete_conflict_response.json` is synthesised from CloudKit's documented
  per-record error shape.
- `write/create_upload_url.json`, `single_file_upload.json`, `put_asset*.json`,
  `upload_status.json`: copied from timlaing/pyicloud
  `tests/fixtures/photos_upload/` (MIT), which states they matched a live
  account.

What a CPLAsset says of an item beyond its date was looked at on the real
service on 2026-12-05 (field names, types and shapes only; nothing was
kept): `isFavorite`, `assetSubtypeV2` and `duration` are INT64 on every
asset (`assetSubtypeV2` 3 on every item of the Screenshots index, 2 on
every Live Photo, 0 otherwise; `duration` a video's milliseconds, 0 for a
photo), `extendedDescEnc` is base64 UTF-8 and present only where a caption
was written, `keywordsEnc` is a base64 binary property list holding an
array (empty on every asset seen), and `locationEnc` one holding
`{lat, lon, alt, horzAcc, vertAcc, course, speed, timestamp}`, all reals,
absent where the item says no place. `captionEnc` (a title) is pyicloud's
and was on no asset seen. The service sent no name of a place, an empty
`people` list on every asset, and 100 assets a page. The fake
(`tests/support/fake_server.rs`) sends these shapes, and only the fields a
request's `desiredKeys` name.

When real captures exist, replace these files; the tests say what changed.
