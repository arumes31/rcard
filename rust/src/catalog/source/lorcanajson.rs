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

//! Go: source/lorcanajson.go
use super::scryfall::{F, go_struct};
use super::*;
use crate::catalog::{BoxFut, Game, ImageRecord, PrintingRecord, Provider, sync::Emit};

#[derive(Clone, Default)]
pub struct LorcanaJsonProvider {
    pub http: HttpOptions,
    pub base_url: String,
    pub language: String,
}

const CARD: &[(&str, F)] = &[
    ("id", F::I),
    ("fullName", F::S),
    ("name", F::S),
    ("version", F::S),
    ("number", F::I),
    ("setCode", F::S),
    ("rarity", F::S),
    ("fullIdentifier", F::S),
    ("images", F::Obj(&[("full", F::S)])),
];

impl Provider for LorcanaJsonProvider {
    fn id(&self) -> String {
        "lorcanajson".into()
    }
    fn game(&self) -> Game {
        Game::Lorcana
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let languages = catalog_languages(&self.language);
            if languages.len() > 1 {
                // LorcanaJSON currently publishes these four localized catalogs.
                let supported: Vec<String> = languages.into_iter().filter(|l| matches!(l.as_str(), "en" | "de" | "fr" | "it")).collect();
                if supported.is_empty() {
                    return Err(Error::new("lorcanajson: no supported catalog languages selected"));
                }
                return fetch_languages(ctx, &supported, &request, |language, request| {
                    let localized = LorcanaJsonProvider { language, ..self.clone() };
                    Box::pin(async move { localized.fetch_one(ctx, request, emit).await })
                })
                .await;
            }
            self.fetch_one(ctx, request, emit).await
        })
    }
}

impl LorcanaJsonProvider {
    async fn fetch_one(&self, ctx: &Ctx, request: FetchRequest, emit: &Emit) -> Result<FetchResult> {
        let mut base = self.base_url.trim_end_matches('/').to_string();
        if base.is_empty() {
            base = "https://lorcanajson.org/files/current".into();
        }
        let mut language = catalog_languages(&self.language).remove(0);
        let (doc, meta) = get_json(ctx, &self.http, &format!("{base}/{language}/allCards.json"), &request).await?;
        let mut result = FetchResult {
            etag: meta.etag,
            last_modified: meta.last_modified,
            complete_snapshot: true,
            not_modified: meta.not_modified,
            ..Default::default()
        };
        if meta.not_modified {
            return Ok(result);
        }
        let d = J(&doc);
        let m = d.get("metadata");
        result.upstream_version = format!("{}:{}", m.s("formatVersion"), m.s("generatedOn"));
        if !request.upstream_version.is_empty() && request.upstream_version == result.upstream_version {
            result.not_modified = true;
            return Ok(result);
        }
        if !m.s("language").is_empty() {
            language = m.s("language");
        }
        let sets = d.get("sets");
        for card in d.arr("cards") {
            let set_code = card.s("setCode");
            let set = sets.get(&set_code);
            let mut name = card.s("fullName");
            if name.is_empty() {
                name = format!("{} {}", card.s("name"), card.s("version")).trim().to_string();
            }
            let id = card.i("id").to_string();
            let mut record = CardRecord {
                source_card_id: id.clone(),
                name,
                set_code: set_code.clone(),
                set_name: set.s("name"),
                collector_number: card.i("number").to_string(),
                language: language.clone(),
                rarity: card.s("rarity"),
                released_at: parse_date(&set.s("releaseDate")),
                metadata: Some(go_struct(card, CARD)),
                ..Default::default()
            };
            if record.set_name.is_empty() {
                record.set_name = set_code;
            }
            let full = card.get("images").s("full");
            if !full.is_empty() {
                record.images = vec![ImageRecord { source_image_id: format!("{id}:front"), kind: "front".into(), url: full }];
            }
            record.printings = vec![PrintingRecord {
                source_printing_id: id,
                set_code: record.set_code.clone(),
                set_name: record.set_name.clone(),
                collector_number: record.collector_number.clone(),
                rarity: record.rarity.clone(),
                language: language.clone(),
                released_at: record.released_at,
                source_image_ids: image_ids(&record.images),
                ..Default::default()
            }];
            emit_record(emit, record, &mut result).await?;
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
        let base = serve(|r| {
            if r.path != "/en/allCards.json" {
                return Resp::not_found();
            }
            Resp::ok(r#"{"metadata":{"formatVersion":"2.3.5","generatedOn":"2026-08-02T19:16:26","language":"en"},"sets":{"1":{"name":"The First Chapter","releaseDate":"2023-09-01"}},"cards":[{"id":42,"fullName":"Elsa - Spirit of Winter","number":42,"setCode":"1","rarity":"Legendary","images":{"full":"https://images.example/elsa.jpg"}}]}"#)
        })
        .await;
        let p = LorcanaJsonProvider { http: test_http(), base_url: base.clone(), language: "en".into() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(result.upstream_version, "2.3.5:2026-08-02T19:16:26");
        assert_golden("TestLorcanaJSONProvider", &p, &records, &result, &base);
    }

    #[tokio::test]
    async fn multilingual_uses_published_languages() {
        let base = serve(|r| {
            let language = r.path.trim_matches('/').split('/').next().unwrap_or("").to_string();
            assert!(matches!(language.as_str(), "en" | "de" | "fr"), "unsupported language requested: {language}");
            assert_eq!(r.header("If-None-Match"), "", "single-language validator reused");
            Resp::ok(format!(r#"{{"metadata":{{"language":"{language}","formatVersion":"v1","generatedOn":"today"}},"sets":{{"1":{{"name":"Base"}}}},"cards":[{{"id":1,"fullName":"Example","number":1,"setCode":"1"}}]}}"#))
        })
        .await;
        let p = LorcanaJsonProvider { http: test_http(), base_url: base, language: DEFAULT_LANGUAGES.into() };
        let (result, records) = fetch_with(&p, FetchRequest { etag: "en".into(), upstream_version: "v1:today".into(), ..Default::default() }).await;
        let result = result.unwrap();
        let langs: Vec<_> = records.iter().map(|r| r.language.as_str()).collect();
        assert_eq!((result.count, result.complete_snapshot, result.not_modified, langs.join(",")), (3, true, false, "en,de,fr".to_string()));
    }

    #[tokio::test]
    async fn single_language_not_modified_returns_early() {
        let base = serve(|_| Resp::status(304, "")).await;
        let p = LorcanaJsonProvider { http: test_http(), base_url: base, language: "en".into() };
        let (result, records) = fetch_with(&p, FetchRequest { etag: "\"v1\"".into(), upstream_version: "v1".into(), ..Default::default() }).await;
        let result = result.unwrap();
        assert!(result.not_modified);
        assert_eq!(result.upstream_version, "");
        assert!(records.is_empty());
    }
}
