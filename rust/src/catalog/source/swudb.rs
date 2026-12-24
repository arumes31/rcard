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

//! Go: source/swudb.go
use super::scryfall::{F, go_struct};
use super::*;
use crate::catalog::{BoxFut, Game, ImageRecord, PrintingRecord, Provider, Time, sync::Emit};

#[derive(Clone, Default)]
pub struct SwudbProvider {
    pub http: HttpOptions,
    pub base_url: String,
}

const CARD: &[(&str, F)] = &[
    ("Set", F::S),
    ("Number", F::S),
    ("Name", F::S),
    ("Type", F::S),
    ("Rarity", F::S),
    ("FrontArt", F::S),
    ("VariantType", F::S),
    ("cid", F::S),
    ("MarketPrice", F::S),
    ("LowPrice", F::S),
];

/// Go: parseSWUDate (ISO dates, then US m/d/yy and m/d/yyyy).
fn parse_swu_date(value: &str) -> Option<Time> {
    if value.is_empty() {
        return None;
    }
    if let Some(t) = parse_date(value) {
        return Some(t);
    }
    let parts: Vec<&str> = value.split('/').collect();
    if parts.len() != 3 || parts[..2].iter().any(|p| p.is_empty() || p.len() > 2) || !(parts[2].len() == 2 || parts[2].len() == 4) {
        return None;
    }
    let (m, d): (u32, u32) = (parts[0].parse().ok()?, parts[1].parse().ok()?);
    let mut y: i32 = parts[2].parse().ok()?;
    if parts[2].len() == 2 {
        // Go's two-digit year: 69-99 -> 19xx, 00-68 -> 20xx.
        y += if y >= 69 { 1900 } else { 2000 };
    }
    Some(chrono::NaiveDate::from_ymd_opt(y, m, d)?.and_hms_opt(0, 0, 0)?.and_utc().fixed_offset())
}

impl Provider for SwudbProvider {
    fn id(&self) -> String {
        "swudb".into()
    }
    fn game(&self) -> Game {
        Game::StarWarsUnlimited
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(self.run(ctx, request, emit))
    }
}

impl SwudbProvider {
    async fn run(&self, ctx: &Ctx, request: FetchRequest, emit: &Emit) -> Result<FetchResult> {
        let mut base = self.base_url.trim_end_matches('/').to_string();
        if base.is_empty() {
            base = "https://api.swu-db.com".into();
        }
        let (sets, meta) = get_json(ctx, &self.http, &format!("{base}/sets"), &request).await?;
        let mut result = FetchResult { etag: meta.etag, last_modified: meta.last_modified, complete_snapshot: true, not_modified: meta.not_modified, ..Default::default() };
        if meta.not_modified {
            return Ok(result);
        }
        for (index, set) in J(&sets).items().into_iter().enumerate() {
            if index > 0 {
                wait_request_delay(ctx, self.http.request_delay).await?;
            }
            let set_id = set.s("setId");
            let full_name = set.s("fullName");
            let endpoint = format!("{base}/cards/{}", path_escape(&set_id));
            let response = match get_json(ctx, &self.http, &endpoint, &FetchRequest::default()).await {
                Ok((v, _)) => v,
                Err(e) => {
                    if let Some(ce) = ctx.err() {
                        return Err(ce);
                    }
                    crate::log::warn("Catalog: skipping swudb set due to fetch error", &[("set", &set_id), ("endpoint", &endpoint), ("error", &e.msg)]);
                    result.complete_snapshot = false;
                    continue;
                }
            };
            for card in J(&response).arr("data") {
                let (name, number, card_set) = (card.s("Name"), card.s("Number"), card.s("Set"));
                if name.is_empty() || number.is_empty() {
                    continue;
                }
                let set_name = if full_name.trim().is_empty() { if card_set.is_empty() { set_id.clone() } else { card_set.clone() } } else { full_name.clone() };
                let cid = card.s("cid");
                let source_card_id = if cid.is_empty() { format!("{card_set}-{number}") } else { cid };
                let front = card.s("FrontArt");
                let metadata = go_struct(card, CARD);
                let mut record = CardRecord {
                    source_card_id: source_card_id.clone(),
                    name,
                    set_code: card_set.clone(),
                    set_name: set_name.clone(),
                    collector_number: number.clone(),
                    rarity: card.s("Rarity"),
                    language: "en".into(),
                    released_at: parse_swu_date(&set.s("releaseDate")),
                    metadata: Some(metadata.clone()),
                    ..Default::default()
                };
                if !front.is_empty() {
                    record.images = vec![ImageRecord { source_image_id: format!("{source_card_id}:front"), kind: "front".into(), url: front }];
                }
                let mut variant = card.s("VariantType");
                if variant.is_empty() {
                    variant = "Normal".into();
                }
                record.printings = vec![PrintingRecord {
                    source_printing_id: source_card_id,
                    set_code: card_set,
                    set_name,
                    collector_number: number,
                    rarity: record.rarity.clone(),
                    language: "en".into(),
                    variant,
                    released_at: record.released_at,
                    source_image_ids: image_ids(&record.images),
                    metadata: Some(metadata),
                }];
                emit_record(emit, record, &mut result).await?;
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[tokio::test]
    async fn basic() {
        let base = serve(|r| match r.path.as_str() {
            "/sets" => Resp::ok(r#"[{"setId":"SOR","fullName":"Spark of Rebellion","releaseDate":"2024-03-08","numberCards":252}]"#),
            "/cards/SOR" => Resp::ok(r#"{"data":[{"Set":"SOR","Number":"059","Name":"2-1B Surgical Droid","Type":"Unit","Rarity":"Common","FrontArt":"https://images.example/059.png","VariantType":"Normal","cid":"5449704164"}]}"#),
            _ => Resp::not_found(),
        })
        .await;
        let p = SwudbProvider { http: test_http(), base_url: base.clone() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(records[0].images[0].url, "https://images.example/059.png");
        assert_golden("TestSWUDBProvider", &p, &records, &result, &base);
    }

    #[test]
    fn us_dates() {
        assert_eq!(parse_swu_date("3/8/24").unwrap().to_rfc3339(), "2024-03-08T00:00:00+00:00");
        assert_eq!(parse_swu_date("03/08/2024").unwrap().to_rfc3339(), "2024-03-08T00:00:00+00:00");
        assert!(parse_swu_date("x").is_none());
    }
}
