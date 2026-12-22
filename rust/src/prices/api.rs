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

//! internal/service/price_api.go: the public price APIs (TCGdex, Scryfall, YGOPRODeck).
use super::{DEFAULT_MAX_JSON_BYTES, Kind, PriceError, decode_first, fetch_json, first_positive_price, get, parse_optional_price, query_escape, read_limited};
use crate::{handlers::pages::path_escape, models::Card};
use serde::Deserialize;

/// service.PriceClient. An enum instead of a trait object: the set of clients is
/// closed, and Go's `%T` names (circuit keys, source names) hang off the variant.
#[derive(Clone)]
pub enum PriceClient {
    Tcgdex(TcgdexClient),
    Scryfall(BaseClient),
    Ygoprodeck(BaseClient),
    /// DefaultPriceClient (TCGplayer + Cardmarket scrapers, see super::scraper).
    Scraper,
    #[cfg(test)]
    Mock(std::sync::Arc<dyn Fn(&Card) -> Result<(f64, f64), PriceError> + Send + Sync>),
}

#[derive(Debug, Clone, Default)]
pub struct TcgdexClient {
    pub base_url: String,
    pub language: String,
}

#[derive(Debug, Clone, Default)]
pub struct BaseClient {
    pub base_url: String,
}

impl PriceClient {
    /// FetchPriceContext: (usd, eur).
    pub async fn fetch(&self, card: &Card) -> Result<(f64, f64), PriceError> {
        match self {
            PriceClient::Tcgdex(c) => c.fetch(card).await,
            PriceClient::Scryfall(c) => scryfall(c, card).await,
            PriceClient::Ygoprodeck(c) => ygoprodeck(c, card).await,
            PriceClient::Scraper => super::scraper::fetch(card, None).await,
            #[cfg(test)]
            PriceClient::Mock(f) => f(card),
        }
    }

    /// FetchPriceContext under the caller's deadline; the scraper keeps a USD price
    /// it already has when the deadline passes during the Cardmarket request.
    pub async fn fetch_until(&self, card: &Card, deadline: tokio::time::Instant) -> Result<(f64, f64), PriceError> {
        match self {
            PriceClient::Scraper => super::scraper::fetch(card, Some(deadline)).await,
            _ => tokio::time::timeout_at(deadline, self.fetch(card)).await.unwrap_or_else(|_| Err(PriceError::deadline())),
        }
    }

    /// Go's `%T` of the client (part of the worker's circuit key).
    pub fn type_name(&self) -> &'static str {
        match self {
            PriceClient::Tcgdex(_) => "*service.TCGdexPriceClient",
            PriceClient::Scryfall(_) => "*service.ScryfallPriceClient",
            PriceClient::Ygoprodeck(_) => "*service.YGOPRODeckPriceClient",
            PriceClient::Scraper => "*service.DefaultPriceClient",
            #[cfg(test)]
            PriceClient::Mock(_) => "*service.MockPriceClient",
        }
    }

    /// priceClientName.
    pub fn source_name(&self) -> &'static str {
        match self {
            PriceClient::Tcgdex(_) => "tcgdex",
            PriceClient::Scryfall(_) => "scryfall",
            PriceClient::Ygoprodeck(_) => "ygoprodeck",
            PriceClient::Scraper => "scraper",
            #[cfg(test)]
            PriceClient::Mock(_) => "market",
        }
    }
}

/// cmd/rcard defaultPriceClients.
pub fn default_clients() -> Vec<(&'static str, Vec<PriceClient>)> {
    vec![
        ("pokemon", vec![PriceClient::Tcgdex(TcgdexClient { base_url: String::new(), language: "en".into() })]),
        ("magic", vec![PriceClient::Scryfall(BaseClient::default())]),
        ("yugioh", vec![PriceClient::Ygoprodeck(BaseClient::default())]),
        ("*", vec![PriceClient::Scraper]),
    ]
}

fn base_or(base: &str, default: &str) -> String {
    let b = base.trim_end_matches('/');
    if b.is_empty() { default.to_string() } else { b.to_string() }
}

/// tcgdexNotFound: a 404 becomes ErrNoPrice.
fn tcgdex_not_found(e: PriceError) -> PriceError {
    if e.status == Some(404) {
        return PriceError { kind: Kind::NoPrice, msg: format!("no price: {}", e.msg), status: e.status };
    }
    e
}

/// tcgdexLanguages.
fn tcgdex_language(code: &str) -> Option<&'static str> {
    Some(match code {
        "en" | "eng" | "english" => "en",
        "de" | "deu" | "ger" | "german" => "de",
        "fr" | "fra" | "fre" | "french" => "fr",
        "es" | "spa" | "spanish" => "es",
        "it" | "ita" | "italian" => "it",
        "pt" | "por" | "portuguese" => "pt",
        "nl" => "nl",
        "pl" => "pl",
        "ru" => "ru",
        "ja" | "jp" | "jpn" | "japanese" => "ja",
        "ko" | "kor" | "korean" => "ko",
        "zh" | "cn" | "zh-cn" | "chi_sim" => "zh-cn",
        "tw" | "zh-tw" | "chi_tra" => "zh-tw",
        "id" => "id",
        "th" => "th",
        _ => return None,
    })
}

/// tcgdexLanguageFor.
pub fn tcgdex_language_for(card_language: &str, fallback: &str) -> String {
    let code = card_language.trim().to_lowercase();
    if let Some(m) = tcgdex_language(&code) {
        return m.into();
    }
    if let Some((base, _)) = code.split_once('-')
        && let Some(m) = tcgdex_language(base)
    {
        return m.into();
    }
    if fallback.trim().is_empty() { "en".into() } else { fallback.into() }
}

#[derive(Deserialize, Default)]
struct TcgdexPayload {
    #[serde(default)]
    pricing: Option<TcgdexPricing>,
}

#[derive(Deserialize, Default)]
struct TcgdexPricing {
    #[serde(default)]
    cardmarket: Option<Cardmarket>,
    #[serde(default)]
    tcgplayer: Option<Tcgplayer>,
}

/// tcgdexCardmarketPricing; Go decodes null into the zero value.
#[derive(Deserialize, Default)]
struct Cardmarket {
    avg: Option<f64>,
    low: Option<f64>,
    trend: Option<f64>,
    #[serde(rename = "avg-holo")]
    avg_holo: Option<f64>,
    #[serde(rename = "low-holo")]
    low_holo: Option<f64>,
    #[serde(rename = "trend-holo")]
    trend_holo: Option<f64>,
}

impl Cardmarket {
    fn eur(&self) -> f64 {
        let mut c = vec![self.avg.unwrap_or(0.0), self.low.unwrap_or(0.0), self.trend.unwrap_or(0.0)];
        c.extend([self.avg_holo, self.trend_holo, self.low_holo].into_iter().flatten());
        c.into_iter().find(|v| *v > 0.0).unwrap_or(0.0)
    }
}

#[derive(Deserialize, Default)]
struct Variant {
    #[serde(rename = "marketPrice")]
    market_price: Option<f64>,
}

#[derive(Deserialize, Default)]
struct Tcgplayer {
    market: Option<f64>,
    #[serde(rename = "marketPrice")]
    market_price: Option<f64>,
    avg: Option<f64>,
    normal: Option<Variant>,
    holofoil: Option<Variant>,
    #[serde(rename = "reverseHolofoil")]
    reverse_holofoil: Option<Variant>,
    #[serde(rename = "firstEdition")]
    first_edition: Option<Variant>,
}

impl Tcgplayer {
    fn usd(&self) -> f64 {
        if let Some(v) = [self.market, self.market_price, self.avg].into_iter().flatten().find(|v| *v > 0.0) {
            return v;
        }
        [&self.normal, &self.holofoil, &self.reverse_holofoil, &self.first_edition]
            .into_iter()
            .flatten()
            .filter_map(|v| v.market_price)
            .find(|v| *v > 0.0)
            .unwrap_or(0.0)
    }
}

#[derive(Deserialize, Default)]
struct SearchResult {
    #[serde(default)]
    id: Option<String>,
    #[serde(default, rename = "localId")]
    local_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

impl SearchResult {
    fn local(&self) -> &str {
        self.local_id.as_deref().unwrap_or("")
    }
    fn id(&self) -> String {
        self.id.clone().unwrap_or_default()
    }
}

impl TcgdexClient {
    fn endpoint(&self) -> (String, String) {
        let base = base_or(&self.base_url, "https://api.tcgdex.net/v2");
        let lang = self.language.trim();
        (base, if lang.is_empty() { "en".into() } else { lang.into() })
    }

    async fn fetch(&self, card: &Card) -> Result<(f64, f64), PriceError> {
        let (base, fallback) = self.endpoint();
        let mut language = tcgdex_language_for(&card.language, &fallback);
        let mut res = resolve_card_id(&base, &language, card).await;
        if let Err(err) = &res
            && language != fallback
        {
            match resolve_card_id(&base, &fallback, card).await {
                Ok(id) => {
                    res = Ok(id);
                    language = fallback.clone();
                }
                Err(fb) if err.kind == Kind::NoPrice && fb.kind != Kind::NoPrice => res = Err(fb),
                Err(_) => {}
            }
        }
        let id = res?;
        let endpoint = format!("{base}/{}/cards/{}", path_escape(&language), path_escape(&id));
        let payload: TcgdexPayload = fetch_json::<Option<TcgdexPayload>>(&endpoint, None, DEFAULT_MAX_JSON_BYTES).await.map_err(tcgdex_not_found)?.unwrap_or_default();
        let pricing = payload.pricing.unwrap_or_default();
        let eur = pricing.cardmarket.as_ref().map_or(0.0, Cardmarket::eur);
        let usd = pricing.tcgplayer.as_ref().map_or(0.0, Tcgplayer::usd);
        if eur <= 0.0 && usd <= 0.0 {
            return Err(PriceError::new(Kind::NoPrice, format!("tcgdex: no price for {id}")));
        }
        Ok((usd, eur))
    }
}

/// resolveCardID: source_card_id of TCGdex rows, else the public name search.
async fn resolve_card_id(base: &str, language: &str, card: &Card) -> Result<String, PriceError> {
    let id = card.source_card_id.trim();
    if !id.is_empty() {
        let source = card.source_id.trim();
        if source.is_empty() || source.eq_ignore_ascii_case("tcgdex") {
            return Ok(id.to_string());
        }
    }
    let name = card.name.trim();
    if name.is_empty() {
        return Err(PriceError::other(format!("tcgdex: card {:?} has no name", card.name)));
    }
    let endpoint = format!("{base}/{}/cards?name={}", path_escape(language), query_escape(name));
    let results: Vec<SearchResult> = fetch_json::<Option<Vec<Option<SearchResult>>>>(&endpoint, None, DEFAULT_MAX_JSON_BYTES).await.map_err(tcgdex_not_found)?.unwrap_or_default().into_iter().map(Option::unwrap_or_default).collect();
    let number = card.collector_number.trim();
    let named = |r: &&SearchResult| r.name.as_deref().unwrap_or("").trim().to_lowercase() == name.to_lowercase();
    if let Some(r) = results.iter().filter(named).find(|r| number.is_empty() || r.local() == number) {
        return Ok(r.id());
    }
    if let Some(r) = results.iter().find(named) {
        return Ok(r.id());
    }
    if !number.is_empty()
        && let Some(r) = results.iter().find(|r| r.local() == number)
    {
        return Ok(r.id());
    }
    Err(PriceError::new(Kind::NoPrice, format!("tcgdex: no price, no card id for {name:?}")))
}

#[derive(Deserialize, Default)]
struct ScryfallPrices {
    usd: Option<String>,
    usd_foil: Option<String>,
    usd_etched: Option<String>,
    eur: Option<String>,
    eur_foil: Option<String>,
}

#[derive(Deserialize, Default)]
struct ScryfallPayload {
    #[serde(default)]
    prices: Option<ScryfallPrices>,
}

async fn scryfall(c: &BaseClient, card: &Card) -> Result<(f64, f64), PriceError> {
    let base = base_or(&c.base_url, "https://api.scryfall.com");
    let source_card_id = card.source_card_id.trim();
    let endpoint = if card.source_id.trim().eq_ignore_ascii_case("scryfall") && !source_card_id.is_empty() {
        format!("{base}/cards/{}", path_escape(source_card_id))
    } else {
        format!("{base}/cards/named?fuzzy={}", query_escape(card.name.trim()))
    };
    let payload: ScryfallPayload = fetch_json::<Option<ScryfallPayload>>(&endpoint, None, DEFAULT_MAX_JSON_BYTES)
        .await
        .map_err(|e| if e.status == Some(404) { PriceError { kind: Kind::NoPrice, msg: format!("no price: {}", e.msg), status: e.status } } else { e })?
        .unwrap_or_default();
    let p = payload.prices.unwrap_or_default();
    let usd = first_positive_price(&[p.usd.as_deref(), p.usd_foil.as_deref(), p.usd_etched.as_deref()]);
    let eur = first_positive_price(&[p.eur.as_deref(), p.eur_foil.as_deref()]);
    if usd <= 0.0 && eur <= 0.0 {
        return Err(PriceError::new(Kind::NoPrice, format!("scryfall: no price for {:?}", card.name)));
    }
    Ok((usd, eur))
}

#[derive(Deserialize, Default, Clone)]
pub(crate) struct YgoCardPrice {
    #[serde(default)]
    pub cardmarket_price: Option<String>,
    #[serde(default)]
    pub tcgplayer_price: Option<String>,
}

#[derive(Deserialize, Default)]
struct YgoCard {
    #[serde(default)]
    card_prices: Option<Vec<YgoCardPrice>>,
}

#[derive(Deserialize, Default)]
struct YgoPayload {
    #[serde(default)]
    data: Option<Vec<YgoCard>>,
}

async fn ygoprodeck(c: &BaseClient, card: &Card) -> Result<(f64, f64), PriceError> {
    let base = base_or(&c.base_url, "https://db.ygoprodeck.com/api/v7");
    let source_card_id = card.source_card_id.trim();
    let endpoint = if card.source_id.trim().eq_ignore_ascii_case("ygoprodeck") && !source_card_id.is_empty() {
        format!("{base}/cardinfo.php?id={}", query_escape(source_card_id))
    } else {
        format!("{base}/cardinfo.php?name={}", query_escape(card.name.trim()))
    };
    let res = get(&endpoint, None).await?;
    let status = res.status().as_u16();
    if status != 200 {
        let snippet = read_limited(res, 4 << 10).await.unwrap_or_default();
        let text = String::from_utf8_lossy(&snippet);
        if status == 400 && text.to_ascii_lowercase().contains("no card matching") {
            return Err(PriceError { kind: Kind::NoPrice, msg: format!("no price: price api {endpoint}: HTTP 400"), status: Some(400) });
        }
        return Err(PriceError { status: Some(status), ..PriceError::other(format!("price api {endpoint}: HTTP {status}")) });
    }
    let body = read_limited(res, DEFAULT_MAX_JSON_BYTES.saturating_add(1)).await?;
    if body.len() > DEFAULT_MAX_JSON_BYTES {
        return Err(PriceError::other(format!("price api {endpoint}: response exceeds {DEFAULT_MAX_JSON_BYTES} bytes")));
    }
    let payload: YgoPayload = decode_first::<Option<YgoPayload>>(&body).map_err(|e| PriceError::other(format!("price api {endpoint}: {e}")))?.unwrap_or_default();
    let no_price = || PriceError::new(Kind::NoPrice, format!("ygoprodeck: no price for {:?}", card.name));
    let data = payload.data.unwrap_or_default();
    let Some(first) = data.first().and_then(|d| d.card_prices.as_ref()).and_then(|p| p.first()) else {
        return Err(no_price());
    };
    let usd = parse_optional_price(Some(first.tcgplayer_price.as_deref().unwrap_or("")));
    let eur = parse_optional_price(Some(first.cardmarket_price.as_deref().unwrap_or("")));
    if usd <= 0.0 && eur <= 0.0 {
        return Err(no_price());
    }
    Ok((usd, eur))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use axum::{Router, http::StatusCode, response::IntoResponse, routing::get};

    /// httptest.NewServer: serves the router on a random local port.
    pub async fn serve(router: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        format!("http://{addr}")
    }

    fn tcgdex(base: &str) -> PriceClient {
        PriceClient::Tcgdex(TcgdexClient { base_url: base.into(), language: "en".into() })
    }

    fn card(name: &str, source: &str, id: &str) -> Card {
        Card { name: name.into(), source_id: source.into(), source_card_id: id.into(), ..Default::default() }
    }

    #[tokio::test]
    async fn tcgdex_reads_both_markets() {
        let base = serve(Router::new().route("/en/cards/swsh1-1", get(|| async {
            r#"{"pricing":{"cardmarket":{"unit":"EUR","avg":2.55,"low":0.5},"tcgplayer":{"unit":"USD","market":3.1,"avg":3.0}}}"#
        })))
        .await;
        let c = tcgdex(&base);
        assert_eq!(c.fetch(&card("Celebi V", "tcgdex", "swsh1-1")).await.unwrap(), (3.1, 2.55));
        assert!(c.fetch(&card("Celebi V", "", "")).await.is_err());
        assert!(c.fetch(&card("Celebi V", "scryfall", "swsh1-1")).await.is_err());
    }

    #[tokio::test]
    async fn tcgdex_resolves_legacy_card_by_search() {
        let base = serve(
            Router::new()
                .route("/en/cards", get(|q: axum::extract::Query<std::collections::HashMap<String, String>>| async move {
                    if q.get("name").map(String::as_str) != Some("Alakazam") {
                        return StatusCode::NOT_FOUND.into_response();
                    }
                    r#"[{"id":"base5-1","localId":"1","name":"Dark Alakazam"},{"id":"base1-1","localId":"1","name":"Alakazam"}]"#.into_response()
                }))
                .route("/en/cards/base1-1", get(|| async { r#"{"pricing":{"cardmarket":{"unit":"EUR","avg":48.3,"low":10},"tcgplayer":{"unit":"USD","holofoil":{"marketPrice":120.5}}}}"# })),
        )
        .await;
        let c = Card { name: "Alakazam".into(), collector_number: "1".into(), ..Default::default() };
        assert_eq!(tcgdex(&base).fetch(&c).await.unwrap(), (120.5, 48.3));
    }

    #[tokio::test]
    async fn tcgdex_queries_the_card_language() {
        let base = serve(Router::new().route("/ja/cards/S9a-001", get(|| async {
            r#"{"pricing":{"cardmarket":{"unit":"EUR","avg":0.09,"low":0.02,"trend":0.11},"tcgplayer":null}}"#
        })))
        .await;
        let c = Card { name: "ナゾノクサ".into(), language: "ja".into(), source_id: "tcgdex".into(), source_card_id: "S9a-001".into(), ..Default::default() };
        assert_eq!(tcgdex(&base).fetch(&c).await.unwrap(), (0.0, 0.09));
    }

    #[tokio::test]
    async fn tcgdex_keeps_the_fallback_provider_error() {
        let base = serve(
            Router::new()
                .route("/ja/cards", get(|| async { "[]" }))
                .route("/en/cards", get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "broken") })),
        )
        .await;
        let c = Card { name: "Nazonokusa".into(), language: "ja".into(), ..Default::default() };
        let err = tcgdex(&base).fetch(&c).await.unwrap_err();
        assert_ne!(err.kind, Kind::NoPrice, "{err}");
    }

    #[tokio::test]
    async fn tcgdex_falls_back_to_holo_cardmarket_price() {
        let base = serve(Router::new().route("/en/cards/base1-4", get(|| async {
            r#"{"pricing":{"cardmarket":{"unit":"EUR","avg":null,"low":null,"avg-holo":4.5,"trend-holo":5}}}"#
        })))
        .await;
        assert_eq!(tcgdex(&base).fetch(&card("Charizard", "tcgdex", "base1-4")).await.unwrap().1, 4.5);
    }

    #[tokio::test]
    async fn tcgdex_null_pricing_is_no_price() {
        let base = serve(Router::new().route("/en/cards/x-1", get(|| async { r#"{"pricing":null}"# }))).await;
        assert_eq!(tcgdex(&base).fetch(&card("X", "tcgdex", "x-1")).await.unwrap_err().kind, Kind::NoPrice);
    }

    #[test]
    fn tcgdex_language_for_maps_catalog_codes() {
        for (input, want) in [("", "en"), ("ja", "ja"), ("ja-JP", "ja"), ("JP", "ja"), ("jpn", "ja"), ("chi_tra", "zh-tw"), ("spa", "es"), ("zh-tw", "zh-tw"), ("zh", "zh-cn"), ("de", "de"), ("klingon", "en")] {
            assert_eq!(tcgdex_language_for(input, "en"), want, "{input}");
        }
        assert_eq!(tcgdex_language_for("", "de"), "de");
    }

    #[tokio::test]
    async fn scryfall_and_ygoprodeck_parse_prices() {
        let base = serve(
            Router::new()
                .route("/cards/named", get(|| async { r#"{"prices":{"usd":"0.85","eur":"1.91"}}"# }))
                .route("/cardinfo.php", get(|| async { r#"{"data":[{"name":"Dark Magician","card_prices":[{"cardmarket_price":"0.02","tcgplayer_price":"0.33"}]}]}"# })),
        )
        .await;
        let c = Card { name: "Lightning Bolt".into(), ..Default::default() };
        assert_eq!(PriceClient::Scryfall(BaseClient { base_url: base.clone() }).fetch(&c).await.unwrap(), (0.85, 1.91));
        assert_eq!(PriceClient::Ygoprodeck(BaseClient { base_url: base }).fetch(&c).await.unwrap(), (0.33, 0.02));
    }

    #[tokio::test]
    async fn clients_report_missing_prices() {
        let base = serve(Router::new().fallback(|| async { "{}" })).await;
        let c = Card { name: "Unknown".into(), ..Default::default() };
        assert_eq!(PriceClient::Scryfall(BaseClient { base_url: base.clone() }).fetch(&c).await.unwrap_err().kind, Kind::NoPrice);
        assert_eq!(PriceClient::Ygoprodeck(BaseClient { base_url: base }).fetch(&c).await.unwrap_err().kind, Kind::NoPrice);
    }

    #[tokio::test]
    async fn scryfall_and_ygoprodeck_use_source_card_id_and_map_missing_to_no_price() {
        let base = serve(
            Router::new()
                .route("/cards/abc-1", get(|| async { r#"{"prices":{"usd_foil":"4.20","eur_foil":"3.10"}}"# }))
                .route("/cards/missing", get(|| async { (StatusCode::NOT_FOUND, "{}") }))
                .route("/cardinfo.php", get(|q: axum::extract::Query<std::collections::HashMap<String, String>>| async move {
                    if q.get("id").map(String::as_str) == Some("12345") {
                        return r#"{"data":[{"card_prices":[{"cardmarket_price":"0.50","tcgplayer_price":"0.75"}]}]}"#.into_response();
                    }
                    (StatusCode::BAD_REQUEST, r#"{"error":"No card matching your query was found"}"#).into_response()
                })),
        )
        .await;
        let scry_ok = Card { name: "X".into(), source_id: "scryfall".into(), source_card_id: "abc-1".into(), ..Default::default() };
        assert_eq!(PriceClient::Scryfall(BaseClient { base_url: base.clone() }).fetch(&scry_ok).await.unwrap(), (4.20, 3.10));
        let scry_404 = Card { name: "X".into(), source_id: "scryfall".into(), source_card_id: "missing".into(), ..Default::default() };
        assert_eq!(PriceClient::Scryfall(BaseClient { base_url: base.clone() }).fetch(&scry_404).await.unwrap_err().kind, Kind::NoPrice);

        let ygo_ok = Card { name: "DM".into(), source_id: "ygoprodeck".into(), source_card_id: "12345".into(), ..Default::default() };
        assert_eq!(PriceClient::Ygoprodeck(BaseClient { base_url: base.clone() }).fetch(&ygo_ok).await.unwrap(), (0.75, 0.50));
        let ygo_missing = Card { name: "Nope".into(), source_id: "ygoprodeck".into(), source_card_id: "99999".into(), ..Default::default() };
        assert_eq!(PriceClient::Ygoprodeck(BaseClient { base_url: base }).fetch(&ygo_missing).await.unwrap_err().kind, Kind::NoPrice);
    }
}
