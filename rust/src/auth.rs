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

//! internal/auth: session cookie handling, auth middleware, rate limits, the
//! login failure limiter, trusted-proxy client addresses and bcrypt.
use crate::{
    app::App,
    session::Session,
    web::{GoCookie, cookie, http_error, set_cookie},
};
use axum::{
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::Response,
};
use ipnet::IpNet;
use std::{
    collections::{HashMap, VecDeque},
    net::IpAddr,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

pub const SESSION_COOKIE: &str = "session";
pub const MIN_PASSWORD_LENGTH: usize = 12;
const BCRYPT_COST: u32 = 12;

/// The authenticated user id, set by the auth middlewares.
#[derive(Clone)]
pub struct UserId(pub String);

/// The client address after trusted-proxy resolution (Go's r.RemoteAddr).
#[derive(Clone)]
pub struct ClientAddr(pub String);

// ---------- passwords ----------

pub fn validate_new_password(pw: &str) -> bool {
    pw.chars().count() >= MIN_PASSWORD_LENGTH
}

static BCRYPT_SLOTS: LazyLock<tokio::sync::Semaphore> = LazyLock::new(|| {
    let n = std::thread::available_parallelism().map(|n| n.get().clamp(2, 8)).unwrap_or(4);
    tokio::sync::Semaphore::new(n)
});

/// bcrypt at Go's cost and version. Err(true) when the password exceeds 72 bytes.
pub async fn hash_password(pw: String) -> Result<String, bool> {
    let Ok(_permit) = BCRYPT_SLOTS.acquire().await else { return Err(false) };
    tokio::task::spawn_blocking(move || match bcrypt::non_truncating_hash_with_result(pw, BCRYPT_COST) {
        Ok(parts) => Ok(parts.format_for_version(bcrypt::Version::TwoA)),
        Err(bcrypt::BcryptError::Truncation(_)) => Err(true),
        Err(_) => Err(false),
    })
    .await
    .unwrap_or(Err(false))
}

pub async fn check_password(pw: String, hash: String) -> bool {
    let Ok(_permit) = BCRYPT_SLOTS.acquire().await else { return false };
    tokio::task::spawn_blocking(move || bcrypt::verify(pw, &hash).unwrap_or(false)).await.unwrap_or(false)
}

static DUMMY_HASH: LazyLock<String> = LazyLock::new(|| bcrypt::hash_with_result("rcard-dummy-password", BCRYPT_COST).map(|p| p.format_for_version(bcrypt::Version::TwoA)).unwrap_or_default());

/// Spends one bcrypt check so unknown accounts take as long as known ones.
pub async fn equalize_password_check(pw: String) {
    let hash = tokio::task::spawn_blocking(|| DUMMY_HASH.clone()).await.unwrap_or_default();
    check_password(pw, hash).await;
}

// ---------- sessions ----------

/// The decoded session cookie: Ok(None) when absent, Err when present but invalid.
pub fn read_session(app: &App, headers: &HeaderMap) -> Result<Option<Session>, ()> {
    match cookie(headers, SESSION_COOKIE) {
        None => Ok(None),
        Some(v) => app.codec.decode(&v, crate::securecookie::now()).map(Some).ok_or(()),
    }
}

/// Writes the session cookie. max_age: >0 persistent, 0 browser session, <0 expired.
pub fn save_session(headers: &mut HeaderMap, app: &App, s: &Session, max_age: i64, _login_options: bool) {
    let value = if max_age < 0 { String::new() } else { app.codec.encode(s, crate::securecookie::now()) };
    set_cookie(
        headers,
        &GoCookie {
            name: SESSION_COOKIE,
            value: &value,
            path: Some("/"),
            max_age: (max_age != 0).then_some(max_age),
            http_only: true,
            secure: app.cfg.secure_cookies,
            same_site: Some("Lax"),
        },
    );
}

/// Clears any session cookie sent by the client (including undecodable or rotated ones).
fn expire_session(app: &App, req_headers: &HeaderMap, res_headers: &mut HeaderMap) {
    if cookie(req_headers, SESSION_COOKIE).is_some() {
        save_session(res_headers, app, &Session::default(), -1, false);
    }
}

enum AuthError {
    Invalid,
    Unavailable,
}

async fn authenticate(app: &App, headers: &HeaderMap) -> Result<String, AuthError> {
    let db = app.db.as_ref().ok_or(AuthError::Unavailable)?;
    let s = read_session(app, headers).map_err(|_| AuthError::Invalid)?.ok_or(AuthError::Invalid)?;
    if s.user_id.is_empty() {
        return Err(AuthError::Invalid);
    }
    let current: Option<i64> = sqlx::query_scalar("SELECT COALESCE(session_version, 0)::bigint FROM users WHERE id = $1::uuid")
        .bind(&s.user_id)
        .fetch_optional(db)
        .await
        .map_err(|e| {
            crate::log::error("auth: session validation failed", &[("error", &e.to_string())]);
            AuthError::Unavailable
        })?;
    match current {
        Some(v) if v == s.version => Ok(s.user_id),
        _ => Err(AuthError::Invalid),
    }
}

/// auth.RevokeSession: bumps session_version when the cookie's version is current.
pub async fn revoke_session(app: &App, headers: &HeaderMap) -> Result<(), sqlx::Error> {
    let (Some(db), Ok(Some(s))) = (app.db.as_ref(), read_session(app, headers)) else { return Ok(()) };
    if s.user_id.is_empty() {
        return Ok(());
    }
    sqlx::query("UPDATE users SET session_version = COALESCE(session_version, 0) + 1 WHERE id = $1::uuid AND COALESCE(session_version, 0) = $2")
        .bind(&s.user_id)
        .bind(s.version)
        .execute(db)
        .await
        .map(|_| ())
}

async fn auth_layer(app: App, mut req: Request, next: Next, api: bool) -> Response {
    match authenticate(&app, req.headers()).await {
        Ok(uid) => {
            req.extensions_mut().insert(UserId(uid));
            next.run(req).await
        }
        Err(AuthError::Invalid) => {
            let mut res = if api { http_error(StatusCode::UNAUTHORIZED, "Unauthorized") } else { crate::web::redirect(req.method(), "/auth", StatusCode::SEE_OTHER) };
            expire_session(&app, req.headers(), res.headers_mut());
            res
        }
        Err(AuthError::Unavailable) => http_error(StatusCode::SERVICE_UNAVAILABLE, "Authentication service unavailable"),
    }
}

/// auth.Middleware: redirect to /auth without a valid session.
pub async fn require_user(State(app): State<App>, req: Request, next: Next) -> Response {
    auth_layer(app, req, next, false).await
}

/// auth.APIAuthMiddleware: 401 without a valid session.
pub async fn require_api_user(State(app): State<App>, req: Request, next: Next) -> Response {
    auth_layer(app, req, next, true).await
}

/// auth.AdminMiddleware.
pub async fn require_admin(State(app): State<App>, req: Request, next: Next) -> Response {
    let uid = req.extensions().get::<UserId>().map(|u| u.0.clone()).unwrap_or_default();
    let is_admin = match (&app.db, uid.is_empty()) {
        (Some(db), false) => sqlx::query_scalar::<_, bool>("SELECT COALESCE(is_admin, FALSE) FROM users WHERE id = $1::uuid").bind(&uid).fetch_one(db).await.unwrap_or(false),
        _ => false,
    };
    if !is_admin {
        crate::log::warn("auth: non-admin user attempted admin action", &[("user_id", &uid)]);
        return http_error(StatusCode::FORBIDDEN, "Forbidden");
    }
    next.run(req).await
}

// ---------- rate limits ----------

/// golang.org/x/time/rate.Limiter.Allow (token bucket starting full).
struct Bucket {
    tokens: f64,
    last: Instant,
    seen: Instant,
}

const MAX_LIMITER_ENTRIES: usize = 10_000;
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);

struct LimitersState {
    map: HashMap<String, Bucket>,
    last_sweep: Instant,
}

pub struct Limiters {
    rate: f64,
    burst: f64,
    state: Mutex<LimitersState>,
}

impl Limiters {
    pub fn from_env(rate_var: &str, burst_var: &str, rate: f64, burst: u32) -> Limiters {
        let rate = std::env::var(rate_var).ok().and_then(|v| v.parse::<f64>().ok()).filter(|v| *v > 0.0 && v.is_finite()).unwrap_or(rate);
        let burst = std::env::var(burst_var).ok().and_then(|v| v.parse::<u32>().ok()).filter(|v| *v > 0).unwrap_or(burst);
        Limiters { rate, burst: burst as f64, state: Mutex::new(LimitersState { map: HashMap::new(), last_sweep: Instant::now() }) }
    }

    pub fn allow(&self, key: &str) -> bool {
        let now = Instant::now();
        let mut s = self.state.lock().unwrap();
        if s.map.len() >= MAX_LIMITER_ENTRIES && !s.map.contains_key(key) {
            if now.duration_since(s.last_sweep) >= SWEEP_INTERVAL {
                s.last_sweep = now;
                s.map.retain(|_, b| now.duration_since(b.seen) < Duration::from_secs(3600));
                if s.map.len() >= MAX_LIMITER_ENTRIES {
                    s.map.retain(|_, b| now.duration_since(b.seen) < Duration::from_secs(60));
                }
            }
            if s.map.len() >= MAX_LIMITER_ENTRIES {
                // Avoid unbounded growth when >10k distinct keys arrive within 60s.
                let oldest = s.map.iter().min_by_key(|(_, b)| b.seen).map(|(k, _)| k.clone());
                if let Some(k) = oldest {
                    s.map.remove(&k);
                }
            }
        }
        let b = s.map.entry(key.to_string()).or_insert(Bucket { tokens: self.burst, last: now, seen: now });
        b.tokens = (b.tokens + now.duration_since(b.last).as_secs_f64() * self.rate).min(self.burst);
        b.last = now;
        b.seen = now;
        if b.tokens >= 1.0 {
            b.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod retry_after_tests {
    use super::Limiters;

    #[test]
    fn retry_after_covers_slow_refill() {
        let l = |rate| Limiters { rate, burst: 1.0, state: std::sync::Mutex::new(super::LimitersState { map: Default::default(), last_sweep: std::time::Instant::now() }) };
        assert_eq!(l(0.1).retry_after(30), 30);
        assert_eq!(l(0.01).retry_after(30), 100);
        assert_eq!(l(0.2).retry_after(5), 5);
    }
}

pub struct RateLimits {
    pub global: Limiters,
    pub scan: Limiters,
    pub auth: Limiters,
}

impl RateLimits {
    pub fn from_env() -> RateLimits {
        RateLimits {
            global: Limiters::from_env("RATE_LIMIT", "BURST_LIMIT", 1.0, 5),
            scan: Limiters::from_env("SCAN_RATE_LIMIT", "SCAN_BURST_LIMIT", 0.2, 2),
            auth: Limiters::from_env("AUTH_RATE_LIMIT", "AUTH_BURST_LIMIT", 0.1, 5),
        }
    }
}

/// limiterKey: IPv6 clients share a /64 bucket.
pub fn limiter_key(ip: &str) -> String {
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V6(v6)) if v6.to_ipv4_mapped().is_none() => {
            let net = ipnet::Ipv6Net::new(v6, 64).map(|n| n.trunc()).ok();
            net.map(|n| format!("{}/64", n.addr())).unwrap_or_else(|| ip.to_string())
        }
        _ => ip.to_string(),
    }
}

/// auth.clientIP: r.RemoteAddr without its port.
pub fn client_addr(req: &Request) -> String {
    let a = req.extensions().get::<ClientAddr>().map(|c| c.0.clone()).unwrap_or_default();
    match a.parse::<std::net::SocketAddr>() {
        Ok(sa) => sa.ip().to_string(),
        Err(_) => a,
    }
}

/// auth.ClientIP.
pub fn client_ip(req: &Request) -> String {
    limiter_key(&client_addr(req))
}

fn too_many(retry: Option<u64>) -> Response {
    let mut res = http_error(StatusCode::TOO_MANY_REQUESTS, "Too Many Requests");
    if let Some(r) = retry {
        res.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(r));
    }
    res
}

impl Limiters {
    /// Seconds until an empty bucket holds a token again, never below `floor`.
    fn retry_after(&self, floor: u64) -> u64 {
        ((1.0 / self.rate).ceil() as u64).max(floor)
    }
}

pub async fn rate_limit(State(app): State<App>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let sw_read = path == "/sw.js" && (req.method() == axum::http::Method::GET || req.method() == axum::http::Method::HEAD);
    if path.starts_with("/static/") || sw_read || path == "/health/live" {
        return next.run(req).await;
    }
    let ip = client_addr(&req);
    if !app.limits.global.allow(&limiter_key(&ip)) {
        crate::log::warn("auth: rate limit exceeded", &[("ip", &ip)]);
        return too_many(None);
    }
    next.run(req).await
}

pub async fn scan_rate_limit(State(app): State<App>, req: Request, next: Next) -> Response {
    let ip = client_addr(&req);
    if !app.limits.scan.allow(&limiter_key(&ip)) {
        crate::log::warn("auth: scan rate limit exceeded", &[("ip", &ip)]);
        return too_many(Some(app.limits.scan.retry_after(5)));
    }
    next.run(req).await
}

pub async fn auth_rate_limit(State(app): State<App>, req: Request, next: Next) -> Response {
    let ip = client_addr(&req);
    if !app.limits.auth.allow(&limiter_key(&ip)) {
        crate::log::warn("auth: auth endpoint rate limit exceeded", &[("ip", &ip), ("path", req.uri().path())]);
        return too_many(Some(app.limits.auth.retry_after(30)));
    }
    next.run(req).await
}

// ---------- login failure limiter ----------

const LOGIN_WINDOW: Duration = Duration::from_secs(15 * 60);
const MAX_LOGIN_FAILURES: u32 = 10;
const MAX_IP_LOGIN_FAILURES: u32 = 100;
const MAX_TRACKED: usize = 100_000;

struct Tracker {
    entries: HashMap<String, (u32, Instant)>,
    /// Keys in insertion/reset order; stale or removed entries are skipped lazily on eviction.
    order: VecDeque<String>,
    last_sweep: Instant,
    limit: u32,
}

impl Tracker {
    fn new(limit: u32) -> Tracker {
        Tracker { entries: HashMap::new(), order: VecDeque::new(), last_sweep: Instant::now(), limit }
    }
    fn locked(&self, key: &str, now: Instant) -> bool {
        matches!(self.entries.get(key), Some((n, start)) if now.duration_since(*start) <= LOGIN_WINDOW && *n >= self.limit)
    }
    fn record(&mut self, key: &str, now: Instant) {
        if let Some((n, start)) = self.entries.get_mut(key) {
            if now.duration_since(*start) > LOGIN_WINDOW {
                *n = 1;
                *start = now;
                self.order.retain(|k| k != key);
                self.order.push_back(key.to_string());
            } else {
                *n += 1;
            }
            return;
        }
        if self.entries.len() >= MAX_TRACKED {
            if now.duration_since(self.last_sweep) >= SWEEP_INTERVAL {
                self.last_sweep = now;
                self.entries.retain(|_, (_, s)| now.duration_since(*s) <= LOGIN_WINDOW);
                let live: std::collections::HashSet<&String> = self.entries.keys().collect();
                self.order.retain(|k| live.contains(k));
            }
            while self.entries.len() >= MAX_TRACKED {
                if let Some(old) = self.order.pop_front() {
                    if let Some((n, start)) = self.entries.get(&old)
                        && (*n < self.limit || now.duration_since(*start) > LOGIN_WINDOW)
                    {
                        self.entries.remove(&old);
                    }
                } else {
                    if let Some(any_key) = self.entries.keys().next().cloned() {
                        self.entries.remove(&any_key);
                    }
                    break;
                }
            }
        }
        self.entries.insert(key.to_string(), (1, now));
        self.order.push_back(key.to_string());
    }
    fn reset(&mut self, key: &str) {
        self.entries.remove(key);
        self.order.retain(|k| k != key);
    }
}

pub struct LoginLimiter {
    inner: Mutex<(Tracker, Tracker)>,
}

impl Default for LoginLimiter {
    fn default() -> Self {
        LoginLimiter { inner: Mutex::new((Tracker::new(MAX_LOGIN_FAILURES), Tracker::new(MAX_IP_LOGIN_FAILURES))) }
    }
}

fn pair_key(ip: &str, email: &str) -> String {
    format!("{ip}\0{}", email.trim().to_lowercase())
}

impl LoginLimiter {
    pub fn allowed(&self, email: &str, ip: &str) -> bool {
        let now = Instant::now();
        let g = self.inner.lock().unwrap();
        !(!ip.is_empty() && g.1.locked(ip, now)) && !g.0.locked(&pair_key(ip, email), now)
    }
    pub fn record(&self, email: &str, ip: &str) {
        let now = Instant::now();
        let mut g = self.inner.lock().unwrap();
        g.0.record(&pair_key(ip, email), now);
        if !ip.is_empty() {
            g.1.record(ip, now);
        }
    }
    pub fn reset(&self, email: &str, ip: &str) {
        self.inner.lock().unwrap().0.reset(&pair_key(ip, email));
    }
}

// ---------- trusted proxies ----------

const DEFAULT_TRUSTED: &str = "127.0.0.0/8,::1/128,10.0.0.0/8,172.16.0.0/12,192.168.0.0/16,fc00::/7";
const DEFAULT_CLOUDFLARE: &str = "173.245.48.0/20,103.21.244.0/22,103.22.200.0/22,103.31.4.0/22,141.101.64.0/18,108.162.192.0/18,190.93.240.0/20,188.114.96.0/20,197.234.240.0/22,198.41.128.0/17,162.158.0.0/15,104.16.0.0/13,104.24.0.0/14,172.64.0.0/13,131.0.72.0/22,2400:cb00::/32,2606:4700::/32,2803:f800::/32,2405:b500::/32,2405:8100::/32,2a06:98c0::/29,2c0f:f248::/32";

pub fn parse_proxies(value: &str) -> Vec<IpNet> {
    let value = if value.trim().is_empty() { DEFAULT_TRUSTED } else { value };
    value
        .split(',')
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .filter_map(|e| match e.parse::<IpAddr>() {
            Ok(ip) => Some(IpNet::from(ip)),
            Err(_) => e.parse::<IpNet>().map(|n| n.trunc()).map_err(|_| crate::log::warn("auth: ignoring invalid TRUSTED_PROXIES entry", &[("entry", e)])).ok(),
        })
        .collect()
}

fn trusted(ip: Option<IpAddr>, nets: &[IpNet]) -> bool {
    let Some(ip) = ip else { return false };
    let ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    };
    nets.iter().any(|n| n.contains(&ip))
}

fn header_ip(v: &str) -> Option<String> {
    v.trim().parse::<IpAddr>().ok().map(go_ip_string)
}

/// net.IP.String: IPv4-mapped IPv6 prints as IPv4.
fn go_ip_string(ip: IpAddr) -> String {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(|v4| v4.to_string()).unwrap_or_else(|| v6.to_string()),
        v4 => v4.to_string(),
    }
}

fn forwarded_client_ip(xff: &str, nets: &[IpNet]) -> Option<String> {
    let mut xff = xff;
    loop {
        let (rest, hop) = match xff.rfind(',') {
            Some(i) => (Some(&xff[..i]), &xff[i + 1..]),
            None => (None, xff),
        };
        let ip = hop.trim().parse::<IpAddr>().ok()?;
        if !trusted(Some(ip), nets) || rest.is_none() {
            return Some(go_ip_string(ip));
        }
        xff = rest.unwrap();
    }
}

pub struct ProxyConfig {
    trust_proxy: bool,
    trust_cf: bool,
    trusted: Vec<IpNet>,
    cloudflare: Vec<IpNet>,
}

impl ProxyConfig {
    pub fn is_trusted_peer(&self, peer: &str) -> bool {
        let peer_ip = peer.parse::<IpAddr>().ok();
        trusted(peer_ip, &self.trusted) || (self.trust_cf && trusted(peer_ip, &self.cloudflare))
    }

    pub fn from_env() -> ProxyConfig {
        let env = |k: &str| std::env::var(k).unwrap_or_default();
        let cf_env = env("CLOUDFLARE_PROXIES");
        let mut cloudflare = if cf_env.trim().is_empty() { vec![] } else { parse_proxies(&cf_env) };
        if cloudflare.is_empty() {
            cloudflare = parse_proxies(DEFAULT_CLOUDFLARE);
        }
        ProxyConfig { trust_proxy: env("TRUST_PROXY") == "true", trust_cf: env("TRUST_CLOUDFLARE") == "true", trusted: parse_proxies(&env("TRUSTED_PROXIES")), cloudflare }
    }

    /// The client address for a request from `peer` (ProxyMiddleware).
    pub fn resolve(&self, peer: &str, headers: &HeaderMap) -> Option<String> {
        let peer_ip = peer.parse::<IpAddr>().ok();
        let get = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("");
        let mut real = None;
        if self.trust_cf && (trusted(peer_ip, &self.cloudflare) || trusted(peer_ip, &self.trusted)) {
            real = header_ip(get("cf-connecting-ip"));
        }
        if real.is_none() && self.trust_proxy && trusted(peer_ip, &self.trusted) {
            let xff: Vec<&str> = headers.get_all("x-forwarded-for").iter().filter_map(|v| v.to_str().ok()).collect();
            real = if !xff.is_empty() && !xff.join(",").is_empty() { forwarded_client_ip(&xff.join(","), &self.trusted) } else { header_ip(get("x-real-ip")) };
        }
        real
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwarded_for_walks_back_over_trusted_hops() {
        let nets = parse_proxies("");
        assert_eq!(forwarded_client_ip("203.0.113.9, 10.0.0.2", &nets).as_deref(), Some("203.0.113.9"));
        assert_eq!(forwarded_client_ip("10.0.0.3, 10.0.0.2", &nets).as_deref(), Some("10.0.0.3"));
        assert_eq!(forwarded_client_ip("bogus, 10.0.0.2", &nets), None);
        assert_eq!(limiter_key("2001:db8:1:2:3:4:5:6"), "2001:db8:1:2::/64");
        assert_eq!(limiter_key("198.51.100.7"), "198.51.100.7");
    }

    #[test]
    fn proxy_headers_only_from_trusted_peers() {
        let p = ProxyConfig { trust_proxy: true, trust_cf: false, trusted: parse_proxies(""), cloudflare: vec![] };
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.9"));
        assert_eq!(p.resolve("10.1.2.3", &h).as_deref(), Some("203.0.113.9"));
        assert_eq!(p.resolve("198.51.100.1", &h), None);
    }

    #[test]
    fn login_limiter_locks_after_ten_failures() {
        let l = LoginLimiter::default();
        for _ in 0..10 {
            assert!(l.allowed("A@x", "1.2.3.4"));
            l.record("a@x", "1.2.3.4");
        }
        assert!(!l.allowed("a@x", "1.2.3.4"));
        assert!(l.allowed("a@x", "1.2.3.5"));
        l.reset("a@x", "1.2.3.4");
        assert!(l.allowed("a@x", "1.2.3.4"));
        assert!(l.inner.lock().unwrap().0.order.is_empty());

        let mut t = Tracker::new(MAX_LOGIN_FAILURES);
        let t0 = Instant::now();
        t.record("k", t0);
        t.record("k", t0 + LOGIN_WINDOW + Duration::from_secs(1));
        assert_eq!(t.order.len(), 1);
    }

    #[test]
    fn proxy_is_trusted_peer_respects_cf_flag() {
        let p = ProxyConfig {
            trust_proxy: false,
            trust_cf: true,
            trusted: parse_proxies("10.0.0.0/8"),
            cloudflare: parse_proxies("173.245.48.0/20"),
        };
        assert!(p.is_trusted_peer("10.1.2.3"));
        assert!(p.is_trusted_peer("173.245.48.10"));
        assert!(!p.is_trusted_peer("198.51.100.1"));
    }
}
