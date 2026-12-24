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

//! Go: source/fftcg.go
use super::tcgcsv::{F, pick};
use super::*;
use crate::catalog::{BoxFut, Game, ImageRecord, PrintingRecord, Provider, sync::Emit};

#[derive(Clone, Default)]
pub struct FftcgProvider {
    pub http: HttpOptions,
    pub base_url: String,
    pub image_base_url: String,
    pub language: String,
}

const CARD: &[(&str, F)] = &[
    ("id", F::A), ("code", F::S), ("image", F::S), ("element", F::A), ("rarity", F::S), ("cost", F::A), ("power", F::A),
    ("category_1", F::S), ("category_2", F::S), ("multicard", F::A), ("ex_burst", F::A), ("set", F::A),
    ("name_en", F::S), ("type_en", F::S), ("job_en", F::S), ("text_en", F::S),
    ("name_ja", F::S), ("type_ja", F::S), ("job_ja", F::S), ("text_ja", F::S),
    ("name_de", F::S), ("type_de", F::S), ("job_de", F::S), ("text_de", F::S),
    ("name_es", F::S), ("type_es", F::S), ("job_es", F::S), ("text_es", F::S),
    ("name_fr", F::S), ("type_fr", F::S), ("job_fr", F::S), ("text_fr", F::S),
    ("name_it", F::S), ("type_it", F::S), ("job_it", F::S), ("text_it", F::S),
];

/// json.Marshal of Go's request map (keys sorted).
const PAYLOAD: &str = r#"{"category_1":[],"code":"","cost":[],"element":[],"ex_burst":"","exactmatch":0,"language":"","multicard":"","power":[],"rarity":[],"set":[],"special":"","text":"","type":[]}"#;

/// Languages with name fields and an `_xx` image suffix.
pub fn fftcg_languages(values: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for v in values {
        let v = v.trim().to_lowercase();
        if ["en", "de", "fr", "es", "it"].contains(&v.as_str()) && !out.contains(&v) {
            out.push(v);
        }
    }
    if out.is_empty() { vec!["en".into()] } else { out }
}

/// Go: regexp `"filename"\s*:\s*"([^"]+)"`, first match.
fn filename(image: &str) -> Option<String> {
    let mut rest = image;
    while let Some(i) = rest.find("\"filename\"") {
        rest = &rest[i + 10..];
        let t = rest.trim_start();
        if let Some(t) = t.strip_prefix(':')
            && let Some(t) = t.trim_start().strip_prefix('"')
        {
            let end = t.find('"').unwrap_or(0);
            if end > 0 {
                return Some(t[..end].to_string());
            }
        }
    }
    None
}

fn set_code(code: &str, set_name: &str) -> String {
    match code.find('-') {
        Some(i) if i > 0 => format!("Opus {}", &code[..i]),
        _ if !set_name.is_empty() => set_name.into(),
        _ => "FFTCG".into(),
    }
}

fn rarity(r: &str) -> String {
    match r.trim().to_uppercase().as_str() {
        "C" => "Common".into(),
        "R" => "Rare".into(),
        "H" => "Hero".into(),
        "L" => "Legend".into(),
        "S" => "Starter".into(),
        "B" => "Boss".into(),
        "PR" => "Promo".into(),
        _ if !r.is_empty() => r.into(),
        _ => "Normal".into(),
    }
}

impl Provider for FftcgProvider {
    fn id(&self) -> String {
        "fftcg".into()
    }
    fn game(&self) -> Game {
        Game::FFTCG
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let mut lang = self.language.trim().to_lowercase();
            if lang.is_empty() {
                lang = "en".into();
            }
            let languages = fftcg_languages(&catalog_languages(&lang));
            self.fetch_languages_once(ctx, request, emit, &languages).await
        })
    }
}

impl FftcgProvider {
    async fn fetch_languages_once(&self, ctx: &Ctx, request: FetchRequest, emit: &Emit, languages: &[String]) -> Result<FetchResult> {
        let mut base = self.base_url.trim_end_matches('/').to_string();
        if base.is_empty() {
            base = "https://fftcg.square-enix-games.com".into();
        }
        let mut image_base = self.image_base_url.trim_end_matches('/').to_string();
        if image_base.is_empty() {
            image_base = "https://fftcg.cdn.sewest.net".into();
        }
        let endpoint = format!("{base}/en/get-cards");
        let mut ua = self.http.user_agent.clone();
        if ua.trim().is_empty() {
            ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36".into();
        }
        let mut req = self.http.client().post(&endpoint).header("Content-Type", "application/json").header("Accept", "application/json").header("User-Agent", ua).body(PAYLOAD);
        if languages.len() == 1 {
            if !request.etag.is_empty() {
                req = req.header("If-None-Match", &request.etag);
            }
            if !request.last_modified.is_empty() {
                req = req.header("If-Modified-Since", &request.last_modified);
            }
        }
        let mut resp = ctx.run(req.send()).await?.map_err(|e| Error::new(format!("fftcg: POST {endpoint}: {}", transport_error(&e))))?;
        let h = |n: &str| resp.headers().get(n).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let mut result = FetchResult { etag: h("ETag"), last_modified: h("Last-Modified"), complete_snapshot: true, not_modified: resp.status() == reqwest::StatusCode::NOT_MODIFIED, ..Default::default() };
        if result.not_modified {
            return Ok(result);
        }
        if !resp.status().is_success() {
            return Err(Error::new(format!("fftcg: POST {endpoint} returned status {}", status_text(resp.status()))));
        }
        let max = self.http.max_body_bytes();
        let body = read_limited(ctx, &mut resp, max.saturating_add(1)).await?.map_err(|e| Error::new(format!("fftcg: decode response: {e}")))?;
        if body.len() as i64 > max {
            return Err(Error::new(format!("fftcg: response from {endpoint} exceeds {max} bytes")));
        }
        let data = decode_json(&body).map_err(|e| Error::new(format!("fftcg: decode response: {e}")))?;
        let cards = J(&data).arr("cards");
        for lang in languages {
            ctx.check()?;
            let mut seen = std::collections::HashSet::new();
            let mut lang_count = 0i64;
            for card in &cards {
                let code = card.s("code").trim().to_string();
                if code.is_empty() || !seen.insert(code.clone()) {
                    continue;
                }
                let key = match lang.as_str() {
                    "ja" | "de" | "es" | "fr" | "it" => format!("name_{lang}"),
                    _ => "name_en".into(),
                };
                let mut name = card.s(&key).trim().to_string();
                for alt in [card.s("name_en"), card.s("name_ja"), code.clone()] {
                    if name.is_empty() {
                        name = alt;
                    }
                }
                let set_name = card.strings("set").first().map(|s| s.trim().to_string()).unwrap_or_default();
                let sc = set_code(&code, &set_name);
                let set_name = if set_name.is_empty() { sc.clone() } else { set_name };
                let r = rarity(&card.s("rarity"));
                let meta = pick(*card, CARD);
                let mut record = CardRecord {
                    source_card_id: code.clone(),
                    name,
                    set_code: sc.clone(),
                    set_name: set_name.clone(),
                    collector_number: code.clone(),
                    language: lang.clone(),
                    rarity: r.clone(),
                    metadata: Some(meta.clone()),
                    ..Default::default()
                };
                if let Some(mut f) = filename(&card.s("image")) {
                    if matches!(lang.as_str(), "de" | "es" | "fr" | "it") {
                        f = f.replacen("_eg.", &format!("_{lang}."), 1);
                    }
                    record.images = vec![ImageRecord { source_image_id: format!("{code}:front"), kind: "front".into(), url: format!("{image_base}/{}", f.strip_prefix('/').unwrap_or(&f)) }];
                }
                record.printings = vec![PrintingRecord {
                    source_printing_id: code.clone(),
                    set_code: sc,
                    set_name,
                    collector_number: code,
                    language: lang.clone(),
                    rarity: r,
                    source_image_ids: image_ids(&record.images),
                    metadata: Some(meta),
                    ..Default::default()
                }];
                emit_record(emit, record, &mut result).await?;
                lang_count += 1;
            }
            if lang_count == 0 {
                result.complete_snapshot = false;
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[test]
    fn languages_keep_only_rendered() {
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(fftcg_languages(&v(&["en", "de", "ja", "zh-cn", "it", "de"])), v(&["en", "de", "it"]));
        assert_eq!(fftcg_languages(&v(&["ja"])), v(&["en"]));
    }

    #[tokio::test]
    async fn provider() {
        let base = serve(|r| {
            if r.path != "/en/get-cards" {
                return Resp::not_found();
            }
            if r.method != "POST" {
                return Resp::error("expected POST", 405);
            }
            Resp::ok(r#"{"cards": [{"id": 1,"code": "1-001H","image": "{\"1\": {\"alt\": \"1-001H\", \"title\": \"1-001H\", \"filename\": \"images/cards/full/1-001H_eg.jpg\"}}","element": ["火"],"rarity": "H","cost": "6","power": "9000","set": ["Opus I"],"name_en": "Auron","name_ja": "アーロン","name_de": "Auron","type_en": "Forward"}],"count": 1}"#)
        })
        .await;
        let p = FftcgProvider { http: test_http(), base_url: base.clone(), image_base_url: "https://fftcg.cdn.sewest.net".into(), language: "en".into() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(records[0].set_code, "Opus 1");
        assert_golden("TestFFTCGProvider", &p, &records, &result, &base);
    }
}
