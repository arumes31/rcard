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

//! Port of cmd/ui_scan_test/scanner_review_test.go. Go opened a fresh tab per
//! viewport; here each viewport navigates the one tab afresh.
use super::*;

#[test]
#[ignore = "needs Chromium"]
fn uncertain_printing_requires_explicit_confirmation() {
    run_test(90, async {
        let Some(b) = browser().await else { return };
        let server = serve_handler(scanner_progress()).await;
        for (width, height) in [(320i64, 568i64), (390, 844), (1440, 1000)] {
            let sub = format!("width-{width}");
            let r: R = async {
                b.viewport(width, height).await?;
                b.navigate(&server.url).await?;
                b.poll("document.readyState === 'complete' && window.Alpine && document.querySelector('#scanner-root .scanner-shell') && Alpine.$data(document.querySelector('#scanner-root .scanner-shell')).$refs.scanResult").await?;
                eprintln!("{sub}: scanner ready");
                b.run(
                    r#"Alpine.$data(document.querySelector('#scanner-root .scanner-shell')).applyScanResult({
					detected: 'Pikachu', id: 'base1-58-en', price: 12.5, image_url: '/static/img/logo.png', set: 'Base Set', collector_number: '58/102', language: 'en', needs_review: true,
					top_matches: [
						{id: 'base1-58-en', name: 'Pikachu', price: 12.5, image_url: '/static/img/logo.png', set: 'Base Set', collector_number: '58/102', language: 'en'},
						{id: 'base1-58-de', name: 'Pikachu', price: 14.75, image_url: '/static/img/logo.png', set: 'Basis', collector_number: '58/102', language: 'de'}
					]
				})"#,
                )
                .await?;
                b.wait_visible(".scan-result").await?;
                b.poll_for("!document.querySelector('.scan-result').innerText.includes('base1-58')", Duration::from_secs(1)).await?;
                b.poll_for("document.activeElement === document.querySelector('.scan-result')", Duration::from_secs(5)).await?;
                eprintln!("{sub}: result focused");
                b.poll("document.querySelectorAll('.scan-candidate').length === 2 && document.querySelectorAll('.scan-candidate')[1].textContent.includes('Basis') && document.querySelectorAll('.scan-candidate')[1].textContent.includes('#58/102') && document.querySelectorAll('.scan-candidate')[1].textContent.includes('DE')").await?;
                b.scroll_into_view(".scan-candidate:nth-of-type(2)").await?;
                b.click(".scan-candidate:nth-of-type(2)").await?;
                b.run(r#"if (document.querySelector('[data-testid="detected-card-id"]')?.dataset?.cardId !== 'base1-58-de') { document.querySelectorAll('.scan-candidate')[1]?.click(); }"#).await?;
                eprintln!("{sub}: candidate clicked");
                b.poll(r#"document.querySelector('[data-testid="detected-card-id"]').dataset.cardId === 'base1-58-de' && document.querySelectorAll('.scan-candidate')[1].getAttribute('aria-pressed') === 'true' && !Alpine.$data(document.querySelector('#scanner-root .scanner-shell')).matchConfirmed"#).await?;
                b.poll(r#"!document.querySelector('button[\\@click="addToCollection()"]' ).getClientRects().length"#).await
            }
            .await;
            if let Err(err) = r {
                let diagnostic: String = b.eval("JSON.stringify({active: document.activeElement?.outerHTML?.slice(0,180), visibility: document.visibilityState, focused: document.hasFocus(), result: document.querySelector('.scan-result')?.getBoundingClientRect().toJSON(), display: getComputedStyle(document.querySelector('.scan-result')).display, refMatches: Alpine.$data(document.querySelector('#scanner-root .scanner-shell')).$refs.scanResult === document.querySelector('.scan-result')})").await.unwrap_or_default();
                eprintln!("{diagnostic}");
                panic!("{sub}: review uncertain fixture: {err}");
            }
            if let Ok(dir) = std::env::var("RCARD_UI_SCREENSHOT_DIR")
                && !dir.is_empty()
            {
                b.run("document.querySelector('.scan-result').scrollIntoView({block: 'start'})").await.unwrap();
                let shot = b.screenshot().await.unwrap();
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(std::path::Path::new(&dir).join(format!("scanner-review-{width}.png")), shot).unwrap();
            }
            let r: R = async {
                b.scroll_into_view(r#"[data-testid="confirm-printing"]"#).await?;
                b.click(r#"[data-testid="confirm-printing"]"#).await?;
                b.run(r#"if (!Alpine.$data(document.querySelector('#scanner-root .scanner-shell'))?.matchConfirmed) { document.querySelector('[data-testid="confirm-printing"]')?.click(); }"#).await?;
                b.wait_visible(r#"button[\@click="addToCollection()"]"#).await?;
                b.poll(r#"!document.querySelector('button[\\@click="addToCollection()"]' ).disabled"#).await?;
                b.scroll_into_view(r#"button[\@click="reviewMatches()"]"#).await?;
                b.click(r#"button[\@click="reviewMatches()"]"#).await?;
                b.run(r#"if (Alpine.$data(document.querySelector('#scanner-root .scanner-shell'))?.matchConfirmed) { document.querySelector('button[\\@click="reviewMatches()"]')?.click(); }"#).await?;
                b.wait_visible(r#"[data-testid="confirm-printing"]"#).await?;
                b.poll(r#"!document.querySelector('button[\\@click="addToCollection()"]' ).getClientRects().length"#).await
            }
            .await;
            r.unwrap_or_else(|e| panic!("{sub}: confirm and reopen printing review: {e}"));
        }
    });
}

#[test]
#[ignore = "needs Chromium"]
fn server_image_retry_visible_for_review_and_errors() {
    run_test(30, async {
        let Some(b) = browser().await else { return };
        let server = serve_handler(scanner_progress()).await;
        b.navigate(&server.url).await.unwrap();
        b.poll("window.Alpine && document.querySelector('#scanner-root .scanner-shell')").await.unwrap();
        for (name, blob, review, scan_error, want) in [
            ("no crop", false, false, true, false),
            ("clean result", true, false, false, false),
            ("review", true, true, false, true),
            ("no match or error", true, false, true, true),
        ] {
            let script = format!(
                r#"(async () => {{
				const scanner = Alpine.$data(document.querySelector('#scanner-root .scanner-shell'));
				scanner.lastScanBlob = {blob} ? new Blob(['photo']) : null;
				scanner.needsReview = {review};
				scanner.scanError = {scan_error} ? 'No match' : '';
				await Alpine.nextTick();
				await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
				const button = [...document.querySelectorAll('button')].find(b => b.textContent.trim() === 'Use server image scan');
				return !!button && button.getClientRects().length > 0;
			}})()"#
            );
            let visible: bool = b.eval(&script).await.unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(visible, want, "{name}: server image action visible = {visible}, want {want}");
        }
    });
}
