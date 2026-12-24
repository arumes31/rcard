// Copyright (c) 2026 arumes31
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

//! Ports of internal/catalog id_test.go, types_test.go and image retry tests, plus Go goldens.
use super::*;
use std::time::Duration;

fn golden(name: &str) -> serde_json::Value {
    let path = format!("{}/testdata/catalog/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn canonical_id_table() {
    for (kind, parts, want_err) in [
        ("card", vec!["tcgdex", "base1-4", "en"], false),
        ("card_image", vec!["source", "one"], false),
        ("", vec!["source"], true),
        ("Card", vec!["source"], true),
        ("card", vec![], true),
        ("card", vec!["source", " "], true),
    ] {
        let got = canonical_id(kind, &parts);
        if want_err {
            assert!(got.is_err(), "{kind} {parts:?}");
            continue;
        }
        let got = got.unwrap();
        assert!(got.starts_with(&format!("{kind}_")));
        assert_eq!(got.len(), kind.len() + 1 + 64);
    }
}

#[test]
fn canonical_id_deterministic_namespaced_and_bounded() {
    let first = card_id("tcgdex", "base1-4", "en").unwrap();
    assert_eq!(first, card_id("tcgdex", "base1-4", "en").unwrap());
    assert_ne!(first, card_id("other", "base1-4", "en").unwrap());
    assert_ne!(first, card_id("tcgdex", "base1-4", "de").unwrap());
    assert_ne!(canonical_id("card", &["ab", "c"]).unwrap(), canonical_id("card", &["a", "bc"]).unwrap());
}

/// Values computed by the Go functions (rust/testdata/catalog/ids.json).
#[test]
fn ids_match_go_goldens() {
    let want = golden("ids.json");
    for (key, value) in want.as_object().unwrap() {
        let parts: Vec<&str> = key.split('|').collect();
        let got = match parts[0] {
            "card" => card_id(parts[1], parts[2], parts[3]),
            "printing" => printing_id(parts[1], parts[2], parts[3], parts[4]),
            "canon" => {
                let p: Vec<&str> = if parts[2].is_empty() { vec![] } else { parts[2].split(',').collect() };
                canonical_id(parts[1], &p)
            }
            _ => unreachable!(),
        };
        let got = match got {
            Ok(v) => v,
            Err(e) => format!("ERR:{e}"),
        };
        assert_eq!(&got, value.as_str().unwrap(), "{key}");
    }
}

fn valid_record() -> CardRecord {
    CardRecord {
        source_card_id: "123".into(),
        name: "Card".into(),
        set_name: "Set".into(),
        language: "en".into(),
        images: vec![ImageRecord { source_image_id: "front".into(), url: "https://example.com/front.jpg".into(), ..Default::default() }],
        printings: vec![PrintingRecord { source_printing_id: "SET-001".into(), set_name: "Set".into(), source_image_ids: vec!["front".into()], ..Default::default() }],
        metadata: Some(serde_json::json!({"key": "value"})),
        ..Default::default()
    }
}

#[test]
fn card_record_validate() {
    assert!(valid_record().validate().is_ok());
    let mut r = valid_record();
    r.source_card_id.clear();
    assert_eq!(r.validate().unwrap_err().msg, "catalog: source card id is required");
    let mut r = valid_record();
    r.images.push(r.images[0].clone());
    assert_eq!(r.validate().unwrap_err().msg, "catalog: duplicate source image id \"front\"");
    let mut r = valid_record();
    r.printings[0].source_image_ids = vec!["missing".into()];
    assert_eq!(r.validate().unwrap_err().msg, "catalog: validating card \"123\": printing references unknown source image id \"missing\"");
    let mut r = valid_record();
    r.printings.push(r.printings[0].clone());
    assert_eq!(r.validate().unwrap_err().msg, "catalog: duplicate source printing id \"SET-001\"");
}

#[test]
fn game_valid() {
    for g in ALL_GAMES {
        assert_eq!(Game::parse(g.as_str()), Some(g));
    }
    assert_eq!(Game::parse("unknown"), None);
}

#[test]
fn retry_delay_matches_go() {
    let want = golden("retry.json");
    for (i, a) in [0, 1, 2, 3, 5, 10, 20].into_iter().enumerate() {
        let key = ((b'a' + a as u8) as char).to_string();
        let got = retry_delay(a, Duration::from_secs(30), Duration::from_secs(6 * 3600));
        assert_eq!(got.as_nanos() as i64, want[&key].as_i64().unwrap(), "attempt {a} ({i})");
    }
    assert_eq!(retry_delay(1, Duration::ZERO, Duration::from_secs(1)), Duration::ZERO);
    assert_eq!(retry_delay(1, Duration::from_secs(2), Duration::from_secs(1)), Duration::from_secs(1));
}

#[test]
fn image_progress() {
    let p = ImageProgress { total: 10, ready: 4, failed: 2, unavailable: 1, ..Default::default() };
    assert_eq!(p.remaining(), 3);
    assert_eq!(p.ready_percent(), 40.0);
    assert_eq!(ImageProgress::default().ready_percent(), 0.0);
}

#[test]
fn completion_json_matches_go_field_order() {
    let c = Completion { fetch: FetchResult { upstream_version: "a<b".into(), complete_snapshot: true, count: 2, ..Default::default() }, changes: ChangeCounts { cards_inserted: 1, ..Default::default() } };
    assert_eq!(
        c.to_go_json(),
        r#"{"Fetch":{"Cursor":"","ETag":"","LastModified":"","UpstreamVersion":"a\u003cb","CompleteSnapshot":true,"NotModified":false,"Count":2},"Changes":{"CardsInserted":1,"CardsUpdated":0,"PrintingsInserted":0,"PrintingsUpdated":0,"ImagesInserted":0,"ImagesUpdated":0,"CardsDeactivated":0,"PrintingsDeactivated":0}}"#
    );
}

#[test]
fn image_errors_classify() {
    let e = image_error(ImageFailureKind::Unavailable, Error::new("x"));
    assert_eq!(classify_image_error(&e), ImageFailureKind::Unavailable);
    assert_eq!(classify_image_error(&Error::new("y")), ImageFailureKind::Retryable);
}
