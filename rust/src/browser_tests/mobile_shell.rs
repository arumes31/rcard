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

//! Port of cmd/ui_scan_test/mobile_shell_test.go (the fixture server is `shell()`).
use super::*;
use serde::Deserialize;

#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
struct MobilePageLayout {
    viewport_width: f64,
    scroll_width: f64,
    page_left: f64,
    page_right: f64,
    header_left: f64,
    header_right: f64,
    nav_left: f64,
    nav_right: f64,
    nav_items: i64,
    small_targets: i64,
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_primary_pages_stay_inside_viewport() {
    run_test(45, async {
        let Some(b) = browser().await else { return };
        let server = serve_handler(shell()).await;
        let r: R = async {
            b.viewport(390, 844).await?;
            b.navigate(&server.url).await?;
            b.poll_for("document.querySelector('#main-content .app-page') && document.querySelector('#main-content').textContent.includes('Main vault')", Duration::from_secs(10)).await
        }
        .await;
        r.unwrap_or_else(|e| panic!("open mobile shell: {e}"));
        let pages = [("vault", "/dashboard", "Main vault"), ("grails", "/wantlist", "Grails"), ("binders", "/binders", "Binders"), ("misprints", "/errors", "Misprints"), ("trade", "/trade", "Trade analyzer")];
        let mut errors = Vec::new();
        for (name, route, marker) in pages {
            let marker = marker.replace('\'', "\\'");
            let layout: MobilePageLayout = async {
                b.run(&format!("htmx.ajax('GET', '{route}', {{ target: '#main-content', source: document.body }})")).await?;
                b.poll_for(&format!("document.querySelector('#main-content .app-page') && document.querySelector('#main-content').textContent.includes('{marker}')"), Duration::from_secs(5)).await?;
                b.eval(
                    r#"(() => {
					const page = document.querySelector('#main-content .app-page').getBoundingClientRect();
					const header = document.querySelector('.app-header').getBoundingClientRect();
					const nav = document.querySelector('.app-bottom-nav').getBoundingClientRect();
					const smallTargets = [...document.querySelectorAll('.app-bottom-nav [data-nav-item]')]
						.filter((element) => { const rect = element.getBoundingClientRect(); return rect.width < 44 || rect.height < 44; }).length;
					return {
						viewportWidth: innerWidth,
						scrollWidth: document.documentElement.scrollWidth,
						pageLeft: page.left,
						pageRight: page.right,
						headerLeft: header.left,
						headerRight: header.right,
						navLeft: nav.left,
						navRight: nav.right,
						navItems: document.querySelectorAll('.app-bottom-nav [data-nav-item]').length,
						smallTargets
					};
				})()"#,
                )
                .await
            }
            .await
            .unwrap_or_else(|e: String| panic!("inspect {name}: {e}"));
            if let Ok(dir) = std::env::var("RCARD_MOBILE_SCREENSHOT_DIR")
                && !dir.is_empty()
            {
                std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("create screenshot directory: {e}"));
                let shot = b.screenshot().await.unwrap();
                if let Err(e) = std::fs::write(std::path::Path::new(&dir).join(format!("page-{name}.png")), shot) {
                    errors.push(format!("{name}: write {name} screenshot: {e}"));
                }
            }
            let l = &layout;
            if l.scroll_width > l.viewport_width + 1.0 || l.page_left < -1.0 || l.page_right > l.viewport_width + 1.0 {
                errors.push(format!("{name}: page overflows viewport: {l:?}"));
            }
            if l.header_left < -1.0 || l.header_right > l.viewport_width + 1.0 || l.nav_left < -1.0 || l.nav_right > l.viewport_width + 1.0 {
                errors.push(format!("{name}: shell overflows viewport: {l:?}"));
            }
            if l.nav_items != 5 || l.small_targets != 0 {
                errors.push(format!("{name}: primary navigation is not mobile-safe: {l:?}"));
            }
        }
        assert!(errors.is_empty(), "{}", errors.join("\n"));
    });
}
