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

//! internal/service/fx.go: USD -> EUR from the ECB reference rate (Frankfurter).
use super::{DEFAULT_MAX_JSON_BYTES, PriceError, fetch_json};
use serde::Deserialize;
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

/// frankfurterEURRate: caches a good rate for TTL and a failure for NegativeTTL.
pub struct EurRate {
    pub base_url: String,
    pub ttl: Duration,
    pub negative_ttl: Duration,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    rate: f64,
    fetched: Option<Instant>,
    failed_at: Option<Instant>,
    last_err: Option<String>,
}

#[derive(Deserialize, Default)]
struct Payload {
    #[serde(default)]
    rates: Option<HashMap<String, Option<f64>>>,
}

impl EurRate {
    /// NewFrankfurterEURRate.
    pub fn new() -> Self {
        Self::with(String::from("https://api.frankfurter.app"), Duration::from_secs(6 * 3600), Duration::from_secs(60))
    }

    pub fn with(base_url: String, ttl: Duration, negative_ttl: Duration) -> Self {
        EurRate { base_url, ttl, negative_ttl, state: Mutex::new(State::default()) }
    }

    /// USDEUR.
    pub async fn usd_eur(&self) -> Result<f64, PriceError> {
        let ttl = if self.ttl.is_zero() { Duration::from_secs(6 * 3600) } else { self.ttl };
        let neg = if self.negative_ttl.is_zero() { Duration::from_secs(60) } else { self.negative_ttl };
        {
            let s = self.state.lock().unwrap();
            if s.rate > 0.0 && s.fetched.is_some_and(|t| t.elapsed() < ttl) {
                return Ok(s.rate);
            }
            if s.failed_at.is_some_and(|t| t.elapsed() < neg) {
                if s.rate > 0.0 {
                    return Ok(s.rate);
                }
                return Err(PriceError::other(s.last_err.clone().unwrap_or_else(|| "fx usd->eur: temporarily unavailable".into())));
            }
        }
        let base = self.base_url.trim_end_matches('/');
        let base = if base.is_empty() { "https://api.frankfurter.app" } else { base };
        // The request runs without the lock, like Go.
        let fetched = fetch_json::<Option<Payload>>(&format!("{base}/latest?from=USD&to=EUR"), None, DEFAULT_MAX_JSON_BYTES).await;
        let mut s = self.state.lock().unwrap();
        let rate = match fetched {
            Err(e) => {
                s.failed_at = Some(Instant::now());
                s.last_err = Some(format!("fx usd->eur: {e}"));
                return if s.rate > 0.0 { Ok(s.rate) } else { Err(PriceError::other(s.last_err.clone().unwrap())) };
            }
            Ok(p) => p.and_then(|p| p.rates).and_then(|r| r.get("EUR").copied().flatten()).unwrap_or(0.0),
        };
        if rate <= 0.0 {
            s.failed_at = Some(Instant::now());
            s.last_err = Some("fx usd->eur: no EUR rate in response".into());
            return if s.rate > 0.0 { Ok(s.rate) } else { Err(PriceError::other(s.last_err.clone().unwrap())) };
        }
        *s = State { rate, fetched: Some(Instant::now()), failed_at: None, last_err: None };
        Ok(rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prices::api::tests::serve;
    use axum::{Router, http::StatusCode, routing::get};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    #[tokio::test]
    async fn reads_and_caches_the_rate() {
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = n.clone();
        let base = serve(Router::new().route("/latest", get(move |q: axum::extract::RawQuery| {
            n2.fetch_add(1, Ordering::SeqCst);
            async move {
                assert_eq!(q.0.as_deref(), Some("from=USD&to=EUR"));
                r#"{"amount":1.0,"base":"USD","date":"2026-11-02","rates":{"EUR":0.89158}}"#
            }
        })))
        .await;
        let p = EurRate::with(base, Duration::from_secs(3600), Duration::ZERO);
        assert_eq!(p.usd_eur().await.unwrap(), 0.89158);
        p.usd_eur().await.unwrap();
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn falls_back_to_the_last_known_rate() {
        let failing = Arc::new(AtomicBool::new(false));
        let f2 = failing.clone();
        let base = serve(Router::new().route("/latest", get(move || {
            let f = f2.load(Ordering::SeqCst);
            async move { if f { (StatusCode::SERVICE_UNAVAILABLE, "down") } else { (StatusCode::OK, r#"{"rates":{"EUR":0.9}}"#) } }
        })))
        .await;
        let p = EurRate::with(base, Duration::from_nanos(1), Duration::ZERO);
        p.usd_eur().await.unwrap();
        failing.store(true, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(2)).await;
        assert_eq!(p.usd_eur().await.unwrap(), 0.9);
    }

    #[tokio::test]
    async fn negative_cache_limits_probing() {
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = n.clone();
        let base = serve(Router::new().route("/latest", get(move || {
            n2.fetch_add(1, Ordering::SeqCst);
            async { (StatusCode::SERVICE_UNAVAILABLE, "down") }
        })))
        .await;
        let p = EurRate::with(base, Duration::from_secs(3600), Duration::from_secs(3600));
        assert!(p.usd_eur().await.is_err());
        assert!(p.usd_eur().await.is_err());
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn without_any_rate_fails() {
        let base = serve(Router::new().route("/latest", get(|| async { r#"{"rates":{}}"# }))).await;
        assert!(EurRate::with(base, Duration::from_secs(3600), Duration::ZERO).usd_eur().await.is_err());
    }
}
