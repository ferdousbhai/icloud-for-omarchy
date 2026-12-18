//! `icloud bar`: one local-only snapshot across iCloud Drive, Photos, Notes and
//! Find My for the Omarchy bar widget, replacing six separate CLI invocations
//! per card open with a single parallel in-process read.

use icloud_session::output::Response;
use serde_json::{Value, json};

/// Caps kept aligned with `plugin/Widget.qml` so output always stays far under
/// the widget's 64 KiB read cap.
const PHOTOS_LIMIT: usize = 5;
const NOTES_LIMIT: usize = 3;
const FINDMY_LIMIT: usize = 100;

pub fn run() -> Response {
    let (drive, (photos, recent_photos), (notes, recent_notes), findmy) = std::thread::scope(|scope| {
        let drive = scope.spawn(icloud_drive::cli::bar_status);
        let photos = scope.spawn(|| icloud_photos::cli::bar_snapshot(PHOTOS_LIMIT));
        let notes = scope.spawn(|| icloud_notes::cli::bar_snapshot(NOTES_LIMIT));
        let findmy = scope.spawn(|| icloud_findmy::cli::bar_devices(FINDMY_LIMIT));
        (
            drive.join().unwrap_or(Value::Null),
            photos.join().unwrap_or_else(|_| (Value::Null, json!([]))),
            notes.join().unwrap_or_else(|_| (Value::Null, json!([]))),
            findmy.join().unwrap_or_else(|_| json!([])),
        )
    });

    let drive_files = drive.get("files").and_then(Value::as_u64).unwrap_or(0);
    let drive_sync = drive.get("sync").and_then(Value::as_str).unwrap_or("unknown");
    let photo_count = photos.get("assets").and_then(Value::as_u64).unwrap_or(0);
    let note_count = notes.get("notes").and_then(Value::as_u64).unwrap_or(0);
    let device_count = findmy.as_array().map_or(0, Vec::len);

    let data = json!({
        "drive": drive,
        "photos": photos,
        "recent_photos": recent_photos,
        "notes": notes,
        "recent_notes": recent_notes,
        "findmy": findmy,
    });
    let summary = format!(
        "Drive {drive_sync} ({drive_files} files), Photos ({photo_count} items), Notes ({note_count} notes), Find My ({device_count} devices)"
    );
    let human = [
        format!("Drive:   {drive_sync} ({drive_files} files)"),
        format!("Photos:  {photo_count} items"),
        format!("Notes:   {note_count} notes"),
        format!("Find My: {device_count} devices"),
    ]
    .join("\n");
    Response::new(data, summary).human(human)
}
