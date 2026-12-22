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

//! internal/service/price_service.go: on-demand lookups with a short cache and
//! one in-flight request per card.
use super::{PriceClient, PriceError, normalize_game, valid_price};
use crate::models::Card;
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::watch;

pub const DEFAULT_RESOLVE_TIMEOUT: Duration = Duration::from_secs(8);
pub const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(15 * 60);
const MAX_CACHE_ENTRIES: usize = 4_096;

/// PriceQuote.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Quote {
    pub usd: f64,
    pub eur: f64,
    pub source: String,
    pub cached: bool,
}

type Outcome = Option<Result<Quote, String>>;

pub struct PriceService {
    clients: HashMap<String, Vec<PriceClient>>,
    pub timeout: Duration,
    pub ttl: Duration,
    cache: Mutex<HashMap<String, (Quote, Instant)>>,
    calls: Mutex<HashMap<String, watch::Receiver<Outcome>>>,
}

/// The service the handler uses (Go: services.priceService over defaultPriceClients).
pub static SERVICE: LazyLock<PriceService> = LazyLock::new(|| PriceService::new(super::api::default_clients()));

/// Removes the in-flight entry even when the owning request is dropped; the
/// waiters then see a closed channel instead of hanging.
struct CallGuard<'a> {
    svc: &'a PriceService,
    key: String,
    tx: Option<watch::Sender<Outcome>>,
}

impl Drop for CallGuard<'_> {
    fn drop(&mut self) {
        // Only an abandoned call still owns its sender; a finished one already removed itself.
        if self.tx.take().is_some() {
            self.svc.calls.lock().unwrap().remove(&self.key);
        }
    }
}

impl PriceService {
    /// NewPriceService: chains keyed by normalized game, "*" for the rest.
    pub fn new<S: AsRef<str>>(clients: Vec<(S, Vec<PriceClient>)>) -> Self {
        let clients = clients.into_iter().filter(|(_, c)| !c.is_empty()).map(|(g, c)| (normalize_game(g.as_ref()), c)).collect();
        PriceService { clients, timeout: DEFAULT_RESOLVE_TIMEOUT, ttl: DEFAULT_CACHE_TTL, cache: Mutex::default(), calls: Mutex::default() }
    }

    /// Resolve.
    pub async fn resolve(&self, card: &Card) -> Result<Quote, String> {
        let key = cache_key(card);
        if let Some(q) = self.cached(&key) {
            return Ok(q);
        }
        let mut tx = None;
        for attempt in 0..2 {
            let waiting = {
                let mut calls = self.calls.lock().unwrap();
                match calls.get(&key) {
                    Some(rx) => Err(rx.clone()),
                    None => {
                        let (s, rx) = watch::channel(None);
                        calls.insert(key.clone(), rx);
                        Ok(s)
                    }
                }
            };
            match waiting {
                Ok(s) => {
                    tx = Some(s);
                    break;
                }
                Err(mut rx) => match rx.wait_for(Option::is_some).await {
                    Ok(v) => return v.clone().unwrap(),
                    Err(_) if attempt == 0 => continue,
                    Err(_) => return Err("context canceled".into()),
                },
            }
        }
        let Some(tx) = tx else { return Err("context canceled".into()) };
        let mut guard = CallGuard { svc: self, key: key.clone(), tx: Some(tx) };
        let res = self.fetch(card).await;
        if let Ok(q) = &res
            && (q.usd > 0.0 || q.eur > 0.0)
            && !self.ttl.is_zero()
        {
            let now = Instant::now();
            let mut cache = self.cache.lock().unwrap();
            if cache.len() >= MAX_CACHE_ENTRIES {
                cache.retain(|_, (_, exp)| now <= *exp);
                while cache.len() >= MAX_CACHE_ENTRIES {
                    if let Some(oldest) = cache.iter().min_by_key(|(_, (_, exp))| *exp).map(|(k, _)| k.clone()) {
                        cache.remove(&oldest);
                    } else {
                        break;
                    }
                }
            }
            cache.insert(key, (q.clone(), now + self.ttl));
        }
        if let Some(tx) = guard.tx.take() {
            self.calls.lock().unwrap().remove(&guard.key);
            let _ = tx.send(Some(res.clone()));
        }
        res
    }

    fn cached(&self, key: &str) -> Option<Quote> {
        let mut cache = self.cache.lock().unwrap();
        match cache.get(key) {
            Some((q, exp)) if Instant::now() <= *exp => Some(Quote { cached: true, ..q.clone() }),
            Some(_) => {
                cache.remove(key);
                None
            }
            None => None,
        }
    }

    async fn fetch(&self, card: &Card) -> Result<Quote, String> {
        let clients = self.clients.get(&normalize_game(&card.game)).or_else(|| self.clients.get("*"));
        let Some(clients) = clients else {
            return Err(format!("no price source configured for game {:?}", card.game));
        };
        let timeout = if self.timeout.is_zero() { DEFAULT_RESOLVE_TIMEOUT } else { self.timeout };
        let deadline = tokio::time::Instant::now() + timeout;
        let mut quote = Quote::default();
        let mut errs: Vec<PriceError> = Vec::new();
        for client in clients {
            let res = client.fetch_until(card, deadline).await;
            let (usd, eur) = match res {
                Ok(v) => v,
                Err(e) => {
                    errs.push(e);
                    continue;
                }
            };
            if quote.usd <= 0.0 && valid_price(usd) {
                quote.usd = usd;
                quote.source = client.source_name().into();
            }
            if quote.eur <= 0.0 && valid_price(eur) {
                quote.eur = eur;
                quote.source = client.source_name().into();
            }
            if quote.usd > 0.0 && quote.eur > 0.0 {
                return Ok(quote);
            }
        }
        if quote.usd <= 0.0 && quote.eur <= 0.0 {
            if !errs.is_empty() {
                return Err(super::join(&errs).msg);
            }
            return Err(format!("no price found for {:?}", card.name));
        }
        Ok(quote)
    }
}

/// priceCacheKey.
fn cache_key(card: &Card) -> String {
    let id = card.id.trim();
    if !id.is_empty() {
        return id.to_string();
    }
    format!("{}|{}", card.name.trim().to_lowercase(), card.set.trim().to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    fn counting(usd: f64, eur: f64, err: Option<&'static str>) -> (PriceClient, Arc<AtomicUsize>) {
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = n.clone();
        let c = PriceClient::Mock(Arc::new(move |_| {
            n2.fetch_add(1, Ordering::SeqCst);
            match err {
                Some(e) => Err(PriceError::other(e)),
                None => Ok((usd, eur)),
            }
        }));
        (c, n)
    }

    fn card() -> Card {
        Card { id: "card-1".into(), name: "Card".into(), game: "pokemon".into(), ..Default::default() }
    }

    #[tokio::test]
    async fn falls_back_to_later_clients() {
        let (failing, f) = counting(0.0, 0.0, Some("source down"));
        let (working, w) = counting(4.5, 3.75, None);
        let q = PriceService::new(vec![("*", vec![failing, working])]).resolve(&card()).await.unwrap();
        assert_eq!((q.usd, q.eur), (4.5, 3.75));
        assert_eq!((f.load(Ordering::SeqCst), w.load(Ordering::SeqCst)), (1, 1));
    }

    #[tokio::test]
    async fn caches_quotes() {
        let (c, n) = counting(2.0, 1.5, None);
        let s = PriceService::new(vec![("*", vec![c])]);
        assert!(!s.resolve(&card()).await.unwrap().cached);
        assert!(s.resolve(&card()).await.unwrap().cached);
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn reports_missing_prices() {
        let (c, _) = counting(0.0, 0.0, None);
        assert!(PriceService::new(vec![("*", vec![c])]).resolve(&card()).await.is_err());
    }

    #[tokio::test]
    async fn normalizes_game_chains() {
        let (p, _) = counting(0.0, 9.0, None);
        let (o, n) = counting(1.0, 0.0, None);
        let q = PriceService::new(vec![("Pokemon", vec![p]), ("*", vec![o])]).resolve(&card()).await.unwrap();
        assert_eq!(q.eur, 9.0);
        assert_eq!(n.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn cache_evicts_oldest_when_at_capacity() {
        let (c, _) = counting(5.0, 4.0, None);
        let svc = PriceService::new(vec![("*", vec![c])]);
        let now = Instant::now();
        {
            let mut cache = svc.cache.lock().unwrap();
            for i in 0..MAX_CACHE_ENTRIES {
                cache.insert(format!("k{i}"), (Quote { usd: 1.0, ..Default::default() }, now + Duration::from_secs(60 + i as u64)));
            }
        }
        svc.resolve(&card()).await.unwrap();
        let cache = svc.cache.lock().unwrap();
        assert_eq!(cache.len(), MAX_CACHE_ENTRIES);
        assert!(!cache.contains_key("k0"));
        assert!(cache.contains_key("card-1"));
    }
}
