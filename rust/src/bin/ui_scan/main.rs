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

//! Go: cmd/ui_scan_test — one captured image, end to end through the rendered web UI:
//! log in (or register), open the scanner, upload the fixture, wait for the result and
//! require the exact expected card ID and name.
//!
//!   RCARD_PASSWORD=<password> ui_scan --base-url http://localhost:18066 \
//!     --fixture card.jpg --expected-id <canonical-card-id> --expected-name <exact-card-name>
#[allow(dead_code)]
mod goflag;

use chromiumoxide::cdp::browser_protocol::emulation::{ScreenOrientation, ScreenOrientationType, SetDeviceMetricsOverrideParams, SetTouchEmulationEnabledParams};
use chromiumoxide::cdp::browser_protocol::network::{EnableParams, EventResponseReceived, GetResponseBodyParams, RequestId};
use chromiumoxide::{Browser, BrowserConfig, Page};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const DEFAULT_BASE_URL: &str = "http://localhost:18066";
const DEFAULT_EMAIL: &str = "rcard-ui-smoke@example.invalid";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

const LOGIN_EMAIL: &str = "#login-email";
const LOGIN_PASSWORD: &str = "#login-password";
const LOGIN_SUBMIT: &str = r#"form[hx-post="/auth/login"] button[type="submit"]"#;
const REGISTER_EMAIL: &str = "#register-email";
const REGISTER_PASSWORD: &str = "#register-password";
const REGISTER_CONFIRM: &str = "#register-confirm-password";
const REGISTER_SUBMIT: &str = r#"form[hx-post="/auth/register"] button[type="submit"]"#;
const SCAN_NAVIGATION: &str = r#"button[hx-get="/centering"]"#;
const FILE_INPUT: &str = r#"#main-content .scanner-shell input[type="file"]"#;
const SCAN_UPLOAD: &str = r#"[data-testid="scan-selected-crop"]"#;
const DETECTED_CARD_ID: &str = r#"[data-testid="detected-card-id"]"#;

const SUPPORTED_GAMES: &[&str] = &[
    "pokemon", "magic", "lorcana", "one_piece", "weiss_schwarz", "yugioh", "star_wars_unlimited", "flesh_and_blood", "digimon", "grand_archive", "altered", "sorcery", "dragon_ball_super", "dbs_fusion_world",
    "union_arena", "gundam", "battlespirits_saga", "world_of_warcraft", "fftcg", "godzilla", "shadowverse_evolve", "universus", "vanguard", "hololive", "duel_masters", "cookie_run", "force_of_will", "wixoss", "alpha_clash",
    "riftbound",
];

const USAGE: &str = "Usage of ui_scan:
  -artifacts string
    \tsave actual prepared upload and server response for diagnosis
  -base-url string
    \tRcard base URL (default \"http://localhost:18066\")
  -chrome-path string
    \toptional Chrome or Chromium executable path
  -email string
    \ttest account email (default \"rcard-ui-smoke@example.invalid\")
  -expected-id string
    \texact expected card ID
  -expected-name string
    \texact expected card name
  -fixture string
    \tabsolute or relative card image path
  -full-image
    \tuse the crop-guide keyboard controls to include the entire fixture
  -game string
    \tTCG selected in the scanner UI (default \"pokemon\")
  -headless
    \trun Chrome in headless mode (default true)
  -lang string
    \tscanner language code selected before the scan (default \"eng\")
  -password string
    \ttest account password (or RCARD_PASSWORD)
  -register
    \tregister the account if login fails (default true)
  -screenshot string
    \toptional path for a screenshot of the rendered scan result
  -timeout duration
    \toverall browser smoke timeout (default 2m0s)
  -verification-token string
    \toptional email-verification token for a pre-registered account
";

#[derive(Debug, Clone)]
struct Config {
    base_url: String,
    email: String,
    password: String,
    fixture: String,
    expected_id: String,
    expected_name: String,
    game: String,
    language: String,
    verification_token: String,
    chrome_path: String,
    timeout: Duration,
    headless: bool,
    register: bool,
    full_image: bool,
    screenshot: String,
    artifact_dir: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthState {
    path: String,
    login_error: String,
    register_error: String,
    is_logged_in: bool,
    is_registered: bool,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct ScanResult {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default, rename = "stateID")]
    state_id: String,
    #[serde(default, rename = "stateName")]
    state_name: String,
    #[serde(default)]
    error: String,
    #[serde(default)]
    visible: bool,
    #[serde(default, rename = "internalIDVisible")]
    internal_id_visible: bool,
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cfg = match parse_flags(&args) {
        Ok(c) => c,
        Err(e) if e == "flag: help requested" => {
            eprint!("{USAGE}");
            return;
        }
        Err(e) => {
            eprintln!("ui scan smoke configuration: {e}");
            std::process::exit(2);
        }
    };
    if let Err(e) = run(&cfg).await {
        eprintln!("ui scan smoke failed: {e}");
        std::process::exit(1);
    }
    println!("ui scan smoke passed: id={:?} name={:?}", cfg.expected_id, cfg.expected_name);
}

fn parse_flags(args: &[String]) -> Result<Config, String> {
    let known = [
        "base-url", "email", "password", "fixture", "expected-id", "expected-name", "game", "lang", "verification-token", "chrome-path", "timeout", "headless", "register", "full-image", "screenshot", "artifacts",
    ];
    let f = goflag::Flags::parse(args, &known, &["headless", "register", "full-image"]).map_err(|e| if e.starts_with("flag: help") { e } else { format!("parsing flags: {e}") })?;
    if !f.rest.is_empty() {
        return Err(format!("unexpected positional arguments: {:?}", f.rest));
    }
    let mut cfg = Config {
        base_url: f.str("base-url", DEFAULT_BASE_URL),
        email: f.str("email", DEFAULT_EMAIL),
        password: f.str("password", &std::env::var("RCARD_PASSWORD").unwrap_or_default()),
        fixture: f.str("fixture", ""),
        expected_id: f.str("expected-id", ""),
        expected_name: f.str("expected-name", ""),
        game: f.str("game", "pokemon"),
        language: f.str("lang", "eng"),
        verification_token: f.str("verification-token", ""),
        chrome_path: f.str("chrome-path", ""),
        timeout: f.duration("timeout", DEFAULT_TIMEOUT).map_err(|e| format!("parsing flags: {e}"))?,
        headless: f.bool("headless", true),
        register: f.bool("register", true),
        full_image: f.bool("full-image", false),
        screenshot: f.str("screenshot", ""),
        artifact_dir: f.str("artifacts", ""),
    };
    validate_config(&mut cfg)?;
    Ok(cfg)
}

/// net/mail.ParseAddress, reduced to what the check needs: the bare address, or the
/// address inside `Name <addr>` (which the caller then rejects as a display name).
fn parse_address(s: &str) -> Result<String, String> {
    let addr = match (s.rfind('<'), s.ends_with('>')) {
        (Some(i), true) => &s[i + 1..s.len() - 1],
        _ => s,
    };
    let (local, domain) = addr.split_once('@').ok_or("mail: missing '@' or angle-addr")?;
    if local.is_empty() || domain.is_empty() || domain.contains('@') || addr.chars().any(|c| c.is_whitespace() || c == '<' || c == '>') {
        return Err("mail: invalid address".into());
    }
    Ok(addr.to_string())
}

fn validate_config(cfg: &mut Config) -> Result<(), String> {
    let mut base = url::Url::parse(cfg.base_url.trim()).map_err(|e| format!("invalid base url: {e}"))?;
    if base.scheme() != "http" && base.scheme() != "https" {
        return Err("base url scheme must be http or https".into());
    }
    if base.host_str().unwrap_or("").is_empty() {
        return Err("base url must include a host".into());
    }
    let path = base.path().trim_end_matches('/').to_string();
    base.set_path(&path);
    base.set_query(None);
    base.set_fragment(None);
    cfg.base_url = base.to_string().trim_end_matches('/').to_string();

    let address = parse_address(cfg.email.trim()).map_err(|e| format!("invalid email: {e}"))?;
    cfg.email = cfg.email.trim().to_string();
    if address != cfg.email {
        return Err("email must not include a display name".into());
    }
    if cfg.password.is_empty() {
        return Err("password must not be empty".into());
    }
    cfg.expected_id = cfg.expected_id.trim().to_string();
    if cfg.expected_id.is_empty() {
        return Err("expected id must not be empty".into());
    }
    cfg.expected_name = cfg.expected_name.trim().to_string();
    if cfg.expected_name.is_empty() {
        return Err("expected name must not be empty".into());
    }
    cfg.game = cfg.game.trim().to_string();
    if !SUPPORTED_GAMES.contains(&cfg.game.as_str()) {
        return Err(format!("unsupported game {:?}", cfg.game));
    }
    cfg.language = cfg.language.trim().to_string();
    if cfg.language.is_empty() {
        return Err("language must not be empty".into());
    }
    if cfg.timeout.is_zero() {
        return Err("timeout must be positive".into());
    }
    if cfg.fixture.trim().is_empty() {
        return Err("fixture must not be empty".into());
    }
    let fixture = std::path::absolute(&cfg.fixture).map_err(|e| format!("resolving fixture path: {e}"))?;
    let info = std::fs::metadata(&fixture).map_err(|e| format!("checking fixture: {e}"))?;
    if !info.is_file() {
        return Err("fixture must be a regular file".into());
    }
    cfg.fixture = fixture.to_string_lossy().into_owned();
    if !cfg.chrome_path.is_empty() {
        let p = std::path::absolute(&cfg.chrome_path).map_err(|e| format!("resolving chrome path: {e}"))?;
        std::fs::metadata(&p).map_err(|e| format!("checking chrome path: {e}"))?;
        cfg.chrome_path = p.to_string_lossy().into_owned();
    }
    Ok(())
}

fn e(err: impl std::fmt::Display) -> String {
    err.to_string()
}

fn js(s: &str) -> String {
    serde_json::to_string(s).expect("string")
}

async fn run(cfg: &Config) -> Result<(), String> {
    let mut builder = BrowserConfig::builder().viewport(None).no_sandbox().arg("--disable-dev-shm-usage");
    if !cfg.headless {
        builder = builder.with_head();
    }
    if !cfg.chrome_path.is_empty() {
        builder = builder.chrome_executable(&cfg.chrome_path);
    }
    let (mut browser, mut handler) = Browser::launch(builder.build()?).await.map_err(e)?;
    tokio::spawn(async move { while handler.next().await.is_some() {} });
    let res = tokio::time::timeout(cfg.timeout, session(&browser, cfg)).await.unwrap_or_else(|_| Err("context deadline exceeded".into()));
    let _ = browser.close().await;
    res
}

async fn session(browser: &Browser, cfg: &Config) -> Result<(), String> {
    let page = browser.new_page("about:blank").await.map_err(e)?;
    let metrics = SetDeviceMetricsOverrideParams::builder()
        .width(390)
        .height(844)
        .device_scale_factor(1.0)
        .mobile(false)
        .screen_orientation(ScreenOrientation::new(ScreenOrientationType::PortraitPrimary, 0))
        .build()?;
    async {
        page.execute(metrics).await?;
        page.execute(SetTouchEmulationEnabledParams::new(false)).await
    }
    .await
    .map_err(|err| format!("setting mobile viewport: {err}"))?;
    // Only the scan response ID is retained; authentication headers and cookies are never captured.
    let response_id: Arc<Mutex<Option<RequestId>>> = Arc::default();
    if !cfg.artifact_dir.is_empty() {
        page.execute(EnableParams::default()).await.map_err(|err| format!("observing scan response: {err}"))?;
        let mut events = page.event_listener::<EventResponseReceived>().await.map_err(|err| format!("observing scan response: {err}"))?;
        let slot = response_id.clone();
        tokio::spawn(async move {
            while let Some(ev) = events.next().await {
                if url::Url::parse(&ev.response.url).is_ok_and(|u| u.path() == "/api/scan") {
                    *slot.lock().expect("lock") = Some(ev.request_id.clone());
                }
            }
        });
    }
    authenticate(&page, cfg).await.map_err(|err| format!("authenticating through rendered ui: {err}"))?;
    let result = scan_fixture(&page, cfg).await.map_err(|err| format!("scanning fixture through rendered ui: {err}"))?;
    if !cfg.artifact_dir.is_empty() {
        let id = response_id.lock().expect("lock").clone();
        save_artifacts(&page, id, &cfg.artifact_dir, &result).await.map_err(|err| format!("saving actual scan artifacts: {err}"))?;
    }
    if !cfg.screenshot.is_empty() {
        eval_void(&page, r#"document.querySelector('[x-ref="scanResult"]')?.scrollIntoView({block:'nearest'})"#).await.map_err(|err| format!("scrolling scan result into view: {err}"))?;
        let shot = page.screenshot(chromiumoxide::page::ScreenshotParams::builder().build()).await.map_err(|err| format!("capturing rendered scan result: {err}"))?;
        if let Some(dir) = Path::new(&cfg.screenshot).parent() {
            std::fs::create_dir_all(dir).map_err(|err| format!("creating screenshot directory: {err}"))?;
        }
        write_private(Path::new(&cfg.screenshot), &shot).map_err(|err| format!("writing scan screenshot: {err}"))?;
    }
    validate_scan_result(&result, &cfg.expected_id, &cfg.expected_name)
}

fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    std::io::Write::write_all(&mut o.open(path)?, data)
}

async fn eval_value(page: &Page, expr: &str) -> Result<serde_json::Value, String> {
    Ok(page.evaluate(expr).await.map_err(e)?.value().cloned().unwrap_or(serde_json::Value::Null))
}

async fn eval_void(page: &Page, expr: &str) -> Result<(), String> {
    eval_value(page, expr).await.map(|_| ())
}

async fn eval<T: serde::de::DeserializeOwned>(page: &Page, expr: &str) -> Result<T, String> {
    serde_json::from_value(eval_value(page, expr).await?).map_err(e)
}

fn truthy(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(b) => *b,
        serde_json::Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        serde_json::Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// chromedp.Poll: re-evaluates until truthy or the timeout.
async fn poll(page: &Page, expr: &str, timeout: Duration, interval: Duration) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let last = match eval_value(page, expr).await {
            Ok(v) if truthy(&v) => return Ok(()),
            Ok(_) => None,
            Err(err) => Some(err),
        };
        if tokio::time::Instant::now() >= deadline {
            return Err(last.map_or_else(|| "context deadline exceeded".to_string(), |err| format!("context deadline exceeded: {err}")));
        }
        tokio::time::sleep(interval).await;
    }
}

async fn wait_visible(page: &Page, sel: &str) -> Result<(), String> {
    poll(page, &format!("(() => {{ const el = document.querySelector({}); return !!el && !!(el.offsetWidth || el.offsetHeight || el.getClientRects().length); }})()", js(sel)), Duration::from_secs(3600), Duration::from_millis(50)).await
}

async fn click(page: &Page, sel: &str) -> Result<(), String> {
    wait_visible(page, sel).await?;
    page.find_element(sel).await.map_err(e)?.click().await.map_err(e)?;
    Ok(())
}

/// chromedp.SetValue.
async fn set_value(page: &Page, sel: &str, value: &str) -> Result<(), String> {
    wait_visible(page, sel).await?;
    eval_void(page, &format!("document.querySelector({}).value = {}", js(sel), js(value))).await
}

fn page_url(base_url: &str, path: &str) -> String {
    format!("{}/{}", base_url.trim_end_matches('/'), path.trim_start_matches('/'))
}

async fn authenticate(page: &Page, cfg: &Config) -> Result<(), String> {
    if !cfg.verification_token.is_empty() {
        verify_account(page, &cfg.base_url, &cfg.verification_token, &cfg.password).await.map_err(|err| format!("verifying pre-registered account: {err}"))?;
    }
    async {
        page.goto(page_url(&cfg.base_url, "/auth")).await.map_err(e)?;
        wait_visible(page, LOGIN_EMAIL).await
    }
    .await
    .map_err(|err| format!("opening login page: {err}"))?;
    let (state, err) = match login(page, &cfg.email, &cfg.password).await {
        Ok(s) if s.is_logged_in => return Ok(()),
        Ok(s) => (s, None),
        Err(err) => (AuthState::default(), Some(err)),
    };
    if !cfg.register {
        return Err(login_failure(err, &state));
    }
    register(page, &cfg.email, &cfg.password).await.map_err(|err| format!("registering account: {err}"))?;
    Err("account registered but email verification is required; obtain the token from the confirmation email, then rerun with -verification-token, or use an existing verified account".into())
}

async fn login(page: &Page, email: &str, password: &str) -> Result<AuthState, String> {
    async {
        set_value(page, LOGIN_EMAIL, email).await?;
        set_value(page, LOGIN_PASSWORD, password).await?;
        click(page, LOGIN_SUBMIT).await
    }
    .await
    .map_err(|err| format!("submitting login form: {err}"))?;
    wait_for_auth_state(
        page,
        r#"(() => {
    const error = document.querySelector('#auth-error')?.textContent.trim() || '';
    const loggedIn = document.querySelector('button[hx-get="/centering"]') !== null;
    return loggedIn || error.length > 0;
})()"#,
    )
    .await
}

async fn register(page: &Page, email: &str, password: &str) -> Result<(), String> {
    async {
        click(page, "#register-tab").await?;
        wait_visible(page, REGISTER_EMAIL).await?;
        set_value(page, REGISTER_EMAIL, email).await?;
        set_value(page, REGISTER_PASSWORD, password).await?;
        set_value(page, REGISTER_CONFIRM, password).await?;
        click(page, REGISTER_SUBMIT).await
    }
    .await
    .map_err(|err| format!("submitting registration form: {err}"))?;
    let state = wait_for_auth_state(
        page,
        r#"(() => {
    const text = document.querySelector('#main-content')?.textContent || '';
    const error = document.querySelector('#auth-register-error')?.textContent.trim() || '';
    return text.includes('Registration successful') || error.length > 0;
})()"#,
    )
    .await?;
    if !state.register_error.is_empty() {
        return Err(format!("registration rejected: {}", state.register_error));
    }
    if !state.is_registered {
        return Err("registration did not render its success state".into());
    }
    Ok(())
}

async fn verify_account(page: &Page, base_url: &str, token: &str, password: &str) -> Result<(), String> {
    let confirm = format!("{}?token={}", page_url(base_url, "/auth/confirm"), url::form_urlencoded::byte_serialize(token.as_bytes()).collect::<String>());
    let submit = r#"form[hx-post="/auth/confirm"] button[type="submit"]"#;
    async {
        page.goto(confirm).await.map_err(e)?;
        set_value(page, "#confirm-password", password).await?;
        click(page, submit).await?;
        poll(page, "document.querySelector('#confirm-content')?.textContent.includes('Identity Verified') === true", Duration::from_secs(15), Duration::from_millis(50)).await
    }
    .await
    .map_err(|err| format!("submitting confirmation form: {err}"))
}

async fn wait_for_auth_state(page: &Page, condition: &str) -> Result<AuthState, String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let mut last_error: Option<String> = None;
    loop {
        match eval::<bool>(page, condition).await {
            Ok(true) => match eval::<AuthState>(
                page,
                r#"(() => {
    const content = document.querySelector('#main-content')?.textContent || '';
    return {
        path: location.pathname,
        loginError: document.querySelector('#auth-error')?.textContent.trim() || '',
        registerError: document.querySelector('#auth-register-error')?.textContent.trim() || '',
        isLoggedIn: document.querySelector('button[hx-get="/centering"]') !== null,
        isRegistered: content.includes('Registration successful')
    };
})()"#,
            )
            .await
            {
                Ok(s) => return Ok(s),
                Err(err) => last_error = Some(err),
            },
            Ok(false) => {}
            Err(err) => last_error = Some(err),
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(match last_error {
                Some(err) => format!("waiting for authentication response: {err} (for local http, set SECURE_COOKIES=false)"),
                None => "authentication response timed out; for local http, set SECURE_COOKIES=false".into(),
            });
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn login_failure(err: Option<String>, state: &AuthState) -> String {
    if let Some(err) = err {
        return err;
    }
    if !state.login_error.is_empty() {
        return format!("login rejected: {}", state.login_error);
    }
    format!("login did not establish a session (path {:?}); for local http, set SECURE_COOKIES=false", state.path)
}

async fn scan_fixture(page: &Page, cfg: &Config) -> Result<ScanResult, String> {
    let result_timeout = cfg.timeout.saturating_sub(Duration::from_secs(15)).max(Duration::from_secs(1));
    let steps = async {
        wait_visible(page, SCAN_NAVIGATION).await?;
        eval_void(page, &format!("localStorage.setItem('pokget_scan_lang', {})", js(&cfg.language))).await?;
        eval_void(page, &format!("localStorage.setItem('pokget_scan_game', {})", js(&cfg.game))).await?;
        // Load the scan fragment through htmx itself: clicking the sidebar entry raced
        // htmx initialization on a slow edge and fell through to a full navigation.
        poll(page, "Boolean(window.htmx)", Duration::from_secs(10), Duration::from_millis(50)).await?;
        eval_void(page, "window.htmx.ajax('GET', '/centering', {target: '#main-content', swap: 'innerHTML'})").await?;
        poll(page, &format!("!!document.querySelector({})", js(FILE_INPUT)), Duration::from_secs(15), Duration::from_millis(50))
            .await
            .map_err(|err| format!("waiting for the scanner upload input: {err}"))?;
        let input = page.find_element(FILE_INPUT).await.map_err(e)?;
        let upload = chromiumoxide::cdp::browser_protocol::dom::SetFileInputFilesParams::builder().files(vec![cfg.fixture.clone()]).backend_node_id(input.backend_node_id).build()?;
        page.execute(upload).await.map_err(e)?;
        poll(
            page,
            r#"(() => {
				const root = document.querySelector('#main-content .scanner-shell');
				if (!root || !window.Alpine) return false;
				const state = Alpine.$data(root);
				const image = root.querySelector('.scanner-frame img');
				return Boolean(state.previewURL) && !state.scanning && image?.complete && image.naturalWidth > 0;
			})()"#,
            Duration::from_secs(15),
            Duration::from_millis(100),
        )
        .await?;
        if cfg.full_image {
            include_full_image_with_guides(page).await?;
        }
        wait_visible(page, SCAN_UPLOAD).await?;
        poll(
            page,
            r#"(() => {
				const button = document.querySelector('[data-testid="scan-selected-crop"]');
				return Boolean(button) && !button.disabled && button.closest('[inert]') === null;
			})()"#,
            Duration::from_secs(5),
            Duration::from_millis(50),
        )
        .await?;
        eval_void(page, r#"document.querySelector('[data-testid="scan-selected-crop"]').click()"#).await?;
        poll(
            page,
            r#"(() => {
				const root = document.querySelector('#main-content .scanner-shell');
				if (!root || !window.Alpine) return false;
				const state = Alpine.$data(root);
				return state.scanning || Boolean(state.scanError) || Boolean(state.detectedCard);
			})()"#,
            Duration::from_secs(5),
            Duration::from_millis(50),
        )
        .await?;
        poll(
            page,
            r#"(() => {
                const root = document.querySelector('#main-content .scanner-shell');
                if (!root || !window.Alpine) return false;
                const state = Alpine.$data(root);
				if (state.scanError) return true;
				const panel = root.querySelector('[x-show="detectedCard"]');
				if (state.detectedCard === '' || !panel) return false;
				const bounds = panel.getBoundingClientRect();
				const style = getComputedStyle(panel);
				return style.display !== 'none' && style.visibility !== 'hidden' &&
					bounds.width > 0 && bounds.height > 0;
            })()"#,
            result_timeout,
            Duration::from_millis(100),
        )
        .await
    };
    if let Err(err) = steps.await {
        let debug: String = eval(
            page,
            r#"(() => {
    const root = document.querySelector('#main-content .scanner-shell');
    if (!root || !window.Alpine) return JSON.stringify({root: Boolean(root), alpine: Boolean(window.Alpine), path: location.pathname, navigationError: document.querySelector('[data-testid="navigation-error"]')?.textContent?.trim()});
    const state = Alpine.$data(root);
    return JSON.stringify({
        detectedCard: state.detectedCard,
        detectedID: state.detectedID,
		previewReady: Boolean(state.previewURL && state.previewBlob),
        scanning: state.scanning,
        scanStep: state.scanStep,
        scanStatus: state.scanStatus,
		scanError: state.scanError,
        needsReview: state.needsReview,
        topMatches: state.topMatches,
        panelDisplay: root.querySelector('[x-show="detectedCard"]')
            ? getComputedStyle(root.querySelector('[x-show="detectedCard"]')).display
            : 'missing'
    });
})()"#,
        )
        .await
        .unwrap_or_default();
        return Err(format!("uploading fixture and waiting for scan result: {err} (state: {debug})"));
    }
    eval(
        page,
        &format!(
            r#"(() => {{
    const root = document.querySelector('#main-content .scanner-shell');
    const panel = root?.querySelector('[x-show="detectedCard"]');
	const nameNode = panel?.querySelector('[x-text="detectedCard"]');
	const idNode = panel?.querySelector('{DETECTED_CARD_ID}');
	if (!root || !panel || !nameNode || !idNode || !window.Alpine) {{
		return {{id: '', name: '', stateID: '', stateName: '', error: '', visible: false}};
    }}
    const state = Alpine.$data(root);
	const panelStyle = getComputedStyle(panel);
	const nameStyle = getComputedStyle(nameNode);
	const idStyle = getComputedStyle(idNode);
	const panelBounds = panel.getBoundingClientRect();
	const nameBounds = nameNode.getBoundingClientRect();
	const idBounds = idNode.getBoundingClientRect();
	const visible = panelStyle.display !== 'none' && panelStyle.visibility !== 'hidden' &&
		nameStyle.display !== 'none' && nameStyle.visibility !== 'hidden' &&
		idStyle.display !== 'none' && idStyle.visibility !== 'hidden' &&
		panelBounds.width > 0 && panelBounds.height > 0 &&
		nameBounds.width > 0 && nameBounds.height > 0 &&
		idBounds.width > 0 && idBounds.height > 0;
    return {{
		id: String(idNode.dataset.cardId || ''),
		name: String(nameNode.textContent || ''),
		stateID: String(state.detectedID || ''),
		stateName: String(state.detectedCard || ''),
		error: String(state.scanError || ''),
		internalIDVisible: [state.detectedID, ...state.topMatches.map(match => match.id)].filter(Boolean).some(id => panel.innerText.includes(id)),
        visible: visible
    }};
}})()"#
        ),
    )
    .await
    .map_err(|err| format!("reading rendered scan result: {err}"))
}

async fn include_full_image_with_guides(page: &Page) -> Result<(), String> {
    for (label, key, target) in [("Left crop guide", "ArrowLeft", 0i64), ("Right crop guide", "ArrowRight", 100), ("Top crop guide", "ArrowUp", 0), ("Bottom crop guide", "ArrowDown", 100)] {
        let selector = format!(r#"[role="slider"][aria-label="{label}"]"#);
        let el = page.find_element(selector.as_str()).await.map_err(|err| format!("reading {label}: {err}"))?;
        let current = el.attribute("aria-valuenow").await.map_err(|err| format!("reading {label}: {err}"))?;
        let value = current.as_deref().and_then(|c| c.parse::<i64>().ok()).filter(|v| (0..=100).contains(v));
        let Some(value) = value else {
            return Err(format!("{label} has invalid slider position {:?}", current.unwrap_or_default()));
        };
        async {
            el.focus().await.map_err(e)?;
            for _ in 0..(value - target).abs() {
                el.press_key(key).await.map_err(e)?;
            }
            poll(page, &format!("document.querySelector({}).getAttribute('aria-valuenow')==={}", js(&selector), js(&target.to_string())), Duration::from_secs(2), Duration::from_millis(50)).await
        }
        .await
        .map_err(|err| format!("adjusting {label} through its keyboard control: {err}"))?;
    }
    Ok(())
}

/// scanArtifactCapture.save: the exact Blob the scanner submitted, the actual
/// /api/scan response and the rendered result.
async fn save_artifacts(page: &Page, response_id: Option<RequestId>, directory: &str, result: &ScanResult) -> Result<(), String> {
    use base64::Engine as _;
    let data_url: String = eval(page, "(() => {const blob=Alpine.$data(document.querySelector('.scanner-shell')).lastScanBlob;if(!blob)throw new Error('No submitted scan Blob');return new Promise((resolve,reject)=>{const reader=new FileReader();reader.onload=()=>resolve(reader.result);reader.onerror=()=>reject(reader.error);reader.readAsDataURL(blob)})})()").await?;
    let metadata = eval_value(page, "(() => {const state=Alpine.$data(document.querySelector('.scanner-shell'));const image=document.querySelector('.scanner-frame img');return {lines:{left:state.lines.left,right:state.lines.right,top:state.lines.top,bottom:state.lines.bottom},rotation:state.previewRotation,game:state.game,language:state.lang,needs_review:state.needsReview,match_confirmed:state.matchConfirmed,uploaded_bytes:state.lastScanBlob?.size,uploaded_type:state.lastScanBlob?.type,preview_rendered:Boolean(image?.complete&&image?.naturalWidth),viewport:{width:innerWidth,height:innerHeight}}})()").await?;
    let (_, encoded) = data_url.split_once(',').ok_or("submitted Blob is not a data URL")?;
    let upload = base64::engine::general_purpose::STANDARD.decode(encoded).map_err(|err| format!("decode submitted Blob: {err}"))?;
    let id = response_id.ok_or("no actual /api/scan response was observed")?;
    let body = page.execute(GetResponseBodyParams::new(id)).await.map_err(|err| format!("read actual scan response: {err}"))?.result.body;
    std::fs::create_dir_all(directory).map_err(e)?;
    let rendered = serde_json::to_vec_pretty(&serde_json::json!({
        "rendered_result": result,
        "browser": metadata,
        "upload_sha256": hex::encode(sha2::Sha256::digest(&upload)),
    }))
    .map_err(e)?;
    let dir = PathBuf::from(directory);
    for (name, contents) in [("upload-crop.jpg", upload), ("scan-response.json", body.into_bytes()), ("rendered-result.json", rendered)] {
        write_private(&dir.join(name), &contents).map_err(e)?;
    }
    Ok(())
}

fn validate_scan_result(r: &ScanResult, expected_id: &str, expected_name: &str) -> Result<(), String> {
    if !r.error.is_empty() {
        return Err(format!("scanner displayed an error: {}", r.error));
    }
    if !r.visible {
        return Err("scan result panel is not visible".into());
    }
    if r.internal_id_visible {
        return Err("printing review exposes an internal catalog ID in visible copy".into());
    }
    let id = r.id.trim();
    if id != expected_id {
        return Err(format!("detected card id {id:?}, expected exact id {expected_id:?}"));
    }
    let name = r.name.trim();
    if name != expected_name {
        return Err(format!("detected card name {name:?}, expected exact name {expected_name:?}"));
    }
    let state_id = r.state_id.trim();
    if state_id != expected_id {
        return Err(format!("scanner state id {state_id:?}, expected exact id {expected_id:?}"));
    }
    let state_name = r.state_name.trim();
    if state_name != expected_name {
        return Err(format!("scanner state name {state_name:?}, expected exact name {expected_name:?}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let d = std::env::temp_dir().join(format!("ui-scan-{}-{}", std::process::id(), rand::random::<u64>()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn fixture() -> String {
        let p = temp_dir().join("card.jpg");
        std::fs::write(&p, b"fixture").unwrap();
        p.to_string_lossy().into_owned()
    }

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parse_flags_ok() {
        let fixture = fixture();
        let shot = temp_dir().join("scan.png").to_string_lossy().into_owned();
        let art = temp_dir().to_string_lossy().into_owned();
        let cfg = parse_flags(&args(&[
            "-base-url", "http://localhost:18066/", "-email", "smoke@example.com", "-password", "secret", "-fixture", &fixture, "-expected-id", "card-123", "-expected-name", "Exact Card", "-game", "weiss_schwarz", "-lang",
            "jpn", "-timeout", "45s", "-headless=false", "-full-image", "-screenshot", &shot, "-artifacts", &art,
        ]))
        .expect("parseFlags");
        assert_eq!(cfg.base_url, "http://localhost:18066");
        assert_eq!(cfg.fixture, fixture);
        assert_eq!(cfg.language, "jpn");
        assert_eq!(cfg.game, "weiss_schwarz");
        assert_eq!(cfg.timeout, Duration::from_secs(45));
        assert!(!cfg.headless);
        assert!(cfg.full_image && !cfg.screenshot.is_empty() && !cfg.artifact_dir.is_empty());
    }

    #[test]
    fn parse_flags_rejects_invalid_configuration() {
        let fixture = fixture();
        let missing = temp_dir().join("missing.jpg").to_string_lossy().into_owned();
        let pw = format!("pw-{}", rand::random::<u64>());
        let cases: &[(&str, Vec<&str>, &str)] = &[
            ("unsupported base url scheme", vec!["-base-url", "ftp://localhost", "-password", &pw, "-fixture", &fixture, "-expected-id", "id", "-expected-name", "name"], "scheme must be http or https"),
            ("unsupported game", vec!["-password", &pw, "-fixture", &fixture, "-expected-id", "id", "-expected-name", "name", "-game", "chess"], "unsupported game"),
            ("missing password", vec!["-password", "", "-fixture", &fixture, "-expected-id", "id", "-expected-name", "name"], "password must not be empty"),
            ("missing fixture", vec!["-password", &pw, "-fixture", &missing, "-expected-id", "id", "-expected-name", "name"], "checking fixture"),
            ("missing expected id", vec!["-password", &pw, "-fixture", &fixture, "-expected-name", "name"], "expected id must not be empty"),
            ("missing expected name", vec!["-password", &pw, "-fixture", &fixture, "-expected-id", "id"], "expected name must not be empty"),
        ];
        for (name, a, want) in cases {
            let err = parse_flags(&args(a)).expect_err(name);
            assert!(err.contains(want), "{name}: error = {err:?}, expected to contain {want:?}");
        }
    }

    #[test]
    fn validate_scan_result_cases() {
        let ok = ScanResult { id: "card-123".into(), name: "Exact Card".into(), state_id: "card-123".into(), state_name: "Exact Card".into(), visible: true, ..Default::default() };
        let cases: Vec<(&str, ScanResult, &str)> = vec![
            ("exact visible match", ok.clone(), ""),
            ("internal ID visible in product copy", ScanResult { internal_id_visible: true, ..ok.clone() }, "internal catalog ID"),
            ("hidden result", ScanResult { visible: false, ..ok.clone() }, "not visible"),
            ("id case mismatch", ScanResult { id: "CARD-123".into(), ..ok.clone() }, "expected exact id"),
            ("name case mismatch", ScanResult { name: "exact card".into(), ..ok.clone() }, "expected exact name"),
            ("state id mismatch", ScanResult { state_id: "different-id".into(), ..ok.clone() }, "scanner state id"),
            ("state name mismatch", ScanResult { state_name: "Different Card".into(), ..ok.clone() }, "scanner state name"),
        ];
        for (name, r, want) in cases {
            let res = validate_scan_result(&r, "card-123", "Exact Card");
            if want.is_empty() {
                assert!(res.is_ok(), "{name}: {res:?}");
            } else {
                let err = res.expect_err(name);
                assert!(err.contains(want), "{name}: error = {err:?}, expected to contain {want:?}");
            }
        }
    }

    #[test]
    fn page_url_cases() {
        assert_eq!(page_url("http://localhost:18066", "/centering"), "http://localhost:18066/centering");
        assert_eq!(page_url("http://localhost:18066/", "/auth"), "http://localhost:18066/auth");
    }

    #[test]
    fn email_display_name_is_rejected() {
        assert_eq!(parse_address("a@b.c").unwrap(), "a@b.c");
        assert_eq!(parse_address("Name <a@b.c>").unwrap(), "a@b.c");
        assert!(parse_address("no-at").is_err());
    }
}
