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

//! Checks on repository artifacts (templates/, static/, migrations/) that the Go
//! tests used to own: internal/handlers/templates_test.go and
//! internal/db/migration_policy_test.go (TestSchemaReconciliationMigration).
use crate::gotmpl::{Templates, V};
use crate::models::{Card, ErrorCard, PortfolioItem, WantlistItem};
use scraper::{ElementRef, Html, Selector};
use std::path::PathBuf;

fn repo(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join(path)
}

fn read(path: &str) -> String {
    std::fs::read_to_string(repo(path)).unwrap_or_else(|e| panic!("read {path}: {e}"))
}

fn templates() -> Templates {
    Templates::load_dir(&repo("templates").to_string_lossy()).expect("parse application templates")
}

/// (file name, contents) of every templates/*.html.
fn template_files() -> Vec<(String, String)> {
    let mut out: Vec<_> = std::fs::read_dir(repo("templates"))
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".html"))
        .map(|n| {
            let s = read(&format!("templates/{n}"));
            (n, s)
        })
        .collect();
    out.sort();
    assert!(!out.is_empty(), "no templates found");
    out
}

fn render(t: &Templates, name: &str, data: &V) -> String {
    t.render(name, data).unwrap_or_else(|e| panic!("execute {name}: {e}"))
}

/// executeApplicationTemplate.
fn render_basic(t: &Templates, name: &str) -> String {
    render(t, name, &V::map().set("CSRFToken", "test-csrf-token").set("BuildVersion", "test"))
}

fn missing(out: &str, expected: &[&str]) -> Vec<String> {
    expected.iter().filter(|e| !out.contains(*e)).map(|e| format!("output does not contain {e:?}")).collect()
}

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Regex `\b` before byte offset `i` when the next char is a word char.
fn boundary_before(s: &str, i: usize) -> bool {
    s[..i].chars().next_back().is_none_or(|c| !word(c))
}

fn boundary_after(s: &str, i: usize) -> bool {
    s[i..].chars().next().is_none_or(|c| !word(c))
}

fn digits(s: &str) -> &str {
    &s[..s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len())]
}

/// `4[4-9]|[5-9]\d|\d{3,}`: at least 44 px with two digits, or any three or more.
fn px_at_least_44(d: &str) -> bool {
    d.len() >= 3 || (d.len() == 2 && d.parse::<u32>().unwrap() >= 44)
}

/// The Go touchTargetRe:
/// `\b(?:min-)?h-(?:1[1-9]|[2-9]\d*)\b|\b(?:min-)?h-\[(?:4[4-9]|[5-9]\d|\d{3,})px\]|\bbtn(?:-[\w-]+)?\b|\bscan-progress-cancel\b`
fn touch_target_class(class: &str) -> bool {
    for (i, _) in class.match_indices("h-") {
        if !boundary_before(class, i) {
            continue;
        }
        let rest = &class[i + 2..];
        let d = digits(rest);
        if !d.is_empty() && boundary_after(rest, d.len()) {
            let b = d.as_bytes();
            if (d.len() == 2 && b[0] == b'1' && b[1] != b'0') || (b'2'..=b'9').contains(&b[0]) {
                return true;
            }
        }
        if let Some(r) = rest.strip_prefix('[') {
            let d = digits(r);
            if px_at_least_44(d) && r[d.len()..].starts_with("px]") {
                return true;
            }
        }
    }
    for token in ["btn", "scan-progress-cancel"] {
        for (i, _) in class.match_indices(token) {
            if boundary_before(class, i) && boundary_after(class, i + token.len()) {
                return true;
            }
        }
    }
    false
}

/// `w-\[\d{3,}px\]` after removing `(?:min|max)-w-\[\d+px\]`.
fn fixed_width(source: &str) -> Option<String> {
    for (i, _) in source.match_indices("w-[") {
        let d = digits(&source[i + 3..]);
        if !source[i + 3 + d.len()..].starts_with("px]") || d.is_empty() {
            continue;
        }
        let constrained = i >= 4 && matches!(&source[i - 4..i], "min-" | "max-");
        if d.len() >= 3 && !constrained {
            return Some(format!("w-[{d}px]"));
        }
    }
    None
}

/// `<meta\b[^>]*name="viewport"[^>]*>`
fn viewport_meta(source: &str) -> Option<&str> {
    source.match_indices("<meta").find_map(|(i, _)| {
        let end = i + source[i..].find('>')? + 1;
        let tag = &source[i..end];
        (boundary_after(source, i + 5) && tag.contains("name=\"viewport\"")).then_some(tag)
    })
}

/// The quoted values of every `<attr>\s*=\s*"..."` for the given attribute suffixes.
fn attribute_values<'a>(source: &'a str, lower: &str, names: &[&str]) -> Vec<&'a str> {
    let mut out = Vec::new();
    for name in names {
        for (i, _) in lower.match_indices(name) {
            let rest = source[i + name.len()..].trim_start();
            let Some(rest) = rest.strip_prefix('=') else { continue };
            let Some(rest) = rest.trim_start().strip_prefix('"') else { continue };
            out.push(&rest[..rest.find('"').unwrap_or(rest.len())]);
        }
    }
    out
}

#[test]
fn application_templates_execute() {
    let t = templates();
    for name in ["auth.html", "centering_tool.html", "error_database_page.html", "index.html"] {
        render_basic(&t, name);
    }
}

#[test]
fn wantlist_template_supports_decimal_market_price() {
    let t = templates();
    let card = Card {
        id: "card-1".into(),
        name: "Test Card".into(),
        price_eur: 15.into(),
        price_usd: 16.into(),
        price_eur_valid: true,
        price_usd_valid: true,
        ..Card::default()
    };
    let item = WantlistItem { id: "want-1".into(), card_id: "card-1".into(), target_price: 10.0, card, ..WantlistItem::default() };
    let v = item.to_v().set("PriceEUR", 15.0).set("PriceUSD", 16.0).set("ProgressEUR", 150.0).set("ProgressUSD", 160.0);
    let data = V::map().set("CSRFToken", "test-csrf-token").set("CurrencySymbol", "€").set("UserCurrency", "EUR").set("Items", vec![v]);
    let out = render(&t, "wantlist.html", &data);
    assert!(out.contains("150%"), "wantlist progress does not contain 150%: {out:?}");
}

#[test]
fn error_database_template_renders_error_card_fields() {
    let t = templates();
    let e = ErrorCard {
        id: "error-1".into(),
        card_id: "card-1".into(),
        error_type: "Miscut".into(),
        description: "Shifted border".into(),
        estimated_value_multiplier: 1.5,
        image_url: "/static/img/logo.png".into(),
        ..ErrorCard::default()
    };
    let data = V::map().set("Errors", vec![e.to_v().set("CardName", "Test Card").set("SetName", "Test Set")]);
    let out = render(&t, "error_database.html", &data);
    let f = missing(&out, &["Test Card", "Test Set", "Shifted border"]);
    assert!(f.is_empty(), "{f:?}");
}

#[test]
fn centering_tool_renders_detected_card_id() {
    let out = render_basic(&templates(), "centering_tool.html");
    let doc = Html::parse_document(&out);
    let sel = Selector::parse(r#"[data-testid="detected-card-id"]"#).unwrap();
    let identity = doc.select(&sel).next().expect("detected-card-id");
    assert!(
        identity.value().attr(":data-card-id") == Some("detectedID") && identity.value().attr("x-text") == Some("detectedCard"),
        "printing name must retain exact identity in data-card-id"
    );
    let hidden = Selector::parse(r#"[x-text="detectedID"], [x-text="match.id"]"#).unwrap();
    assert_eq!(doc.select(&hidden).count(), 0, "internal catalog IDs must not appear in visible printing review copy");
}

#[test]
fn centering_tool_renders_accessible_full_screen_progress() {
    let out = render_basic(&templates(), "centering_tool.html");
    let f = missing(
        &out,
        &[
            r#"data-testid="scan-progress-overlay""#,
            r#"role="dialog""#,
            r#"aria-modal="true""#,
            r#"data-testid="scan-progress-elapsed""#,
            r#"data-testid="scan-progress-cancel""#,
            r#":inert="scanning""#,
        ],
    );
    assert!(f.is_empty(), "centering_tool.html: {f:?}");
}

#[test]
fn portfolio_workflow_templates_expose_safe_actions() {
    let t = templates();
    let index = render(
        &t,
        "index.html",
        &V::map().set("CSRFToken", "test-csrf-token").set("BuildVersion", "test").set("InitialView", "home").set("InitialPath", "/dashboard"),
    );
    let mut f = missing(
        &index,
        &[
            r#"hx-post="/auth/logout""#,
            r#"hx-post="/portfolio/delete""#,
            r#"hx-post="/portfolio/binder""#,
            r#"role="dialog""#,
            "/portfolio/editor-metadata",
            r#"data-testid="edit-metadata-retry""#,
            r#":disabled="!editReady""#,
        ],
    );
    if index.contains(r#"hx-get="/auth/logout""#) {
        f.push("index still exposes state-changing GET logout".into());
    }
    let item = PortfolioItem { id: "item-1".into(), binder_id: "binder-1".into(), card: Card { name: "Test Card".into(), ..Card::default() }, ..PortfolioItem::default() };
    let dashboard = render(
        &t,
        "dashboard.html",
        &V::map()
            .set("TotalValuation", 0.0)
            .set("Change24h", 0.0)
            .set("XPPercent", 0i64)
            .set("BinderCount", 1i64)
            .set("CurrencySymbol", "€")
            .set("UserCurrency", "EUR")
            .set("Portfolio", vec![item.to_v()]),
    );
    f.extend(missing(&dashboard, &["data-portfolio-item", r#"data-id="item-1""#, r#"data-binder-id="binder-1""#]));
    if dashboard.contains("&lt;no value&gt;") {
        f.push("dashboard renders a missing template field".into());
    }
    assert!(f.is_empty(), "{f:?}");
}

#[test]
fn mutation_templates_retain_errors_and_trade_identity() {
    let t = templates();
    let item = PortfolioItem { id: "portfolio-1".into(), card: Card { name: "Identity Card".into(), set: "Test Set".into(), ..Card::default() }, ..PortfolioItem::default() };
    let checks: Vec<(&str, V, Vec<&str>)> = vec![
        ("binders.html", V::map().set("CSRFToken", "test"), vec!["createError = $event.detail.xhr.responseText.trim()", r#"role="dialog""#]),
        ("wantlist.html", V::map().set("CSRFToken", "test"), vec!["addError = $event.detail.xhr.responseText.trim()", r#"aria-live="assertive""#]),
        (
            "error_database.html",
            V::map().set("CSRFToken", "test").set("CanSubmit", true),
            vec![
                "submitError = $event.detail.xhr.responseText.trim()",
                "window.location.pathname === '/errors' ? window.location.pathname + window.location.search : '/errors'",
                "htmx.ajax('GET', reportsURL",
            ],
        ),
        (
            "trade.html",
            V::map().set("CurrencySymbol", "€").set("UserCurrency", "EUR").set("Portfolio", vec![item.to_v()]),
            vec!["Portfolio item: ", r#"value="portfolio-1""#, r#"data-label="Identity Card — Test Set"#],
        ),
    ];
    let mut f = Vec::new();
    for (name, data, expected) in checks {
        let out = render(&t, name, &data);
        f.extend(missing(&out, &expected).into_iter().map(|m| format!("{name}: {m}")));
    }
    assert!(f.is_empty(), "{f:?}");
}

#[test]
fn vault_javascript_uses_canonical_routes_and_scoped_swipe() {
    let script = read("static/js/vault.js");
    let mut f = missing(
        &script,
        &["currentFragmentPath()", "initSwipeToDelete(event.detail.target || document)", "[data-portfolio-item]:not([data-swipe-ready])", "method: 'POST'", "rcard-view-change"],
    );
    if script.contains("htmx.ajax('GET', window.location.pathname") {
        f.push("pull-to-refresh still loads the shell pathname into the fragment target".into());
    }
    assert!(f.is_empty(), "vault.js: {f:?}");
}

#[test]
fn manifest_icon_metadata_matches_asset() {
    let manifest: serde_json::Value = serde_json::from_str(&read("static/manifest.json")).expect("decode manifest.json");
    let icons = manifest["icons"].as_array().expect("icons");
    let expected = [("/static/img/icon-192.png", 192u32), ("/static/img/icon-512.png", 512)];
    assert_eq!(icons.len(), expected.len(), "manifest icon count");
    let worker = read("static/js/sw.js");
    let mut f = Vec::new();
    for icon in icons {
        let s = |k: &str| icon[k].as_str().unwrap_or("").to_string();
        let src = s("src");
        let Some(&(_, size)) = expected.iter().find(|(p, _)| *p == src) else {
            panic!("unexpected manifest icon source {src:?}");
        };
        if s("sizes") != format!("{size}x{size}") {
            f.push(format!("{src}: declared sizes = {:?}", s("sizes")));
        }
        if s("type") != "image/png" || s("purpose") != "any" {
            f.push(format!("{src}: icon metadata = type {:?} purpose {:?}, want image/png and any", s("type"), s("purpose")));
        }
        let (w, h) = image::image_dimensions(repo(src.trim_start_matches('/'))).expect("decode PNG config");
        if (w, h) != (size, size) {
            f.push(format!("{src}: decoded dimensions = {w}x{h}, want {size}x{size}"));
        }
        if !worker.contains(&src) {
            f.push(format!("service worker does not precache {src:?}"));
        }
    }
    assert!(f.is_empty(), "{f:?}");
}

/// verifiedComponentTouchTargets: component selectors count as touch targets only
/// while their stylesheet rule still enforces a 44px height.
fn verified_component_touch_targets(f: &mut Vec<String>) -> String {
    let auth_css = read("static/css/auth.css");
    let measure_css = read("static/css/measure.css");
    let enforces = |css: &str, rule: &str| {
        css.match_indices(rule).any(|(i, _)| {
            let Some(block) = css[i + rule.len()..].trim_start().strip_prefix('{') else { return false };
            let block = &block[..block.find(['{', '}']).unwrap_or(block.len())];
            block.match_indices("height").any(|(j, _)| {
                let Some(v) = block[j + 6..].trim_start().strip_prefix(':') else { return false };
                let v = v.trim_start();
                let d = digits(v);
                px_at_least_44(d) && v[d.len()..].starts_with("px") && boundary_after(v, d.len() + 2)
            })
        })
    };
    let mut selectors = Vec::new();
    for (css, rule, selector) in [
        (&auth_css, ".auth-tab", ".auth-tab"),
        (&auth_css, ".auth-password-toggle", ".auth-password-toggle"),
        (&auth_css, ".auth-switch button, .auth-text-action", ".auth-switch button, .auth-text-action"),
        (&measure_css, ".card-tools-modes>button", ".card-tools-modes > button"),
        (&measure_css, ".measure-shell button:not(.measure-guide):not(.measure-corner)", ".measure-shell button:not(.measure-guide):not(.measure-corner):not(.measure-text-button)"),
        (&measure_css, ".measure-shell button.measure-text-button", ".measure-shell button.measure-text-button"),
    ] {
        if !enforces(css, rule) {
            f.push(format!("component {rule} no longer enforces a 44px touch target"));
        }
        selectors.push(selector.to_string());
    }
    // The image stage scales by zoom; guides and perspective handles divide their
    // target size by that zoom to keep 44 physical CSS pixels.
    let measure_js: String = read("static/js/measure.js").chars().filter(|c| !c.is_whitespace()).collect();
    for snippet in ["transform:scale(${this.zoom})", "--guide-hit:${44/this.zoom}px"] {
        if !measure_js.contains(snippet) {
            f.push(format!("measurement guide scaling contract missing {snippet:?}"));
        }
    }
    for snippet in ["width:var(--guide-hit)", "height:var(--guide-hit)"] {
        if !measure_css.contains(snippet) {
            f.push(format!("measurement guide target missing {snippet:?}"));
        }
    }
    selectors.push(".measure-shell .measure-guide".into());
    selectors.push(r#".measure-shell .measure-corner[\:style*="width:${44/zoom}px;height:${44/zoom}px"]"#.into());
    selectors.join(", ")
}

/// Every page ships mobile-first markup: a correct viewport meta on full documents,
/// no fixed desktop-only pixel widths, and ~44px touch targets on buttons.
#[test]
fn templates_use_mobile_first_responsive_markup() {
    let mut f = Vec::new();
    let components = Selector::parse(&verified_component_touch_targets(&mut f)).expect("component selector");
    let button = Selector::parse("button").unwrap();
    for (name, source) in template_files() {
        if source.contains("<!DOCTYPE") || source.contains("<!doctype") {
            match viewport_meta(&source) {
                None => f.push(format!("{name}: full document is missing a viewport meta tag")),
                Some(v) => {
                    if !v.contains("width=device-width") {
                        f.push(format!("{name}: viewport meta lacks width=device-width: {v}"));
                    }
                    if !v.contains("viewport-fit=cover") {
                        f.push(format!("{name}: viewport meta lacks viewport-fit=cover: {v}"));
                    }
                }
            }
        }
        if let Some(m) = fixed_width(&source) {
            f.push(format!("{name}: template uses fixed desktop-only width {m:?}"));
        }
        // html5ever keeps <template> content out of the tree; Go's x/net/html parses it
        // as ordinary children, which the scoped component selectors rely on.
        let doc = Html::parse_document(&source.replace("<template", "<div data-template").replace("</template>", "</div>"));
        for b in doc.select(&button) {
            let ok = touch_target_class(b.value().attr("class").unwrap_or("")) || components.matches(&b);
            if !ok {
                f.push(format!("{name}: button without a ~44px touch target: {}", outer(b)));
            }
        }
    }
    assert!(f.is_empty(), "{}", f.join("\n"));
}

fn outer(e: ElementRef) -> String {
    e.html()
}

/// Every static asset reference carries the build version, so a deploy cannot pin
/// an old file in browsers or the service worker.
#[test]
fn templates_version_every_static_asset() {
    let mut f = Vec::new();
    for (name, source) in template_files() {
        let lower = source.to_ascii_lowercase();
        for v in attribute_values(&source, &lower, &["src", "href"]) {
            // Go: (?:src|href)="(/static/[^"]*)" (no spaces around =).
            if v.starts_with("/static/") && !v.contains("?v=") {
                f.push(format!("{name} references {v:?} without a build version"));
            }
        }
    }
    assert!(f.is_empty(), "{}", f.join("\n"));
}

/// No template points a script, stylesheet, font or image at another origin.
#[test]
fn templates_reference_only_app_assets() {
    let mut f = Vec::new();
    for (name, source) in template_files() {
        let lower = source.to_ascii_lowercase();
        for v in attribute_values(&source, &lower, &["src", "href", "formaction"]) {
            let a = v.trim().to_ascii_lowercase();
            if a.starts_with("http:") || a.starts_with("https:") || a.starts_with("//") {
                f.push(format!("{name} references an external asset: {v:?}"));
            }
        }
    }
    assert!(f.is_empty(), "{}", f.join("\n"));
}

/// The same rule for CSS url() references, including the generated Tailwind output.
#[test]
fn stylesheets_reference_only_app_assets() {
    let mut files: Vec<_> = std::fs::read_dir(repo("static/css")).unwrap().filter_map(Result::ok).filter(|e| e.file_name().to_string_lossy().ends_with(".css")).collect();
    files.sort_by_key(|e| e.file_name());
    assert!(!files.is_empty(), "no stylesheets found");
    let mut f = Vec::new();
    for e in files {
        let css = std::fs::read_to_string(e.path()).unwrap().to_ascii_lowercase();
        for (i, _) in css.match_indices("url(") {
            let r = css[i + 4..].trim_start();
            let r = r.strip_prefix(['\'', '"']).unwrap_or(r);
            let r = r.strip_prefix("https:").or_else(|| r.strip_prefix("http:")).unwrap_or(r);
            if r.starts_with("//") {
                f.push(format!("{} references an external URL", e.file_name().to_string_lossy()));
            }
        }
    }
    assert!(f.is_empty(), "{f:?}");
}

#[test]
fn schema_reconciliation_migration() {
    let sql = read("migrations/000028_reconcile_legacy_schema.up.sql").to_lowercase();
    let f = missing(
        &sql,
        &[
            "alter table cards add column if not exists variant text",
            "alter table cards add column if not exists change_24h numeric",
            "alter table cards add column if not exists rarity text",
            "alter table cards add column if not exists source_id text references catalog_sources(id)",
            "alter table cards add column if not exists superseded_by_card_id text",
            "create table if not exists price_history",
            "create table if not exists price_alerts",
            "create table if not exists catalog_sources",
            "create table if not exists catalog_source_state",
            "create table if not exists catalog_sync_runs",
            "create table if not exists catalog_printings",
            "create table if not exists card_images",
            "create table if not exists card_fingerprints",
            "create index if not exists idx_price_alerts_user_id",
        ],
    );
    assert!(f.is_empty(), "schema reconciliation migration: {f:?}");
}

/// Self-checks of the hand-written matchers against the Go regexes' behaviour.
#[test]
fn matchers_follow_the_go_regexes() {
    for yes in ["h-11", "min-h-12", "sm:h-14 w-full", "h-[44px]", "min-h-[120px]", "btn", "btn-primary", "x scan-progress-cancel", "h-2.5", "h-8"] {
        assert!(touch_target_class(yes), "{yes}");
    }
    for no in ["h-10", "h-110", "h-1", "h-[43px]", "btnx", "xbtn", "p-4"] {
        assert!(!touch_target_class(no), "{no}");
    }
    assert_eq!(fixed_width(r#"class="max-w-[640px] min-w-[300px]""#), None);
    assert_eq!(fixed_width(r#"class="w-[640px]""#).as_deref(), Some("w-[640px]"));
    assert_eq!(fixed_width(r#"class="w-[64px]""#), None);
}

// cmd/rcard/app_test.go: TestDeriveKey.
#[test]
fn derive_key_is_deterministic_and_purpose_bound() {
    let key = crate::csrf::derive_key("master-key", "rcard:csrf:auth");
    assert_eq!(key.len(), 32, "deriveKey length");
    assert_eq!(key, crate::csrf::derive_key("master-key", "rcard:csrf:auth"), "deriveKey is not deterministic");
    assert_ne!(key, crate::csrf::derive_key("master-key", "rcard:crypto:aes256"), "deriveKey returns the same key for different purposes");
}

// cmd/rcard/app_test.go: TestDetectBuildVersion.
#[test]
fn build_version_uses_the_tailwind_mtime_or_falls_back_to_1() {
    let dir = std::env::temp_dir().join(format!("rcard-build-version-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(crate::build_version(&dir.to_string_lossy()), "1", "missing asset falls back to 1");
    std::fs::create_dir_all(dir.join("css")).unwrap();
    let css = dir.join("css").join("tailwind.css");
    std::fs::write(&css, "/* css */").unwrap();
    let want = std::fs::metadata(&css).unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs().to_string();
    assert_eq!(crate::build_version(&dir.to_string_lossy()), want, "uses asset modification time");
    let _ = std::fs::remove_dir_all(&dir);
}
