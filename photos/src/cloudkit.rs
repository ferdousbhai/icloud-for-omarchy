//! iCloud Photos over CloudKit web services: the private database
//! `com.apple.photos.cloud`, zone `PrimarySync`.
//!
//! Request and response shapes follow pyicloud's photos service
//! (picklepete/pyicloud `services/photos.py`, timlaing/pyicloud
//! `services/photos_cloudkit/`), which is the only public description of them.
//! Every call is a POST of a JSON body to
//! `{ckdatabasews}/database/1/com.apple.photos.cloud/production/private/<op>`.

use std::collections::{HashMap, HashSet};

use base64::Engine;
use serde_json::{Value, json};

use crate::bplist::{self, Plist};
use crate::transport::{Error, Result, Transport};

pub const ZONE: &str = "PrimarySync";
pub const DB_PATH: &str = "/database/1/com.apple.photos.cloud/production/private";
/// All photos, hidden and deleted excluded. Paged `ASCENDING` from rank 0:
/// `DESCENDING` would need the item count first to start from the end.
pub const LIST_ALL: &str = "CPLAssetAndMasterByAssetDateWithoutHiddenOrDeleted";
const LIST_ALBUMS: &str = "CPLAlbumByPositionLive";
const LIST_ALBUM_MEMBERS: &str = "CPLContainerRelationLiveByAssetDate";
/// CPLAsset + CPLMaster records per page (pyicloud asks for 2x its page size).
const PAGE_LIMIT: usize = 200;
/// The most operations one records/modify carries.
pub const MODIFY_BATCH: usize = 200;
const ROOT_FOLDER: &str = "----Root-Folder----";
const ALBUM_TYPE_FOLDER: i64 = 3;

/// Fields we read. CloudKit returns only these when `desiredKeys` is set.
pub const DESIRED_KEYS: &[&str] = &[
    "recordName",
    "recordType",
    "recordChangeTag",
    "masterRef",
    "isDeleted",
    "isExpunged",
    "isHidden",
    "assetDate",
    "addedDate",
    "filenameEnc",
    "itemType",
    "resOriginalRes",
    "resOriginalFileType",
    "resOriginalWidth",
    "resOriginalHeight",
    "resJPEGThumbRes",
    "resJPEGThumbFileType",
    "resJPEGThumbWidth",
    "resJPEGThumbHeight",
    "resJPEGMedRes",
    "resJPEGMedFileType",
    "resJPEGMedWidth",
    "resJPEGMedHeight",
    "resOriginalVidComplRes",
    "resOriginalVidComplFileType",
    "resVidSmallRes",
    "resVidSmallFileType",
    "resVidMedRes",
    "resVidMedFileType",
    "duration",
    "isFavorite",
    "assetSubtypeV2",
    "captionEnc",
    "extendedDescEnc",
    "keywordsEnc",
    "locationEnc",
    "albumNameEnc",
    "albumType",
    "position",
    "parentId",
    "containerId",
    "itemId",
];

/// One raw CloudKit record (or tombstone, when `record_type` is `None`).
#[derive(Debug, Clone)]
pub struct Record {
    pub name: String,
    pub record_type: Option<String>,
    pub change_tag: Option<String>,
    pub deleted: bool,
    pub fields: serde_json::Map<String, Value>,
    created_ms: Option<i64>,
}

impl Record {
    /// Parse a record: its fields are moved out of `v`, not copied (a page
    /// of 200 records carries a few hundred KB of them).
    pub fn from_value(mut v: Value) -> Option<Record> {
        let fields = match v.get_mut("fields").map(Value::take) {
            Some(Value::Object(fields)) => fields,
            _ => serde_json::Map::new(),
        };
        Some(Record {
            name: v.get("recordName")?.as_str()?.to_owned(),
            record_type: v.get("recordType").and_then(Value::as_str).map(str::to_owned),
            change_tag: v.get("recordChangeTag").and_then(Value::as_str).map(str::to_owned),
            deleted: v.get("deleted").and_then(Value::as_bool).unwrap_or(false),
            fields,
            created_ms: v.pointer("/created/timestamp").and_then(Value::as_i64),
        })
    }

    fn value(&self, key: &str) -> Option<&Value> {
        self.fields.get(key).and_then(|f| f.get("value"))
    }

    fn int(&self, key: &str) -> Option<i64> {
        let v = self.value(key)?;
        v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))
    }

    fn str(&self, key: &str) -> Option<&str> {
        self.value(key).and_then(Value::as_str)
    }

    /// `ENCRYPTED_BYTES` fields such as `filenameEnc` carry base64 UTF-8.
    fn decoded(&self, key: &str) -> Option<String> {
        let raw = self.str(key)?;
        match base64::engine::general_purpose::STANDARD.decode(raw) {
            Ok(bytes) => String::from_utf8(bytes).ok(),
            Err(_) => Some(raw.to_owned()),
        }
    }

    /// A field that carries a binary property list, base64 (`locationEnc`, `keywordsEnc`).
    /// One longer than [`bplist::INPUT_MAX`] is not decoded, and the item is without it.
    fn plist(&self, key: &str) -> Option<Plist> {
        let text = self.str(key)?;
        if text.len() > bplist::INPUT_MAX.div_ceil(3) * 4 {
            return None;
        }
        let bytes = base64::engine::general_purpose::STANDARD.decode(text).ok()?;
        bplist::parse(&bytes)
    }

    fn reference(&self, key: &str) -> Option<&str> {
        self.value(key)?.get("recordName")?.as_str()
    }

    fn resource(&self, prefix: &str) -> Option<Resource> {
        let token = self.value(&format!("{prefix}Res"))?;
        Some(Resource {
            url: token.get("downloadURL")?.as_str()?.to_owned(),
            size: token.get("size").and_then(Value::as_i64).unwrap_or(0),
            file_type: self.str(&format!("{prefix}FileType")).map(str::to_owned),
        })
    }

    fn is_type(&self, t: &str) -> bool {
        self.record_type.as_deref() == Some(t)
    }

    /// Soft-deleted (Recently Deleted) or tombstoned.
    pub fn is_deleted(&self) -> bool {
        self.deleted || self.int("isDeleted") == Some(1) || self.int("isExpunged") == Some(1)
    }

    /// In the Hidden album. `changes/zone` reports these like any other
    /// asset (only the listing index leaves them out).
    pub fn is_hidden(&self) -> bool {
        self.int("isHidden") == Some(1)
    }
}

/// A signed download URL for one rendition. URLs expire; see `lookup_masters`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resource {
    pub url: String,
    pub size: i64,
    pub file_type: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Photo,
    Video,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Photo => "photo",
            Kind::Video => "video",
        }
    }

    pub fn parse(s: &str) -> Kind {
        if s == "video" { Kind::Video } else { Kind::Photo }
    }
}

/// The master-side (file) facts of an asset: name, size, renditions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasterInfo {
    pub master_id: String,
    pub filename: String,
    pub size: i64,
    pub width: i64,
    pub height: i64,
    pub kind: Kind,
    pub original: Option<Resource>,
    pub thumb: Option<Resource>,
    pub medium: Option<Resource>,
    /// The video half of a Live Photo.
    pub live: Option<Resource>,
}

impl MasterInfo {
    pub fn from_record(m: &Record) -> MasterInfo {
        let original = m.resource("resOriginal");
        let item_type = m
            .str("itemType")
            .or(original.as_ref().and_then(|r| r.file_type.as_deref()))
            .unwrap_or("");
        // A Live Photo's master carries the resVid* renditions of its video
        // half too, so only the UTI decides; a paired video means a photo.
        let live = m.resource("resOriginalVidCompl");
        let is_video = live.is_none() && is_video_uti(item_type);
        let filename = m
            .decoded("filenameEnc")
            .unwrap_or_else(|| format!("{}{}", sanitize(&m.name), extension_for(item_type)));
        MasterInfo {
            master_id: m.name.clone(),
            filename,
            size: original.as_ref().map_or(0, |r| r.size),
            width: m.int("resOriginalWidth").unwrap_or(0),
            height: m.int("resOriginalHeight").unwrap_or(0),
            kind: if is_video { Kind::Video } else { Kind::Photo },
            thumb: m.resource("resJPEGThumb"),
            medium: m.resource("resJPEGMed"),
            live,
            original,
        }
    }
}

/// `assetSubtypeV2` of a screenshot. Seen on the real service on 2026-12-05:
/// every asset of the Screenshots index (`smartAlbum` SCREENSHOT) carries 3,
/// every one of the Live index 2, and a plain photo or video 0. Panoramas,
/// slow motion and time-lapse have values too, which no library looked at
/// had, so nothing here names them: the number is kept as it came.
pub const SUBTYPE_SCREENSHOT: i64 = 3;

/// What a CPLAsset says of the item beyond its date: the fields a search
/// goes by. All verified on the real service on 2026-12-05 but `title`,
/// which pyicloud documents and no asset looked at carried.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Details {
    /// `isFavorite`.
    pub favorite: bool,
    /// `assetSubtypeV2`, as it came ([`SUBTYPE_SCREENSHOT`]).
    pub subtype: i64,
    /// `duration`: a video's length in milliseconds; 0 for a photo, a Live
    /// Photo too. The unit is not documented: over the 435 videos of a real
    /// library it gave 12.7 Mbit/s on average, what a phone records.
    pub duration_ms: i64,
    /// `captionEnc`: the title Photos on a Mac gives an item.
    pub title: Option<String>,
    /// `extendedDescEnc`: the caption written under a photo.
    pub caption: Option<String>,
    /// `keywordsEnc`: a binary property list, an array of strings.
    pub keywords: Vec<String>,
    /// `locationEnc`: latitude and longitude in degrees, from a binary
    /// property list `{lat, lon, alt, horzAcc, vertAcc, course, speed,
    /// timestamp}`. iCloud sends no name of the place.
    pub place: Option<(f64, f64)>,
}

impl Details {
    pub fn from_record(a: &Record) -> Details {
        let text = |key: &str| a.decoded(key).map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
        let keywords = match a.plist("keywordsEnc") {
            Some(Plist::Array(words)) => words
                .into_iter()
                .filter_map(|w| match w {
                    Plist::String(w) => Some(w.split_whitespace().collect::<Vec<_>>().join(" ")),
                    _ => None,
                })
                .filter(|w| !w.is_empty())
                .collect(),
            _ => Vec::new(),
        };
        let place = a.plist("locationEnc").and_then(|p| {
            let (lat, lon) = (p.get("lat")?.number()?, p.get("lon")?.number()?);
            // A place off the globe is no place, and neither is 0,0: what a device with no fix wrote.
            let real = (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) && (lat, lon) != (0.0, 0.0);
            real.then_some((lat, lon))
        });
        Details {
            favorite: a.int("isFavorite") == Some(1),
            subtype: a.int("assetSubtypeV2").unwrap_or(0),
            duration_ms: a.int("duration").unwrap_or(0).max(0),
            title: text("captionEnc"),
            caption: text("extendedDescEnc"),
            keywords,
            place,
        }
    }
}

/// One photo or video: a CPLAsset (date, deleted flag) joined to its CPLMaster.
#[derive(Debug, Clone, PartialEq)]
pub struct Asset {
    /// CPLAsset recordName; what delete and album membership refer to.
    pub id: String,
    pub change_tag: Option<String>,
    /// Unix seconds, from `assetDate` (falls back to `addedDate`).
    pub created: i64,
    pub deleted: bool,
    pub details: Details,
    pub master: MasterInfo,
}

impl Asset {
    pub fn is_live(&self) -> bool {
        self.master.live.is_some()
    }
}

/// The asset-side facts, for when a change arrives without its master.
#[derive(Debug, Clone)]
pub struct AssetPart {
    pub id: String,
    pub master_id: String,
    pub change_tag: Option<String>,
    pub created: i64,
    pub deleted: bool,
    pub details: Details,
}

impl AssetPart {
    pub fn from_record(a: &Record) -> Option<AssetPart> {
        let ms = a
            .int("assetDate")
            .or_else(|| a.int("addedDate"))
            .or(a.created_ms)
            .unwrap_or(0);
        Some(AssetPart {
            id: a.name.clone(),
            master_id: a.reference("masterRef")?.to_owned(),
            change_tag: a.change_tag.clone(),
            created: ms.div_euclid(1000),
            // Hidden assets leave All Photos and albums exactly like deleted
            // ones (downloaded files stay); unhiding brings them back.
            deleted: a.is_deleted() || a.is_hidden(),
            details: Details::from_record(a),
        })
    }

    pub fn with_master(self, master: MasterInfo) -> Asset {
        Asset {
            id: self.id,
            change_tag: self.change_tag,
            created: self.created,
            deleted: self.deleted,
            details: self.details,
            master,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Album {
    pub id: String,
    pub name: String,
    pub position: i64,
    pub is_folder: bool,
    pub deleted: bool,
}

impl Album {
    pub fn from_record(r: &Record) -> Option<Album> {
        if r.name == ROOT_FOLDER {
            return None;
        }
        Some(Album {
            id: r.name.clone(),
            name: r.decoded("albumNameEnc")?,
            position: r.int("position").unwrap_or(0),
            is_folder: r.int("albumType") == Some(ALBUM_TYPE_FOLDER),
            deleted: r.is_deleted(),
        })
    }
}

/// Membership of an asset in an album (CPLContainerRelation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relation {
    pub id: String,
    pub album_id: String,
    pub asset_id: String,
    pub deleted: bool,
}

impl Relation {
    pub fn from_record(r: &Record) -> Option<Relation> {
        Some(Relation {
            id: r.name.clone(),
            album_id: r.str("containerId")?.to_owned(),
            asset_id: r.str("itemId")?.to_owned(),
            deleted: r.is_deleted(),
        })
    }
}

/// CPLAsset records joined to CPLMaster records from one response.
#[derive(Debug, Default)]
pub struct Paired {
    pub assets: Vec<Asset>,
    /// Assets whose master was not in the response.
    pub orphans: Vec<AssetPart>,
    /// Masters no asset in the response referred to.
    pub lone_masters: Vec<MasterInfo>,
}

pub fn pair_assets(records: &[Record]) -> Paired {
    let masters: HashMap<&str, &Record> = records
        .iter()
        .filter(|r| r.is_type("CPLMaster") && !r.is_deleted())
        .map(|r| (r.name.as_str(), r))
        .collect();
    let mut out = Paired::default();
    let mut used = HashSet::new();
    for rec in records.iter().filter(|r| r.is_type("CPLAsset")) {
        let Some(part) = AssetPart::from_record(rec) else {
            continue;
        };
        match masters.get(part.master_id.as_str()) {
            Some(m) => {
                used.insert(m.name.as_str());
                out.assets.push(part.with_master(MasterInfo::from_record(m)));
            }
            None => out.orphans.push(part),
        }
    }
    out.lone_masters = records
        .iter()
        .filter(|r| r.is_type("CPLMaster") && !r.is_deleted() && !used.contains(r.name.as_str()))
        .map(MasterInfo::from_record)
        .collect();
    out
}

/// What `CheckIndexingState` answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Indexing {
    /// FINISHED, or no state at all.
    Finished,
    /// RUNNING (or a state not seen yet), with Apple's percentage when it gave one.
    Running(Option<i64>),
    /// FAILED, with Apple's `error` text, empty when it gave none.
    Failed(String),
}

const MISSING_INDEX: &str = "CKCloudDBException:No index with requested name: ";

impl Indexing {
    /// Whether the library can be listed in full: indexing finished, or it
    /// failed only for want of `CPLContainerRelation…` indexes this app does
    /// not query. Since October 2026 some accounts answer FAILED with
    /// `…No index with requested name: CPLContainerRelationNotHiddenOrDeletedByAddedDate`
    /// (the text repeated, joined with ", "), RUNNING between, and never
    /// FINISHED, while icloud.com shows the whole library; the listing of
    /// icloudpd, which goes by the same indexes as this one, matched
    /// icloud.com's count of the library on such an account
    /// (icloud_photos_downloader#1495, rclone/rclone#10429,
    /// icloud-for-omarchy#30).
    pub fn lists(&self) -> bool {
        let unused = |part: &str| {
            part.strip_prefix(MISSING_INDEX).is_some_and(|name| {
                name != LIST_ALBUM_MEMBERS
                    && name
                        .strip_prefix("CPLContainerRelation")
                        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric()))
            })
        };
        match self {
            Indexing::Finished => true,
            Indexing::Running(_) => false,
            Indexing::Failed(error) => !error.is_empty() && error.split(", ").all(unused),
        }
    }
}

/// One page of a records/query.
#[derive(Debug, Default)]
pub struct QueryPage {
    pub records: Vec<Record>,
    pub continuation: Option<String>,
    pub sync_token: Option<String>,
}

/// One page of changes/zone.
#[derive(Debug, Default)]
pub struct ZoneChanges {
    pub records: Vec<Record>,
    pub sync_token: String,
    pub more_coming: bool,
}

/// Outcome of a successful records/modify on one record.
#[derive(Debug, Clone)]
pub struct Modified {
    pub name: String,
    pub change_tag: Option<String>,
}

pub struct CloudKit<'t> {
    t: &'t dyn Transport,
    base: String,
}

impl<'t> CloudKit<'t> {
    /// Resolves `ckdatabasews` through the session's webservices map.
    pub fn connect(t: &'t dyn Transport) -> Result<Self> {
        let root = t.service_url("ckdatabasews")?;
        Ok(Self::with_root(t, &root))
    }

    fn with_root(t: &'t dyn Transport, ckdatabasews: &str) -> Self {
        Self {
            t,
            base: format!("{}{}", ckdatabasews.trim_end_matches('/'), DB_PATH),
        }
    }

    pub fn account_dsid(&self) -> Result<Option<String>> {
        self.t.account_dsid()
    }

    pub fn check_current(&self) -> Result<()> {
        self.t.check_current()
    }

    /// The session appends the client params (clientBuildNumber, dsid, ...);
    /// these two are the Photos-specific ones pyicloud adds.
    fn url(&self, op: &str) -> String {
        format!("{}/{op}?remapEnums=true&getCurrentSyncToken=true", self.base)
    }

    fn zone() -> Value {
        json!({ "zoneName": ZONE })
    }

    fn post(&self, op: &str, body: &Value) -> Result<Value> {
        let v = self.t.post_json(&self.url(op), body)?;
        server_error(&v)?;
        Ok(v)
    }

    pub fn query(&self, record_type: &str, filters: Vec<Value>, continuation: Option<&str>) -> Result<QueryPage> {
        let mut query = json!({ "recordType": record_type });
        if !filters.is_empty() {
            query["filterBy"] = Value::Array(filters);
        }
        let mut body = json!({
            "query": query,
            "zoneID": Self::zone(),
            "resultsLimit": PAGE_LIMIT,
            "desiredKeys": DESIRED_KEYS,
        });
        if let Some(c) = continuation {
            body["continuationMarker"] = json!(c);
        }
        let mut v = self.post("records/query", &body)?;
        Ok(QueryPage {
            continuation: v.get("continuationMarker").and_then(Value::as_str).map(str::to_owned),
            sync_token: v.get("syncToken").and_then(Value::as_str).map(str::to_owned),
            records: records_of(&mut v),
        })
    }

    /// Apple indexes a library before the web can list it: what it says of
    /// this one now. The record's `state`, `progress` and `error` are as
    /// pyicloud reads them, `error` as captured in rclone/rclone#10429.
    pub fn indexing(&self) -> Result<Indexing> {
        let v = self.post(
            "records/query",
            &json!({ "query": { "recordType": "CheckIndexingState" }, "zoneID": Self::zone() }),
        )?;
        let field = |name: &str| v.pointer(&format!("/records/0/fields/{name}/value"));
        Ok(match field("state").and_then(Value::as_str) {
            None | Some("FINISHED") => Indexing::Finished,
            Some("FAILED") => Indexing::Failed(field("error").and_then(Value::as_str).unwrap_or("").to_owned()),
            Some(_) => Indexing::Running(field("progress").and_then(Value::as_i64)),
        })
    }

    /// User albums, folders flattened (folders themselves are dropped).
    pub fn albums(&self) -> Result<Vec<Album>> {
        enum Work {
            Folder(Option<String>),
            Album(Album),
        }
        let mut out = Vec::new();
        let mut out_ids = HashSet::new();
        let mut visited_folders = HashSet::new();
        let mut stack = vec![Work::Folder(None)];
        while let Some(item) = stack.pop() {
            match item {
                Work::Album(album) => {
                    if out_ids.insert(album.id.clone()) {
                        out.push(album);
                    }
                }
                Work::Folder(parent) => {
                    let records = self.album_records(parent.as_deref())?;
                    let mut children = Vec::new();
                    for album in records.iter().filter_map(Album::from_record).filter(|a| !a.deleted) {
                        if album.is_folder {
                            if visited_folders.insert(album.id.clone()) {
                                children.push(Work::Folder(Some(album.id)));
                            }
                        } else {
                            children.push(Work::Album(album));
                        }
                    }
                    stack.extend(children.into_iter().rev());
                }
            }
        }
        Ok(out)
    }

    fn album_records(&self, parent: Option<&str>) -> Result<Vec<Record>> {
        let filters = parent.map(|p| vec![string_filter("parentId", p)]).unwrap_or_default();
        let mut records = Vec::new();
        let mut cont: Option<String> = None;
        let mut seen = HashSet::new();
        loop {
            let page = self.query(LIST_ALBUMS, filters.clone(), cont.as_deref())?;
            records.extend(page.records);
            match page.continuation {
                Some(c) if seen.insert(c.clone()) => cont = Some(c),
                Some(_) => return Err(Error::Other("iCloud repeated an album continuation marker".into())),
                None => break,
            }
        }
        Ok(records)
    }

    /// Page through an asset list index, calling `each` per page.
    /// Follows `continuationMarker` when Apple sends one, else advances
    /// `startRank` by the number of masters, as pyicloud does.
    pub fn list_assets(
        &self,
        list_type: &str,
        extra_filters: &[Value],
        mut each: impl FnMut(&[Record]) -> Result<()>,
    ) -> Result<()> {
        // `rank` is what the query sends; a continuation re-sends the same
        // query, so it only moves (to every master seen) once a marker ends.
        let mut rank: i64 = 0;
        let mut seen: i64 = 0;
        let mut cont: Option<String> = None;
        let mut previous_first: Option<String> = None;
        for _ in 0..100_000 {
            let mut filters = vec![int_filter("startRank", rank), string_filter("direction", "ASCENDING")];
            filters.extend_from_slice(extra_filters);
            let page = self.query(list_type, filters, cont.as_deref())?;
            let masters = page.records.iter().filter(|r| r.is_type("CPLMaster")).count() as i64;
            let first = page.records.first().map(|r| r.name.clone());
            if first.is_some() && first == previous_first {
                return Err(Error::Other("iCloud returned the same page twice".into()));
            }
            previous_first = first;
            each(&page.records)?;
            seen += masters;
            if let Some(c) = page.continuation.filter(|c| Some(c) != cont.as_ref()) {
                cont = Some(c);
                continue;
            }
            if masters == 0 {
                return Ok(());
            }
            cont = None;
            rank = seen;
        }
        Err(Error::Other("asset listing did not end".into()))
    }

    /// Asset ids (CPLAsset recordNames) in one album, plus relation ids if Apple
    /// returned the CPLContainerRelation records.
    pub fn album_members(&self, album_id: &str) -> Result<Vec<Relation>> {
        let mut out: Vec<Relation> = Vec::new();
        // asset id -> its place in `out`: one relation per asset, the
        // CPLContainerRelation (which has an id) winning over a bare CPLAsset.
        let mut at: HashMap<String, usize> = HashMap::new();
        self.list_assets(LIST_ALBUM_MEMBERS, &[string_filter("parentId", album_id)], |records| {
            for r in records {
                if r.is_type("CPLContainerRelation") {
                    if let Some(rel) = Relation::from_record(r).filter(|rel| !rel.deleted) {
                        match at.get(&rel.asset_id) {
                            Some(&i) => out[i] = rel,
                            None => {
                                at.insert(rel.asset_id.clone(), out.len());
                                out.push(rel);
                            }
                        }
                    }
                } else if r.is_type("CPLAsset") && !at.contains_key(&r.name) {
                    at.insert(r.name.clone(), out.len());
                    out.push(Relation {
                        id: String::new(),
                        album_id: album_id.to_owned(),
                        asset_id: r.name.clone(),
                        deleted: false,
                    });
                }
            }
            Ok(())
        })?;
        Ok(out)
    }

    /// The zone's current change token (zones/list).
    pub fn zone_sync_token(&self) -> Result<Option<String>> {
        let v = self.post("zones/list", &json!({}))?;
        Ok(v.get("zones").and_then(Value::as_array).and_then(|zones| {
            zones
                .iter()
                .find(|z| z.pointer("/zoneID/zoneName").and_then(Value::as_str) == Some(ZONE))
                .and_then(|z| z.get("syncToken")?.as_str().map(str::to_owned))
        }))
    }

    /// One page of changes/zone since `token`. Errors (HTTP or a zone-level
    /// `serverErrorCode` such as an expired token) are returned so the caller
    /// can fall back to a full query.
    pub fn zone_changes(&self, token: Option<&str>) -> Result<ZoneChanges> {
        let mut zone = json!({ "zoneID": Self::zone(), "desiredKeys": DESIRED_KEYS, "reverse": false });
        if let Some(t) = token {
            zone["syncToken"] = json!(t);
        }
        let mut v = self.post("changes/zone", &json!({ "zones": [zone], "resultsLimit": PAGE_LIMIT }))?;
        let z = v
            .get_mut("zones")
            .and_then(Value::as_array_mut)
            .and_then(|zs| zs.first_mut())
            .ok_or_else(|| Error::Other("changes/zone returned no zone".into()))?;
        server_error(z)?;
        Ok(ZoneChanges {
            records: records_of(z),
            sync_token: z
                .get("syncToken")
                .and_then(Value::as_str)
                .ok_or_else(|| Error::Other("changes/zone returned no syncToken".into()))?
                .to_owned(),
            more_coming: z.get("moreComing").and_then(Value::as_bool).unwrap_or(false),
        })
    }

    /// Fresh CPLMaster records (download URLs expire) by recordName.
    pub fn lookup_masters(&self, master_ids: &[&str]) -> Result<Vec<MasterInfo>> {
        let records: Vec<Value> = master_ids.iter().map(|id| json!({ "recordName": id })).collect();
        let mut v = self.post(
            "records/lookup",
            &json!({ "records": records, "zoneID": Self::zone(), "desiredKeys": DESIRED_KEYS }),
        )?;
        Ok(records_of(&mut v)
            .iter()
            .filter(|r| r.is_type("CPLMaster"))
            .map(MasterInfo::from_record)
            .collect())
    }

    /// Whether iCloud has the asset deleted: in Recently Deleted, expunged,
    /// or gone altogether (`NOT_FOUND`). A hidden asset is not deleted.
    /// UNVERIFIED AGAINST APPLE for CPLAsset records: `records/lookup` is
    /// verified for masters only, so only a clear answer counts: a record
    /// that says neither `isDeleted` nor `isHidden` is an error, as is any
    /// other shape.
    pub fn is_deleted(&self, asset_id: &str) -> Result<bool> {
        let mut v = self.post(
            "records/lookup",
            &json!({ "records": [{ "recordName": asset_id }], "zoneID": Self::zone(), "desiredKeys": DESIRED_KEYS }),
        )?;
        let first = v.get("records").and_then(Value::as_array).and_then(|a| a.first());
        if let Some(rec) = first
            && rec.get("serverErrorCode").and_then(Value::as_str) == Some("NOT_FOUND")
        {
            return Ok(true);
        }
        if let Some(rec) = first {
            server_error(rec)?;
        }
        let record = records_of(&mut v)
            .into_iter()
            .find(|r| r.name == asset_id)
            .ok_or_else(|| Error::Other(format!("records/lookup returned nothing for {asset_id}")))?;
        match (record.is_deleted(), record.int("isDeleted"), record.is_hidden()) {
            (true, ..) => Ok(true),
            (false, Some(0), _) | (false, _, true) => Ok(false),
            _ => Err(Error::Other(format!(
                "records/lookup did not say whether {asset_id} is deleted"
            ))),
        }
    }

    /// Move an asset to Recently Deleted: update the CPLAsset with isDeleted=1.
    /// The change tag must be the asset record's current one, or CloudKit
    /// answers a per-record CONFLICT. Shape from a browser capture of
    /// icloud.com (timlaing/pyicloud `photos_browser_mutations/photo_delete_*`).
    pub fn delete_asset(&self, asset_id: &str, change_tag: Option<&str>) -> Result<Modified> {
        self.set_deleted(asset_id, change_tag, true)
    }

    /// Bring an asset back from Recently Deleted: the same update with
    /// isDeleted=0, which undoes [`delete_asset`](Self::delete_asset). The
    /// change tag is the one that delete returned. UNVERIFIED AGAINST APPLE
    /// from here; jankeesvw/omarchy-icloud-photos ships this exact update as
    /// its undo.
    pub fn restore_asset(&self, asset_id: &str, change_tag: Option<&str>) -> Result<Modified> {
        self.set_deleted(asset_id, change_tag, false)
    }

    fn set_deleted(&self, asset_id: &str, change_tag: Option<&str>, deleted: bool) -> Result<Modified> {
        let body = json!({
            "atomic": true,
            "operations": [{ "operationType": "update", "record": deleted_record(asset_id, change_tag, deleted) }],
            "zoneID": Self::zone(),
        });
        let v = self.post("records/modify", &body)?;
        let rec = v
            .get("records")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .ok_or_else(|| Error::Other("records/modify returned no record".into()))?;
        modified(rec, asset_id)
    }

    /// Move many assets to Recently Deleted: [`delete_asset`](Self::delete_asset)'s
    /// update, up to [`MODIFY_BATCH`] per `records/modify`, non-atomic so one
    /// record's error (a CONFLICT) does not fail the others. Returns one
    /// result per asset, in order. A request that fails as a whole fails
    /// every asset in it; after a lapsed sign-in nothing more is sent.
    /// UNVERIFIED AGAINST APPLE: the browser capture deletes one record
    /// (`atomic: true`); batching and `atomic: false` follow CloudKit Web
    /// Services' documented records/modify. A record answered with
    /// `ATOMIC_ERROR` (the request treated as atomic anyway) failed only
    /// because another did, and may be sent again as it was.
    pub fn delete_assets(&self, assets: &[(&str, Option<&str>)]) -> Vec<Result<Modified>> {
        let mut out = Vec::with_capacity(assets.len());
        let mut signed_out = false;
        for chunk in assets.chunks(MODIFY_BATCH) {
            if signed_out {
                out.extend(chunk.iter().map(|_| Err(Error::sign_in())));
                continue;
            }
            let operations: Vec<Value> = chunk
                .iter()
                .map(|(id, tag)| json!({ "operationType": "update", "record": deleted_record(id, *tag, true) }))
                .collect();
            let body = json!({ "atomic": false, "operations": operations, "zoneID": Self::zone() });
            let v = match self.post("records/modify", &body) {
                Ok(v) => v,
                Err(e) => {
                    signed_out = e.is_sign_in();
                    // One failure against every asset of the request.
                    out.extend(chunk.iter().map(|_| {
                        Err(match &e {
                            e if e.is_sign_in() => Error::sign_in(),
                            Error::CloudKit { code, reason } => Error::CloudKit {
                                code: code.clone(),
                                reason: reason.clone(),
                            },
                            other => Error::Other(other.to_string()),
                        })
                    }));
                    continue;
                }
            };
            let records = v
                .get("records")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let by_name: HashMap<&str, &Value> = records
                .iter()
                .filter_map(|r| Some((r.get("recordName")?.as_str()?, r)))
                .collect();
            for (i, (id, _)) in chunk.iter().enumerate() {
                // By name; by position when a reply omits names.
                let rec = by_name
                    .get(id)
                    .copied()
                    .or_else(|| records.get(i).filter(|r| r.get("recordName").is_none()));
                out.push(match rec {
                    Some(rec) => modified(rec, id),
                    None => Err(Error::Other(format!("records/modify returned nothing for {id}"))),
                });
            }
        }
        out
    }

    /// Add assets to an album: one CPLContainerRelation per asset, named
    /// `<asset>-IN-<album>` like the relations Apple lists. The record shape is
    /// the one `album_members` reads back (fixtures from pyicloud). Verified
    /// live on 2026-09-30 (an upload with `--album` landed in the album); no
    /// capture of icloud.com creating one has been made. A per-record error
    /// fails the call (the request is atomic).
    pub fn add_to_album(&self, album_id: &str, asset_ids: &[&str]) -> Result<()> {
        if asset_ids.is_empty() {
            return Ok(());
        }
        for chunk in asset_ids.chunks(200) {
            let operations: Vec<Value> = chunk
                .iter()
                .map(|asset| {
                    json!({ "operationType": "create", "record": {
                        "recordName": format!("{asset}-IN-{album_id}"),
                        "recordType": "CPLContainerRelation",
                        "fields": {
                            "containerId": { "value": album_id, "type": "STRING" },
                            "itemId": { "value": asset, "type": "STRING" },
                            "isKeyAsset": { "value": 0, "type": "INT64" },
                        },
                    } })
                })
                .collect();
            let v = self.post(
                "records/modify",
                &json!({ "atomic": true, "operations": operations, "zoneID": Self::zone() }),
            )?;
            let records = v.get("records").and_then(Value::as_array);
            records.into_iter().flatten().try_for_each(server_error)?;
        }
        Ok(())
    }
}

/// A CPLAsset update to `isDeleted = 1` (Recently Deleted), or back to 0.
fn deleted_record(asset_id: &str, change_tag: Option<&str>, deleted: bool) -> Value {
    let mut record = json!({
        "recordName": asset_id,
        "recordType": "CPLAsset",
        "fields": { "isDeleted": { "value": deleted as i64 } },
    });
    if let Some(tag) = change_tag {
        record["recordChangeTag"] = json!(tag);
    }
    record
}

/// One record of a records/modify reply: its new change tag, or its error.
fn modified(rec: &Value, asset_id: &str) -> Result<Modified> {
    server_error(rec)?;
    Ok(Modified {
        name: rec
            .get("recordName")
            .and_then(Value::as_str)
            .unwrap_or(asset_id)
            .to_owned(),
        change_tag: rec.get("recordChangeTag").and_then(Value::as_str).map(str::to_owned),
    })
}

/// A `serverErrorCode` on a reply, zone or record, as `Error::CloudKit`.
fn server_error(v: &Value) -> Result<()> {
    match v.get("serverErrorCode").and_then(Value::as_str) {
        Some(code) => Err(Error::CloudKit {
            code: code.to_owned(),
            reason: v.get("reason").and_then(Value::as_str).unwrap_or("").to_owned(),
        }),
        None => Ok(()),
    }
}

/// The `records` of a reply, moved out of it.
fn records_of(v: &mut Value) -> Vec<Record> {
    match v.get_mut("records").map(Value::take) {
        Some(Value::Array(a)) => a.into_iter().filter_map(Record::from_value).collect(),
        _ => Vec::new(),
    }
}

fn string_filter(field: &str, value: &str) -> Value {
    json!({ "fieldName": field, "comparator": "EQUALS", "fieldValue": { "type": "STRING", "value": value } })
}

pub fn int_filter(field: &str, value: i64) -> Value {
    json!({ "fieldName": field, "comparator": "EQUALS", "fieldValue": { "type": "INT64", "value": value } })
}

/// Record names can contain `/` and `+` (master ids are base64-ish).
pub fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Movie UTIs (`itemType` / `resOriginalFileType`); images, HEIC and JPEG
/// included, are photos.
fn is_video_uti(uti: &str) -> bool {
    matches!(
        uti,
        "com.apple.quicktime-movie"
            | "public.mpeg-4"
            | "public.movie"
            | "public.video"
            | "public.avi"
            | "public.3gpp"
            | "public.3gpp2"
            | "com.apple.m4v-video"
            | "public.mpeg"
            | "public.mpeg-2-video"
    ) || uti.ends_with("-movie")
        || uti.ends_with("-video")
}

/// File extension for a UTI, for naming Live Photo halves and nameless files.
pub fn extension_for(uti: &str) -> &'static str {
    match uti {
        "public.jpeg" => ".JPG",
        "public.heic" => ".HEIC",
        "public.png" => ".PNG",
        "com.apple.quicktime-movie" => ".MOV",
        "public.mpeg-4" => ".MP4",
        "com.compuserve.gif" => ".GIF",
        "public.tiff" => ".TIFF",
        "com.adobe.raw-image" | "com.canon.cr2-raw-image" => ".RAW",
        _ => "",
    }
}
