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

//! Port of cmd/ui_scan_test/mobile_optimization_test.go (the fixture lives in mod.rs).
use super::*;

const OBSERVE_MISPRINT_REQUEST: &str = r#"(() => {
			window.misprintSearchComplete = false;
			let request;
			const before = event => { if (event.detail.requestConfig?.verb?.toLowerCase() === 'get') { request = event.detail.xhr; document.body.removeEventListener('htmx:beforeRequest', before); } };
			const complete = event => {
				if (event.detail.xhr !== request || (event.type === 'htmx:afterRequest' && event.detail.successful)) return;
				window.misprintSearchComplete = true;
				window.misprintRequestURL = event.detail.xhr.responseURL;
				document.body.removeEventListener('htmx:afterRequest', complete);
				document.body.removeEventListener('htmx:afterSettle', complete);
			};
			document.body.addEventListener('htmx:afterRequest', complete);
			document.body.addEventListener('htmx:afterSettle', complete);
			document.body.addEventListener('htmx:beforeRequest', before);
		})()"#;

const T3: Duration = Duration::from_secs(3);

/// submitMisprintSearch.
pub(super) async fn submit_misprint_search(b: &B, query: &str, kind: &str) -> R {
    b.poll_for(
        r#"(() => {
			const form = document.querySelector('#misprint-search');
			if (!form) return false;
			if (window.htmx && (!form['htmx-internal-data'] || !form['htmx-internal-data'].listenerInfos)) {
				window.htmx.process(form);
			}
			return true;
		})()"#,
        T3,
    )
    .await?;
    b.run(OBSERVE_MISPRINT_REQUEST).await?;
    b.run(&format!(
        r#"(() => {{
			const form = document.querySelector('#misprint-search');
			if (!form) throw new Error('server search form is missing');
			form.elements.q.value = {}; form.elements.type.value = {};
			form.requestSubmit();
		}})()"#,
        js(query),
        js(kind)
    ))
    .await?;
    b.poll_for("window.misprintSearchComplete", T3).await
}

/// clickMisprintLink.
pub(super) async fn click_misprint_link(b: &B, selector: &str) -> R {
    b.poll_for(
        &format!(
            r#"(() => {{
			const link = document.querySelector({});
			if (!link) return false;
			if (window.htmx && (!link['htmx-internal-data'] || !link['htmx-internal-data'].listenerInfos)) {{
				window.htmx.process(link);
			}}
			return true;
		}})()"#,
            js(selector)
        ),
        T3,
    )
    .await?;
    b.run(OBSERVE_MISPRINT_REQUEST).await?;
    b.click(selector).await?;
    b.poll_for("window.misprintSearchComplete", T3).await
}

fn query_of(href: &str) -> HashMap<String, String> {
    let u = url::Url::parse("http://x").unwrap().join(href).unwrap();
    let mut m = HashMap::new();
    for (k, v) in u.query_pairs() {
        m.entry(k.into_owned()).or_insert_with(|| v.into_owned());
    }
    m
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_optimization_misprint_search_and_pagination() {
    run_test(40, async {
        let Some(b) = hardening_page("/?filled=1&view=errors&catalog=1").await else { return };
        let initial: i64 = b.eval("document.querySelectorAll('[data-misprint]').length").await.unwrap();
        let first_page = b.text("#main-content").await.unwrap();
        assert!(initial == 24 && !first_page.contains("Archive target report"), "fixture must start with 24 recent reports, without the older target: count={initial}");
        submit_misprint_search(&b, "Archive target", "ink").await.unwrap();
        let found: bool = b.eval("document.querySelectorAll('[data-misprint]').length === 1 && document.querySelector('[data-misprint]').textContent.includes('Archive target report')").await.unwrap();
        assert!(found, "server search did not find the report beyond the initial page");
        submit_misprint_search(&b, "Archive", "miscut").await.unwrap();
        for (name, selector, page, count) in [("next", r#"a[rel="next"]"#, 2, 1), ("previous", r#"a[rel="prev"]"#, 1, 24)] {
            let href: String = b.eval(&format!("document.querySelector({})?.getAttribute('href') || ''", js(selector))).await.unwrap();
            assert!(!href.is_empty(), "{name}: pagination link is missing");
            let q = query_of(&href);
            assert!(q.get("q").map(String::as_str) == Some("Archive") && q.get("type").map(String::as_str) == Some("miscut"), "{name}: paging link drops selected filters: {href}");
            click_misprint_link(&b, selector).await.unwrap();
            b.poll_for(&format!("document.querySelectorAll('[data-misprint]').length === {count} && document.querySelector('#misprint-search [name=q]').value === 'Archive' && document.querySelector('#misprint-search [name=type]').value === 'miscut'"), T3)
                .await
                .unwrap_or_else(|e| panic!("{name}: page {page} did not retain filter results: {e}"));
        }
    });
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_optimization_local_icons_render_as_glyphs() {
    run_test(40, async {
        let Some(b) = hardening_page("/?filled=1").await else { return };
        b.run(r#"window.optimizationFontReady = false; document.fonts.load('24px "Material Symbols Outlined"').then(() => { window.optimizationFontReady = true })"#).await.unwrap();
        b.poll_for("window.optimizationFontReady", T3).await.unwrap();
        let failures: Vec<String> = b
            .eval(
                r#"(() => {
		const failures = [];
		const icons = ['home', 'favorite', 'center_focus_strong', 'style', 'more_horiz', 'warning', 'search', 'check_circle', 'error', 'photo_library', 'shield_lock', 'download', 'flashlight_on', 'flashlight_off'];
		for (const name of icons) {
			const icon = document.createElement('span'); icon.className = 'material-symbols-outlined'; icon.textContent = name;
			icon.style.cssText = 'position:absolute;visibility:hidden;display:inline-block;font-size:24px;line-height:1;white-space:nowrap';
			document.body.append(icon);
			const width = icon.getBoundingClientRect().width;
			if (width < 23 || width > 25) failures.push(name + ' rendered at ' + width + 'px instead of one 24px glyph');
			icon.remove();
		}
		return failures;
	})()"#,
            )
            .await
            .unwrap();
        assert!(failures.is_empty(), "local icon font ligatures: {failures:?}");
    });
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_optimization_failed_misprint_search_can_recover() {
    run_test(40, async {
        let Some(b) = hardening_page("/?filled=1&view=errors&catalog=1").await else { return };
        submit_misprint_search(&b, "fail-request", "all").await.unwrap();
        b.poll_for(r#"document.querySelectorAll('[data-misprint]').length === 24 && [...document.querySelectorAll('[role="alert"]')].some(element => element.getClientRects().length && element.textContent.trim()) && !document.querySelector('#misprint-search button[type="submit"]').disabled"#, T3)
            .await
            .unwrap_or_else(|e| panic!("failed search does not preserve results, announce the failure, and allow retry: {e}"));
        submit_misprint_search(&b, "Archive target", "ink").await.unwrap();
        b.poll_for(r#"document.querySelectorAll('[data-misprint]').length === 1 && document.querySelector('[data-misprint]').textContent.includes('Archive target report') && ![...document.querySelectorAll('[role="alert"]')].some(element => element.getClientRects().length)"#, T3)
            .await
            .unwrap_or_else(|e| panic!("corrected search did not recover from the request failure: {e}"));
    });
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_optimization_cold_shell_uses_small_assets() {
    run_test(40, async {
        let Some(b) = hardening_page("/?filled=0").await else { return };
        b.poll_for("performance.getEntriesByType('resource').some(entry => new URL(entry.name).pathname === '/static/fonts/material-symbols-ui.woff2')", T3).await.unwrap();
        let paths: Vec<String> = b.eval("performance.getEntriesByType('resource').map(entry => new URL(entry.name).pathname)").await.unwrap();
        let mut errs = Vec::new();
        if !paths.iter().any(|p| p == "/static/img/logo-128.webp") {
            errs.push(format!("cold shell did not request the small logo: {paths:?}"));
        }
        for p in &paths {
            if p.ends_with(".ttf") || p == "/static/img/logo.png" {
                errs.push(format!("cold shell still requests a legacy large asset: {p}"));
            }
        }
        assert!(errs.is_empty(), "{}", errs.join("\n"));
    });
}

async fn touch(b: &B, kind: chromiumoxide::cdp::browser_protocol::input::DispatchTouchEventType, points: Vec<(f64, f64)>) -> R {
    use chromiumoxide::cdp::browser_protocol::input::{DispatchTouchEventParams, TouchPoint};
    let points = points.into_iter().map(|(x, y)| TouchPoint::new(x, y)).collect::<Vec<_>>();
    b.exec(DispatchTouchEventParams::new(kind, points)).await.map(|_| ())
}


#[test]
#[ignore = "needs Chromium"]
fn mobile_optimization_pull_refresh_retains_filters() {
    use chromiumoxide::cdp::browser_protocol::input::DispatchTouchEventType as T;
    run_test(40, async {
        let Some(b) = hardening_page("/?filled=1&view=errors&catalog=1").await else { return };
        submit_misprint_search(&b, "Archive", "miscut").await.unwrap();
        click_misprint_link(&b, r#"a[rel="next"]"#).await.unwrap();
        let res: R = async {
            b.run(OBSERVE_MISPRINT_REQUEST).await?;
            b.run("window.gestureAudit = []; for (const type of ['touchstart','touchmove','touchend','touchcancel']) document.querySelector('#main-content').addEventListener(type, event => window.gestureAudit.push({type, y: event.touches[0]?.clientY, top: event.currentTarget.scrollTop}), {passive:true})").await?;
            b.run("document.scrollingElement.scrollTop = 0; document.querySelector('#main-content').scrollTop = 0").await?;
            let y: f64 = b.eval("Math.max(document.querySelector('#main-content').getBoundingClientRect().top, document.querySelector('.app-header').getBoundingClientRect().bottom) + 24").await?;
            touch(&b, T::TouchStart, vec![(24.0, y)]).await?;
            touch(&b, T::TouchMove, vec![(24.0, y + 120.0)]).await?;
            b.touch_end().await?;
            b.poll_for("window.misprintSearchComplete", T3).await
        }
        .await;
        if let Err(e) = res {
            let diag: String = b
                .eval("JSON.stringify({events: window.gestureAudit, main: document.querySelector('#main-content').getBoundingClientRect().toJSON(), indicator: !!document.querySelector('.ptr-indicator'), initialized: vaultInitialized})")
                .await
                .unwrap_or_default();
            panic!("pull gesture did not complete its refresh request: {e}\n{diag}");
        }
        assert_misprint_page_context(&b).await;
    });
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_optimization_publication_retains_filters() {
    run_test(40, async {
        let Some(b) = hardening_page("/?filled=1&view=errors&catalog=1").await else { return };
        submit_misprint_search(&b, "Archive", "miscut").await.unwrap();
        click_misprint_link(&b, r#"a[rel="next"]"#).await.unwrap();
        let res: R = async {
            b.click(r#"[x-ref="submitErrorTrigger"]"#).await?;
            b.wait_visible("#error-card-id").await?;
            b.run("document.querySelector('#error-card-id').value = 'test-card'; document.querySelector('#error-type').value = 'Miscut'; document.querySelector('#error-description').value = 'Synthetic fixture report'").await?;
            b.run(OBSERVE_MISPRINT_REQUEST).await?;
            b.click(r#"[role="dialog"] button[type="submit"]"#).await?;
            b.poll_for("window.misprintSearchComplete", T3).await
        }
        .await;
        res.unwrap_or_else(|e| panic!("synthetic report publication did not refresh the list: {e}"));
        assert_misprint_page_context(&b).await;
    });
}

/// assertMisprintPageContext.
async fn assert_misprint_page_context(b: &B) {
    #[derive(serde::Deserialize, Debug)]
    #[serde(rename_all = "camelCase")]
    struct State {
        #[serde(rename = "requestURL")]
        request_url: String,
        query: String,
        kind: String,
        count: i64,
    }
    let s: State = b
        .eval("({requestURL: window.misprintRequestURL, query: document.querySelector('#misprint-query').value, kind: document.querySelector('#misprint-search [name=type]').value, count: document.querySelectorAll('[data-misprint]').length})")
        .await
        .unwrap();
    let q = query_of(&s.request_url);
    let g = |k: &str| q.get(k).cloned().unwrap_or_default();
    assert!(g("page") == "2" && g("q") == "Archive" && g("type") == "miscut" && s.query == "Archive" && s.kind == "miscut" && s.count == 1, "refresh lost filtered page 2: {s:?}");
}
