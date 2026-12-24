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

//! Port of cmd/ui_scan_test/responsive_shell_test.go. Go opened a fresh tab per
//! subtest; here each subtest navigates the one tab afresh.
use super::*;

fn screenshot_dir() -> Option<String> {
    std::env::var("RCARD_UI_SCREENSHOT_DIR").ok().filter(|d| !d.is_empty())
}

async fn save_shot(b: &B, dir: &str, name: &str) {
    let shot = b.screenshot().await.unwrap();
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(std::path::Path::new(dir).join(name), shot).unwrap();
}

#[test]
#[ignore = "needs Chromium"]
fn responsive_pages_and_collection_formatting() {
    run_test(360, async {
        let Some(b) = browser().await else { return };
        let server = serve_handler(shell()).await;
        let mut errors = Vec::new();
        for (vp, width, height) in [("small-phone", 320, 568), ("phone", 390, 844), ("desktop", 1440, 1000)] {
            for filled in [0, 1] {
                let sub = format!("{vp}/filled-{filled}");
                let r: R = async {
                    b.viewport(width, height).await?;
                    b.navigate(&format!("{}/?filled={filled}", server.url)).await?;
                    b.wait_visible("#main-content .app-page").await
                }
                .await;
                r.unwrap_or_else(|e| panic!("{sub}: {e}"));
                for (page, route) in [("vault", "/dashboard"), ("grails", "/wantlist"), ("binders", "/binders"), ("binder", "/binders/test"), ("misprints", "/errors"), ("trade", "/trade"), ("settings", "/settings")] {
                    let issues: Vec<String> = async {
                        load_review_route(&b, route).await?;
                        b.eval(
                            r#"(() => {
							const issues = [];
							const main = document.querySelector('#main-content');
							if (document.documentElement.scrollWidth > innerWidth + 1) issues.push('horizontal page overflow');
							for (const element of main.querySelectorAll('input:not([type=hidden]), select, textarea, h2, article')) {
								if (!element.getClientRects().length || getComputedStyle(element).display === 'none') continue;
								const box = element.getBoundingClientRect();
								if (box.width > 1 && (box.left < -1 || box.right > innerWidth + 1)) issues.push(element.tagName + ' extends outside viewport');
							}
							if (main.textContent.includes('%!')) issues.push('invalid formatted price');
							return issues;
						})()"#,
                        )
                        .await
                    }
                    .await
                    .unwrap_or_else(|e: String| panic!("{sub}/{page}: {e}"));
                    if !issues.is_empty() {
                        errors.push(format!("{sub}/{page}: rendered page issues: {issues:?}"));
                    }
                    if let Some(dir) = screenshot_dir() {
                        save_shot(&b, &dir, &format!("{vp}-filled-{filled}-{page}.png")).await;
                    }
                }
            }
        }
        assert!(errors.is_empty(), "{}", errors.join("\n"));
    });
}

#[test]
#[ignore = "needs Chromium"]
fn collection_dialogs_restore_keyboard_focus() {
    run_test(120, async {
        let Some(b) = browser().await else { return };
        let server = serve_handler(shell()).await;
        for (page, route, trigger, input) in [("binders", "/binders", r#"[x-ref="newBinderTrigger"]"#, "#new-binder-name"), ("grails", "/wantlist", r#"[x-ref="addGrailTrigger"]"#, "#grail-card-id")] {
            for filled in [0, 1] {
                let r: R = async {
                    b.viewport(390, 844).await?;
                    b.navigate(&format!("{}/?filled={filled}", server.url)).await?;
                    b.wait_visible("#main-content .app-page").await?;
                    load_review_route(&b, route).await?;
                    b.click(trigger).await?;
                    b.poll(&format!("document.activeElement === document.querySelector('{input}')")).await?;
                    b.run(r#"document.activeElement.closest('[role="dialog"]').querySelector('button[type="submit"]').focus()"#).await?;
                    b.key("Tab").await?;
                    b.poll_for(r#"Boolean(document.activeElement.closest('[role="dialog"]'))"#, Duration::from_secs(2)).await?;
                    b.key("Escape").await?;
                    b.poll(&format!("document.activeElement === document.querySelector('{trigger}')")).await
                }
                .await;
                r.unwrap_or_else(|e| panic!("{page}/filled-{filled}: dialog keyboard focus: {e}"));
            }
        }
    });
}

#[test]
#[ignore = "needs Chromium"]
fn standalone_account_and_public_vault() {
    run_test(90, async {
        let Some(b) = browser().await else { return };
        let server = serve_handler(shell()).await;
        let mut errors = Vec::new();
        for width in [320i64, 1440] {
            let r: R = async {
                b.viewport(width, 900).await?;
                b.navigate(&format!("{}/?filled=1", server.url)).await?;
                b.wait_visible("#main-content .app-page").await
            }
            .await;
            r.unwrap_or_else(|e| panic!("width-{width}: {e}"));
            for (name, path, marker) in [("auth", "/auth", "#login-tab"), ("public", "/vault/test", "article")] {
                let (body, overflow): (String, bool) = async {
                    b.navigate(&format!("{}{path}", server.url)).await?;
                    b.wait_visible(marker).await?;
                    let body = b.text("body").await?;
                    Ok::<_, String>((body, b.eval("document.documentElement.scrollWidth > innerWidth + 1").await?))
                }
                .await
                .unwrap_or_else(|e| panic!("width-{width}: {e}"));
                if overflow {
                    errors.push(format!("width-{width}: {name} overflows at {width}px"));
                }
                if name == "auth" {
                    let r: R = async {
                        b.focus("#login-tab").await?;
                        b.key("ArrowRight").await?;
                        b.poll("document.activeElement.id === 'register-tab' && document.querySelector('#register-tab').getAttribute('aria-selected') === 'true'").await
                    }
                    .await;
                    r.unwrap_or_else(|e| panic!("width-{width}: {e}"));
                }
                if name == "public" && !body.contains("24.95") {
                    errors.push(format!("width-{width}: public vault did not render decimal price: {body}"));
                }
                if let Some(dir) = screenshot_dir() {
                    save_shot(&b, &dir, &format!("{name}-{width}.png")).await;
                }
            }
        }
        assert!(errors.is_empty(), "{}", errors.join("\n"));
    });
}

/// Signals `canceled` when dropped before completion (Go: r.Context().Done()).
struct CancelGuard(Option<tokio::sync::mpsc::UnboundedSender<()>>);
impl Drop for CancelGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(());
        }
    }
}

#[test]
#[ignore = "needs Chromium"]
fn desktop_scan_cancels_older_navigation() {
    use std::sync::atomic::{AtomicI32, Ordering};
    run_test(25, async {
        let Some(b) = browser().await else { return };
        let (started_tx, mut started) = tokio::sync::mpsc::unbounded_channel::<()>();
        let (canceled_tx, mut canceled) = tokio::sync::mpsc::unbounded_channel::<()>();
        let release = Arc::new(tokio::sync::Notify::new());
        let dashboards = Arc::new(AtomicI32::new(0));
        let rel = release.clone();
        let server = serve_handler(handler(move |req: Request| {
            let (started_tx, canceled_tx, rel, dashboards) = (started_tx.clone(), canceled_tx.clone(), rel.clone(), dashboards.clone());
            async move {
                if req.uri().path() == "/dashboard" && dashboards.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
                    let _ = started_tx.send(());
                    let mut guard = CancelGuard(Some(canceled_tx));
                    rel.notified().await;
                    guard.0 = None;
                }
                shell_handle(req).await
            }
        }))
        .await;
        let r: R = async {
            b.viewport(1440, 1000).await?;
            b.navigate(&server.url).await?;
            b.wait_visible("#main-content .app-page").await?;
            b.click(r#".app-sidebar [hx-get="/dashboard"]"#).await
        }
        .await;
        r.unwrap();
        tokio::time::timeout(Duration::from_secs(5), started.recv()).await.unwrap_or_else(|_| panic!("older navigation did not start"));
        b.click(r#".app-sidebar [hx-get="/centering"]"#).await.unwrap();
        b.wait_visible(".scanner-shell").await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), canceled.recv()).await.unwrap_or_else(|_| panic!("desktop Scan did not cancel the older navigation request"));
        release.notify_waiters();
    });
}
