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

//! Browser tests (the former Go chromedp suite cmd/ui_scan_test). They drive a real
//! Chromium through chromiumoxide against the real templates and static files, served
//! by the fixture routers below or by `routes::router`. All are `#[ignore]`d: run them
//! with `cargo test --locked browser_tests:: -- --ignored --test-threads=1` and Chromium installed
//! (`RCARD_CHROME_PATH`, or `chromium`/`google-chrome` on PATH). Without a browser the
//! tests print a skip line and pass, like Go's t.Skip.
#![allow(dead_code)]

use axum::{
    Router,
    body::Body,
    extract::Request,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use chromiumoxide::{Browser, BrowserConfig, Element, Page, cdp::browser_protocol::emulation::SetDeviceMetricsOverrideParams};
use futures_util::StreamExt;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{collections::HashMap, future::Future, path::PathBuf, pin::Pin, sync::Arc, time::Duration};

use crate::gotmpl::{Templates, V};
use crate::models::{Card, PortfolioItem};

mod auth_pack;
mod auth_ui;
mod collection_pagination;
mod component_touch_targets;
mod full_image_crop;
mod measure;
mod mobile_adaptation;
mod mobile_hardening;
mod mobile_optimization;
mod mobile_progress;
mod mobile_reaudit;
mod mobile_shell;
mod pwa;
mod responsive_shell;
mod scanner_language;
mod scanner_menu;
mod scanner_review;
mod video_scanner_css;

pub type R<T = ()> = Result<T, String>;

pub fn repo(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join(path)
}

// ---------- browser ----------

/// mobileTestChromePath: RCARD_CHROME_PATH, then the usual binaries.
pub fn chrome_path() -> Option<String> {
    if let Ok(p) = std::env::var("RCARD_CHROME_PATH")
        && !p.is_empty()
        && std::path::Path::new(&p).exists()
    {
        return Some(p);
    }
    if cfg!(windows)
        && let Some(p) = [
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        ]
        .iter()
        .find(|c| std::path::Path::new(c).exists())
        .map(|c| c.to_string())
    {
        return Some(p);
    }
    // exec.LookPath over PATH (also on Windows when no installed browser was found).
    let path = std::env::var_os("PATH")?;
    let names: &[&str] = if cfg!(windows) { &["chrome.exe", "msedge.exe", "chromium.exe"] } else { &["google-chrome", "chromium", "chromium-browser"] };
    names
        .iter()
        .flat_map(|name| std::env::split_paths(&path).map(move |dir| dir.join(name)))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
}

/// A headless browser with one tab (newHeadlessBrowserContext). Dropping it kills
/// Chromium (chromiumoxide spawns it with kill_on_drop).
pub struct B {
    pub page: Page,
    browser: Browser,
    _profile: TempDir,
}

pub struct TempDir(pub PathBuf);
impl TempDir {
    pub fn new(prefix: &str) -> TempDir {
        let p = std::env::temp_dir().join(format!("{prefix}-{}-{}", std::process::id(), rand::random::<u64>()));
        std::fs::create_dir_all(&p).expect("create temp dir");
        TempDir(p)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Launches Chromium, or prints a skip line and returns None when none is installed.
pub async fn browser() -> Option<B> {
    let Some(path) = chrome_path() else {
        eprintln!("skipped: Chrome or Chromium is not installed (set RCARD_CHROME_PATH)");
        return None;
    };
    Some(launch(&path).await.expect("launch Chromium"))
}

async fn launch(path: &str) -> R<B> {
    let profile = TempDir::new("rcard-ui");
    // Same flags as the Go suite. The rendered assertions compare English copy, so the
    // language is pinned. viewport(None): no emulation until a test sets one (chromedp).
    let config = BrowserConfig::builder()
        .chrome_executable(path)
        .user_data_dir(&profile.0)
        .viewport(None)
        .no_sandbox()
        .args(["--disable-gpu", "--disable-dev-shm-usage", "--lang=en-US"])
        .launch_timeout(Duration::from_secs(30))
        .build()?;
    let (browser, mut handler) = Browser::launch(config).await.map_err(|e| e.to_string())?;
    tokio::spawn(async move { while handler.next().await.is_some() {} });
    let page = browser.new_page("about:blank").await.map_err(|e| e.to_string())?;
    // chromedp drives the browser's initial, focused tab; make this one the focused tab.
    page.bring_to_front().await.map_err(|e| e.to_string())?;
    Ok(B { page, browser, _profile: profile })
}

fn e(err: impl std::fmt::Display) -> String {
    err.to_string()
}

pub const POLL: Duration = Duration::from_secs(20);

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

impl B {
    /// A second tab in the same browser (chromedp.NewContext on the browser context).
    pub async fn new_tab(&self) -> R<Page> {
        self.browser.new_page("about:blank").await.map_err(e)
    }

    /// chromedp.Navigate: loads the URL and waits for the load event (goto alone can
    /// return before it, while deferred scripts such as Alpine are still starting).
    pub async fn navigate(&self, url: &str) -> R {
        // Bounded: an unbounded goto would eat the whole test deadline without naming the step.
        tokio::time::timeout(Duration::from_secs(20), self.page.goto(url))
            .await
            .map_err(|_| format!("navigate {url}: no load event within 20s"))?
            .map_err(|err| format!("navigate {url}: {err}"))?;
        self.poll("document.readyState === 'complete'").await.map_err(|err| format!("navigate {url}: {err}"))
    }

    pub async fn reload(&self) -> R {
        self.page.reload().await.map_err(e)?;
        Ok(())
    }

    /// Evaluates an expression (or a function source) and returns its JSON value.
    pub async fn eval_value(&self, expr: &str) -> R<Value> {
        let res = self.page.evaluate(expr).await.map_err(|err| format!("evaluate {}: {err}", short(expr)))?;
        Ok(res.value().cloned().unwrap_or(Value::Null))
    }

    /// chromedp.Evaluate into a typed value.
    pub async fn eval<T: DeserializeOwned>(&self, expr: &str) -> R<T> {
        let v = self.eval_value(expr).await?;
        serde_json::from_value(v.clone()).map_err(|err| format!("decode {v} from {}: {err}", short(expr)))
    }

    /// chromedp.Evaluate with a void result.
    pub async fn run(&self, expr: &str) -> R {
        self.eval_value(expr).await.map(|_| ())
    }

    /// chromedp.Poll: re-evaluates until the result is truthy, returns that value.
    /// Evaluation errors (a navigation in progress) count as "not yet".
    pub async fn poll_value(&self, expr: &str, timeout: Duration) -> R<Value> {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut last;
        loop {
            // Bounded by the remaining time: an awaited promise that never settles would hang here.
            let left = deadline.saturating_duration_since(tokio::time::Instant::now()).max(Duration::from_millis(100));
            match tokio::time::timeout(left, self.eval_value(expr)).await.unwrap_or_else(|_| Err("evaluation did not settle".into())) {
                Ok(v) if truthy(Some(&v)) => return Ok(v),
                Ok(v) => last = v.to_string(),
                Err(err) => last = err,
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(format!("poll timed out after {timeout:?} ({last}): {}", short(expr)));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub async fn poll(&self, expr: &str) -> R {
        self.poll_value(expr, POLL).await.map(|_| ())
    }

    pub async fn poll_for(&self, expr: &str, timeout: Duration) -> R {
        self.poll_value(expr, timeout).await.map(|_| ())
    }

    pub async fn poll_into<T: DeserializeOwned>(&self, expr: &str, timeout: Duration) -> R<T> {
        let v = self.poll_value(expr, timeout).await?;
        serde_json::from_value(v.clone()).map_err(|err| format!("decode {v}: {err}"))
    }

    /// chromedp.WaitVisible (BySearch/CSS): the node exists and has a layout box.
    pub async fn wait_visible(&self, sel: &str) -> R {
        self.poll(&format!("(() => {{ const el = document.querySelector({}); return !!el && !!(el.offsetWidth || el.offsetHeight || el.getClientRects().length); }})()", js(sel)))
            .await
            .map_err(|err| format!("wait visible {sel}: {err}"))
    }

    /// chromedp.WaitReady: the node exists.
    pub async fn wait_ready(&self, sel: &str) -> R {
        self.poll(&format!("!!document.querySelector({})", js(sel))).await.map_err(|err| format!("wait ready {sel}: {err}"))
    }

    async fn element(&self, sel: &str) -> R<Element> {
        self.page.find_element(sel).await.map_err(|err| format!("find {sel}: {err}"))
    }

    /// chromedp.Click: waits until visible, scrolls into view, clicks the box center.
    pub async fn click(&self, sel: &str) -> R {
        self.wait_visible(sel).await?;
        self.element(sel).await?.click().await.map_err(|err| format!("click {sel}: {err}"))?;
        Ok(())
    }

    /// chromedp.SendKeys: focuses the visible node and types the text key by key.
    pub async fn send_keys(&self, sel: &str, text: &str) -> R {
        self.wait_visible(sel).await?;
        let el = self.element(sel).await?;
        el.focus().await.map_err(e)?;
        el.type_str(text).await.map_err(|err| format!("type into {sel}: {err}"))?;
        Ok(())
    }

    /// chromedp.Focus. Element::focus (DOM.focus) sometimes leaves focus on <body>, so
    /// focus from JS and retry until the element holds it (Alpine may still settle).
    pub async fn focus(&self, sel: &str) -> R {
        self.poll(&format!("(() => {{ const el = document.querySelector({}); el?.focus(); return !!el && document.activeElement === el; }})()", js(sel)))
            .await
            .map_err(|err| format!("focus {sel}: {err}"))
    }

    /// Input.dispatchTouchEvent touchEnd with no touch points (see TouchEnd).
    pub async fn touch_end(&self) -> R {
        self.exec(TouchEnd { kind: "touchEnd", touch_points: [] }).await.map(|_| ())
    }

    /// chromedp.ScrollIntoView.
    pub async fn scroll_into_view(&self, sel: &str) -> R {
        self.wait_visible(sel).await?;
        self.element(sel).await?.scroll_into_view().await.map_err(e)?;
        Ok(())
    }

    /// chromedp.KeyEvent with a named key ("Enter", "Escape", "Tab", "ArrowRight"…)
    /// sent to the focused element.
    pub async fn key(&self, key: &str) -> R {
        self.key_with(key, 0).await
    }

    /// chromedp.KeyEvent with modifiers (CDP bit mask: 8 = Shift).
    pub async fn key_with(&self, key: &str, modifiers: i64) -> R {
        use chromiumoxide::cdp::browser_protocol::input::{DispatchKeyEventParams, DispatchKeyEventType};
        let def = chromiumoxide::keys::get_key_definition(key).ok_or_else(|| format!("unknown key {key}"))?;
        let mut cmd = DispatchKeyEventParams::builder()
            .key(def.key)
            .code(def.code)
            .windows_virtual_key_code(def.key_code)
            .native_virtual_key_code(def.key_code)
            .modifiers(modifiers);
        let down = if let Some(t) = def.text {
            cmd = cmd.text(t);
            DispatchKeyEventType::KeyDown
        } else if def.key.len() == 1 {
            cmd = cmd.text(def.key);
            DispatchKeyEventType::KeyDown
        } else {
            DispatchKeyEventType::RawKeyDown
        };
        self.page.execute(cmd.clone().r#type(down).build().map_err(e)?).await.map_err(e)?;
        self.page.execute(cmd.r#type(DispatchKeyEventType::KeyUp).build().map_err(e)?).await.map_err(e)?;
        Ok(())
    }

    /// chromedp.EmulateViewport(w, h): scale 1, not mobile, no touch.
    pub async fn viewport(&self, width: i64, height: i64) -> R {
        self.viewport_with(width, height, 1.0, false, false).await
    }

    /// chromedp.EmulateViewport with EmulateScale/EmulateMobile/EmulateTouch.
    pub async fn viewport_with(&self, width: i64, height: i64, scale: f64, mobile: bool, touch: bool) -> R {
        use chromiumoxide::cdp::browser_protocol::emulation::{ScreenOrientation, ScreenOrientationType, SetTouchEmulationEnabledParams};
        // chromedp sends portrait-primary by default.
        let orientation = ScreenOrientation::new(ScreenOrientationType::PortraitPrimary, 0);
        let metrics = SetDeviceMetricsOverrideParams::builder()
            .width(width)
            .height(height)
            .device_scale_factor(scale)
            .mobile(mobile)
            .screen_orientation(orientation)
            .build()
            .map_err(e)?;
        self.page.execute(metrics).await.map_err(e)?;
        self.page.execute(SetTouchEmulationEnabledParams::new(touch)).await.map_err(e)?;
        Ok(())
    }

    /// chromedp.Text: the node's innerText.
    pub async fn text(&self, sel: &str) -> R<String> {
        self.wait_visible(sel).await?;
        self.eval(&format!("document.querySelector({}).innerText", js(sel))).await
    }

    /// chromedp.Location.
    pub async fn location(&self) -> R<String> {
        self.eval("document.location.toString()").await
    }

    /// chromedp.CaptureScreenshot (PNG of the viewport).
    pub async fn screenshot(&self) -> R<Vec<u8>> {
        self.page.screenshot(chromiumoxide::page::ScreenshotParams::builder().build()).await.map_err(e)
    }

    /// chromedp.SetUploadFiles.
    pub async fn set_upload_files(&self, sel: &str, files: &[PathBuf]) -> R {
        use chromiumoxide::cdp::browser_protocol::dom::SetFileInputFilesParams;
        self.wait_ready(sel).await?;
        let el = self.element(sel).await?;
        let files: Vec<String> = files.iter().map(|f| f.to_string_lossy().into_owned()).collect();
        let cmd = SetFileInputFilesParams::builder().files(files).backend_node_id(el.backend_node_id).build().map_err(e)?;
        self.page.execute(cmd).await.map_err(e)?;
        Ok(())
    }

    /// A raw CDP command (cdp.Call).
    pub async fn exec<C: chromiumoxide::types::Command>(&self, cmd: C) -> R<C::Response> {
        Ok(self.page.execute(cmd).await.map_err(e)?.result)
    }
}

/// Input.dispatchTouchEvent touchEnd: CDP requires the empty touchPoints array, which
/// chromiumoxide's generated params omit (an empty Vec is skipped), so Chromium
/// rejects them with -32602.
#[derive(serde::Serialize, Debug)]
struct TouchEnd {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(rename = "touchPoints")]
    touch_points: [(); 0],
}

impl chromiumoxide::types::Method for TouchEnd {
    fn identifier(&self) -> chromiumoxide::types::MethodId {
        "Input.dispatchTouchEvent".into()
    }
}

impl chromiumoxide::types::Command for TouchEnd {
    type Response = serde_json::Value;
}

/// A JS string literal (Go's %q is close enough for selectors and test text).
pub fn js(s: &str) -> String {
    serde_json::to_string(s).expect("string")
}

fn short(expr: &str) -> String {
    let one: String = expr.split_whitespace().collect::<Vec<_>>().join(" ");
    one.chars().take(200).collect()
}

// ---------- servers ----------

/// An HTTP server on 127.0.0.1 (httptest.NewServer). Stops when dropped.
pub struct Server {
    pub url: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub async fn serve(router: Router) -> Server {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind test server");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Server { url, task }
}

/// A handler that can be stored and called from another handler (pages.Config.Handler).
pub type Handler = Arc<dyn Fn(Request) -> Pin<Box<dyn Future<Output = Response> + Send>> + Send + Sync>;

pub fn handler<F, Fut>(f: F) -> Handler
where
    F: Fn(Request) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Response> + Send + 'static,
{
    Arc::new(move |req| Box::pin(f(req)))
}

pub fn router_of(h: Handler) -> Router {
    Router::new().fallback(move |req: Request| {
        let h = h.clone();
        async move { h(req).await }
    })
}

/// Serves `h` and returns the server.
pub async fn serve_handler(h: Handler) -> Server {
    serve(router_of(h)).await
}

pub fn query<T>(req: &axum::http::Request<T>) -> HashMap<String, String> {
    // url.Values.Get: the first value wins.
    let mut m = HashMap::new();
    for (k, v) in url::form_urlencoded::parse(req.uri().query().unwrap_or("").as_bytes()) {
        m.entry(k.into_owned()).or_insert_with(|| v.into_owned());
    }
    m
}

pub fn cookie<T>(req: &axum::http::Request<T>, name: &str) -> Option<String> {
    crate::web::cookie(req.headers(), name)
}

fn fixture_cookie(res: &mut Response, name: &str, value: &str) {
    let v = format!("{name}={value}; Path=/; SameSite=Strict");
    res.headers_mut().append(header::SET_COOKIE, HeaderValue::from_str(&v).expect("cookie"));
}

pub fn html_response(body: String) -> Response {
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], body).into_response()
}

/// http.FileServer on static/ under /static/.
pub async fn serve_static(req: Request) -> Response {
    use tower::ServiceExt;
    let path = req.uri().path().to_string();
    let Some(rest) = path.strip_prefix("/static/") else {
        return crate::web::http_error(StatusCode::NOT_FOUND, "404 page not found");
    };
    let mut parts = req.into_parts().0;
    parts.uri = format!("/{rest}").parse().expect("uri");
    let req = Request::from_parts(parts, Body::empty());
    let Ok(res) = tower_http::services::ServeDir::new(repo("static")).oneshot(req).await;
    res.into_response()
}

pub fn templates() -> Arc<Templates> {
    static T: std::sync::OnceLock<Arc<Templates>> = std::sync::OnceLock::new();
    T.get_or_init(|| Arc::new(Templates::load_dir(&repo("templates").to_string_lossy()).expect("parse templates"))).clone()
}

pub fn render(name: &str, data: &V) -> String {
    // Go executes settings.html through its "settings" define.
    let name = if name == "settings.html" { "settings" } else { name };
    templates().render(name, data).unwrap_or_else(|err| panic!("render {name}: {err}"))
}

fn dec(s: &str) -> rust_decimal::Decimal {
    s.parse().expect("decimal")
}

/// The fixture card of newMobileShellServer.
pub fn fixture_card() -> Card {
    Card {
        id: "test-card".into(),
        name: "Pikachu — collector's edition".into(),
        set: "Scarlet & Violet".into(),
        game: "Pokemon".into(),
        language: "en".into(),
        image_url: "/static/img/logo.png".into(),
        price_eur: dec("24.95"),
        price_usd: dec("27.50"),
        price_eur_valid: true,
        price_usd_valid: true,
        ..Card::default()
    }
}

fn item(id: &str, binder: &str, card: Card, public: bool) -> PortfolioItem {
    PortfolioItem { id: id.into(), binder_id: binder.into(), card, condition: "NM".into(), is_public: public, ..PortfolioItem::default() }
}

fn list(items: &[PortfolioItem]) -> V {
    V::List(items.iter().map(PortfolioItem::to_v).collect())
}

fn empty() -> V {
    V::List(vec![])
}

fn binder() -> V {
    V::map().set("ID", "test").set("Name", "Base set").set("Description", "My first collection")
}

/// The fragments the shell fixture renders when the ui-fixture cookies are unset.
fn fragment(path: &str) -> Option<(&'static str, V)> {
    let eur = |m: V| m.set("CurrencySymbol", "€").set("UserCurrency", "EUR");
    Some(match path {
        "/dashboard" => (
            "dashboard.html",
            eur(V::map().set("TotalValuation", 0.0).set("Change24h", 0.0).set("Rank", "Novice collector").set("XPPercent", 6i64).set("Portfolio", empty()).set("BinderCount", 0i64)),
        ),
        "/wantlist" => ("wantlist.html", eur(V::map().set("Items", empty()).set("CSRFToken", "test"))),
        "/binders" => ("binders.html", V::map().set("Binders", empty()).set("CSRFToken", "test")),
        "/errors" => ("error_database.html", V::map().set("Errors", empty()).set("CanSubmit", true).set("CSRFToken", "test")),
        "/trade" => ("trade.html", eur(V::map().set("Portfolio", empty()))),
        "/settings" => ("settings.html", V::map().set("Currency", "EUR").set("Email", "collector@example.com").set("CSRFToken", "test")),
        "/auth" => ("auth.html", V::map().set("CSRFToken", "test")),
        "/binders/test" => ("binder_detail.html", eur(V::map().set("Binder", binder()).set("Cards", empty()))),
        "/vault/test" => ("public_vault.html", eur(V::map().set("Username", "Alex").set("Portfolio", empty()))),
        "/centering" => ("centering_tool.html", V::map().set("CSRFToken", "test").set("CurrencySymbol", "€")),
        _ => return None,
    })
}

fn populated(path: &str, card: &Card) -> Option<V> {
    let eur = |m: V| m.set("CurrencySymbol", "€").set("UserCurrency", "EUR");
    let portfolio = [item("test-item", "test", card.clone(), true)];
    Some(match path {
        "/dashboard" => eur(V::map()
            .set("TotalValuation", 24.95)
            .set("Change24h", 0.0)
            .set("Rank", "Novice collector")
            .set("XPPercent", 6i64)
            .set("Portfolio", list(&portfolio))
            .set("BinderCount", 1i64)),
        "/wantlist" => eur(V::map()
            .set(
                "Items",
                vec![V::map()
                    .set("ID", "test-grail")
                    .set("Card", card.to_v())
                    .set("TargetPrice", 20.0)
                    .set("PriceEUR", 24.95)
                    .set("PriceUSD", 27.50)
                    .set("ProgressEUR", 124.75)
                    .set("ProgressUSD", 137.5)],
            )
            .set("CSRFToken", "test")),
        "/binders" => V::map()
            .set("Binders", vec![V::map().set("ID", "test").set("Name", "Base set").set("Description", "My first collection").set("CardCount", 1i64)])
            .set("CSRFToken", "test"),
        "/binders/test" => eur(V::map().set("Binder", binder()).set("Cards", list(&portfolio))),
        "/vault/test" => eur(V::map().set("Username", "Alex").set("Portfolio", list(&portfolio))),
        "/trade" => eur(V::map().set("Portfolio", list(&portfolio))),
        "/errors" => V::map()
            .set(
                "Errors",
                vec![V::map()
                    .set("CardName", "Pikachu")
                    .set("SetName", "Scarlet & Violet")
                    .set("ErrorType", "Miscut")
                    .set("Description", "The printed border is visibly shifted.")
                    .set("EstimatedValueMultiplier", 1.2)
                    .set("ImageURL", card.image_url.as_str())],
            )
            .set("CanSubmit", true)
            .set("CSRFToken", "test"),
        _ => return None,
    })
}

fn get(v: &V, k: &str) -> V {
    match v {
        V::Map(m) => m.get(k).cloned().unwrap_or(V::Null),
        _ => V::Null,
    }
}

fn values_encode(pairs: &[(&str, String)]) -> String {
    // url.Values.Encode sorts by key.
    let mut pairs = pairs.to_vec();
    pairs.sort_by(|a, b| a.0.cmp(b.0));
    let mut s = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        s.append_pair(k, &v);
    }
    s.finish()
}

/// collectionFixturePage: the browser fixture models paged responses; handler tests
/// cover the SQL, authorization, global totals and page-boundary normalization.
fn collection_fixture_page(req: &Req, q: &HashMap<String, String>, original: V, card: &Card, items_in: &mut Option<Vec<PortfolioItem>>) -> V {
    let path = req.uri().path();
    let items_key = match path {
        "/dashboard" | "/vault/test" => "Portfolio",
        "/binders/test" => "Cards",
        _ => return original,
    };
    let mut items = items_in.take().unwrap_or_default();
    if q.get("collection").map(String::as_str) == Some("1") || cookie(req, "ui-fixture-collection").as_deref() == Some("1") {
        items = (1..=50)
            .map(|n| {
                let mut c = card.clone();
                c.id = format!("catalog-{n:02}");
                c.name = format!("Collection card {n:02}");
                item(&format!("item-{n:02}"), "test", c, true)
            })
            .collect();
    }
    let page: i64 = q.get("page").and_then(|p| p.parse().ok()).unwrap_or(0);
    let len = items.len() as i64;
    let page = page.max(1).min(1.max((len + 23) / 24));
    let (start, end) = (((page - 1) * 24).min(len) as usize, (page * 24).min(len) as usize);
    let page_url = |n: i64| -> String {
        let mut values = vec![("page", n.to_string())];
        match path {
            "/dashboard" => values.push(("view", "home".into())),
            "/binders/test" => {
                values.push(("view", "binders".into()));
                values.push(("binder", "test".into()));
            }
            _ => return format!("/vault/test?{}", values_encode(&values)),
        }
        format!("/?{}", values_encode(&values))
    };
    let fragment_url = |n: i64| format!("{path}?page={n}");
    let mut pagination = V::map().set("Page", page).set("PreviousURL", "").set("NextURL", "").set("PreviousFragmentURL", "").set("NextFragmentURL", "");
    if page > 1 {
        pagination = pagination.set("PreviousURL", page_url(page - 1)).set("PreviousFragmentURL", fragment_url(page - 1));
    }
    if (end as i64) < len {
        pagination = pagination.set("NextURL", page_url(page + 1)).set("NextFragmentURL", fragment_url(page + 1));
    }
    let priced = items.iter().filter(|i| i.custom_price.is_some() || i.card.price_eur_valid).count();
    original
        .set(items_key, list(&items[start..end]))
        .set("TotalCards", items.len())
        .set("PricedCardCount", priced)
        .set("Pagination", pagination)
}

/// pricingFixturePage. Returns the new data and, for collection routes, the typed items
/// the collection fixture pages over.
fn pricing_fixture_page(req: &Req, original: V, card: &Card, items_out: &mut Option<Vec<PortfolioItem>>) -> V {
    if cookie(req, "ui-fixture-collection").as_deref() != Some("prices") {
        return original;
    }
    let items: Vec<PortfolioItem> = ["Unpriced card", "Known zero card", "Custom zero card"]
        .iter()
        .enumerate()
        .map(|(i, prefix)| {
            let mut c = card.clone();
            c.id = format!("price-{i}");
            c.name = format!("{prefix} — Scarlet and Violet special illustration rare Japanese collector edition with commemorative stamped artwork");
            c.price_eur = rust_decimal::Decimal::ZERO;
            c.price_usd = rust_decimal::Decimal::ZERO;
            c.price_eur_valid = i == 1;
            c.price_usd_valid = i == 1;
            let mut it = item(&format!("price-item-{i}"), "test", c, true);
            if i == 2 {
                it.custom_price = Some(0.0);
            }
            it
        })
        .collect();
    match req.uri().path() {
        "/dashboard" | "/vault/test" => {
            *items_out = Some(items.clone());
            original.set("Portfolio", list(&items)).set("TotalValuation", 0.0)
        }
        "/binders/test" => {
            *items_out = Some(items.clone());
            original.set("Cards", list(&items))
        }
        "/wantlist" => original.set(
            "Items",
            items[..2]
                .iter()
                .map(|it| {
                    V::map()
                        .set("ID", it.id.as_str())
                        .set("Card", it.card.to_v())
                        .set("TargetPrice", 20.0)
                        .set("PriceEUR", 0.0)
                        .set("PriceUSD", 0.0)
                        .set("ProgressEUR", 0.0)
                        .set("ProgressUSD", 0.0)
                })
                .collect::<Vec<_>>(),
        ),
        _ => original,
    }
}

struct Report {
    name: String,
    set: String,
    kind: String,
    description: String,
    image: String,
}

impl Report {
    fn to_v(&self) -> V {
        V::map()
            .set("CardName", self.name.as_str())
            .set("SetName", self.set.as_str())
            .set("ErrorType", self.kind.as_str())
            .set("Description", self.description.as_str())
            .set("EstimatedValueMultiplier", 1.2)
            .set("ImageURL", self.image.as_str())
    }
}

/// misprintFixturePage: browser GET submissions and links. Handler tests own the
/// query, filtering and pagination guarantees against real SQL.
fn misprint_fixture_page(req: &Req, q: &HashMap<String, String>, original: V, reports: Vec<Report>) -> V {
    let mut reports = reports;
    if cookie(req, "ui-fixture-catalog").as_deref() == Some("1") {
        reports = (0..50)
            .map(|i| {
                let (mut name, mut kind) = (format!("Recent report {:02}", i + 1), "Miscut");
                if i >= 24 {
                    name = format!("Archive report {:02}", i - 23);
                }
                if i == 49 {
                    (name, kind) = ("Archive target report".into(), "Ink error");
                }
                Report { name, set: "Base Set".into(), kind: kind.into(), description: "A printing error documented by a collector.".into(), image: "/static/img/logo.png".into() }
            })
            .collect();
    }
    let query = q.get("q").map(|s| s.trim().to_string()).unwrap_or_default();
    let kind = q.get("type").filter(|k| !k.is_empty()).cloned().unwrap_or_else(|| "all".into());
    let filtered: Vec<&Report> = reports
        .iter()
        .filter(|r| {
            let text = format!("{} {} {} {}", r.name, r.set, r.kind, r.description).to_lowercase();
            text.contains(&query.to_lowercase()) && (kind == "all" || r.kind.to_lowercase().contains(&kind))
        })
        .collect();
    let page: usize = q.get("page").and_then(|p| p.parse::<i64>().ok()).unwrap_or(0).max(1) as usize;
    let page = page.min(filtered.len() / 24 + 1);
    let start = ((page - 1) * 24).min(filtered.len());
    let end = (start + 24).min(filtered.len());
    let page_url = |n: usize| {
        let mut values = vec![("page", n.to_string())];
        if !query.is_empty() {
            values.push(("q", query.clone()));
        }
        if kind != "all" {
            values.push(("type", kind.clone()));
        }
        format!("/errors?{}", values_encode(&values))
    };
    let mut data = original
        .set("Errors", filtered[start..end].iter().map(|r| r.to_v()).collect::<Vec<_>>())
        .set("MisprintQuery", query.as_str())
        .set("MisprintType", kind.as_str())
        .set("MisprintPage", page)
        .set("MisprintFiltered", !query.is_empty() || kind != "all")
        .set("MisprintPreviousURL", "")
        .set("MisprintNextURL", "");
    if page > 1 {
        data = data.set("MisprintPreviousURL", page_url(page - 1));
    }
    if end < filtered.len() {
        data = data.set("MisprintNextURL", page_url(page + 1));
    }
    data
}

/// newMobileShellServer: the app shell and its fragments rendered from the real
/// templates with fixed data, plus static/. Query flags and ui-fixture-* cookies
/// switch the fixture states the tests need.
pub fn shell() -> Handler {
    handler(shell_handle)
}

/// A request without its body (Sync, so handlers can hold it across awaits).
pub type Req = axum::http::Request<()>;

pub async fn shell_handle(req: Request) -> Response {
    let req = Req::from_parts(req.into_parts().0, ());
    let q = query(&req);
    let path = req.uri().path().to_string();
    let mut set_cookies: Vec<(&str, String)> = Vec::new();
    if let Some(v) = q.get("collection") {
        set_cookies.push(("ui-fixture-collection", v.clone()));
    }
    let mut res = shell_inner(&req, &q, &path, &mut set_cookies).await;
    for (k, v) in set_cookies {
        fixture_cookie(&mut res, k, &v);
    }
    res
}

async fn shell_inner(req: &Req, q: &HashMap<String, String>, path: &str, set_cookies: &mut Vec<(&'static str, String)>) -> Response {
    let card = fixture_card();
    if path == "/portfolio/editor-metadata" {
        let state = cookie(req, "ui-fixture-editor");
        if state.as_deref() == Some("fail") {
            return crate::web::http_error(StatusCode::SERVICE_UNAVAILABLE, "Synthetic editor metadata outage");
        }
        let data = if state.as_deref() == Some("updated") {
            serde_json::json!({"binders": [{"id": "test", "name": "Base set"}, {"id": "new", "name": "New collector binder"}], "currency": "USD", "currency_symbol": "$"})
        } else {
            serde_json::json!({"binders": [{"id": "test", "name": "Base set"}], "currency": "EUR", "currency_symbol": "€"})
        };
        return ([(header::CONTENT_TYPE, "application/json")], format!("{data}\n")).into_response();
    }
    if path == "/centering" && cookie(req, "ui-fixture-navigation-fail").as_deref() == Some("1") {
        return crate::web::http_error(StatusCode::INTERNAL_SERVER_ERROR, "Synthetic scanner outage");
    }
    if (path == "/errors/submit" || path == "/portfolio/edit") && req.method() == axum::http::Method::POST {
        return StatusCode::OK.into_response();
    }
    if path == "/dashboard" && cookie(req, "ui-fixture-delay-dashboard").as_deref() == Some("1") {
        tokio::time::sleep(Duration::from_millis(600)).await;
    }
    if path == "/" {
        if let Some(v) = q.get("filled") {
            set_cookies.push(("ui-fixture-filled", v.clone()));
        }
        if let Some(v) = q.get("catalog") {
            set_cookies.push(("ui-fixture-catalog", v.clone()));
        }
        let mut data = V::map()
            .set("BuildVersion", "test")
            .set("CSRFToken", "test")
            .set("InitialPath", "/dashboard")
            .set("InitialView", "home")
            .set("UserRank", "Novice collector")
            .set("UserXPPercent", 6i64)
            .set("Binders", empty());
        let view = q.get("view").cloned().unwrap_or_default();
        let route = match view.as_str() {
            "home" => Some("/dashboard"),
            "wantlist" => Some("/wantlist"),
            "binders" => Some("/binders"),
            "errors" => Some("/errors"),
            "trade" => Some("/trade"),
            "settings" => Some("/settings"),
            "scan" => Some("/centering"),
            _ => None,
        };
        if let Some(route) = route {
            data = data.set("InitialView", view.as_str()).set("InitialPath", route);
            if view == "binders" && q.get("binder").map(String::as_str) == Some("test") {
                data = data.set("InitialPath", "/binders/test");
            }
        }
        if let Some(n) = q.get("page").filter(|p| !p.is_empty()) {
            let initial = match get(&data, "InitialPath") {
                V::Str(s) => s,
                _ => String::new(),
            };
            data = data.set("InitialPath", format!("{initial}?page={n}"));
        }
        return html_response(render("index.html", &data));
    }
    if let Some((mut name, mut data)) = fragment(path) {
        if path == "/errors" && q.get("q").map(String::as_str) == Some("fail-request") {
            return crate::web::http_error(StatusCode::INTERNAL_SERVER_ERROR, "Synthetic catalog outage");
        }
        // Typed items behind the Portfolio/Cards lists, for the collection pager.
        let mut items: Option<Vec<PortfolioItem>> = match path {
            "/dashboard" | "/vault/test" | "/binders/test" => Some(Vec::new()),
            _ => None,
        };
        // The error reports behind data["Errors"], for the misprint fixture.
        let mut reports: Vec<Report> = Vec::new();
        if cookie(req, "ui-fixture-filled").as_deref() == Some("1")
            && let Some(p) = populated(path, &card)
        {
            data = p;
            if matches!(path, "/dashboard" | "/vault/test" | "/binders/test") {
                items = Some(vec![item("test-item", "test", card.clone(), true)]);
            }
            if path == "/errors" {
                reports = vec![Report {
                    name: "Pikachu".into(),
                    set: "Scarlet & Violet".into(),
                    kind: "Miscut".into(),
                    description: "The printed border is visibly shifted.".into(),
                    image: card.image_url.clone(),
                }];
            }
        }
        if q.get("hardening").map(String::as_str) == Some("1") {
            match path {
                "/binders" => {
                    data = V::map()
                        .set(
                            "Binders",
                            vec![
                                V::map().set("ID", "z").set("Name", "Zeta").set("CardCount", 2i64),
                                V::map().set("ID", "a").set("Name", "Alpha").set("CardCount", 1i64),
                                V::map().set("ID", "m").set("Name", "Moon").set("CardCount", 3i64),
                            ],
                        )
                        .set("CSRFToken", "test")
                }
                "/errors" => {
                    reports = vec![Report {
                        name: "Pikachu".into(),
                        set: "Base Set".into(),
                        kind: "Miscut".into(),
                        description: format!("{}Final diagnostic detail.", "The printing is shifted beyond the border. ".repeat(14)),
                        image: card.image_url.clone(),
                    }];
                    data = V::map().set("Errors", reports.iter().map(Report::to_v).collect::<Vec<_>>()).set("CanSubmit", true).set("CSRFToken", "test");
                }
                "/trade" => {
                    let mut unpriced = card.clone();
                    unpriced.price_eur = rust_decimal::Decimal::ZERO;
                    unpriced.price_usd = rust_decimal::Decimal::ZERO;
                    unpriced.price_eur_valid = false;
                    unpriced.price_usd_valid = false;
                    let it = PortfolioItem { id: "unpriced-item".into(), card: unpriced, condition: "NM".into(), ..PortfolioItem::default() };
                    data = V::map().set("Portfolio", list(&[it])).set("CurrencySymbol", "€").set("UserCurrency", "EUR");
                }
                _ => {}
            }
        }
        if path == "/errors" {
            data = misprint_fixture_page(req, q, data, reports);
            if req.headers().get("HX-Request").and_then(|v| v.to_str().ok()) != Some("true") {
                name = "error_database_page.html";
            }
        }
        data = pricing_fixture_page(req, data, &card, &mut items);
        data = collection_fixture_page(req, q, data, &card, &mut items);
        return html_response(render(name, &data));
    }
    if path == "/sw.js" {
        return ([(header::CONTENT_TYPE, "application/javascript")], "// No service worker caching in the UI fixture.").into_response();
    }
    let mut b = Request::builder().method(req.method().clone()).uri(req.uri().clone());
    for (k, v) in req.headers() {
        b = b.header(k, v);
    }
    serve_static(b.body(Body::empty()).expect("request")).await
}

/// newScannerProgressServer: the scanner template alone in a minimal page.
pub fn scanner_progress() -> Handler {
    let scanner = render("centering_tool.html", &V::map().set("CSRFToken", "test-token").set("CurrencySymbol", "€"));
    let page = Arc::new(format!(
        r#"<!doctype html><html class="dark" lang="en"><head>
		<meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover">
		<link rel="stylesheet" href="/static/css/tailwind.css"><link rel="stylesheet" href="/static/css/styles.css">
		<link rel="stylesheet" href="/static/css/measure.css">
		<script src="/static/js/scanner.js" defer></script><script src="/static/js/measure.js" defer></script><script src="/static/js/alpine.min.js" defer></script>
		</head><body><main id="scanner-root">{scanner}</main></body></html>"#
    ));
    handler(move |req: Request| {
        let page = page.clone();
        async move {
            if req.uri().path() == "/" {
                return html_response(page.to_string());
            }
            serve_static(req).await
        }
    })
}

/// mobileScannerRegressionPageAtViewport / mobileHardeningPage: a browser on the shell
/// fixture at `path`, with the shell's main region visible.
pub struct Fixture {
    pub b: B,
    pub server: Server,
}

impl std::ops::Deref for Fixture {
    type Target = B;
    fn deref(&self) -> &B {
        &self.b
    }
}

/// mobileHardeningPage: the shell fixture at `path` on a 390x844 viewport, settled.
pub async fn hardening_page(path: &str) -> Option<Fixture> {
    let b = browser().await?;
    let server = serve_handler(shell()).await;
    b.viewport(390, 844).await.expect("viewport");
    b.navigate(&format!("{}{path}", server.url)).await.expect("navigate");
    b.wait_visible("#main-content .app-page").await.expect("shell");
    b.poll("document.readyState === 'complete' && window.Alpine").await.expect("alpine");
    Some(Fixture { b, server })
}

/// mobileScannerRegressionPage.
pub async fn scanner_page() -> Option<Fixture> {
    scanner_page_at(390, 844).await
}

/// mobileScannerRegressionPageAtViewport: the scanner view of the shell fixture.
pub async fn scanner_page_at(width: i64, height: i64) -> Option<Fixture> {
    let b = browser().await?;
    let server = serve_handler(shell()).await;
    b.viewport(width, height).await.expect("viewport");
    b.navigate(&format!("{}/?view=scan", server.url)).await.expect("navigate");
    b.wait_visible(".scanner-controls").await.expect("scanner controls");
    b.poll("window.Alpine && Alpine.$data(document.querySelector('.scanner-shell')).$refs.video").await.expect("scanner state");
    b.poll_for("document.body.classList.contains('scanner-active')", Duration::from_secs(3)).await.expect("scanner active");
    Some(Fixture { b, server })
}

/// loadReviewRoute: switches the shell view and loads `route` into #main-content.
pub async fn load_review_route(b: &B, route: &str) -> R {
    let view = match route {
        "/dashboard" => "home",
        "/wantlist" => "wantlist",
        "/binders" | "/binders/test" => "binders",
        "/errors" => "errors",
        "/trade" => "trade",
        "/settings" => "settings",
        _ => "",
    };
    b.run(&format!("window.dispatchEvent(new CustomEvent('rcard-view-change', {{detail: {{view: '{view}'}}}}))")).await?;
    b.run(&format!(
        r#"(() => {{
			const main = document.querySelector('#main-content');
			delete main.dataset.reviewReady;
			const settled = event => {{
				if (event.detail.target !== main) return;
				if (event.detail.requestConfig?.path && event.detail.requestConfig.path !== '{route}') return;
				main.dataset.reviewReady = '1';
				document.body.removeEventListener('htmx:afterSettle', settled);
			}};
			document.body.addEventListener('htmx:afterSettle', settled);
			htmx.ajax('GET', '{route}', {{target: main, source: document.body}});
		}})()"#
    ))
    .await?;
    b.poll_for("document.querySelector('#main-content').dataset.reviewReady === '1'", Duration::from_secs(5)).await
}

/// The Go tests' |a-b|.
pub fn difference(a: f64, b: f64) -> f64 {
    (a - b).abs()
}

/// Runs an async browser test body on a fresh runtime with an overall deadline
/// (the Go tests' context.WithTimeout).
pub fn run_test<F: Future<Output = ()>>(secs: u64, f: F) {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("runtime");
    rt.block_on(async {
        if tokio::time::timeout(Duration::from_secs(secs), f).await.is_err() {
            panic!("browser test exceeded its {secs}s deadline");
        }
    });
}
