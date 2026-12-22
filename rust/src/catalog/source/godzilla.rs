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

//! Go: source/godzilla.go
use super::*;
use crate::catalog::{BoxFut, Game, ImageRecord, PrintingRecord, Provider, sync::Emit};
use serde_json::json;
use std::collections::HashSet;

#[derive(Clone, Default)]
pub struct GodzillaProvider {
    pub http: HttpOptions,
    pub base_url: String,
    pub image_base_url: String,
}

const PER_PAGE: i64 = 100;

/// rawMetadata(godzillaCard): the Go struct fields re-marshalled.
fn card_metadata(card: J) -> serde_json::Value {
    json!({
        "id": card.i("id"), "picture": card.s("picture"), "card_number": card.s("card_number"),
        "card_name": card.s("card_name"), "card_kind": card.s("card_kind"), "rare": card.s("rare"),
        "expansion": card.s("expansion"), "expansion_name": card.s("expansion_name"), "color": card.s("color"),
        "text": card.s("text"), "step_icon": card.get("step_icon").value(),
    })
}

impl Provider for GodzillaProvider {
    fn id(&self) -> String {
        "godzilla".into()
    }
    fn game(&self) -> Game {
        Game::Godzilla
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let mut base = self.base_url.trim_end_matches('/').to_string();
            if base.is_empty() {
                base = "https://en.godzilla-cardgame.com".into();
            }
            let mut image_base = self.image_base_url.trim_end_matches('/').to_string();
            if image_base.is_empty() {
                image_base = format!("{base}/wordpress/wp-content/images/cardlist");
            }
            let mut result = FetchResult { complete_snapshot: true, ..Default::default() };
            let mut seen = HashSet::new();
            let mut page = 1;
            loop {
                if page > 1 {
                    wait_request_delay(ctx, self.http.request_delay).await?;
                }
                let endpoint = format!("{base}/manage/card-list-user/list?page={page}&per_page={PER_PAGE}");
                let page_req = if page == 1 { &request } else { &FetchRequest::default() };
                let (resp, meta) = match get_json(ctx, &self.http, &endpoint, page_req).await {
                    Ok(v) => v,
                    Err(e) => {
                        if let Some(ce) = ctx.err() {
                            return Err(ce);
                        }
                        return Err(e.wrap(format!("godzilla page {page}")));
                    }
                };
                if page == 1 {
                    result.etag = meta.etag;
                    result.last_modified = meta.last_modified;
                    result.not_modified = meta.not_modified;
                    if meta.not_modified {
                        return Ok(result);
                    }
                } else if meta.not_modified {
                    result.complete_snapshot = false;
                    break;
                }
                let resp = J(&resp);
                let total = resp.i("total");
                let items = resp.arr("items");
                if items.is_empty() {
                    if (page - 1) * PER_PAGE < total {
                        result.complete_snapshot = false; // ran out of cards before the announced total
                    }
                    break;
                }
                for card in &items {
                    let num = card.s("card_number").trim().to_string();
                    if num.is_empty() || !seen.insert(num.clone()) {
                        continue;
                    }
                    let or = |v: String, d: &str| if v.is_empty() { d.to_string() } else { v };
                    let name = or(card.s("card_name").trim().to_string(), &num);
                    let set_code = or(card.s("expansion").trim().to_string(), "Godzilla");
                    let set_name = or(card.s("expansion_name").trim().to_string(), &set_code);
                    let rarity = or(card.s("rare").trim().to_string(), "Normal");
                    let metadata = card_metadata(*card);
                    let mut record = CardRecord {
                        source_card_id: num.clone(),
                        name,
                        set_code: set_code.clone(),
                        set_name: set_name.clone(),
                        collector_number: num.clone(),
                        language: "en".into(),
                        rarity: rarity.clone(),
                        metadata: Some(metadata.clone()),
                        ..Default::default()
                    };
                    let picture = card.s("picture");
                    if !picture.is_empty() {
                        record.images = vec![ImageRecord {
                            source_image_id: format!("{num}:front"),
                            kind: "front".into(),
                            url: format!("{image_base}/{}", picture.strip_prefix('/').unwrap_or(&picture)),
                        }];
                    }
                    record.printings = vec![PrintingRecord {
                        source_printing_id: num.clone(),
                        set_code,
                        set_name,
                        collector_number: num,
                        language: "en".into(),
                        rarity,
                        source_image_ids: image_ids(&record.images),
                        metadata: Some(metadata),
                        ..Default::default()
                    }];
                    emit_record(emit, record, &mut result).await?;
                }
                if page * PER_PAGE >= total || (items.len() as i64) < PER_PAGE {
                    if page * PER_PAGE < total {
                        result.complete_snapshot = false; // short page before the announced total
                    }
                    break;
                }
                page += 1;
            }
            Ok(result)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[tokio::test]
    async fn godzilla_provider() {
        let base = serve(|r| {
            if r.path != "/manage/card-list-user/list" {
                return Resp::not_found();
            }
            Resp::ok(
                r#"{
			"page": 1,
			"per_page": 100,
			"total": 1,
			"items": [
				{
					"id": 877,
					"picture": "SCS01/ESC01-002_ol.png",
					"card_number": "ESC01-002",
					"card_name": "Godzilla(1995)",
					"card_kind": "Monster",
					"rare": "SR",
					"expansion": "SCS01",
					"expansion_name": "Sleeve & Card Set Ink-Brushed Monster Rampage",
					"color": "Blue",
					"text": "Play up to 1 rank 3 or lower battle card"
				}
			]
		}"#,
            )
        })
        .await;
        let p = GodzillaProvider { http: test_http(), base_url: base.clone(), image_base_url: "https://en.godzilla-cardgame.com/wordpress/wp-content/images/cardlist".into() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(records[0].images[0].url, "https://en.godzilla-cardgame.com/wordpress/wp-content/images/cardlist/SCS01/ESC01-002_ol.png");
        assert_golden("TestGodzillaProvider", &p, &records, &result, &base);
    }

    #[tokio::test]
    async fn stopping_early_is_partial() {
        let base = serve(|_| Resp::ok(r#"{"page":1,"per_page":100,"total":250,"items":[{"card_number":"ESC01-002","card_name":"Godzilla"}]}"#)).await;
        let p = GodzillaProvider { http: test_http(), base_url: base, ..Default::default() };
        let (_, result) = fetch_records(&p).await;
        assert!(!result.complete_snapshot);
    }

    #[tokio::test]
    async fn page_two_not_modified_marks_partial() {
        let page1_items: Vec<String> = (1..=PER_PAGE).map(|i| format!(r#"{{"card_number":"ESC01-{i:03}","card_name":"Godzilla {i}"}}"#)).collect();
        let page1 = format!(r#"{{"page":1,"per_page":{PER_PAGE},"total":{},"items":[{}]}}"#, PER_PAGE + 1, page1_items.join(","));
        let base = serve(move |r| {
            if r.query.contains("page=2") {
                return Resp::status(304, "");
            }
            Resp::ok(page1.clone())
        })
        .await;
        let p = GodzillaProvider { http: test_http(), base_url: base, ..Default::default() };
        let (_, result) = fetch_records(&p).await;
        assert!(!result.complete_snapshot);
        assert!(!result.not_modified);
    }
}
