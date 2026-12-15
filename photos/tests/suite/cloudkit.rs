use crate::support;

use icloud_photos::cloudkit::{CloudKit, Details, Indexing, Kind, LIST_ALL, Record, SUBTYPE_SCREENSHOT, pair_assets};
use icloud_photos::transport::Error;
use serde_json::{Value, json};
use support::{CK_ROOT, FixtureTransport, fixture, library};

fn records(name: &str) -> Vec<Record> {
    fixture(name)["records"]
        .as_array()
        .unwrap()
        .iter()
        .cloned()
        .filter_map(Record::from_value)
        .collect()
}

#[test]
fn pairs_assets_with_masters_and_decodes_fields() {
    let page = pair_assets(&records("assets_page1.json"));
    assert_eq!(page.assets.len(), 2);
    assert_eq!(page.orphans.len(), 1, "ASSET-003's master is on the next page");
    assert_eq!(page.orphans[0].master_id, "AX/m003+ccc");
    assert!(page.lone_masters.is_empty());

    let live = &page.assets[0];
    assert_eq!(live.id, "ASSET-001");
    assert_eq!(live.master.master_id, "AX/m001+aaa");
    assert_eq!(live.master.filename, "IMG_0001.HEIC", "filenameEnc is base64");
    assert_eq!(live.created, 1_757_000_000, "assetDate ms -> s");
    assert_eq!(
        (live.master.width, live.master.height, live.master.size),
        (4032, 3024, 3_456_789)
    );
    assert_eq!(live.master.kind, Kind::Photo);
    assert!(live.is_live(), "resOriginalVidComplRes marks a Live Photo");
    assert_eq!(live.change_tag.as_deref(), Some("t001"));
    assert!(live.master.thumb.as_ref().unwrap().url.contains("/thumb/"));
    assert!(live.master.medium.as_ref().unwrap().url.contains("/med/"));
    assert!(!live.deleted);

    let page2 = pair_assets(&records("assets_page2.json"));
    assert_eq!(page2.lone_masters.len(), 1);
    assert_eq!(page2.lone_masters[0].kind, Kind::Video);
    assert!(!page2.lone_masters[0].filename.is_empty());
}

#[test]
fn query_request_has_pyicloud_shape() {
    let t = FixtureTransport::new(library);
    let ck = CloudKit::connect(&t).unwrap();
    ck.query(
        LIST_ALL,
        vec![icloud_photos::cloudkit::int_filter("startRank", 0)],
        None,
    )
    .unwrap();
    let call = &t.calls()[0];
    assert_eq!(
        call.url,
        format!(
            "{CK_ROOT}/database/1/com.apple.photos.cloud/production/private/records/query?remapEnums=true&getCurrentSyncToken=true"
        )
    );
    assert_eq!(call.body["zoneID"], json!({ "zoneName": "PrimarySync" }));
    assert_eq!(call.body["query"]["recordType"], LIST_ALL);
    assert_eq!(
        call.body["query"]["filterBy"][0],
        json!({ "fieldName": "startRank", "comparator": "EQUALS", "fieldValue": { "type": "INT64", "value": 0 } })
    );
    let keys: Vec<&str> = call.body["desiredKeys"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for k in [
        "filenameEnc",
        "resOriginalRes",
        "resJPEGThumbRes",
        "resJPEGMedRes",
        "resOriginalVidComplRes",
        "masterRef",
        "assetDate",
    ] {
        assert!(keys.contains(&k), "desiredKeys lacks {k}");
    }
    assert!(call.body.get("continuationMarker").is_none());
}

#[test]
fn list_assets_pages_by_start_rank_until_empty() {
    let t = FixtureTransport::new(library);
    let ck = CloudKit::connect(&t).unwrap();
    let mut pages = 0;
    ck.list_assets(LIST_ALL, &[], |_| {
        pages += 1;
        Ok(())
    })
    .unwrap();
    assert_eq!(pages, 3);
    let ranks: Vec<i64> = t
        .calls()
        .iter()
        .filter_map(|c| c.filter("startRank").and_then(Value::as_i64))
        .collect();
    assert_eq!(ranks, vec![0, 2, 4], "rank advances by the masters on each page");
    assert!(
        t.calls()
            .iter()
            .all(|c| c.filter("direction") == Some(&json!("ASCENDING")))
    );
}

#[test]
fn list_assets_follows_continuation_marker() {
    let t = FixtureTransport::new(|call| {
        let rank = call.filter("startRank").and_then(Value::as_i64);
        Ok(
            match (call.body.get("continuationMarker").and_then(Value::as_str), rank) {
                (None, Some(0)) => {
                    let mut v = fixture("assets_page1.json");
                    v["continuationMarker"] = json!("CONT-1");
                    v
                }
                (Some("CONT-1"), _) => fixture("assets_page2.json"),
                _ => fixture("assets_empty.json"),
            },
        )
    });
    let ck = CloudKit::connect(&t).unwrap();
    let mut seen = 0;
    ck.list_assets(LIST_ALL, &[], |r| {
        seen += r.len();
        Ok(())
    })
    .unwrap();
    let calls = t.calls();
    assert_eq!(calls[1].body["continuationMarker"], "CONT-1");
    assert_eq!(
        calls[1].filter("startRank"),
        Some(&json!(0)),
        "the marker re-sends the same query"
    );
    assert_eq!(seen, 5 + 3);
    // When the marker runs out, paging resumes by rank and ends on an empty page.
    assert_eq!(calls.len(), 3);
    assert_eq!(
        calls[2].filter("startRank"),
        Some(&json!(4)),
        "rank counts every master already seen"
    );
}

#[test]
fn albums_flatten_folders_and_skip_root_and_deleted() {
    let t = FixtureTransport::new(library);
    let ck = CloudKit::connect(&t).unwrap();
    let albums = ck.albums().unwrap();
    let names: Vec<&str> = albums.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, vec!["Italy 2025", "Family"]);
    let folder_call = t.calls().into_iter().find(|c| c.filter("parentId").is_some()).unwrap();
    assert_eq!(folder_call.filter("parentId"), Some(&json!("A-TRIPS-FOLDER")));
}

#[test]
fn albums_traverse_deep_folders_and_guard_against_cycles() {
    use base64::Engine;
    fn b64(s: &str) -> String {
        base64::engine::general_purpose::STANDARD.encode(s)
    }
    fn folder(id: &str, name: &str) -> Value {
        json!({
            "recordName": id,
            "recordType": "CPLAlbum",
            "fields": {
                "albumNameEnc": { "value": b64(name) },
                "albumType": { "value": 3 }
            }
        })
    }
    fn album(id: &str, name: &str) -> Value {
        json!({
            "recordName": id,
            "recordType": "CPLAlbum",
            "fields": {
                "albumNameEnc": { "value": b64(name) },
                "albumType": { "value": 0 }
            }
        })
    }

    // 12 nested folders (past the old depth 8 cap) leading to a leaf album.
    let t = FixtureTransport::new(move |call| {
        let parent = call.filter("parentId").and_then(Value::as_str);
        let recs = match parent {
            None => vec![folder("F0", "Level 0")],
            Some("F11") => vec![album("A-DEEP", "Deep Album")],
            Some(p) => {
                let n: usize = p.strip_prefix('F').unwrap().parse().unwrap();
                vec![folder(&format!("F{}", n + 1), &format!("Level {}", n + 1))]
            }
        };
        Ok(json!({ "records": recs }))
    });
    let ck = CloudKit::connect(&t).unwrap();
    let albums = ck.albums().unwrap();
    assert_eq!(
        albums.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
        vec!["Deep Album"]
    );

    // Cyclic folders (FA -> FB -> FA and self-cycle FC -> FC) terminate without repeating queries.
    let t = FixtureTransport::new(move |call| {
        let parent = call.filter("parentId").and_then(Value::as_str);
        let recs = match parent {
            None => vec![folder("FA", "A"), folder("FC", "C")],
            Some("FA") => vec![folder("FB", "B")],
            Some("FB") => vec![folder("FA", "A"), album("A-IN-CYCLE", "Inside Cycle")],
            Some("FC") => vec![folder("FC", "C")],
            _ => vec![],
        };
        Ok(json!({ "records": recs }))
    });
    let ck = CloudKit::connect(&t).unwrap();
    let albums = ck.albums().unwrap();
    assert_eq!(
        albums.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
        vec!["Inside Cycle"]
    );
    assert_eq!(
        t.calls().len(),
        4,
        "root + FA + FB + FC queried once each, no redundant cycle queries"
    );
}

#[test]
fn album_members_use_relations_or_assets() {
    let t = FixtureTransport::new(library);
    let ck = CloudKit::connect(&t).unwrap();
    let family = ck.album_members("A-FAMILY").unwrap();
    assert_eq!(
        family.iter().map(|r| r.asset_id.as_str()).collect::<Vec<_>>(),
        vec!["ASSET-001", "ASSET-002"]
    );
    assert_eq!(family[0].id, "ASSET-001-IN-A-FAMILY");
    let italy = ck.album_members("A-ITALY").unwrap();
    assert_eq!(italy.len(), 1);
    assert_eq!(italy[0].asset_id, "ASSET-004");
    assert!(italy[0].id.is_empty());
}

#[test]
fn album_members_keep_one_entry_per_asset_preferring_the_relation() {
    let rel = |asset: &str| {
        json!({ "recordName": format!("{asset}-IN-A"), "recordType": "CPLContainerRelation",
                "fields": { "containerId": { "value": "A" }, "itemId": { "value": asset } } })
    };
    let asset = |name: &str| json!({ "recordName": name, "recordType": "CPLAsset", "fields": {} });
    let page = json!({ "records": [
        asset("X1"), rel("X1"), asset("X2"), asset("X2"), rel("X3"), asset("X3"), rel("X1"),
        { "recordName": "M", "recordType": "CPLMaster", "fields": {} },
    ] });
    let t = FixtureTransport::new(move |call| {
        Ok(if call.filter("startRank") == Some(&json!(0)) {
            page.clone()
        } else {
            json!({ "records": [] })
        })
    });
    let ck = CloudKit::connect(&t).unwrap();
    let members = ck.album_members("A").unwrap();
    let got: Vec<(&str, &str)> = members.iter().map(|r| (r.asset_id.as_str(), r.id.as_str())).collect();
    assert_eq!(got, vec![("X1", "X1-IN-A"), ("X2", ""), ("X3", "X3-IN-A")]);
}

#[test]
fn zone_changes_parse_records_tombstones_and_token() {
    let t = FixtureTransport::new(|_| Ok(fixture("zone_changes_page2.json")));
    let ck = CloudKit::connect(&t).unwrap();
    let ch = ck.zone_changes(Some("TOKEN-MID")).unwrap();
    assert_eq!(ch.sync_token, "TOKEN-NEW");
    assert!(!ch.more_coming);
    assert!(
        ch.records[0].record_type.is_none() && ch.records[0].deleted,
        "tombstone"
    );
    let body = &t.calls()[0].body;
    assert_eq!(body["zones"][0]["zoneID"]["zoneName"], "PrimarySync");
    assert_eq!(body["zones"][0]["syncToken"], "TOKEN-MID");
    assert!(t.calls()[0].url.contains("/private/changes/zone?"));
}

#[test]
fn zone_level_error_is_an_error() {
    let t = FixtureTransport::new(|_| Ok(fixture("zone_changes_expired.json")));
    let ck = CloudKit::connect(&t).unwrap();
    match ck.zone_changes(Some("OLD")) {
        Err(Error::CloudKit { code, .. }) => assert_eq!(code, "CHANGE_TOKEN_EXPIRED"),
        other => panic!("expected a CloudKit error, got {other:?}"),
    }
}

#[test]
fn zone_sync_token_picks_primary_sync() {
    let t = FixtureTransport::new(library);
    let ck = CloudKit::connect(&t).unwrap();
    assert_eq!(ck.zone_sync_token().unwrap().as_deref(), Some("TOKEN-FULL"));
}

#[test]
fn delete_matches_the_browser_capture() {
    let t = FixtureTransport::new(|_| Ok(fixture("write/delete_response.json")));
    let ck = CloudKit::connect(&t).unwrap();
    let m = ck.delete_asset("ASSET-002", Some("t002")).unwrap();
    assert_eq!(m.change_tag.as_deref(), Some("t002-after-delete"));
    let call = &t.calls()[0];
    assert_eq!(call.op, "records/modify");
    let browser = fixture("write/delete_request_browser.json");
    assert_eq!(call.body["atomic"], browser["atomic"]);
    assert_eq!(call.body["operations"], browser["operations"]);
    assert_eq!(call.body["zoneID"]["zoneName"], browser["zoneID"]["zoneName"]);
}

#[test]
fn restore_is_the_delete_update_with_is_deleted_zero() {
    let t = FixtureTransport::new(|_| Ok(fixture("write/delete_response.json")));
    let ck = CloudKit::connect(&t).unwrap();
    ck.restore_asset("ASSET-002", Some("t002-after-delete")).unwrap();
    let mut expected = fixture("write/delete_request_browser.json")["operations"].clone();
    expected[0]["record"]["fields"]["isDeleted"]["value"] = 0.into();
    expected[0]["record"]["recordChangeTag"] = "t002-after-delete".into();
    let call = &t.calls()[0];
    assert_eq!(call.op, "records/modify");
    assert_eq!(call.body["atomic"], true);
    assert_eq!(call.body["operations"], expected);
}

#[test]
fn delete_conflict_is_reported() {
    let t = FixtureTransport::new(|_| Ok(fixture("write/delete_conflict_response.json")));
    let ck = CloudKit::connect(&t).unwrap();
    match ck.delete_asset("ASSET-002", Some("stale")) {
        Err(Error::CloudKit { code, .. }) => assert_eq!(code, "CONFLICT"),
        other => panic!("expected CONFLICT, got {other:?}"),
    }
}

#[test]
fn delete_assets_batches_and_maps_each_record_by_name() {
    let t = FixtureTransport::new(|call| {
        // Answer out of order, with one per-record error.
        let ops = call.body["operations"].as_array().unwrap();
        let mut recs: Vec<Value> = ops
            .iter()
            .map(|op| {
                let name = op["record"]["recordName"].as_str().unwrap();
                if name == "B" {
                    json!({ "recordName": name, "serverErrorCode": "CONFLICT", "reason": "oplock" })
                } else {
                    json!({ "recordName": name, "recordType": "CPLAsset", "recordChangeTag": format!("{name}-new") })
                }
            })
            .collect();
        recs.reverse();
        Ok(json!({ "records": recs }))
    });
    let ck = CloudKit::connect(&t).unwrap();
    let names: Vec<String> = (0..450)
        .map(|i| if i == 1 { "B".into() } else { format!("A{i}") })
        .collect();
    let items: Vec<(&str, Option<&str>)> = names.iter().map(|n| (n.as_str(), Some("t"))).collect();
    let out = ck.delete_assets(&items);
    assert_eq!(out.len(), 450);
    assert_eq!(out[0].as_ref().unwrap().change_tag.as_deref(), Some("A0-new"));
    assert!(matches!(&out[1], Err(Error::CloudKit { code, .. }) if code == "CONFLICT"));
    assert_eq!(out[449].as_ref().unwrap().name, "A449");
    let calls = t.calls();
    let sizes: Vec<usize> = calls
        .iter()
        .map(|c| c.body["operations"].as_array().unwrap().len())
        .collect();
    assert_eq!(sizes, vec![200, 200, 50]);
    assert_eq!(calls[0].body["atomic"], false);
    assert_eq!(
        calls[0].body["operations"][0]["record"]["fields"]["isDeleted"]["value"],
        1
    );
}

#[test]
fn delete_assets_stops_sending_after_a_lapsed_sign_in() {
    let t = FixtureTransport::new(|_| Err(Error::sign_in()));
    let ck = CloudKit::connect(&t).unwrap();
    let names: Vec<String> = (0..250).map(|i| format!("A{i}")).collect();
    let items: Vec<(&str, Option<&str>)> = names.iter().map(|n| (n.as_str(), None)).collect();
    let out = ck.delete_assets(&items);
    assert!(out.iter().all(|r| matches!(r, Err(e) if e.is_sign_in())));
    assert_eq!(t.calls().len(), 1);
}

#[test]
fn sign_in_required_propagates() {
    let t = FixtureTransport::new(|_| Err(Error::sign_in()));
    let ck = CloudKit::connect(&t).unwrap();
    assert!(ck.albums().unwrap_err().is_sign_in());
}

fn master(fields: Value) -> Record {
    Record::from_value(json!({ "recordName": "AX/m", "recordType": "CPLMaster", "fields": fields })).unwrap()
}

fn res(url: &str) -> Value {
    json!({ "value": { "downloadURL": url, "size": 1 }, "type": "ASSETID" })
}

#[test]
fn kind_comes_from_the_uti_not_from_video_renditions() {
    use icloud_photos::cloudkit::MasterInfo;
    let s = |v: &str| json!({ "value": v, "type": "STRING" });
    // A Live Photo master carries resVid* for its video half: still a photo.
    let live = MasterInfo::from_record(&master(json!({
        "resOriginalRes": res("https://x/o"), "resOriginalFileType": s("public.heic"),
        "resOriginalVidComplRes": res("https://x/l"), "resOriginalVidComplFileType": s("com.apple.quicktime-movie"),
        "resVidSmallRes": res("https://x/vs"), "resVidSmallFileType": s("com.apple.quicktime-movie"),
        "resVidMedRes": res("https://x/vm"), "resVidMedFileType": s("com.apple.quicktime-movie"),
    })));
    assert_eq!(live.kind, Kind::Photo);
    assert!(live.live.is_some());
    // Even with no UTI at all, a paired video means a Live Photo.
    let bare_live = MasterInfo::from_record(&master(json!({
        "resOriginalVidComplRes": res("https://x/l"), "resVidSmallRes": res("https://x/vs"),
    })));
    assert_eq!(bare_live.kind, Kind::Photo);
    for (uti, kind) in [
        ("public.jpeg", Kind::Photo),
        ("public.heic", Kind::Photo),
        ("public.png", Kind::Photo),
        ("public.mpeg-4", Kind::Video),
        ("com.apple.quicktime-movie", Kind::Video),
    ] {
        let m = MasterInfo::from_record(&master(json!({
            "itemType": s(uti), "resOriginalRes": res("https://x/o"), "resVidSmallRes": res("https://x/vs"),
        })));
        assert_eq!(m.kind, kind, "{uti}");
    }
    // resOriginalFileType decides when itemType is missing.
    let mp4 = MasterInfo::from_record(&master(
        json!({ "resOriginalRes": res("https://x/o"), "resOriginalFileType": s("public.mpeg-4") }),
    ));
    assert_eq!(mp4.kind, Kind::Video);
}

#[test]
fn hidden_assets_count_as_removed() {
    let rec = Record::from_value(json!({
        "recordName": "A1", "recordType": "CPLAsset",
        "fields": { "masterRef": { "value": { "recordName": "M1" } }, "isHidden": { "value": 1 } },
    }))
    .unwrap();
    assert!(rec.is_hidden());
    assert!(icloud_photos::cloudkit::AssetPart::from_record(&rec).unwrap().deleted);
    assert!(icloud_photos::cloudkit::DESIRED_KEYS.contains(&"isHidden"));
}

#[test]
fn album_listing_rejects_repeated_continuation_instead_of_a_partial_list() {
    let t = FixtureTransport::new(|call| {
        if call.op == "records/query" {
            return Ok(json!({"records": [], "continuationMarker": "stuck"}));
        }
        library(call)
    });
    let ck = CloudKit::connect(&t).unwrap();
    assert!(
        ck.albums()
            .unwrap_err()
            .to_string()
            .contains("repeated an album continuation")
    );
    assert_eq!(t.ops().iter().filter(|op| op.as_str() == "records/query").count(), 2);
}

/// What a CPLAsset says of the item, in the shapes the real service sent on
/// 2026-12-05: flags as INT64, a caption as base64 UTF-8, a place and the
/// keywords as binary property lists (these written by Python's plistlib).
#[test]
fn an_asset_says_its_favourite_subtype_caption_keywords_and_place() {
    let asset = |fields: Value| {
        let mut fields = fields;
        fields["masterRef"] = json!({ "value": { "recordName": "M1" } });
        let record = Record::from_value(json!({ "recordName": "A1", "recordType": "CPLAsset", "fields": fields }));
        icloud_photos::cloudkit::AssetPart::from_record(&record.unwrap())
            .unwrap()
            .details
    };
    let enc = |value: &str| json!({ "value": value, "type": "ENCRYPTED_BYTES" });
    let said = asset(json!({
        "isFavorite": { "value": 1, "type": "INT64" },
        "assetSubtypeV2": { "value": 3, "type": "INT64" },
        "duration": { "value": 14_250, "type": "INT64" },
        "captionEnc": enc("UmVjZWlwdA=="),
        "extendedDescEnc": enc("IFRoZSBmZXJyeSB0aWNrZXRzCg=="),
        "keywordsEnc": enc("YnBsaXN0MDCkAQIDBFViZWFjaF4gIHR3byAgIHdvcmRzIFAQBwgNEyIjAAAAAAAAAQEAAAAAAAAABQAAAAAAAAAAAAAAAAAAACU="),
        "locationEnc": enc("YnBsaXN0MDDYAQIDBAUGBwgJCgsMDQ4PEFZjb3Vyc2VVc3BlZWRTYWx0U2xvbld2ZXJ0QWNjU2xhdFl0aW1lc3RhbXBXaG9yekFjYyO/8AAAAAAAACMAAAAAAAAAACNAUdAAAAAAACPAIkdSVGCqZSNAEAAAAAAAACNAQ1x0U47zTSNBx9eEAAAAACNAFAAAAAAAAAgZICYqLjY6RExVXmdweYKLAAAAAAAAAQEAAAAAAAAAEQAAAAAAAAAAAAAAAAAAAJQ="),
    }));
    assert_eq!(
        said,
        Details {
            favorite: true,
            subtype: SUBTYPE_SCREENSHOT,
            duration_ms: 14_250,
            title: Some("Receipt".into()),
            caption: Some("The ferry tickets".into()),
            // A keyword is a string with something in it, its white space single.
            keywords: vec!["beach".into(), "two words".into()],
            place: Some((38.7223, -9.1393)),
        }
    );
    // An asset that says none of it, as most do: no caption field at all, no keywords in the list, no place.
    let plain = asset(json!({
        "isFavorite": { "value": 0, "type": "INT64" },
        "assetSubtypeV2": { "value": 0, "type": "INT64" },
        "keywordsEnc": enc("YnBsaXN0MDCgCAAAAAAAAAEBAAAAAAAAAAEAAAAAAAAAAAAAAAAAAAAJ"),
    }));
    assert_eq!(plain, Details::default());
    // No fix (0,0), a place off the globe, bytes that are no list: no place, and nothing else lost.
    for location in [
        "YnBsaXN0MDDSAQIDA1NsYXRTbG9uIwAAAAAAAAAACA0RFQAAAAAAAAEBAAAAAAAAAAQAAAAAAAAAAAAAAAAAAAAe",
        "YnBsaXN0MDDSAQIDBFNsYXRTbG9uI0BewAAAAAAAI0AkAAAAAAAACA0RFR4AAAAAAAABAQAAAAAAAAAFAAAAAAAAAAAAAAAAAAAAJw==",
        "bm90IGEgbGlzdA==",
        "***",
    ] {
        let d = asset(json!({ "isFavorite": { "value": 1 }, "locationEnc": enc(location) }));
        assert_eq!((d.place, d.favorite), (None, true), "{location}");
    }
    // A list too long to read (here 96 KiB of base64) is no keywords, and nothing else lost.
    let long = format!("YnBsaXN0MDC{}", "A".repeat(96 << 10));
    let d = asset(json!({ "isFavorite": { "value": 1 }, "keywordsEnc": enc(&long) }));
    assert_eq!((d.keywords.len(), d.favorite), (0, true));
    for key in [
        "isFavorite",
        "assetSubtypeV2",
        "duration",
        "captionEnc",
        "extendedDescEnc",
        "keywordsEnc",
        "locationEnc",
    ] {
        assert!(
            icloud_photos::cloudkit::DESIRED_KEYS.contains(&key),
            "{key} is not asked for"
        );
    }
}

#[test]
fn indexing_reads_the_state_its_progress_and_apples_error() {
    let missing = "CKCloudDBException:No index with requested name: CPLContainerRelationNotHiddenOrDeletedByAddedDate";
    for (file, want) in [
        ("check_indexing_state.json", Indexing::Finished),
        ("check_indexing_state_running.json", Indexing::Running(Some(0))),
        (
            "check_indexing_state_failed.json",
            Indexing::Failed([missing; 3].join(", ")),
        ),
    ] {
        let t = FixtureTransport::new(move |_| Ok(fixture(file)));
        assert_eq!(CloudKit::connect(&t).unwrap().indexing().unwrap(), want, "{file}");
    }
    let t = FixtureTransport::new(|_| Ok(json!({ "records": [] })));
    assert_eq!(CloudKit::connect(&t).unwrap().indexing().unwrap(), Indexing::Finished);
}

#[test]
fn a_library_lists_once_indexed_or_when_indexing_failed_only_on_indexes_never_queried() {
    let missing = |name: &str| format!("CKCloudDBException:No index with requested name: {name}");
    let failed = |error: String| Indexing::Failed(error).lists();
    let wedged = missing("CPLContainerRelationNotHiddenOrDeletedByAddedDate");
    assert!(Indexing::Finished.lists());
    assert!(!Indexing::Running(Some(0)).lists());
    assert!(!Indexing::Running(None).lists());
    assert!(failed(wedged.clone()));
    assert!(failed([wedged.as_str(); 3].join(", ")));
    // The index album members are listed by, the asset listing's, a bare
    // family name, another failure beside it, and no reason at all.
    assert!(!failed(missing("CPLContainerRelationLiveByAssetDate")));
    assert!(!failed(missing(LIST_ALL)));
    assert!(!failed(missing("CPLContainerRelation")));
    assert!(!failed(format!("{wedged}, CKCloudDBException:Internal error")));
    assert!(!failed(String::new()));
}
