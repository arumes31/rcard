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

//! Go: source/ygoprodeck.go
use super::scryfall::{F, go_struct};
use super::*;
use crate::catalog::{BoxFut, Game, ImageRecord, PrintingRecord, Provider, sync::Emit};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Default)]
pub struct YgoprodeckProvider {
    pub http: HttpOptions,
    pub base_url: String,
    /// The TCGplayer CSV mirror used to attach a per-printing scan.
    pub tcgcsv_base_url: String,
}

const SET: &[(&str, F)] = &[("set_name", F::S), ("set_code", F::S), ("set_rarity", F::S), ("set_rarity_code", F::S)];
const CARD: &[(&str, F)] = &[
    ("id", F::I),
    ("name", F::S),
    ("card_sets", F::List(SET)),
    ("card_images", F::List(&[("id", F::I), ("image_url", F::S)])),
];

impl Provider for YgoprodeckProvider {
    fn id(&self) -> String {
        "ygoprodeck".into()
    }
    fn game(&self) -> Game {
        Game::YuGiOh
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(self.run(ctx, request, emit))
    }
}

impl YgoprodeckProvider {
    async fn run(&self, ctx: &Ctx, request: FetchRequest, emit: &Emit) -> Result<FetchResult> {
        let mut base = self.base_url.trim_end_matches('/').to_string();
        if base.is_empty() {
            base = "https://db.ygoprodeck.com/api/v7".into();
        }
        let (versions, meta) = get_json(ctx, &self.http, &format!("{base}/checkDBVer.php"), &request).await?;
        let mut result = FetchResult { etag: meta.etag, last_modified: meta.last_modified, complete_snapshot: true, not_modified: meta.not_modified, ..Default::default() };
        if meta.not_modified {
            return Ok(result);
        }
        let versions = J(&versions).items();
        if versions.is_empty() || versions[0].s("database_version").is_empty() {
            return Err(Error::new("ygoprodeck: database version response is empty"));
        }
        result.upstream_version = format!("{}:{}", versions[0].s("database_version"), versions[0].s("last_update"));
        if request.upstream_version == result.upstream_version {
            result.not_modified = true;
            return Ok(result);
        }
        let (response, _) = get_json(ctx, &self.http, &format!("{base}/cardinfo.php"), &FetchRequest::default()).await?;
        let data = J(&response).arr("data");
        let codes: Vec<String> = data.iter().filter_map(|c| c.arr("card_sets").first().map(|s| s.s("set_code"))).collect();
        let printing_images = self.printing_images(ctx, &codes).await;
        for card in data {
            let source_id = card.i("id").to_string();
            let mut record = CardRecord {
                source_card_id: source_id.clone(),
                name: card.s("name"),
                set_name: "Uncatalogued".into(),
                language: "en".into(),
                metadata: Some(go_struct(card, CARD)),
                ..Default::default()
            };
            let mut seen_images = HashSet::new();
            for (i, image) in card.arr("card_images").into_iter().enumerate() {
                let url = image.s("image_url");
                if url.trim().is_empty() {
                    continue;
                }
                let mut image_id = image.i("id").to_string();
                if image_id == source_id && i > 0 {
                    image_id = format!("{image_id}:{i}");
                }
                let sid = format!("{source_id}:art:{image_id}");
                if !seen_images.insert(sid.clone()) {
                    continue;
                }
                record.images.push(ImageRecord { source_image_id: sid, kind: "front".into(), url });
            }
            let sets = card.arr("card_sets");
            let mut seen_printings = HashSet::new();
            for (i, set) in sets.iter().enumerate() {
                let rarity = set.s("set_rarity");
                let variant = if rarity.is_empty() { "Normal".to_string() } else { rarity.clone() };
                let mut pid = format!("{}:{rarity}", set.s("set_code"));
                if pid == ":" {
                    pid = format!("{source_id}:{i}");
                }
                if !seen_printings.insert((pid.clone(), variant.clone())) {
                    continue;
                }
                record.printings.push(PrintingRecord {
                    source_printing_id: pid,
                    set_code: set.s("set_code"),
                    set_name: set.s("set_name"),
                    collector_number: set.s("set_code"),
                    rarity,
                    language: "en".into(),
                    variant,
                    metadata: Some(go_struct(*set, SET)),
                    ..Default::default()
                });
            }
            if let Some(first) = sets.first() {
                record.set_code = first.s("set_code");
                record.set_name = first.s("set_name");
                record.collector_number = first.s("set_code");
                record.rarity = first.s("set_rarity");
            }
            if let Some(url) = printing_images.get(&record.collector_number.trim().to_uppercase()).filter(|u| !u.is_empty()) {
                // The printing scan is primary; the generic artwork stays second.
                record.images.insert(0, ImageRecord { source_image_id: format!("{source_id}:printing"), kind: "front".into(), url: url.clone() });
            }
            emit_record(emit, record, &mut result).await?;
        }
        Ok(result)
    }

    /// Best effort: printed set code ("LOB-005") -> TCGplayer scan of that printing.
    async fn printing_images(&self, ctx: &Ctx, codes: &[String]) -> HashMap<String, String> {
        let mut images = HashMap::new();
        if codes.is_empty() {
            return images;
        }
        let mut base = self.tcgcsv_base_url.trim_end_matches('/').to_string();
        if base.is_empty() {
            base = "https://tcgcsv.com/tcgplayer".into();
        }
        let Ok((groups, _)) = get_json(ctx, &self.http, &format!("{base}/2/groups"), &FetchRequest::default()).await else { return images };
        let by_prefix: HashMap<String, i64> = J(&groups)
            .arr("results")
            .into_iter()
            .filter_map(|g| {
                let abbr = g.s("abbreviation").trim().to_uppercase();
                if abbr.is_empty() { None } else { Some((abbr, g.i("groupId"))) }
            })
            .collect();
        let mut group_ids: Vec<i64> = Vec::new();
        for code in codes {
            let prefix = match code.find('-') {
                Some(i) if i > 0 => &code[..i],
                _ => code,
            };
            if let Some(id) = by_prefix.get(&prefix.to_uppercase())
                && !group_ids.contains(id)
            {
                group_ids.push(*id);
            }
        }
        for (i, group_id) in group_ids.into_iter().enumerate() {
            if ctx.check().is_err() {
                break;
            }
            if i > 0 && wait_request_delay(ctx, self.http.request_delay).await.is_err() {
                break;
            }
            let Ok((products, _)) = get_json(ctx, &self.http, &format!("{base}/2/{group_id}/products"), &FetchRequest::default()).await else { continue };
            for product in J(&products).arr("results") {
                let url = product.s("imageUrl");
                if url.is_empty() {
                    continue;
                }
                for ext in product.arr("extendedData") {
                    if ext.s("name").eq_ignore_ascii_case("Number") {
                        images.insert(ext.s("value").trim().to_uppercase(), url.replacen("_200w.jpg", "_in_1000x1000.jpg", 1));
                    }
                }
            }
        }
        images
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[tokio::test]
    async fn keeps_art_and_printings_unlinked() {
        let base = serve(|r| match r.path.as_str() {
            "/checkDBVer.php" => Resp::ok(r#"[{"database_version":"1.2","last_update":"2026-01-02"}]"#),
            "/cardinfo.php" => Resp::ok(r#"{"data":[{"id":42,"name":"Dragon","card_sets":[{"set_name":"Tin","set_code":"TIN-001","set_rarity":"Rare"}],"card_images":[{"id":42,"image_url":"https://images.example/42.jpg"},{"id":43,"image_url":"https://images.example/43.jpg"}]}]}"#),
            _ => Resp::not_found(),
        })
        .await;
        // The Go test left TCGCSVBaseURL at its default; point it at the fixture server (404s).
        let p = YgoprodeckProvider { http: test_http(), base_url: base.clone(), tcgcsv_base_url: format!("{base}/none") };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(result.upstream_version, "1.2:2026-01-02");
        assert_eq!((records[0].images.len(), records[0].printings.len()), (2, 1));
        assert!(records[0].printings[0].source_image_ids.is_empty());
        assert_golden("TestYGOPRODeckProviderKeepsArtAndPrintingsUnlinked", &p, &records, &result, &base);
    }

    #[tokio::test]
    async fn attaches_printing_scan() {
        let base = serve(|r| match r.path.as_str() {
            "/ygopro/checkDBVer.php" => Resp::ok(r#"[{"database_version":"1","last_update":"2026-01-01"}]"#),
            "/ygopro/cardinfo.php" => Resp::ok(r#"{"data":[{"id":123,"name":"Aqua Madoor","card_sets":[{"set_name":"Legend of Blue Eyes","set_code":"LOB-027","set_rarity":"Rare"}],"card_images":[{"id":123,"image_url":"https://cdn.example/ygopro.jpg"}]}]}"#),
            "/tcg/2/groups" => Resp::ok(r#"{"results":[{"groupId":330,"abbreviation":"LOB"}]}"#),
            "/tcg/2/330/products" => Resp::ok(r#"{"results":[{"imageUrl":"https://cdn.example/scan_200w.jpg","extendedData":[{"name":"Number","value":"LOB-027"}]}]}"#),
            _ => Resp::not_found(),
        })
        .await;
        let p = YgoprodeckProvider { http: HttpOptions::default(), base_url: format!("{base}/ygopro"), tcgcsv_base_url: format!("{base}/tcg") };
        let (result, records) = fetch_with(&p, FetchRequest::default()).await;
        result.unwrap();
        assert_eq!(records.len(), 1);
        assert!(records[0].images.len() >= 2);
        assert_eq!(records[0].images[0].url, "https://cdn.example/scan_in_1000x1000.jpg");
    }
}
