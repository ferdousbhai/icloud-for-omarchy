# Notes sync test fixtures

`real/` stores frozen `TextDataEncrypted` and `MergeableDataEncrypted` CloudKit payloads captured from iCloud (originally from icloud-md v0.6.2 `realFixtures.ts`), indexed by `real/index.json`:

| Field | Contents |
|---|---|
| `name`, `kind` | export name; `note`, `table`, or `tableRevisions` |
| `description` | original fixture note |
| `base64` | compressed CloudKit payload |
| `revisions` | array of `{base64, golden}` for `tableRevisions` |
| `golden` | expected decode/render outputs |

- **Note goldens:** `text`, `attributeRunLengths`, `roundTrips`, `document` (run/replica counts), `embedSlots`, `format` (`FormatParagraph`, UTF-16 lengths), `markdown`.
- **Table goldens:** `roundTrips`, `grid`, `markdown` (failures recorded as `{"error": "..."}`).

Regenerate goldens (and `parsed_markdown.json` used by `tests/integration/doc_reconcile.rs`) after deliberate codec/parser changes:

```bash
ICLOUD_NOTES_SYNC_REGEN=1 cargo test -p icloud-notes-sync --test integration doc_fixtures
ICLOUD_NOTES_SYNC_REGEN=1 cargo test -p icloud-notes-sync --test integration doc_reconcile
```
