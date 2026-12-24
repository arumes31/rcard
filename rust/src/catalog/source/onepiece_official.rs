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

//! Go: source/onepiece_official.go (plus the goquery helpers the Bandai providers share).
use super::*;
use crate::catalog::{BoxFut, Game, ImageRecord, PrintingRecord, Provider, sync::Emit};
use scraper::{ElementRef, Html, Selector};
use serde_json::json;

pub(super) fn sel(s: &str) -> Selector {
    Selector::parse(s).expect("selector")
}

/// goquery Selection.Text(): descendant text of every matched element, concatenated.
pub(super) fn text_all(el: ElementRef, s: &str) -> String {
    el.select(&sel(s)).map(|e| e.text().collect::<String>()).collect()
}

/// strings.TrimSpace(sel.First().Text())
pub(super) fn first_text(el: ElementRef, s: &str) -> String {
    el.select(&sel(s)).next().map(|e| e.text().collect::<String>()).unwrap_or_default().trim().to_string()
}

/// strings.TrimSpace(sel.Eq(n).Text())
pub(super) fn nth_text(el: ElementRef, s: &str, n: usize) -> String {
    el.select(&sel(s)).nth(n).map(|e| e.text().collect::<String>()).unwrap_or_default().trim().to_string()
}

/// sel.Attr(name) on a multi-element selection reads the first element only.
pub(super) fn first_attr(el: ElementRef, s: &str, name: &str) -> String {
    el.select(&sel(s)).next().and_then(|e| e.value().attr(name)).unwrap_or("").to_string()
}

pub(super) fn attr(el: ElementRef, name: &str) -> String {
    el.value().attr(name).unwrap_or("").to_string()
}

/// Go: resolveURL ("" for a blank or unparsable reference).
pub(super) fn resolve(base: &str, reference: &str) -> String {
    if reference.trim().is_empty() {
        return String::new();
    }
    match url::Url::parse(base).and_then(|b| b.join(reference)) {
        Ok(u) => u.to_string(),
        Err(_) => String::new(),
    }
}

/// url.Parse(href).Query().Get(key) for absolute or relative references.
pub(super) fn query_param(href: &str, key: &str) -> String {
    let no_frag = href.split('#').next().unwrap_or("");
    let Some((_, query)) = no_frag.split_once('?') else { return String::new() };
    url::form_urlencoded::parse(query.as_bytes()).find(|(k, _)| k == key).map(|(_, v)| v.into_owned()).unwrap_or_default()
}

/// Go: onePieceSeriesDisplayName. Option text holds escaped markup: tags become spaces,
/// entities are decoded, whitespace collapses.
pub(super) fn series_display_name(value: &str) -> String {
    let fragment = Html::parse_fragment(value);
    let joined = fragment.root_element().text().collect::<Vec<_>>().join(" ");
    joined.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The first `[...]` group (Go: bracketedSetCode).
pub(super) fn bracketed_code(name: &str) -> Option<String> {
    let start = name.find('[')?;
    let rest = &name[start + 1..];
    let end = rest.find(']')?;
    if end == 0 {
        // `[^\]]+` needs one character: retry after this bracket.
        return bracketed_code(rest);
    }
    Some(rest[..end].to_string())
}

#[derive(Clone, Debug)]
pub(super) struct Series {
    pub id: String,
    pub name: String,
    pub code: String,
}

/// Series options of a listing page; the id comes from the first non-empty of `attrs`.
pub(super) fn series_options(doc: &Html, selector: &str, attrs: &[&str]) -> Vec<Series> {
    let mut out = Vec::new();
    for el in doc.select(&sel(selector)) {
        let id = attrs.iter().map(|a| attr(el, a)).find(|v| !v.is_empty()).unwrap_or_default().trim().to_string();
        if id.is_empty() || id.eq_ignore_ascii_case("ALL") {
            continue;
        }
        let name = series_display_name(&el.text().collect::<String>());
        let code = bracketed_code(&name).unwrap_or_else(|| id.clone());
        out.push(Series { id, name, code });
    }
    out
}

pub(super) fn count(doc: &Html, selector: &str) -> usize {
    doc.select(&sel(selector)).count()
}

/// The record every Bandai provider builds: one front image, one printing.
#[allow(clippy::too_many_arguments)]
pub(super) fn bandai_record(
    visual_id: &str,
    name: &str,
    set_code: &str,
    set_name: &str,
    collector_number: &str,
    rarity: &str,
    variant: &str,
    image_url: &str,
    metadata: serde_json::Value,
) -> CardRecord {
    let mut record = CardRecord {
        source_card_id: visual_id.into(),
        name: name.into(),
        set_code: set_code.into(),
        set_name: set_name.into(),
        collector_number: collector_number.into(),
        language: "en".into(),
        rarity: rarity.into(),
        metadata: Some(metadata),
        ..Default::default()
    };
    if !image_url.is_empty() {
        record.images = vec![ImageRecord { source_image_id: format!("{visual_id}:front"), kind: "front".into(), url: image_url.into() }];
    }
    record.printings = vec![PrintingRecord {
        source_printing_id: visual_id.into(),
        set_code: set_code.into(),
        set_name: set_name.into(),
        collector_number: collector_number.into(),
        rarity: rarity.into(),
        language: "en".into(),
        variant: variant.into(),
        source_image_ids: image_ids(&record.images),
        ..Default::default()
    }];
    record
}

pub(super) fn base_url(configured: &str, default: &str) -> String {
    let b = configured.trim_end_matches('/');
    if b.is_empty() { default.to_string() } else { b.to_string() }
}

pub(super) fn first_result(meta: &ResponseMeta) -> FetchResult {
    FetchResult { etag: meta.etag.clone(), last_modified: meta.last_modified.clone(), complete_snapshot: true, not_modified: meta.not_modified, ..Default::default() }
}

#[derive(Clone, Default)]
pub struct OnePieceOfficialProvider {
    pub http: HttpOptions,
    pub base_url: String,
}

struct OpCard {
    visual_id: String,
    collector_number: String,
    rarity: String,
    name: String,
    image_path: String,
}

fn parse_cards(html: &str) -> Vec<OpCard> {
    static MODAL: std::sync::LazyLock<Selector> = std::sync::LazyLock::new(|| sel("dl.modalCol[id]"));
    let doc = Html::parse_document(html);
    doc.select(&MODAL)
        .map(|card| OpCard {
            visual_id: attr(card, "id").trim().to_string(),
            collector_number: nth_text(card, ".infoCol span", 0),
            rarity: nth_text(card, ".infoCol span", 1),
            name: first_text(card, ".cardName"),
            image_path: first_attr(card, ".frontCol img[data-src]", "data-src"),
        })
        .collect()
}

impl Provider for OnePieceOfficialProvider {
    fn id(&self) -> String {
        "onepiece_official".into()
    }
    fn game(&self) -> Game {
        Game::OnePiece
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let base = base_url(&self.base_url, "https://en.onepiece-cardgame.com/cardlist");
            let root = format!("{base}/");
            let (body, meta) = get_document(ctx, &self.http, &root, &request).await?;
            let mut result = first_result(&meta);
            let Some(body) = body else { return Ok(result) };
            let series = series_options(&Html::parse_document(&body), r#"select[name="series"] option[value]"#, &["value"]);
            if series.is_empty() {
                return Err(Error::new("one piece official: no series options found; upstream layout may have changed"));
            }
            let mut seen = std::collections::HashSet::new();
            for (index, item) in series.iter().enumerate() {
                if index > 0 {
                    wait_request_delay(ctx, self.http.request_delay).await?;
                }
                let series_url = format!("{root}?series={}", query_escape(&item.id));
                let (page, _) = get_document(ctx, &self.http, &series_url, &FetchRequest::default())
                    .await
                    .map_err(|e| e.wrap(format!("one piece official series {}", item.id)))?;
                for card in parse_cards(&page.unwrap_or_default()) {
                    if card.visual_id.is_empty() || !seen.insert(card.visual_id.clone()) {
                        continue;
                    }
                    let name = if card.name.trim().is_empty() {
                        if card.collector_number.is_empty() { card.visual_id.clone() } else { card.collector_number.clone() }
                    } else {
                        card.name
                    };
                    let set_name = if item.name.trim().is_empty() { item.code.clone() } else { item.name.clone() };
                    let image_url = resolve(&series_url, &card.image_path);
                    let record = bandai_record(
                        &card.visual_id,
                        &name,
                        &item.code,
                        &set_name,
                        &card.collector_number,
                        &card.rarity,
                        "",
                        &image_url,
                        json!({"series_id": item.id, "visual_id": card.visual_id}),
                    );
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

    #[tokio::test]
    async fn parses_alternate_art() {
        let base = serve(|r| {
            if r.query_get("series") == "1" {
                return Resp::ok(r#"<dl class="modalCol" id="ST01-001_p1"><dt><div class="infoCol"><span>ST01-001</span><span>L</span></div><div class="cardName">Luffy</div></dt><dd><div class="frontCol"><img data-src="/images/ST01-001_p1.png"></div></dd></dl>"#);
            }
            Resp::ok(r#"<select name="series"><option value="">Recording</option><option value="1">Starter Deck [ST-01]</option></select>"#)
        })
        .await;
        let p = OnePieceOfficialProvider { http: test_http(), base_url: base.clone() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(records[0].images[0].url, format!("{base}/images/ST01-001_p1.png"));
        assert_golden("TestOnePieceOfficialProviderParsesAlternateArt", &p, &records, &result, &base);
    }

    #[tokio::test]
    async fn cleans_series_display_text() {
        let base = serve(|r| {
            if r.query_get("series") == "569103" {
                return Resp::ok(r#"<dl class="modalCol" id="ST01-001_p1"><dt><div class="infoCol"><span>ST01-001</span><span>L</span></div><div class="cardName">Luffy</div></dt><dd><div class="frontCol"><img data-src="/images/ST01-001_p1.png"></div></dd></dl>"#);
            }
            Resp::ok(r#"<select name="series"><option value="ALL">All</option><option value="569103"> Starter Deck&lt;br class="spInline"&gt;Straw Hats &amp;amp; Allies&nbsp; &lt;b&gt;[ST-01]&lt;/b&gt; </option></select>"#)
        })
        .await;
        let p = OnePieceOfficialProvider { http: test_http(), base_url: base.clone() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(records[0].set_name, "Starter Deck Straw Hats & Allies [ST-01]");
        assert_eq!(records[0].set_code, "ST-01");
        assert_golden("TestOnePieceOfficialProviderCleansSeriesDisplayText", &p, &records, &result, &base);
    }

    #[test]
    fn helpers() {
        assert_eq!(bracketed_code("a [] [BT1] x"), Some("BT1".into()));
        assert_eq!(bracketed_code("none"), None);
        assert_eq!(query_param("./detail.php?card_no=UE17BT/SLG-1-001&p=_p2", "card_no"), "UE17BT/SLG-1-001");
        assert_eq!(resolve("http://h/a/b/", "../../images/x.png"), "http://h/images/x.png");
        assert_eq!(resolve("http://h/", " "), "");
    }
}
