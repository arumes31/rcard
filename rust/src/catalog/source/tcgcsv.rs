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

//! Go: source/tcgcsv.go
use super::*;
use crate::catalog::{BoxFut, Game, ImageRecord, PrintingRecord, Provider, SyncMode, sync::Emit};
use serde_json::{Map, Value};

/// A Go struct field for `pick`: how json.Marshal renders it after json.Unmarshal.
pub(crate) enum F {
    /// string: "" when missing
    S,
    /// int: 0 when missing
    I,
    /// any / map / slice: the decoded value, null when missing
    A,
    /// nested struct
    O(&'static [(&'static str, F)]),
    /// slice of nested structs: null when missing
    L(&'static [(&'static str, F)]),
}

/// Re-marshals decoded JSON through a Go struct shape (Go: rawMetadata(struct)).
pub(crate) fn pick(v: J, fields: &[(&str, F)]) -> Value {
    let mut m = Map::new();
    for (key, kind) in fields {
        let f = v.get(key);
        let out = match kind {
            F::S => Value::String(f.str()),
            F::I => Value::from(f.int()),
            F::A => f.value(),
            F::O(sub) => pick(f, sub),
            F::L(sub) if f.0.is_array() => Value::Array(f.items().into_iter().map(|x| pick(x, sub)).collect()),
            F::L(_) => Value::Null,
        };
        m.insert((*key).to_string(), out);
    }
    Value::Object(m)
}

/// Go: TCGCSVProvider, a generic TCGplayer-category provider.
#[derive(Clone)]
pub struct TcgcsvProvider {
    pub http: HttpOptions,
    pub base_url: String,
    pub image_base_url: String,
    pub category_id: i64,
    pub provider_id: String,
    pub game_type: Game,
    pub default_set: String,
    pub max_groups: i64,
}

impl TcgcsvProvider {
    pub fn new(http: HttpOptions, category_id: i64, provider_id: &str, game_type: Game, default_set: &str) -> TcgcsvProvider {
        TcgcsvProvider { http, base_url: String::new(), image_base_url: String::new(), category_id, provider_id: provider_id.into(), game_type, default_set: default_set.into(), max_groups: 0 }
    }
}

pub fn new_cookie_run_provider(o: HttpOptions) -> TcgcsvProvider {
    TcgcsvProvider::new(o, 90, "cookierun_braverse", Game::CookieRun, "CookieRun")
}
pub fn new_force_of_will_provider(o: HttpOptions) -> TcgcsvProvider {
    TcgcsvProvider::new(o, 17, "force_of_will", Game::ForceOfWill, "ForceOfWill")
}
pub fn new_wixoss_provider(o: HttpOptions) -> TcgcsvProvider {
    TcgcsvProvider::new(o, 67, "wixoss", Game::WIXOSS, "WIXOSS")
}

pub fn tcgcsv_variant(game: Game, name: &str, number: &str) -> String {
    let n = name.trim().to_lowercase();
    let num = number.trim().to_lowercase();
    match game {
        Game::WIXOSS if n.contains("parallel") || num.contains("p[") => "Parallel Foil",
        Game::WIXOSS if n.contains("foil") => "Foil",
        Game::Riftbound if n.contains("alternate art") || num.ends_with('a') => "Alternate Art",
        Game::Riftbound if n.contains("foil") => "Foil",
        _ => "",
    }
    .into()
}

pub fn tcgcsv_image_url(game: Game, url: &str) -> String {
    if game == Game::WIXOSS { url.replacen("_200w.jpg", "_in_1000x1000.jpg", 1) } else { url.into() }
}

const PRODUCT: &[(&str, F)] = &[
    ("productId", F::I),
    ("name", F::S),
    ("cleanName", F::S),
    ("imageUrl", F::S),
    ("groupId", F::I),
    ("extendedData", F::A),
];

impl Provider for TcgcsvProvider {
    fn id(&self) -> String {
        self.provider_id.clone()
    }
    fn game(&self) -> Game {
        self.game_type
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let mut base = self.base_url.trim_end_matches('/').to_string();
            if base.is_empty() {
                base = "https://tcgcsv.com/tcgplayer".into();
            }
            let mut result = FetchResult { complete_snapshot: true, ..Default::default() };
            let (groups, meta) = get_json(ctx, &self.http, &format!("{base}/{}/groups", self.category_id), &request).await.map_err(|e| e.wrap("tcgcsv groups"))?;
            result.etag = meta.etag;
            result.last_modified = meta.last_modified;
            result.not_modified = meta.not_modified;
            if meta.not_modified {
                return Ok(result);
            }
            let mut groups = J(&groups).arr("results");
            if groups.is_empty() {
                return Ok(result);
            }
            let mut max = self.max_groups;
            if max <= 0 && request.mode == Some(SyncMode::Incremental) {
                max = 3;
            }
            if max > 0 && groups.len() as i64 > max {
                groups.truncate(max as usize);
                result.complete_snapshot = false;
            }
            let mut seen = std::collections::HashSet::new();
            for group in groups {
                ctx.check()?;
                wait_request_delay(ctx, self.http.request_delay).await?;
                let gid = group.i("groupId");
                let (products, _) = get_json(ctx, &self.http, &format!("{base}/{}/{gid}/products", self.category_id), &FetchRequest::default())
                    .await
                    .map_err(|e| e.wrap(format!("tcgcsv products group {gid}")))?;
                for prod in J(&products).arr("results") {
                    let sid = prod.i("productId").to_string();
                    if sid == "0" || !seen.insert(sid.clone()) {
                        continue;
                    }
                    let mut name = prod.s("cleanName").trim().to_string();
                    if name.is_empty() {
                        name = prod.s("name").trim().to_string();
                    }
                    if name.is_empty() {
                        name = sid.clone();
                    }
                    let (mut rarity, mut num) = (String::new(), String::new());
                    for ext in prod.arr("extendedData") {
                        match ext.s("name").to_lowercase().as_str() {
                            "rarity" => rarity = ext.s("value").trim().into(),
                            "number" => num = ext.s("value").trim().into(),
                            _ => {}
                        }
                    }
                    if rarity.is_empty() {
                        rarity = "Normal".into();
                    }
                    if num.is_empty() {
                        num = sid.clone();
                    }
                    let mut set_code = group.s("abbreviation").trim().to_string();
                    if set_code.is_empty() {
                        set_code = group.s("name").trim().into();
                    }
                    if set_code.is_empty() {
                        set_code = self.default_set.clone();
                    }
                    let mut set_name = group.s("name").trim().to_string();
                    if set_name.is_empty() {
                        set_name = set_code.clone();
                    }
                    let mut record = CardRecord {
                        source_card_id: sid.clone(),
                        name: name.clone(),
                        set_code: set_code.clone(),
                        set_name: set_name.clone(),
                        collector_number: num.clone(),
                        language: "en".into(),
                        variant: tcgcsv_variant(self.game_type, &name, &num),
                        rarity: rarity.clone(),
                        metadata: Some(pick(prod, PRODUCT)),
                        ..Default::default()
                    };
                    let img = prod.s("imageUrl");
                    if !img.is_empty() {
                        record.images = vec![ImageRecord { source_image_id: format!("{sid}:front"), kind: "front".into(), url: tcgcsv_image_url(self.game_type, &img) }];
                    }
                    record.printings = vec![PrintingRecord {
                        source_printing_id: sid,
                        set_code,
                        set_name,
                        collector_number: num,
                        language: "en".into(),
                        rarity,
                        source_image_ids: image_ids(&record.images),
                        ..Default::default()
                    }];
                    emit_record(emit, record, &mut result).await?;
                }
            }
            Ok(result)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[test]
    fn variant_derives_finish() {
        for (g, n, num, want) in [
            (Game::WIXOSS, "Sashe Memoria Natural Planet Parallel Foil", "WXDi-P06-044P[EN]", "Parallel Foil"),
            (Game::WIXOSS, "Sashe Memoria Natural Planet", "WXDi-P06-044[EN]", ""),
            (Game::Riftbound, "Rumble Hotheaded Alternate Art", "026a/221", "Alternate Art"),
            (Game::Riftbound, "Rumble Hotheaded", "026/221", ""),
            (Game::CookieRun, "Blue Slushy Cookie", "BS6-007", ""),
        ] {
            assert_eq!(tcgcsv_variant(g, n, num), want);
        }
    }

    #[test]
    fn image_url_only_upgrades_wixoss() {
        let thumb = "https://tcgplayer-cdn.tcgplayer.com/product/1_200w.jpg";
        assert_eq!(tcgcsv_image_url(Game::WIXOSS, thumb), "https://tcgplayer-cdn.tcgplayer.com/product/1_in_1000x1000.jpg");
        for g in [Game::CookieRun, Game::ForceOfWill, Game::Riftbound, Game::AlphaClash] {
            assert_eq!(tcgcsv_image_url(g, thumb), thumb);
        }
    }

    #[tokio::test]
    async fn provider() {
        let base = serve(|r| match r.path.as_str() {
            "/90/groups" => Resp::ok(r#"{"results": [{"groupId": 24886, "name": "Festival Arena", "abbreviation": "BS12"}]}"#),
            "/90/24886/products" => Resp::ok(r#"{"results": [{"productId": 717968,"name": "Langue de Chat Cookie","cleanName": "Langue de Chat Cookie","imageUrl": "https://tcgplayer-cdn.tcgplayer.com/product/717968_200w.jpg","groupId": 24886,"extendedData": [{"name": "Rarity", "value": "C"},{"name": "Number", "value": "BS12-001"}]}]}"#),
            _ => Resp::not_found(),
        })
        .await;
        let mut p = new_cookie_run_provider(test_http());
        p.base_url = base.clone();
        let (records, result) = fetch_records(&p).await;
        assert_eq!((records[0].rarity.as_str(), records[0].set_code.as_str()), ("C", "BS12"));
        assert_golden("TestTCGCSVProvider", &p, &records, &result, &base);
    }
}
