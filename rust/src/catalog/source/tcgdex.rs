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

//! Go: source/tcgdex.go
use super::*;
use crate::catalog::{BoxFut, Game, ImageRecord, PrintingRecord, Provider, sync::Emit};
use serde_json::json;

#[derive(Clone, Default)]
pub struct TcgdexProvider {
    pub http: HttpOptions,
    pub base_url: String,
    pub language: String,
}

/// Series that exist only in a video game (Pokémon TCG Pocket).
fn digital_series(id: &str) -> bool {
    id.to_lowercase() == "tcgp"
}

fn escape(segment: &str) -> String {
    path_escape(segment).replace('+', "%2B")
}

impl Provider for TcgdexProvider {
    fn id(&self) -> String {
        "tcgdex".into()
    }
    fn game(&self) -> Game {
        Game::Pokemon
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let languages = catalog_languages(&self.language);
            if languages.len() > 1 {
                return fetch_languages(ctx, &languages, &request, |language, request| {
                    let localized = TcgdexProvider { language, ..self.clone() };
                    Box::pin(async move { localized.fetch_one(ctx, request, emit).await })
                })
                .await;
            }
            self.fetch_one(ctx, request, emit).await
        })
    }
}

impl TcgdexProvider {
    async fn fetch_one(&self, ctx: &Ctx, request: FetchRequest, emit: &Emit) -> Result<FetchResult> {
        let mut base = self.base_url.trim_end_matches('/').to_string();
        if base.is_empty() {
            base = "https://api.tcgdex.net/v2".into();
        }
        let language = catalog_languages(&self.language).remove(0);
        let (sets, meta) = get_json(ctx, &self.http, &format!("{base}/{}/sets", escape(&language)), &request).await?;
        let mut result = FetchResult { etag: meta.etag, last_modified: meta.last_modified, complete_snapshot: true, not_modified: meta.not_modified, ..Default::default() };
        if meta.not_modified {
            return Ok(result);
        }
        for (index, brief) in J(&sets).items().into_iter().enumerate() {
            if index > 0 {
                wait_request_delay(ctx, self.http.request_delay).await?;
            }
            let brief_id = brief.s("id");
            let endpoint = format!("{base}/{}/sets/{}", escape(&language), escape(&brief_id));
            let set = match get_json(ctx, &self.http, &endpoint, &FetchRequest::default()).await {
                Ok((v, _)) => v,
                Err(e) => {
                    if let Some(ce) = ctx.err() {
                        return Err(ce);
                    }
                    crate::log::warn(
                        "Catalog: skipping tcgdex set due to fetch error",
                        &[("set", &brief_id), ("language", &language), ("endpoint", &endpoint), ("error", &e.msg)],
                    );
                    // A skipped set is missing from this run, not retired upstream.
                    result.complete_snapshot = false;
                    continue;
                }
            };
            let set = J(&set);
            if digital_series(&set.get("serie").s("id")) {
                continue;
            }
            let set_id = set.s("id");
            let set_name = set.s("name");
            let released = parse_date(&set.s("releaseDate"));
            let set_total = set.get("cardCount").i("official");
            for card in set.arr("cards") {
                let id = card.s("id");
                let image = card.s("image");
                let mut metadata = json!({"id": id, "localId": card.s("localId"), "name": card.s("name"), "image": image});
                if set_total != 0 {
                    metadata["set_total"] = json!(set_total);
                }
                let mut record = CardRecord {
                    source_card_id: id.clone(),
                    name: card.s("name"),
                    set_code: set_id.clone(),
                    set_name: set_name.clone(),
                    collector_number: card.s("localId"),
                    language: language.clone(),
                    released_at: released,
                    metadata: Some(metadata),
                    ..Default::default()
                };
                if !image.is_empty() {
                    record.images = vec![ImageRecord { source_image_id: format!("{id}:front"), kind: "front".into(), url: format!("{image}/high.webp") }];
                }
                record.printings = vec![PrintingRecord {
                    source_printing_id: id.clone(),
                    set_code: set_id.clone(),
                    set_name: set_name.clone(),
                    collector_number: card.s("localId"),
                    language: language.clone(),
                    released_at: released,
                    source_image_ids: image_ids(&record.images),
                    ..Default::default()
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

    fn provider(base: &str, language: &str) -> TcgdexProvider {
        TcgdexProvider { http: test_http(), base_url: base.into(), language: language.into() }
    }

    #[tokio::test]
    async fn escapes_plus_in_set_id() {
        let base = serve(|r| match r.path.as_str() {
            "/ja/sets" => Resp::ok(r#"[{"id":"SM1+","name":"Sun & Moon"}]"#),
            "/ja/sets/SM1+" if !r.raw_uri.contains("%2B") => Resp::error("plus must be percent-encoded as %2B", 404),
            "/ja/sets/SM1+" => Resp::ok(r#"{"id":"SM1+","name":"Sun & Moon","releaseDate":"2017-01-27","cards":[{"id":"SM1+-1","localId":"1","name":"Pikachu"}]}"#),
            _ => Resp::not_found(),
        })
        .await;
        let p = provider(&base, "ja");
        let (records, result) = fetch_records(&p).await;
        assert_eq!((result.count, records.len()), (1, 1));
        assert_golden("TestTCGdexProviderEscapesPlusInSetID", &p, &records, &result, &base);
    }

    #[tokio::test]
    async fn basic() {
        let base = serve(|r| match r.path.as_str() {
            "/en/sets" => Resp::ok(r#"[{"id":"set1","name":"Set One"}]"#),
            "/en/sets/set1" => Resp::ok(r#"{"id":"set1","name":"Set One","releaseDate":"2026-01-02","cards":[{"id":"set1-7","localId":"7","name":"Example","image":"https://images.example/card"}]}"#),
            _ => Resp::not_found(),
        })
        .await;
        let p = provider(&base, "en");
        let (records, result) = fetch_records(&p).await;
        assert_eq!(records[0].images[0].url, "https://images.example/card/high.webp");
        assert_golden("TestTCGdexProvider", &p, &records, &result, &base);
    }

    #[tokio::test]
    async fn conditional_not_modified() {
        let base = serve(|r| {
            assert_eq!(r.header("If-None-Match"), "\"v1\"");
            Resp::status(304, "")
        })
        .await;
        let p = provider(&base, "en");
        let (result, _) = fetch_with(&p, FetchRequest { etag: "\"v1\"".into(), ..Default::default() }).await;
        assert!(result.unwrap().not_modified);
    }

    #[tokio::test]
    async fn multilingual_snapshot() {
        let base = serve(|r| {
            assert_eq!(r.header("If-None-Match"), "", "a single-language validator must not suppress another language");
            let parts: Vec<&str> = r.path.trim_matches('/').split('/').collect();
            if parts.len() == 2 {
                Resp::ok(r#"[{"id":"base"}]"#)
            } else {
                Resp::ok(format!(r#"{{"id":"base","name":"Base","cards":[{{"id":"base-1","localId":"1","name":"{}"}}]}}"#, parts[0]))
            }
        })
        .await;
        let p = provider(&base, "de,en,ja,fr,zh-cn,zh-tw,ko,de");
        let (result, records) = fetch_with(&p, FetchRequest { etag: "old-en".into(), ..Default::default() }).await;
        let result = result.unwrap();
        assert_eq!((records.len(), result.count, result.complete_snapshot, result.not_modified, result.etag.as_str()), (7, 7, true, false, ""));
        let ids: std::collections::HashSet<_> = records.iter().map(|r| crate::catalog::card_id("tcgdex", &r.source_card_id, &r.language).unwrap()).collect();
        assert_eq!(ids.len(), 7);
    }

    #[tokio::test]
    async fn multilingual_failure_and_partial_language() {
        let base = serve(|r| {
            if r.path.starts_with("/de/") {
                return Resp::error("unavailable", 503);
            }
            if r.path == "/en/sets" {
                return Resp::ok(r#"[{"id":"base"}]"#);
            }
            Resp::ok(r#"{"id":"base","name":"Base","cards":[{"id":"base-1","localId":"1","name":"Example"}]}"#)
        })
        .await;
        let (result, _) = fetch_with(&provider(&base, "en,de"), FetchRequest::default()).await;
        assert!(result.is_err());

        let base = serve(|r| {
            let language = r.path.trim_matches('/').split('/').next().unwrap_or("").to_string();
            if r.path.ends_with("/sets") {
                Resp::ok(r#"[{"id":"base"}]"#)
            } else if language == "de" {
                Resp::error("unavailable", 503)
            } else if language == "ko" {
                Resp::ok(r#"{"id":"base","name":"Base","cards":[]}"#)
            } else {
                Resp::ok(r#"{"id":"base","name":"Base","cards":[{"id":"base-1","localId":"1","name":"Example"}]}"#)
            }
        })
        .await;
        let full = FetchRequest { mode: Some(crate::catalog::SyncMode::Full), ..Default::default() };
        let (result, records) = fetch_with(&provider(&base, "en,de,fr,ko"), full.clone()).await;
        let result = result.unwrap();
        let langs: Vec<_> = records.iter().map(|r| r.language.as_str()).collect();
        assert_eq!((result.complete_snapshot, result.count, langs.join(",")), (false, 2, "en,fr".to_string()));
        let (result, _) = fetch_with(&provider(&base, "en,ko"), full).await;
        let result = result.unwrap();
        assert_eq!((result.complete_snapshot, result.count), (false, 1));
    }
}
