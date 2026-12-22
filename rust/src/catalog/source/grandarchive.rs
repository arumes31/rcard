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

//! Go: source/grandarchive.go
use super::scryfall::{F, go_struct};
use super::*;
use crate::catalog::{BoxFut, Game, ImageRecord, PrintingRecord, Provider, sync::Emit};

#[derive(Clone, Default)]
pub struct GatcgProvider {
    pub http: HttpOptions,
    pub base_url: String,
}

const EDITION: &[(&str, F)] = &[
    ("uuid", F::S),
    ("card_id", F::S),
    ("collector_number", F::S),
    ("image", F::S),
    ("rarity", F::I),
    ("set", F::Obj(&[("id", F::S), ("prefix", F::S), ("name", F::S), ("language", F::S)])),
];
const CARD: &[(&str, F)] = &[("uuid", F::S), ("name", F::S), ("slug", F::S), ("editions", F::List(EDITION))];

fn rarity(r: i64) -> String {
    match r {
        1 => "Common".into(),
        2 => "Uncommon".into(),
        3 => "Rare".into(),
        4 => "Super Rare".into(),
        5 => "Ultra Rare".into(),
        6 => "Collector Super Rare".into(),
        7 => "Collector Ultra Rare".into(),
        8 => "Collector Promo Rare".into(),
        r if r > 0 => format!("Rarity {r}"),
        _ => "Normal".into(),
    }
}

impl Provider for GatcgProvider {
    fn id(&self) -> String {
        "gatcg".into()
    }
    fn game(&self) -> Game {
        Game::GrandArchive
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(self.run(ctx, request, emit))
    }
}

impl GatcgProvider {
    async fn run(&self, ctx: &Ctx, request: FetchRequest, emit: &Emit) -> Result<FetchResult> {
        let mut base = self.base_url.trim_end_matches('/').to_string();
        if base.is_empty() {
            base = "https://api.gatcg.com".into();
        }
        let mut result = FetchResult { complete_snapshot: true, ..Default::default() };
        let mut seen = std::collections::HashSet::new();
        let mut page = 1;
        loop {
            if page > 1 {
                wait_request_delay(ctx, self.http.request_delay).await?;
            }
            let endpoint = format!("{base}/cards/search?page={page}");
            let page_req = if page == 1 { &request } else { &FetchRequest::default() };
            let (response, meta) = match get_json(ctx, &self.http, &endpoint, page_req).await {
                Ok(v) => v,
                Err(e) => {
                    if let Some(ce) = ctx.err() {
                        return Err(ce);
                    }
                    return Err(e.wrap(format!("gatcg: fetch page {page}")));
                }
            };
            if page == 1 {
                result.etag = meta.etag;
                result.last_modified = meta.last_modified;
                result.not_modified = meta.not_modified;
                if meta.not_modified {
                    return Ok(result);
                }
            }
            let r = J(&response);
            let data = r.arr("data");
            let mut new_on_page = 0usize;
            for card in &data {
                let name = card.s("name");
                if name.is_empty() {
                    continue;
                }
                let metadata = go_struct(*card, CARD);
                let editions = card.arr("editions");
                if editions.is_empty() {
                    let cid = card.s("uuid");
                    if cid.is_empty() || !seen.insert(cid.clone()) {
                        continue;
                    }
                    new_on_page += 1;
                    let record = CardRecord { source_card_id: cid, name, set_name: "Uncatalogued".into(), language: "en".into(), metadata: Some(metadata), ..Default::default() };
                    emit_record(emit, record, &mut result).await?;
                    continue;
                }
                for edition in editions {
                    let set = edition.get("set");
                    let (prefix, number) = (set.s("prefix"), edition.s("collector_number"));
                    let mut eid = edition.s("uuid");
                    if eid.is_empty() {
                        eid = format!("{}-{prefix}-{number}", card.s("uuid"));
                    }
                    if !seen.insert(eid.clone()) {
                        continue;
                    }
                    new_on_page += 1;
                    let mut set_name = set.s("name");
                    if set_name.is_empty() {
                        set_name = prefix.clone();
                    }
                    if set_name.is_empty() {
                        set_name = "Grand Archive TCG".into();
                    }
                    let mut lang = set.s("language").trim().to_lowercase();
                    if lang.is_empty() {
                        lang = "en".into();
                    }
                    let rarity = rarity(edition.i("rarity"));
                    let mut record = CardRecord {
                        source_card_id: eid.clone(),
                        name: name.clone(),
                        set_code: prefix.clone(),
                        set_name: set_name.clone(),
                        collector_number: number.clone(),
                        language: lang.clone(),
                        rarity: rarity.clone(),
                        variant: "Normal".into(),
                        metadata: Some(metadata.clone()),
                        ..Default::default()
                    };
                    let mut image = edition.s("image");
                    if !image.is_empty() {
                        if !image.starts_with("http://") && !image.starts_with("https://") {
                            image = format!("{base}/{}", image.trim_start_matches('/'));
                        }
                        record.images = vec![ImageRecord { source_image_id: format!("{eid}:front"), kind: "front".into(), url: image }];
                    }
                    record.printings = vec![PrintingRecord {
                        source_printing_id: eid,
                        set_code: prefix,
                        set_name,
                        collector_number: number,
                        rarity,
                        language: lang,
                        variant: "Normal".into(),
                        source_image_ids: image_ids(&record.images),
                        metadata: Some(go_struct(edition, EDITION)),
                        ..Default::default()
                    }];
                    emit_record(emit, record, &mut result).await?;
                }
            }
            let (has_more, total) = (r.b("has_more"), r.i("total_pages"));
            if new_on_page == 0 && has_more {
                result.complete_snapshot = false;
                break;
            }
            if !has_more || (total > 0 && page >= total) || data.is_empty() {
                if data.is_empty() && has_more {
                    result.complete_snapshot = false; // empty page while the API announces more
                }
                break;
            }
            page += 1;
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[tokio::test]
    async fn two_pages() {
        let base = serve(|r| match r.query_get("page").as_str() {
            "1" => Resp::ok(r#"{"page":1,"total_pages":2,"has_more":true,"data":[{"uuid":"ga-c1","name":"Apotheosis Rite","editions":[{"uuid":"ed-1","collector_number":"000","image":"/cards/images/2zw7a98f7b.jpg","rarity":8,"set":{"id":"muw6lmtzwg","prefix":"P24","name":"Promotional 2024","language":"EN"}}]}]}"#),
            "2" => Resp::ok(r#"{"page":2,"total_pages":2,"has_more":false,"data":[{"uuid":"ga-c2","name":"Second Card","editions":[{"uuid":"ed-2","collector_number":"001","image":"/cards/images/second.jpg","rarity":3,"set":{"prefix":"DOA","name":"Dawn of Ashes","language":"EN"}}]}]}"#),
            _ => Resp::not_found(),
        })
        .await;
        let p = GatcgProvider { http: test_http(), base_url: base.clone() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(records[0].images[0].url, format!("{base}/cards/images/2zw7a98f7b.jpg"));
        assert_eq!(records[1].rarity, "Rare");
        assert_golden("TestGATCGProvider", &p, &records, &result, &base);
    }

    #[tokio::test]
    async fn stopping_early_is_partial() {
        let base = serve(|r| {
            if r.query_get("page") == "1" {
                Resp::ok(r#"{"page":1,"total_pages":3,"has_more":true,"data":[{"uuid":"ga-c1","name":"Card","editions":[{"uuid":"ed-1","collector_number":"001","set":{"prefix":"DOA","name":"Dawn of Ashes","language":"EN"}}]}]}"#)
            } else {
                Resp::ok(r#"{"page":2,"total_pages":3,"has_more":true,"data":[]}"#)
            }
        })
        .await;
        let p = GatcgProvider { http: test_http(), base_url: base.clone() };
        let (records, result) = fetch_records(&p).await;
        assert!(!result.complete_snapshot);
        assert_golden("TestPaginatedProvidersStoppingEarlyArePartial", &p, &records, &result, &base);
    }
}
