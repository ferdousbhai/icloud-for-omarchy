//! A fake iCloud Photos backend for development and end-to-end tests: the
//! CloudKit endpoints Photos calls, answering in the fixture shapes,
//! with generated JPEGs as thumbnails, medium renditions and originals.
//!
//! Point the app at it with `ICLOUD_SESSION_MOCK=1 ICLOUD_SESSION_MOCK_URL=<url>`.
//! It keeps a change log, so deletes and uploads show up through
//! `changes/zone` exactly as the incremental sync expects.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use serde_json::{Value, json};

const DB: &str = "/database/1/com.apple.photos.cloud/production/private/";
const PAGE_PAIRS: usize = 50;
/// What stands in for a video's bytes.
const MOVIE: &[u8] = b"not really a movie";
/// 2026-09-20T12:00:00Z.
const NEWEST_MS: i64 = 1_789_905_600_000;

#[derive(Clone)]
struct FakeAsset {
    id: String,
    master: String,
    filename: String,
    uti: &'static str,
    date_ms: i64,
    w: i64,
    h: i64,
    hue: f32,
    live: bool,
    video: bool,
    deleted: bool,
    tag: u32,
    /// Bytes of an uploaded file, served for every rendition.
    uploaded: Option<Arc<Vec<u8>>>,
    /// No resJPEGMedRes, as iCloud makes none for a small PNG or JPEG.
    no_preview: bool,
    favorite: bool,
    /// `assetSubtypeV2`: 3 a screenshot, 2 a Live Photo, 0 neither.
    subtype: i64,
    /// A video's milliseconds; 0 for a photo, a Live Photo too.
    duration: i64,
    /// `captionEnc`.
    title: Option<String>,
    /// `extendedDescEnc`.
    caption: Option<String>,
    keywords: Vec<String>,
    /// Latitude and longitude.
    place: Option<(f64, f64)>,
}

/// Where the fake's photos were taken, in turn: Lisbon, Sintra (some 23 km from it) and Tokyo.
pub const PLACES: [(f64, f64); 3] = [(38.7223, -9.1393), (38.8029, -9.3817), (35.6762, 139.6503)];

/// A binary property list as iCloud sends one in an `...Enc` field: a
/// dictionary of reals (`locationEnc`) or an array of strings (`keywordsEnc`).
enum Plist<'a> {
    Reals(&'a [(&'a str, f64)]),
    Strings(&'a [String]),
}

fn bplist(list: Plist) -> Value {
    fn string(s: &str) -> Vec<u8> {
        // ASCII as it is; anything else as UTF-16, as Apple writes it.
        let (marker, bytes): (u8, Vec<u8>) = if s.is_ascii() {
            (0x50, s.as_bytes().to_vec())
        } else {
            (0x60, s.encode_utf16().flat_map(u16::to_be_bytes).collect())
        };
        let n = if s.is_ascii() {
            s.len()
        } else {
            s.encode_utf16().count()
        };
        assert!(n < 15, "a short string");
        let mut out = vec![marker | n as u8];
        out.extend(bytes);
        out
    }
    let mut objects: Vec<Vec<u8>> = Vec::new();
    match list {
        Plist::Reals(entries) => {
            let n = entries.len();
            assert!(n < 15);
            let mut top = vec![0xD0 | n as u8];
            top.extend((1..=2 * n).map(|i| i as u8));
            objects.push(top);
            objects.extend(entries.iter().map(|(k, _)| string(k)));
            objects.extend(entries.iter().map(|(_, v)| {
                let mut real = vec![0x23];
                real.extend(v.to_be_bytes());
                real
            }));
        }
        Plist::Strings(words) => {
            assert!(words.len() < 15);
            let mut top = vec![0xA0 | words.len() as u8];
            top.extend((1..=words.len()).map(|i| i as u8));
            objects.push(top);
            objects.extend(words.iter().map(|w| string(w)));
        }
    }
    let mut out = b"bplist00".to_vec();
    let mut offsets = Vec::new();
    for o in &objects {
        offsets.push(out.len() as u8);
        out.extend(o);
    }
    let table = out.len() as u64;
    out.extend(&offsets);
    out.extend([0u8; 6]);
    out.extend([1u8, 1]);
    out.extend((objects.len() as u64).to_be_bytes());
    out.extend(0u64.to_be_bytes());
    out.extend(table.to_be_bytes());
    json!({ "value": base64::engine::general_purpose::STANDARD.encode(out), "type": "ENCRYPTED_BYTES" })
}

/// The records with only the fields the request's `desiredKeys` name, as
/// CloudKit answers: a field the client does not ask for never reaches it.
fn wanted(mut records: Vec<Value>, keys: Option<&Value>) -> Vec<Value> {
    if let Some(keys) = keys.and_then(Value::as_array) {
        for fields in records.iter_mut().filter_map(|r| r.get_mut("fields")?.as_object_mut()) {
            fields.retain(|name, _| keys.iter().any(|k| k == name));
        }
    }
    records
}

fn text(s: &str) -> Value {
    json!({ "value": base64::engine::general_purpose::STANDARD.encode(s.as_bytes()), "type": "ENCRYPTED_BYTES" })
}

struct State {
    base: String,
    assets: Vec<FakeAsset>,
    albums: Vec<(String, String)>,
    members: Vec<(String, String)>,
    /// Changed records, in order; the sync token is "tok-<len>".
    log: Vec<Value>,
    signed_out: bool,
    /// Answer 403 to every download: the signed addresses handed out have run out.
    content_expired: bool,
    /// Sign out once this many more `records/modify` requests were answered.
    sign_out_after_modifies: Option<usize>,
    /// The same, counting `putAsset` requests.
    sign_out_after_uploads: Option<usize>,
    /// Answer 503 to the listings a sync makes (`changes/zone`, `records/query`).
    listings_down: bool,
    /// How `records/lookup` answers for asset (not master) records.
    asset_lookups: AssetLookups,
    uploads: HashMap<String, Arc<Vec<u8>>>,
    jpegs: HashMap<(usize, &'static str), Arc<Vec<u8>>>,
    next_id: usize,
}

/// How the fake answers a `records/lookup` of CPLAsset records, which is
/// unverified against Apple: as it answers for masters, or otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetLookups {
    Records,
    /// HTTP 400 for the whole request.
    BadRequest,
    /// A per-record `serverErrorCode` other than NOT_FOUND.
    RecordError,
    /// The record with no fields.
    Bare,
}

pub struct FakeServer {
    pub url: String,
    server: Arc<tiny_http::Server>,
    state: Arc<Mutex<State>>,
    /// Seconds each uploaded file's bytes take to arrive.
    upload_hold: Arc<AtomicU64>,
    /// Milliseconds a `records/modify` that deletes takes to be answered.
    delete_hold: Arc<AtomicU64>,
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        // One for each thread waiting in `recv`.
        for _ in 0..4 {
            self.server.unblock();
        }
    }
}

impl FakeServer {
    /// `port` 0 picks a free one. `count` assets, newest on 2026-09-20.
    pub fn start(port: u16, count: usize) -> FakeServer {
        let server = Arc::new(tiny_http::Server::http(("127.0.0.1", port)).expect("bind fake server"));
        let addr = server.server_addr().to_ip().expect("ip address");
        let url = format!("http://{addr}");
        let state = Arc::new(Mutex::new(State::new(&url, count)));
        let upload_hold = Arc::new(AtomicU64::new(0));
        let delete_hold = Arc::new(AtomicU64::new(0));
        for _ in 0..4 {
            let (server, state, hold) = (server.clone(), state.clone(), upload_hold.clone());
            let delete_hold = delete_hold.clone();
            std::thread::spawn(move || {
                while let Ok(mut req) = server.recv() {
                    // Outside the state's lock, so the rest of the fake answers meanwhile.
                    if req.url().starts_with("/content-upload/") {
                        std::thread::sleep(Duration::from_secs(hold.load(Ordering::Relaxed)));
                    }
                    let mut body = Vec::new();
                    let _ = req.as_reader().read_to_end(&mut body);
                    if req
                        .url()
                        .split('?')
                        .next()
                        .is_some_and(|path| path.ends_with("/records/modify"))
                        && deletes(&body)
                    {
                        std::thread::sleep(Duration::from_millis(delete_hold.load(Ordering::Relaxed)));
                    }
                    let (status, ctype, bytes) = handle(&state, req.method().as_str(), req.url(), &body);
                    let header = tiny_http::Header::from_bytes("Content-Type", ctype).expect("header");
                    let _ = req.respond(
                        tiny_http::Response::from_data(bytes)
                            .with_status_code(status)
                            .with_header(header),
                    );
                }
            });
        }
        FakeServer {
            url,
            server,
            state,
            upload_hold,
            delete_hold,
        }
    }

    /// Take `seconds` over each uploaded file, so an upload can be seen in progress.
    pub fn hold_uploads(&self, seconds: u64) {
        self.upload_hold.store(seconds, Ordering::Relaxed);
    }

    /// Take `millis` before answering a request that deletes, so a delete is still on its way when the window
    /// closes (Photos' `dev/qa/close.jsonl`).
    pub fn hold_deletes(&self, millis: u64) {
        self.delete_hold.store(millis, Ordering::Relaxed);
    }

    /// Answer 421 to every Apple call until `/mock/reauthenticate`.
    pub fn sign_out(&self) {
        self.state.lock().unwrap().signed_out = true;
    }

    /// The signed download addresses handed out so far have run out: a
    /// download answers 403, as Apple's do, until the item is looked up again.
    pub fn expire_downloads(&self) {
        self.state.lock().unwrap().content_expired = true;
    }

    /// Answer `n` more `records/modify` requests, then sign out.
    pub fn sign_out_after_modifies(&self, n: usize) {
        self.state.lock().unwrap().sign_out_after_modifies = Some(n);
    }

    /// Answer `n` more `putAsset` requests (one per uploaded file), then sign out.
    pub fn sign_out_after_uploads(&self, n: usize) {
        self.state.lock().unwrap().sign_out_after_uploads = Some(n);
    }

    /// Make every sync fail with a 503 (writes still go through) until called with false.
    pub fn fail_syncs(&self, down: bool) {
        self.state.lock().unwrap().listings_down = down;
    }

    /// Change how `records/lookup` answers for asset records.
    pub fn asset_lookups(&self, how: AssetLookups) {
        self.state.lock().unwrap().asset_lookups = how;
    }

    /// Simulate an edit made on another device: the asset's change tag moves on.
    pub fn edit_elsewhere(&self, asset_id: &str) {
        let mut s = self.state.lock().unwrap();
        if let Some(i) = s.assets.iter().position(|a| a.id == asset_id) {
            s.assets[i].tag += 1;
            let rec = s.asset_record(i);
            s.log.push(rec);
        }
    }

    /// Turn an asset into a small PNG screenshot, with no preview rendition:
    /// `bytes` are served for every rendition.
    pub fn make_screenshot(&self, asset_id: &str, bytes: &[u8]) {
        let mut s = self.state.lock().unwrap();
        if let Some(i) = s.assets.iter().position(|a| a.id == asset_id) {
            let a = &mut s.assets[i];
            (a.uti, a.no_preview, a.tag) = ("public.png", true, a.tag + 1);
            a.subtype = 3;
            a.filename = a
                .filename
                .rsplit_once('.')
                .map_or(a.filename.clone(), |(stem, _)| format!("{stem}.PNG"));
            a.uploaded = Some(Arc::new(bytes.to_vec()));
            let (m, rec) = (s.master_record(i), s.asset_record(i));
            s.log.push(m);
            s.log.push(rec);
        }
    }

    /// Simulate a change made on another device, which reaches a sync as the
    /// asset's record alone: the item made a favourite (or no longer one),
    /// with a caption, at a place.
    pub fn describe_elsewhere(&self, asset_id: &str, favorite: bool, caption: Option<&str>, place: Option<(f64, f64)>) {
        let mut s = self.state.lock().unwrap();
        if let Some(i) = s.assets.iter().position(|a| a.id == asset_id) {
            let a = &mut s.assets[i];
            (a.favorite, a.caption, a.place, a.tag) = (favorite, caption.map(str::to_owned), place, a.tag + 1);
            let rec = s.asset_record(i);
            s.log.push(rec);
        }
    }

    /// Simulate a change made on another device: delete an asset.
    pub fn delete_elsewhere(&self, asset_id: &str) {
        let mut s = self.state.lock().unwrap();
        if let Some(i) = s.assets.iter().position(|a| a.id == asset_id) {
            s.assets[i].deleted = true;
            s.assets[i].tag += 1;
            let rec = s.asset_record(i);
            s.log.push(rec);
        }
    }

    /// Every asset iCloud has, deleted ones too.
    pub fn total_assets(&self) -> usize {
        self.state.lock().unwrap().assets.len()
    }

    pub fn asset_ids(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .assets
            .iter()
            .filter(|a| !a.deleted)
            .map(|a| a.id.clone())
            .collect()
    }
}

impl State {
    fn new(base: &str, count: usize) -> State {
        let mut assets = Vec::new();
        for i in 0..count {
            let video = i % 10 == 7;
            let live = i % 10 == 2;
            let (uti, ext) = if video {
                ("com.apple.quicktime-movie", "MOV")
            } else if live {
                ("public.heic", "HEIC")
            } else {
                ("public.jpeg", "JPG")
            };
            let portrait = i % 4 == 1;
            // Newest first in time, spread over ~8 months.
            let date_ms = NEWEST_MS - (i as i64) * 2 * 86_400_000 - (i as i64 % 5) * 3_600_000;
            assets.push(FakeAsset {
                id: format!("{:08X}-FAKE-4000-8000-{:012X}", 0xA55E7 + i, i),
                master: format!("AX/fake+{i:05}"),
                filename: format!("IMG_{:04}.{ext}", 1000 + count - i),
                uti,
                date_ms,
                w: if portrait { 3024 } else { 4032 },
                h: if portrait { 4032 } else { 3024 },
                hue: (i as f32 * 37.0) % 360.0,
                live,
                video,
                deleted: false,
                tag: 1,
                uploaded: None,
                no_preview: false,
                favorite: i % 6 == 0,
                // A screenshot keeps its JPEG here, so that the window's scripts find the files they name.
                subtype: if live {
                    2
                } else if i % 10 == 4 {
                    3
                } else {
                    0
                },
                duration: if video { 12_500 + 1000 * i as i64 } else { 0 },
                title: (i % 12 == 5).then(|| format!("Sunset {i}")),
                caption: (i % 8 == 1).then(|| format!("Dinner at the Harbour, table {i}")),
                keywords: if i % 9 == 3 {
                    vec!["beach".to_owned(), "été".to_owned()]
                } else {
                    Vec::new()
                },
                // Two in three say where they were taken.
                place: (i % 3 != 2).then(|| PLACES[(i / 3) % PLACES.len()]),
            });
        }
        let albums = vec![
            ("ALBUM-TRIPS".to_owned(), "Trips".to_owned()),
            ("ALBUM-FAMILY".to_owned(), "Family".to_owned()),
            ("ALBUM-EMPTY".to_owned(), "Empty album".to_owned()),
        ];
        let mut members = Vec::new();
        for (i, a) in assets.iter().enumerate() {
            if i % 3 == 0 {
                members.push(("ALBUM-TRIPS".to_owned(), a.id.clone()));
            }
            if i % 5 == 0 {
                members.push(("ALBUM-FAMILY".to_owned(), a.id.clone()));
            }
        }
        State {
            base: base.to_owned(),
            assets,
            albums,
            members,
            log: Vec::new(),
            signed_out: false,
            content_expired: false,
            sign_out_after_modifies: None,
            sign_out_after_uploads: None,
            listings_down: false,
            asset_lookups: AssetLookups::Records,
            uploads: HashMap::new(),
            jpegs: HashMap::new(),
            next_id: count,
        }
    }

    fn token(&self) -> String {
        format!("tok-{}", self.log.len())
    }

    fn zone() -> Value {
        json!({ "zoneName": "PrimarySync", "ownerRecordName": "_fake_owner", "zoneType": "REGULAR_CUSTOM_ZONE" })
    }

    fn res(&self, kind: &str, i: usize, size: i64) -> Value {
        json!({ "value": { "size": size, "fileChecksum": "AQ", "wrappingKey": "wk==", "referenceChecksum": "AR",
                           "downloadURL": format!("{}/content/{kind}/{i}", self.base) }, "type": "ASSETID" })
    }

    /// The original's size in bytes, as its record says and as it is served.
    fn original_size(&self, i: usize) -> i64 {
        match &self.assets[i].uploaded {
            Some(bytes) => bytes.len() as i64,
            None => 400_000 + i as i64 * 1000,
        }
    }

    fn asset_record(&self, i: usize) -> Value {
        let a = &self.assets[i];
        // As the real service sends them: the flags and the keywords on every
        // asset, a place, a title and a caption only where there is one.
        let mut fields = json!({
            "assetDate": { "value": a.date_ms, "type": "TIMESTAMP" },
            "addedDate": { "value": a.date_ms + 60_000, "type": "TIMESTAMP" },
            "masterRef": { "value": { "recordName": a.master, "action": "DELETE_SELF", "zoneID": Self::zone() }, "type": "REFERENCE" },
            "isDeleted": { "value": a.deleted as i64, "type": "INT64" },
            "isFavorite": { "value": a.favorite as i64, "type": "INT64" },
            "assetSubtypeV2": { "value": a.subtype, "type": "INT64" },
            "duration": { "value": a.duration, "type": "INT64" },
            "keywordsEnc": bplist(Plist::Strings(&a.keywords)),
        });
        if let Some((lat, lon)) = a.place {
            fields["locationEnc"] = bplist(Plist::Reals(&[
                ("course", -1.0),
                ("speed", 0.0),
                ("alt", 12.5),
                ("lon", lon),
                ("vertAcc", 4.0),
                ("lat", lat),
                ("timestamp", 800_000_000.0),
                ("horzAcc", 5.0),
            ]));
        }
        if let Some(title) = &a.title {
            fields["captionEnc"] = text(title);
        }
        if let Some(caption) = &a.caption {
            fields["extendedDescEnc"] = text(caption);
        }
        json!({
            "recordName": a.id, "recordType": "CPLAsset", "recordChangeTag": format!("tag-{}", a.tag),
            "fields": fields,
            "pluginFields": {}, "deleted": false, "zoneID": Self::zone(),
        })
    }

    fn master_record(&self, i: usize) -> Value {
        let a = &self.assets[i];
        let b64 = base64::engine::general_purpose::STANDARD.encode(a.filename.as_bytes());
        let mut fields = json!({
            "filenameEnc": { "value": b64, "type": "ENCRYPTED_BYTES" },
            "itemType": { "value": a.uti, "type": "STRING" },
            "resOriginalRes": self.res("orig", i, self.original_size(i)),
            "resOriginalFileType": { "value": a.uti, "type": "STRING" },
            "resOriginalWidth": { "value": a.w, "type": "INT64" },
            "resOriginalHeight": { "value": a.h, "type": "INT64" },
            "resJPEGThumbRes": self.res("thumb", i, 20_000),
            "resJPEGThumbFileType": { "value": "public.jpeg", "type": "STRING" },
            "resJPEGMedRes": self.res("med", i, 200_000),
            "resJPEGMedFileType": { "value": "public.jpeg", "type": "STRING" },
        });
        if a.no_preview {
            let f = fields.as_object_mut().expect("fields");
            f.remove("resJPEGMedRes");
            f.remove("resJPEGMedFileType");
        }
        if a.live {
            fields["resOriginalVidComplRes"] = self.res("live", i, MOVIE.len() as i64);
            fields["resOriginalVidComplFileType"] = json!({ "value": "com.apple.quicktime-movie", "type": "STRING" });
        }
        if a.video {
            fields["resVidSmallRes"] = self.res("vsmall", i, 90_000);
            fields["resVidSmallFileType"] = json!({ "value": "com.apple.quicktime-movie", "type": "STRING" });
        }
        json!({ "recordName": a.master, "recordType": "CPLMaster", "recordChangeTag": "m1", "fields": fields,
                "pluginFields": {}, "deleted": false, "zoneID": Self::zone() })
    }

    fn album_record(&self, id: &str, name: &str, pos: usize) -> Value {
        let b64 = base64::engine::general_purpose::STANDARD.encode(name.as_bytes());
        json!({ "recordName": id, "recordType": "CPLAlbum", "recordChangeTag": "a1",
                "fields": { "albumNameEnc": { "value": b64, "type": "ENCRYPTED_BYTES" }, "albumType": { "value": 0, "type": "INT64" },
                            "position": { "value": pos, "type": "INT64" }, "isDeleted": { "value": 0, "type": "INT64" } },
                "deleted": false, "zoneID": Self::zone() })
    }

    /// Visible asset indexes, oldest first (ASCENDING by asset date).
    fn ranked(&self, album: Option<&str>) -> Vec<usize> {
        let mut idx: Vec<usize> = (0..self.assets.len())
            .filter(|&i| !self.assets[i].deleted)
            .filter(|&i| {
                album.is_none_or(|al| {
                    self.members
                        .iter()
                        .any(|(m_al, m_as)| m_al == al && *m_as == self.assets[i].id)
                })
            })
            .collect();
        idx.sort_by_key(|&i| self.assets[i].date_ms);
        idx
    }

    fn query(&self, body: &Value) -> Value {
        let rtype = body.pointer("/query/recordType").and_then(Value::as_str).unwrap_or("");
        let filter = |name: &str| {
            body.pointer("/query/filterBy")
                .and_then(Value::as_array)
                .and_then(|fs| fs.iter().find(|f| f["fieldName"] == name))
                .map(|f| f["fieldValue"]["value"].clone())
        };
        let rank = filter("startRank").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let parent = filter("parentId").and_then(|v| v.as_str().map(str::to_owned));
        let records: Vec<Value> = match rtype {
            "CheckIndexingState" => vec![json!({ "recordName": "_indexing", "recordType": "CheckIndexingState",
                                                 "fields": { "state": { "value": "FINISHED", "type": "STRING" } } })],
            "CPLAlbumByPositionLive" if parent.is_none() => self
                .albums
                .iter()
                .enumerate()
                .map(|(i, (id, name))| self.album_record(id, name, i + 1))
                .collect(),
            "CPLAssetAndMasterByAssetDateWithoutHiddenOrDeleted" | "CPLContainerRelationLiveByAssetDate" => {
                let album = if rtype.starts_with("CPLContainer") {
                    parent.as_deref().or(Some(""))
                } else {
                    None
                };
                self.ranked(album)
                    .into_iter()
                    .skip(rank)
                    .take(PAGE_PAIRS)
                    .flat_map(|i| [self.asset_record(i), self.master_record(i)])
                    .collect()
            }
            _ => Vec::new(),
        };
        json!({ "records": wanted(records, body.get("desiredKeys")), "syncToken": self.token() })
    }

    fn changes(&self, body: &Value) -> Value {
        let token = body.pointer("/zones/0/syncToken").and_then(Value::as_str);
        let from = match token {
            None => 0,
            Some(t) => match t
                .strip_prefix("tok-")
                .and_then(|n| n.parse::<usize>().ok())
                .filter(|&n| n <= self.log.len())
            {
                Some(n) => n,
                None => {
                    return json!({ "zones": [{ "zoneID": Self::zone(), "serverErrorCode": "CHANGE_TOKEN_EXPIRED", "reason": "unknown token" }] });
                }
            },
        };
        let end = (from + 200).min(self.log.len());
        let records = wanted(self.log[from..end].to_vec(), body.pointer("/zones/0/desiredKeys"));
        json!({ "zones": [{ "zoneID": Self::zone(), "syncToken": format!("tok-{end}"), "moreComing": end < self.log.len(),
                            "records": records }] })
    }

    fn lookup(&self, body: &Value) -> Value {
        let names: Vec<&str> = body["records"]
            .as_array()
            .map(|a| a.iter().filter_map(|r| r["recordName"].as_str()).collect())
            .unwrap_or_default();
        let records: Vec<Value> = names
            .iter()
            .map(
                |n| match self.assets.iter().position(|a| a.master == *n || a.id == *n) {
                    Some(i) if self.assets[i].master == *n => self.master_record(i),
                    Some(i) => match self.asset_lookups {
                        AssetLookups::Records | AssetLookups::BadRequest => self.asset_record(i),
                        AssetLookups::RecordError => {
                            json!({ "recordName": n, "serverErrorCode": "BAD_REQUEST", "reason": "not here" })
                        }
                        AssetLookups::Bare => json!({ "recordName": n, "recordType": "CPLAsset" }),
                    },
                    None => json!({ "recordName": n, "serverErrorCode": "NOT_FOUND", "reason": "Record not found" }),
                },
            )
            .collect();
        json!({ "records": wanted(records, body.get("desiredKeys")) })
    }

    fn modify(&mut self, body: &Value) -> Value {
        let mut out = Vec::new();
        for op in body["operations"].as_array().cloned().unwrap_or_default() {
            let rec = &op["record"];
            let name = rec["recordName"].as_str().unwrap_or("");
            if op["operationType"] == "create" && rec["recordType"] == "CPLContainerRelation" {
                let album = rec
                    .pointer("/fields/containerId/value")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let asset = rec
                    .pointer("/fields/itemId/value")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if !self.albums.iter().any(|(id, _)| *id == album)
                    || !self.assets.iter().any(|a| a.id == asset && !a.deleted)
                {
                    out.push(json!({ "recordName": name, "serverErrorCode": "NOT_FOUND", "reason": "no such album or asset" }));
                    continue;
                }
                if !self.members.iter().any(|(al, a)| *al == album && *a == asset) {
                    self.members.push((album.clone(), asset.clone()));
                }
                let r = json!({ "recordName": name, "recordType": "CPLContainerRelation", "recordChangeTag": "r1",
                                "fields": { "containerId": { "value": album, "type": "STRING" }, "itemId": { "value": asset, "type": "STRING" } },
                                "deleted": false, "zoneID": Self::zone() });
                self.log.push(r.clone());
                out.push(r);
                continue;
            }
            let Some(i) = self.assets.iter().position(|a| a.id == name) else {
                out.push(json!({ "recordName": name, "serverErrorCode": "NOT_FOUND", "reason": "Record not found" }));
                continue;
            };
            let current = format!("tag-{}", self.assets[i].tag);
            if rec["recordChangeTag"].as_str() != Some(current.as_str()) {
                out.push(json!({ "recordName": name, "serverErrorCode": "CONFLICT", "reason": "client oplock error updating record" }));
                continue;
            }
            // Said on the fake's output, for a check of what reached iCloud (`dev/qa/*.after`).
            match rec.pointer("/fields/isDeleted/value").and_then(Value::as_i64) {
                Some(1) => {
                    self.assets[i].deleted = true;
                    println!("deleted {} ({})", self.assets[i].id, self.assets[i].filename);
                }
                Some(0) => {
                    self.assets[i].deleted = false;
                    println!("restored {} ({})", self.assets[i].id, self.assets[i].filename);
                }
                _ => {}
            }
            self.assets[i].tag += 1;
            let r = self.asset_record(i);
            self.log.push(r.clone());
            out.push(r);
        }
        json!({ "records": out, "syncToken": self.token() })
    }

    fn put_asset(&mut self, body: &Value) -> Value {
        let mut out = Vec::new();
        for f in body["files"].as_array().cloned().unwrap_or_default() {
            let receipt = f
                .pointer("/singleFileUploadRequest/receipt")
                .and_then(Value::as_str)
                .unwrap_or("");
            let Some(bytes) = self.uploads.get(receipt).cloned() else {
                out.push(
                    json!({ "response": { "status": 400, "isRetryable": false, "errorMessage": "unknown receipt" } }),
                );
                continue;
            };
            if let Some(dup) = self
                .assets
                .iter()
                .find(|a| !a.deleted && a.uploaded.as_ref().is_some_and(|b| **b == *bytes))
            {
                out.push(json!({ "cplMaster": dup.master, "cplAsset": dup.id, "response": { "status": 409, "errorMessage": "duplicate asset" } }));
                continue;
            }
            let n = self.next_id;
            self.next_id += 1;
            let name = f["fileName"].as_str().unwrap_or("upload.jpg").to_owned();
            let video = name.to_ascii_lowercase().ends_with(".mov") || name.to_ascii_lowercase().ends_with(".mp4");
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            self.assets.push(FakeAsset {
                id: format!("{:08X}-UPLD-4000-8000-{:012X}", 0xB0B0 + n, n),
                master: format!("AX/upld+{n:05}"),
                filename: name,
                uti: if video {
                    "com.apple.quicktime-movie"
                } else {
                    "public.jpeg"
                },
                date_ms: f["lastModDate"].as_i64().unwrap_or(now),
                w: 1600,
                h: 1200,
                hue: 200.0,
                live: false,
                video,
                deleted: false,
                tag: 1,
                uploaded: Some(bytes),
                no_preview: false,
                favorite: false,
                subtype: 0,
                duration: 0,
                title: None,
                caption: None,
                keywords: Vec::new(),
                place: None,
            });
            let i = self.assets.len() - 1;
            let (a, m) = (self.asset_record(i), self.master_record(i));
            self.log.push(m);
            self.log.push(a);
            let asset = &self.assets[i];
            out.push(
                json!({ "uploadJobId": format!("{}#PrimarySync:{}", asset.master, asset.id), "cplMaster": asset.master,
                             "cplAsset": asset.id, "response": { "status": 200, "isRetryable": false } }),
            );
        }
        Value::Array(out)
    }

    fn content(&mut self, kind: &str, i: usize) -> Option<Arc<Vec<u8>>> {
        let a = self.assets.get(i)?;
        if let Some(b) = &a.uploaded {
            return Some(b.clone());
        }
        let kind: &'static str = match kind {
            "thumb" => "thumb",
            "med" => "med",
            "orig" => "orig",
            "live" | "vsmall" => return Some(Arc::new(MOVIE.to_vec())),
            _ => return None,
        };
        // An original is as long as its record says (bytes after a JPEG's
        // end are ignored by whatever reads it).
        let size = (kind == "orig").then(|| self.original_size(i) as usize);
        Some(
            self.jpegs
                .entry((i, kind))
                .or_insert_with(|| {
                    let mut bytes = jpeg(i);
                    if let Some(size) = size {
                        assert!(bytes.len() <= size, "a {}-byte original", bytes.len());
                        bytes.resize(size, 0);
                    }
                    Arc::new(bytes)
                })
                .clone(),
        )
    }
}

fn handle(state: &Mutex<State>, method: &str, url: &str, body: &[u8]) -> (u16, &'static str, Vec<u8>) {
    let path = url.split('?').next().unwrap_or(url).to_owned();
    let json_ok = |v: Value| (200, "application/json", v.to_string().into_bytes());
    let mut s = state.lock().unwrap();
    if path == "/mock/reauthenticate" {
        s.signed_out = false;
        return json_ok(json!({ "ok": true }));
    }
    if path.starts_with("/content/") && s.content_expired {
        return (403, "text/plain", b"expired".to_vec());
    }
    if path.starts_with("/content/") {
        let mut parts = path.trim_start_matches("/content/").split('/');
        let (kind, i) = (
            parts.next().unwrap_or(""),
            parts.next().and_then(|n| n.parse().ok()).unwrap_or(usize::MAX),
        );
        return match s.content(kind, i) {
            Some(b) => (200, "image/jpeg", b.to_vec()),
            None => (404, "text/plain", b"no such content".to_vec()),
        };
    }
    if s.signed_out {
        return (421, "application/json", br#"{"error":"Misdirected Request"}"#.to_vec());
    }
    if let Some(uuid) = path.strip_prefix("/content-upload/") {
        s.uploads.insert(uuid.to_owned(), Arc::new(body.to_vec()));
        return json_ok(
            json!({ "singleFile": { "referenceChecksum": "AZref", "size": body.len(), "fileChecksum": "AZfile",
                                               "wrappingKey": "wk==", "receipt": uuid } }),
        );
    }
    let body: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    if method != "POST" {
        return (405, "text/plain", b"POST only".to_vec());
    }
    match path.as_str() {
        "/photosupload/createUploadUrl" => {
            let urls: serde_json::Map<String, Value> = body["assets"]
                .as_object()
                .map(|m| {
                    m.keys()
                        .map(|k| (k.clone(), json!(format!("{}/content-upload/{k}", s.base))))
                        .collect()
                })
                .unwrap_or_default();
            json_ok(json!({ "uploadUrls": urls }))
        }
        "/photosupload/putAsset" => {
            let answer = s.put_asset(&body);
            s.signed_out |= sign_out_after(&mut s.sign_out_after_uploads);
            json_ok(answer)
        }
        "/photosupload/uploadStatus" => {
            let m: serde_json::Map<String, Value> = body["uploadJobIds"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(|id| (id.to_owned(), json!({ "progress": 100 })))
                        .collect()
                })
                .unwrap_or_default();
            json_ok(Value::Object(m))
        }
        p if p.starts_with(DB)
            && s.listings_down
            && (p.ends_with("/changes/zone") || p.ends_with("/records/query")) =>
        {
            (
                503,
                "application/json",
                br#"{"serverErrorCode":"SERVICE_UNAVAILABLE"}"#.to_vec(),
            )
        }
        p if p.starts_with(DB) => match &p[DB.len()..] {
            "records/query" => json_ok(s.query(&body)),
            "zones/list" => {
                json_ok(json!({ "zones": [{ "zoneID": State::zone(), "syncToken": s.token(), "deleted": false }] }))
            }
            "changes/zone" => json_ok(s.changes(&body)),
            "records/lookup"
                if s.asset_lookups == AssetLookups::BadRequest
                    && body["records"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|r| s.assets.iter().any(|a| r["recordName"] == a.id.as_str())) =>
            {
                (
                    400,
                    "application/json",
                    br#"{"serverErrorCode":"BAD_REQUEST"}"#.to_vec(),
                )
            }
            "records/lookup" => json_ok(s.lookup(&body)),
            "records/modify" => {
                let answer = s.modify(&body);
                s.signed_out |= sign_out_after(&mut s.sign_out_after_modifies);
                json_ok(answer)
            }
            _ => (404, "application/json", br#"{"serverErrorCode":"NOT_FOUND"}"#.to_vec()),
        },
        _ => (404, "text/plain", b"not found".to_vec()),
    }
}

/// Whether a `records/modify` body moves a record to Recently Deleted.
fn deletes(body: &[u8]) -> bool {
    let body: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    body["operations"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|op| op.pointer("/record/fields/isDeleted/value").and_then(Value::as_i64) == Some(1))
}

/// One more request answered against a "sign out after n" count: whether
/// that was the last one.
fn sign_out_after(left: &mut Option<usize>) -> bool {
    match left {
        Some(n) if *n > 1 => {
            *n -= 1;
            false
        }
        Some(_) => {
            *left = None;
            true
        }
        None => false,
    }
}

/// Shared baseline JFIF/SOF0/DHT/SOS header for a valid 16x16 RGB JPEG.
const JPEG_16X16_HEADER: &[u8] = &[
    0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00,
    0x00, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x08, 0x06, 0x06, 0x07, 0x06, 0x05, 0x08, 0x07, 0x07, 0x07, 0x09, 0x09, 0x08,
    0x0a, 0x0c, 0x14, 0x0d, 0x0c, 0x0b, 0x0b, 0x0c, 0x19, 0x12, 0x13, 0x0f, 0x14, 0x1d, 0x1a, 0x1f, 0x1e, 0x1d, 0x1a,
    0x1c, 0x1c, 0x20, 0x24, 0x2e, 0x27, 0x20, 0x22, 0x2c, 0x23, 0x1c, 0x1c, 0x28, 0x37, 0x29, 0x2c, 0x30, 0x31, 0x34,
    0x34, 0x34, 0x1f, 0x27, 0x39, 0x3d, 0x38, 0x32, 0x3c, 0x2e, 0x33, 0x34, 0x32, 0xff, 0xdb, 0x00, 0x43, 0x01, 0x09,
    0x09, 0x09, 0x0c, 0x0b, 0x0c, 0x18, 0x0d, 0x0d, 0x18, 0x32, 0x21, 0x1c, 0x21, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
    0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
    0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
    0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x00, 0x10, 0x00, 0x10, 0x03, 0x01, 0x22, 0x00,
    0x02, 0x11, 0x01, 0x03, 0x11, 0x01, 0xff, 0xc4, 0x00, 0x1f, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a,
    0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05, 0x05, 0x04, 0x04, 0x00,
    0x00, 0x01, 0x7d, 0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07,
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62,
    0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37,
    0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a,
    0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85,
    0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6,
    0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7,
    0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7,
    0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xff, 0xc4, 0x00, 0x1f, 0x01, 0x00,
    0x03, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03,
    0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x11, 0x00, 0x02, 0x01, 0x02, 0x04, 0x04,
    0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77, 0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31,
    0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09,
    0x23, 0x33, 0x52, 0xf0, 0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a,
    0x26, 0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a,
    0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75,
    0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96,
    0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7,
    0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8,
    0xd9, 0xda, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9,
    0xfa, 0xff, 0xda, 0x00, 0x0c, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00,
];

/// Six distinct solid-hue scan payloads so fake photos are told apart at a glance.
const JPEG_SCANS: &[&[u8]] = &[
    &[0xa5, 0x45, 0x14, 0x57, 0x96, 0x7d, 0xe1],
    &[0xe8, 0xe8, 0xa2, 0x8a, 0xf8, 0x93, 0xe9, 0x0f],
    &[0xb1, 0x45, 0x14, 0x57, 0x96, 0x7c, 0xc9],
    &[0xb1, 0x45, 0x14, 0x57, 0xb2, 0x7c, 0x79],
    &[0xa7, 0x45, 0x14, 0x57, 0xd9, 0x1e, 0x41],
    &[0x65, 0x14, 0x51, 0x5f, 0x4a, 0x7b, 0x47],
];

/// A compact valid 16x16 JPEG in one of six distinct hues.
fn jpeg(seed: usize) -> Vec<u8> {
    let scan = JPEG_SCANS[seed % JPEG_SCANS.len()];
    let mut out = Vec::with_capacity(JPEG_16X16_HEADER.len() + scan.len() + 2);
    out.extend_from_slice(JPEG_16X16_HEADER);
    out.extend_from_slice(scan);
    out.extend_from_slice(&[0xff, 0xd9]);
    out
}
