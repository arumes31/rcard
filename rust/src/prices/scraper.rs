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

//! internal/service/price.go: the TCGplayer (headless Chromium) and Cardmarket
//! (HTTP + HTML) scrapers behind the "*" price chain, and their helpers.
use super::{Kind, PriceError, normalize_game, parse_price, query_escape};
use chromiumoxide::{Browser, BrowserConfig, Page};
use futures_util::StreamExt;
use std::{
    sync::{LazyLock, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use crate::{handlers::pages::path_escape, models::Card};

/// parseCardmarketPrice: German locale ("1.234,56 €").
pub fn parse_cardmarket_price(text: &str) -> Result<f64, String> {
    let mut cleaned: String = text.chars().filter(|r| r.is_ascii_digit() || *r == '.' || *r == ',').collect();
    if cleaned.contains(',') {
        cleaned = cleaned.replace('.', "").replace(',', ".");
    } else if is_german_thousands_dot(&cleaned) {
        cleaned = cleaned.replace('.', "");
    }
    if cleaned.is_empty() {
        return Err(format!("no numeric price found in {text:?}"));
    }
    cleaned.parse::<f64>().map_err(|_| format!("strconv.ParseFloat: parsing {cleaned:?}: invalid syntax"))
}

fn is_german_thousands_dot(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() < 2 {
        return false;
    }
    let first = parts[0];
    if first.is_empty() || first.len() > 3 || first.starts_with('0') || !first.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    parts[1..].iter().all(|p| p.len() == 3 && p.bytes().all(|b| b.is_ascii_digit()))
}

/// cardmarketProductURL: cards without a set fall back to the search page.
pub fn cardmarket_product_url(base_url: &str, game_segment: &str, card: &Card) -> String {
    let base = base_url.trim_end_matches('/');
    let name = card.name.trim();
    let set = card.set.trim();
    if set.is_empty() {
        return format!("{base}/en/{game_segment}/Products/Search?searchString={}", query_escape(name));
    }
    format!("{base}/en/{game_segment}/Products/Singles/{}/{}", path_escape(&set.replace(' ', "-")), path_escape(&name.replace(' ', "-")))
}

/// tcgPlayerQueries: precise search first, then broader ones.
pub fn tcgplayer_queries(card: &Card) -> Vec<String> {
    let name = card.name.trim();
    if name.is_empty() {
        return Vec::new();
    }
    let (code, number) = (card.set_code.trim(), card.collector_number.trim());
    let mut q = Vec::new();
    if !code.is_empty() && !number.is_empty() {
        q.push(format!("{name} {code} {number}"));
    }
    if !code.is_empty() {
        q.push(format!("{name} {code}"));
    }
    q.push(name.to_string());
    q
}

/// cardmarketGameSegment.
pub fn cardmarket_game_segment(game: &str) -> Result<&'static str, String> {
    Ok(match normalize_game(game).as_str() {
        "pokemon" => "Pokemon",
        "magic" => "Magic",
        "one_piece" => "OnePiece",
        "lorcana" => "Lorcana",
        "weiss_schwarz" => "WeissSchwarz",
        "yugioh" => "YuGiOh",
        _ => return Err(format!("unsupported game for Cardmarket scrape: {game}")),
    })
}

/// tcgPlayerProduct.
pub fn tcgplayer_product(game: &str) -> Result<&'static str, String> {
    Ok(match normalize_game(game).as_str() {
        "pokemon" => "pokemon",
        "magic" => "magic",
        "one_piece" => "one-piece-card-game",
        "lorcana" => "lorcana",
        "weiss_schwarz" => "weiss-schwarz",
        "yugioh" => "yugioh",
        _ => return Err(format!("unsupported game for TCGplayer scrape: {game}")),
    })
}

/// applyConditionMultiplier (every PriceClient's ApplyMultiplier): None = the default table.
/// No caller applies it today (as in Go); kept with its tests.
#[cfg(test)]
pub fn apply_condition_multiplier(price: f64, condition: &str, multipliers: Option<&[(&str, f64)]>) -> f64 {
    const DEFAULT: &[(&str, f64)] = &[("NM", 1.0), ("LP", 0.9), ("MP", 0.7), ("HP", 0.5), ("DMG", 0.3)];
    match multipliers.unwrap_or(DEFAULT).iter().find(|(c, _)| *c == condition) {
        Some((_, m)) => price * m,
        None => price,
    }
}

use crate::log;

const USER_AGENTS: [&str; 3] = [
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/119.0.0.0 Safari/537.36",
    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.1 Mobile/15E148 Safari/604.1",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/118.0.0.0 Safari/537.36",
];

/// NewScraperPriceClient's Cardmarket scraper (one per process, like the one Go client).
static CARDMARKET: LazyLock<Cardmarket> = LazyLock::new(|| Cardmarket::new("https://www.cardmarket.com"));
/// cardmarketRequestSchedule: at most one www.cardmarket.com request every 2 s.
static CM_SCHEDULE: tokio::sync::Mutex<Option<Instant>> = tokio::sync::Mutex::const_new(None);
/// colly's collector with SetRequestTimeout(15s).
static CM_HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| reqwest::Client::builder().timeout(Duration::from_secs(15)).build().expect("http client"));

/// ScraperPriceClient.FetchPriceContext: TCGplayer (USD), then Cardmarket (EUR).
/// `deadline` is the caller's context deadline: a USD price found before it survives
/// a Cardmarket request that is still pending when it passes (Go checks ctx.Err()).
pub async fn fetch(card: &Card, deadline: Option<tokio::time::Instant>) -> Result<(f64, f64), PriceError> {
    let tcg = match deadline {
        Some(d) => tokio::time::timeout_at(d, TCGPLAYER.scrape(card, deadline)).await.unwrap_or_else(|_| Err(PriceError::deadline())),
        None => TCGPLAYER.scrape(card, None).await,
    };
    let (usd, tcg_err) = match tcg {
        Ok(p) => (p, None),
        Err(e) => {
            log::warn("Scraper: TCGPlayer scrape failed", &[("card", &card.name), ("error", &e.msg)]);
            (0.0, Some(e))
        }
    };
    // Go's ScrapeWithRetryContext checks ctx.Err() first: an expired resolve never
    // starts Cardmarket (and never takes its request slot).
    let expired = deadline.is_some_and(|d| tokio::time::Instant::now() >= d);
    let cm = match deadline {
        _ if expired => None,
        Some(d) => tokio::time::timeout_at(d, CARDMARKET.scrape(card)).await.ok(),
        None => Some(CARDMARKET.scrape(card).await),
    };
    let Some(cm) = cm else {
        return if usd > 0.0 { Ok((usd, 0.0)) } else { Err(PriceError::deadline()) };
    };
    let (eur, cm_err) = match cm {
        Ok(p) => (p, None),
        Err(e) => (0.0, Some(e)),
    };
    if cm_err.as_ref().is_some_and(|e| e.kind == Kind::Blocked) {
        log::warn("Scraper: Cardmarket blocked", &[("card", &card.name)]);
    }
    if usd > 0.0 && eur <= 0.0 {
        return Ok((usd, 0.0));
    }
    if usd <= 0.0 && eur <= 0.0 {
        let errs: Vec<PriceError> = cm_err.into_iter().chain(tcg_err).collect();
        if errs.is_empty() {
            return Err(PriceError::new(Kind::NoPrice, format!("no price for {:?} from any source", card.name)));
        }
        return Err(join_errors(&errs));
    }
    match cm_err {
        Some(e) => Err(e),
        None => Ok((usd, eur)),
    }
}

/// errors.Join(cardmarket, tcgplayer): the worker's errors.Is(context.Canceled) check
/// comes before the blocked one, so a cancellation in either wins.
fn join_errors(errs: &[PriceError]) -> PriceError {
    let mut err = super::join(errs);
    if errs.iter().any(|e| e.kind == Kind::Cancelled) {
        err.kind = Kind::Cancelled;
    }
    err
}

/// CardmarketScraper.
pub struct Cardmarket {
    pub base_url: String,
    blocked_until: Mutex<Option<Instant>>,
    /// Waits for the shared 2 s request slot (www.cardmarket.com only, like Go).
    throttle: bool,
}

fn blocked(msg: &str) -> PriceError {
    PriceError::new(Kind::Blocked, format!("price source blocked: {msg}"))
}

impl Cardmarket {
    pub fn new(base_url: &str) -> Self {
        let throttle = url::Url::parse(base_url).ok().and_then(|u| u.host_str().map(|h| h.eq_ignore_ascii_case("www.cardmarket.com"))).unwrap_or(false);
        Cardmarket { base_url: base_url.to_string(), blocked_until: Mutex::new(None), throttle }
    }

    fn is_blocked(&self) -> bool {
        self.blocked_until.lock().unwrap().is_some_and(|t| t > Instant::now())
    }

    /// ScrapeContext.
    pub async fn scrape(&self, card: &Card) -> Result<f64, PriceError> {
        self.scrape_with_retry(card, 3).await
    }

    /// ScrapeWithRetryContext: a 429 backs off 5 s, 10 s, 15 s and retries.
    pub async fn scrape_with_retry(&self, card: &Card, mut max_retries: i64) -> Result<f64, PriceError> {
        let mut attempt = 0u64;
        loop {
            let (res, got429) = self.attempt(card).await;
            if !(got429 && max_retries > 0) {
                return res;
            }
            attempt += 1;
            let backoff = Duration::from_secs(5 * attempt);
            log::warn("CardmarketScraper: Rate limited, backing off before retry", &[("card", &card.name), ("backoff", &log::go_duration(backoff)), ("retries_left", &(max_retries - 1).to_string())]);
            tokio::time::sleep(backoff).await;
            max_retries -= 1;
        }
    }

    async fn attempt(&self, card: &Card) -> (Result<f64, PriceError>, bool) {
        if self.is_blocked() {
            return (Err(blocked("Cardmarket temporarily paused after HTTP 403")), false);
        }
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let ua = USER_AGENTS[(nanos % USER_AGENTS.len() as u128) as usize];
        let segment = match cardmarket_game_segment(&card.game) {
            Ok(s) => s,
            Err(e) => return (Err(PriceError::other(e)), false),
        };
        let cm_url = cardmarket_product_url(&self.base_url, segment, card);
        if self.throttle {
            let mut next = CM_SCHEDULE.lock().await;
            if let Some(t) = *next {
                tokio::time::sleep_until(t.into()).await;
            }
            // A concurrent request may have hit the 403 while this one waited for its slot.
            if self.is_blocked() {
                return (Err(blocked("Cardmarket temporarily paused after HTTP 403")), false);
            }
            *next = Some(Instant::now() + Duration::from_secs(2));
        }
        log::info("CardmarketScraper: Scraping", &[("url", &cm_url)]);

        let visit_failed = |e: &str| log::error("CardmarketScraper: Failed to visit URL", &[("url", &cm_url), ("error", e)]);
        let res = match CM_HTTP.get(&cm_url).header("User-Agent", ua).header("Accept", "*/*").send().await {
            Ok(r) => r,
            Err(e) => {
                let e = e.to_string();
                log::error("CardmarketScraper: Request failed", &[("url", &cm_url), ("status", "0"), ("error", &e)]);
                visit_failed(&e);
                return (Err(PriceError::other(e)), false);
            }
        };
        let status = res.status();
        // colly treats every status >= 203 as an error and skips the HTML callbacks.
        if status.as_u16() >= 203 {
            let text = status.canonical_reason().unwrap_or("");
            let mut err = PriceError::other(text);
            let got429 = status.as_u16() == 429;
            if status.as_u16() == 403 {
                *self.blocked_until.lock().unwrap() = Some(Instant::now() + Duration::from_secs(24 * 3600));
                err = blocked(&format!("Cardmarket returned HTTP {}", status.as_u16()));
            } else if got429 {
                let retry_after = res.headers().get("Retry-After").and_then(|v| v.to_str().ok()).unwrap_or("");
                log::warn("CardmarketScraper: Rate limited (429)", &[("url", &cm_url), ("retry_after", retry_after)]);
            } else {
                log::error("CardmarketScraper: Request failed", &[("url", res.url().as_str()), ("status", &status.as_u16().to_string()), ("error", text)]);
            }
            visit_failed(text);
            return (Err(err), got429);
        }
        let is_html = res.headers().get("Content-Type").and_then(|v| v.to_str().ok()).is_some_and(|c| c.to_ascii_lowercase().contains("html"));
        const MAX_HTML_BYTES: usize = 4 << 20;
        let bytes = match super::read_limited(res, MAX_HTML_BYTES + 1).await {
            Ok(b) if b.len() > MAX_HTML_BYTES => {
                let e = PriceError::other("cardmarket: response body too large");
                visit_failed(&e.msg);
                return (Err(e), false);
            }
            Ok(b) => b,
            Err(e) => {
                visit_failed(&e.msg);
                return (Err(e), false);
            }
        };
        let body = String::from_utf8_lossy(&bytes);
        let (mut eur, mut found, mut scrape_err) = (0.0, false, None);
        if is_html {
            static PRICE_SEL: LazyLock<scraper::Selector> = LazyLock::new(|| scraper::Selector::parse(".price-container .color-primary").expect("selector"));
            let doc = scraper::Html::parse_document(&body);
            for el in doc.select(&PRICE_SEL) {
                let text: String = el.text().collect();
                match parse_cardmarket_price(&text) {
                    Ok(p) if p > 0.0 => {
                        eur = p;
                        found = true;
                        scrape_err = None;
                        break;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        log::error("CardmarketScraper: Failed to parse price", &[("text", &text), ("error", &e)]);
                        scrape_err = Some(PriceError::other(e));
                    }
                }
            }
        }
        match scrape_err {
            Some(e) => (Err(e), false),
            None if !found => (Err(PriceError::other(format!("price element not found for {:?}", card.name))), false),
            None => (Ok(eur), false),
        }
    }
}

/// NewTCGPlayerScraper(1): one shared Chromium, one tab at a time.
static TCGPLAYER: LazyLock<TcgPlayer> = LazyLock::new(|| TcgPlayer { browser: tokio::sync::Mutex::new(None), slots: tokio::sync::Semaphore::new(1) });

/// TCGPlayerScraper.
pub struct TcgPlayer {
    browser: tokio::sync::Mutex<Option<Browser>>,
    slots: tokio::sync::Semaphore,
}

const TCG_POLL_EXPRESSION: &str = r#"(() => {
    const selectors = ['.product-card__market-price--value', '.search-result__market-price--value'];
    return selectors.some((selector) => {
        const element = document.querySelector(selector);
        return Boolean(element && element.textContent.trim());
    });
})()"#;

/// tcgPlayerPriceExpression: both the new and the old TCGplayer class names.
const TCG_PRICE_EXPRESSION: &str = r#"(() => {
    const selectors = ['.product-card__market-price--value', '.search-result__market-price--value'];
    for (const selector of selectors) {
        const element = document.querySelector(selector);
        if (element && element.textContent.trim()) return element.textContent.trim();
    }
    return '';
})()"#;

/// isBrowserContextLost, plus chromiumoxide's errors for a dead DevTools connection:
/// "channel" once its handler is gone, and CDP or 60 s deadline timeouts, which a hung
/// connection also produces (Go keeps the browser on a deadline; a fresh one is cheap).
fn is_browser_context_lost(msg: &str) -> bool {
    ["-32000", "Cannot find context with specified id", "target closed", "channel", "Request timed out", "context deadline exceeded"].iter().any(|s| msg.contains(s))
}

fn cdp(e: impl std::fmt::Display) -> PriceError {
    PriceError::other(e.to_string())
}

/// Retires the shared Chromium process on application shutdown.
pub async fn shutdown() {
    TCGPLAYER.retire().await;
}

/// chromedp's DefaultExecAllocatorOptions (chromiumoxide adds the rest of them by
/// default); --no-sandbox only as root, like chromedp.
async fn launch() -> Result<Browser, PriceError> {
    // chromiumoxide ignores certificate errors by default; chromedp does not.
    let mut builder = BrowserConfig::builder().respect_https_errors().arg("--disable-dev-shm-usage");
    if running_as_root() {
        builder = builder.no_sandbox();
    }
    let config = builder.build().map_err(|e| PriceError::other(format!("starting TCGPlayer browser: {e}")))?;
    let (browser, mut handler) = Browser::launch(config).await.map_err(|e| PriceError::other(format!("starting TCGPlayer browser: {e}")))?;
    tokio::spawn(async move { while handler.next().await.is_some() {} });
    Ok(browser)
}

fn running_as_root() -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata("/proc/self").is_ok_and(|m| m.uid() == 0)
    }
    #[cfg(not(unix))]
    false
}

impl TcgPlayer {
    /// ScrapeContext. The work runs in its own task so a cancelled caller cannot leak
    /// the tab: the task always closes it and holds the slot until then.
    pub async fn scrape(&'static self, card: &Card, caller_deadline: Option<tokio::time::Instant>) -> Result<f64, PriceError> {
        let product = tcgplayer_product(&card.game).map_err(PriceError::other)?;
        let card = card.clone();
        // The permit is taken in the caller's future, so a caller that times out while
        // queued leaves the queue; the spawned task then holds it until cleanup.
        let slot = self.slots.acquire().await.expect("semaphore is never closed");
        tokio::spawn(async move {
            let _slot = slot;
            self.scrape_owned(product, &card, caller_deadline).await
        }).await.unwrap_or_else(|e| Err(PriceError::other(e.to_string())))
    }

    async fn retire(&self) {
        if let Some(mut b) = self.browser.lock().await.take() {
            let closed = tokio::time::timeout(Duration::from_secs(5), b.close()).await;
            if !matches!(closed, Ok(Ok(_))) {
                let _ = b.kill().await;
            }
            let _ = tokio::time::timeout(Duration::from_secs(5), b.wait()).await;
        }
    }

    async fn scrape_owned(&self, product: &str, card: &Card, caller_deadline: Option<tokio::time::Instant>) -> Result<f64, PriceError> {
        let max_deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        let deadline = caller_deadline.map_or(max_deadline, |d| d.min(max_deadline));
        let page = tokio::time::timeout_at(deadline, async {
            let mut browser = self.browser.lock().await;
            if browser.is_none() {
                *browser = Some(launch().await?);
            }
            browser.as_ref().expect("launched").new_page("about:blank").await.map_err(cdp)
        })
        .await
        .unwrap_or_else(|_| Err(PriceError::deadline()));
        let res = match page {
            Ok(page) => {
                let res = tokio::time::timeout_at(deadline, scrape_market_price(&page, product, card)).await.unwrap_or_else(|_| Err(PriceError::deadline()));
                if !matches!(tokio::time::timeout(Duration::from_secs(5), page.close()).await, Ok(Ok(_))) {
                    // The tab may still be open: retire the browser, keep a price already read.
                    self.retire().await;
                }
                res
            }
            Err(e) => Err(e),
        };
        let text = match res {
            Ok(t) => t,
            Err(e) => {
                if is_browser_context_lost(&e.msg) {
                    // The shared browser died (crash, OOM, target loss): start a fresh one next time.
                    self.retire().await;
                }
                return Err(e);
            }
        };
        let price = parse_price(&text).map_err(|e| PriceError::other(format!("tcgplayer: {e}")))?;
        if price <= 0.0 {
            return Err(PriceError::other(format!("tcgplayer: no market price for {:?}", card.name)));
        }
        Ok(price)
    }
}

async fn scrape_market_price(page: &Page, product: &str, card: &Card) -> Result<String, PriceError> {
    let mut last_err = None;
    for query in tcgplayer_queries(card) {
        let target = format!("https://www.tcgplayer.com/search/{product}/product?q={}", query_escape(&query));
        page.goto(target).await.map_err(cdp)?;
        if let Err(e) = poll(page).await {
            last_err = Some(e);
            continue;
        }
        match page.evaluate(TCG_PRICE_EXPRESSION).await.map_err(cdp).and_then(|v| v.into_value::<String>().map_err(cdp)) {
            Ok(price) if !price.trim().is_empty() => return Ok(price),
            Ok(_) => {}
            Err(e) => last_err = Some(e),
        }
    }
    let last = last_err.map(|e| e.msg).unwrap_or_else(|| "no search query".into());
    Err(PriceError::other(format!("tcgplayer: no market price element for {:?}: {last}", card.name)))
}

/// chromedp.Poll with WithPollingTimeout(12s).
async fn poll(page: &Page) -> Result<(), PriceError> {
    let wait = async {
        loop {
            if page.evaluate(TCG_POLL_EXPRESSION).await.map_err(cdp)?.into_value::<bool>().map_err(cdp)? {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(12), wait).await.unwrap_or_else(|_| Err(PriceError::other("waiting for function failed: timeout")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_mappings() {
        for (game, cm, tp) in [("Pokémon", "Pokemon", "pokemon"), ("mtg", "Magic", "magic"), ("one_piece", "OnePiece", "one-piece-card-game"), ("Weiss Schwarz", "WeissSchwarz", "weiss-schwarz"), ("lorcana", "Lorcana", "lorcana"), ("Yu-Gi-Oh!", "YuGiOh", "yugioh")] {
            assert_eq!(cardmarket_game_segment(game).unwrap(), cm, "{game}");
            assert_eq!(tcgplayer_product(game).unwrap(), tp, "{game}");
        }
        assert!(cardmarket_game_segment("").is_err());
    }

    #[test]
    fn parse_cardmarket_price_table() {
        for (input, want) in [("12,34 €", 12.34), ("0,30 €", 0.30), ("10,00 €", 10.0), ("1.234,56 €", 1234.56), ("1.000.000,00 €", 1000000.0), ("5,99", 5.99), ("  7,50 € ", 7.50), ("3,20\u{A0}€", 3.20), ("1.234 €", 1234.0), ("12.345 €", 12345.0)] {
            assert_eq!(parse_cardmarket_price(input).unwrap(), want, "{input}");
        }
        assert!(parse_cardmarket_price("invalid").is_err());
        assert!(parse_cardmarket_price("").is_err());
    }

    #[test]
    fn cardmarket_product_url_handles_missing_set() {
        let c = Card { name: "Charizard".into(), set: "Base Set".into(), ..Default::default() };
        assert_eq!(cardmarket_product_url("https://www.cardmarket.com/", "Pokemon", &c), "https://www.cardmarket.com/en/Pokemon/Products/Singles/Base-Set/Charizard");
        let c = Card { name: "Charizard".into(), ..Default::default() };
        assert_eq!(cardmarket_product_url("https://www.cardmarket.com", "Pokemon", &c), "https://www.cardmarket.com/en/Pokemon/Products/Search?searchString=Charizard");
    }

    #[test]
    fn tcgplayer_queries_prefer_precise_search() {
        let c = Card { name: "Charizard".into(), set_code: "BS".into(), collector_number: "4".into(), ..Default::default() };
        assert_eq!(tcgplayer_queries(&c), vec!["Charizard BS 4", "Charizard BS", "Charizard"]);
        assert_eq!(tcgplayer_queries(&Card { name: "Charizard".into(), ..Default::default() }), vec!["Charizard"]);
        assert!(tcgplayer_queries(&Card::default()).is_empty());
    }

    #[test]
    fn condition_multipliers() {
        assert_eq!(apply_condition_multiplier(10.0, "LP", None), 9.0);
        assert_eq!(apply_condition_multiplier(10.0, "XX", None), 10.0);
        assert_eq!(apply_condition_multiplier(10.0, "NM", Some(&[("NM", 2.0)])), 20.0);
    }
    async fn cardmarket_server(handler: axum::routing::MethodRouter) -> Cardmarket {
        let base = crate::prices::api::tests::serve(axum::Router::new().fallback(handler)).await;
        Cardmarket::new(&base)
    }

    fn card() -> Card {
        Card { name: "Card".into(), set: "Set".into(), game: "pokemon".into(), ..Default::default() }
    }

    #[tokio::test]
    async fn cardmarket_parses_the_price_fixture() {
        let html = r#"<html><body><div class="price-container"><span class="color-primary">1.234,56 €</span></div></body></html>"#;
        let s = cardmarket_server(axum::routing::get(move || async move { axum::response::Html(html) })).await;
        assert_eq!(s.scrape(&card()).await.unwrap(), 1234.56);
        let s = cardmarket_server(axum::routing::get(|| async { axum::response::Html("<html></html>") })).await;
        assert_eq!(s.scrape(&card()).await.unwrap_err().msg, "price element not found for \"Card\"");
    }

    #[tokio::test]
    async fn cardmarket_forbidden_opens_circuit_breaker() {
        use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = n.clone();
        let s = cardmarket_server(axum::routing::get(move || {
            n2.fetch_add(1, Ordering::SeqCst);
            async { (axum::http::StatusCode::FORBIDDEN, "forbidden") }
        }))
        .await;
        for want in ["price source blocked: Cardmarket returned HTTP 403", "price source blocked: Cardmarket temporarily paused after HTTP 403"] {
            let err = s.scrape_with_retry(&card(), 0).await.unwrap_err();
            assert_eq!((err.kind, err.msg.as_str()), (Kind::Blocked, want));
        }
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn cardmarket_429_without_retries_left_fails() {
        let s = cardmarket_server(axum::routing::get(|| async { (axum::http::StatusCode::TOO_MANY_REQUESTS, "slow down") })).await;
        assert_eq!(s.scrape_with_retry(&card(), 0).await.unwrap_err().msg, "Too Many Requests");
    }

    #[tokio::test]
    async fn cardmarket_scrape_stops_waiting_when_cancelled() {
        let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
        let started = Mutex::new(Some(started_tx));
        let started = std::sync::Arc::new(started);
        let s = cardmarket_server(axum::routing::get(move || {
            if let Some(tx) = started.lock().unwrap().take() {
                let _ = tx.send(());
            }
            std::future::pending::<&'static str>()
        }))
        .await;
        let task = tokio::spawn(async move { s.scrape(&card()).await });
        tokio::time::timeout(Duration::from_secs(1), started_rx).await.expect("Cardmarket request did not start").unwrap();
        task.abort(); // context cancellation: dropping the future stops the request
        let err = tokio::time::timeout(Duration::from_secs(1), task).await.expect("scrape did not stop after cancellation").unwrap_err();
        assert!(err.is_cancelled());
    }

    #[test]
    fn browser_context_lost() {
        assert!(is_browser_context_lost("Cannot find context with specified id (-32000)"));
        assert!(!is_browser_context_lost("waiting for function failed: timeout"));
        assert!(is_browser_context_lost("Request timed out."));
    }
    /// Live check against the real sites (needs Chromium):
    /// cargo test -- --ignored --nocapture live_scraper
    #[tokio::test]
    #[ignore]
    async fn live_scraper() {
        let c = Card { name: "Roronoa Zoro".into(), set: "Romance Dawn".into(), set_code: "OP01".into(), collector_number: "OP01-001".into(), game: "one_piece".into(), ..Default::default() };
        let res = fetch(&c, None).await;
        eprintln!("RUST RESULT {res:?}");
        assert!(res.is_ok_and(|(usd, eur)| usd > 0.0 || eur > 0.0), "no source returned a price");
    }
    #[tokio::test]
    async fn cardmarket_rechecks_block_after_waiting_for_its_slot() {
        use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = n.clone();
        let mut s = cardmarket_server(axum::routing::get(move || {
            n2.fetch_add(1, Ordering::SeqCst);
            async { "" }
        }))
        .await;
        s.throttle = true; // the only test that uses the shared CM_SCHEDULE slot
        let slot = Instant::now() + Duration::from_millis(400);
        *CM_SCHEDULE.lock().await = Some(slot);
        let s = Arc::new(s);
        let s2 = s.clone();
        let task = tokio::spawn(async move { s2.scrape(&card()).await });
        tokio::time::sleep(Duration::from_millis(100)).await; // past the first check, waiting for the slot
        *s.blocked_until.lock().unwrap() = Some(Instant::now() + Duration::from_secs(60));
        assert_eq!(task.await.unwrap().unwrap_err().kind, Kind::Blocked);
        assert_eq!(n.load(Ordering::SeqCst), 0, "a blocked scrape must not send");
        assert_eq!(*CM_SCHEDULE.lock().await, Some(slot), "a blocked scrape must not advance the slot");
    }

    #[test]
    fn fetch_joins_cancellation_first() {
        let errs = [PriceError::new(Kind::Blocked, "b"), PriceError::deadline()];
        let err = join_errors(&errs);
        assert_eq!(join_errors(&[PriceError::new(Kind::Blocked, "b"), PriceError::other("x")]).kind, Kind::Blocked);
        assert_eq!((err.kind, err.msg.as_str()), (Kind::Cancelled, "b\ncontext deadline exceeded"));
    }

    #[test]
    fn german_thousands_dot_rejects_malformed_decimals() {
        assert!(is_german_thousands_dot("1.234"));
        assert!(is_german_thousands_dot("12.345.678"));
        assert!(!is_german_thousands_dot("0.123"));
        assert!(!is_german_thousands_dot("1234.567"));
        assert!(!is_german_thousands_dot("1.23"));
    }
}
