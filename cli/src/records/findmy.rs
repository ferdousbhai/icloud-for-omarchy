//! `icloud findmy`: Apple Find My (`findmy/src/cli.rs`).

use crate::schema::Effect::{Read, Send, Write};
use crate::schema::{App, Record};

pub const APP: App = App {
    name: "findmy",
    base: &["find_my_auth_required", "find_my_unavailable", "io", "error"],
    records: &[
        Record::new("findmy.list", Read)
            .data("[{id, name, model, class, battery_percent, charging, online, lost_mode, can_play_sound, can_lost_mode, last_fix: {time, timestamp_ms, age_secs, accuracy_m, is_old, lat?, lon?} | null, as_of?, as_of_unix?}]; lat and lon with --coords; as_of and as_of_unix with --cached")
            .meta("{next_page_token?}")
            .errors(&["not_cached"]),
        Record::new("findmy.show", Read)
            .data("the device, as in findmy.list --coords (with --cached, as in findmy.list --cached)")
            .errors(&["not_found", "ambiguous", "not_cached"]),
        Record::new("findmy.locate", Read)
            .data("the device, as in findmy.list --coords, with a fix newer than its last")
            .errors(&["not_found", "ambiguous", "no_fix"]),
        Record::new("findmy.sound", Send)
            .data("{action: \"play_sound\", device: {id, name}}; --dry-run: the same with dry_run: true")
            .errors(&["not_found", "ambiguous", "unsupported", "cancelled"])
            .native(),
        Record::new("findmy.lost-mode", Send)
            .data("{action: \"lost_mode\", device: {id, name}}; --dry-run: the same with dry_run: true")
            .errors(&["not_found", "ambiguous", "unsupported", "cancelled"])
            .native(),
        Record::new("findmy.history", Read)
            .local()
            .data("{device: {id, name}, since, points: [{time, timestamp, lat, lon, accuracy_m, battery_percent}]}")
            .errors(&["not_found", "ambiguous"]),
        Record::new("findmy.prune", Write)
            .local()
            .data("{deleted, remaining, retention_days}; --dry-run: the same with dry_run: true")
            .native(),
        Record::new("findmy.open", Read)
            .local()
            .data("nothing: the window opens in this command's place, at the device given")
            .errors(&["not_found"]),
    ],
};
