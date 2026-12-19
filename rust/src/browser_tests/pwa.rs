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

//! Port of cmd/ui_scan_test/pwa_test.go: the tracked static/js/sw.js installs,
//! updates, drops its stale cache and serves the offline page.
use super::*;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

/// newServiceWorkerTestServer.
fn service_worker_server(version: Arc<AtomicI32>, network_failure: Arc<AtomicBool>) -> Handler {
    let worker = Arc::new(std::fs::read_to_string(repo("static/js/sw.js")).expect("read tracked service worker"));
    handler(move |req: Request| {
        let (worker, version, network_failure) = (worker.clone(), version.clone(), network_failure.clone());
        async move {
            match req.uri().path() {
                "/" => html_response(
                    r#"<!doctype html><html><body>online<script>
				navigator.serviceWorker.register('/sw.js', {scope: '/', updateViaCache: 'none'});
			</script></body></html>"#
                        .into(),
                ),
                "/sw.js" => {
                    let mut source = worker.to_string();
                    if version.load(Ordering::SeqCst) > 0 {
                        source = source.replacen("shell-v", "shell-test-v", 1);
                    }
                    ([(header::CONTENT_TYPE, "application/javascript; charset=utf-8"), (header::HeaderName::from_static("service-worker-allowed"), "/")], source).into_response()
                }
                "/offline-probe" => {
                    if network_failure.load(Ordering::SeqCst) {
                        // Go hijacks and closes the connection. Unwinding the handler makes
                        // hyper drop the connection the same way (resume_unwind skips the panic hook).
                        std::panic::resume_unwind(Box::new("drop the connection"));
                    }
                    html_response("network response".into())
                }
                _ => serve_static(req).await,
            }
        }
    })
}

#[test]
#[ignore = "needs Chromium"]
fn service_worker_install_update_and_offline_navigation() {
    run_test(75, async {
        let Some(b) = browser().await else { return };
        let (version, failure) = (Arc::new(AtomicI32::new(0)), Arc::new(AtomicBool::new(false)));
        let server = serve_handler(service_worker_server(version.clone(), failure.clone())).await;
        let r: R<Vec<String>> = async {
            // chromiumoxide auto-attaches with waitForDebuggerOnStart and then detaches from service
            // workers; when the detach overtakes the resume the worker stays paused and never installs.
            b.page
                .execute(chromiumoxide::cdp::browser_protocol::target::SetAutoAttachParams::builder().auto_attach(true).flatten(true).wait_for_debugger_on_start(false).build().map_err(|e| e.to_string())?)
                .await
                .map_err(|e| e.to_string())?;
            b.navigate(&server.url).await?;
            b.poll_for("navigator.serviceWorker.ready.then(() => Boolean(navigator.serviceWorker.controller))", Duration::from_secs(20)).await?;
            b.run("window.__rcardCacheNames = []; caches.keys().then((names) => { window.__rcardCacheNames = names; })").await?;
            b.poll_for("window.__rcardCacheNames.length > 0", Duration::from_secs(5)).await?;
            b.eval("window.__rcardCacheNames").await
        }
        .await;
        let initial = r.unwrap_or_else(|e| panic!("install tracked service worker: {e}"));
        assert!(initial.len() == 1 && initial[0].starts_with("rcard-shell-v"), "initial cache names = {initial:?}, want one versioned rcard shell cache");
        let initial_cache = &initial[0];
        let updated_cache = initial_cache.replacen("shell-v", "shell-test-v", 1);

        version.store(1, Ordering::SeqCst);
        let r: R = async {
            // chromedp.Evaluate did not await this promise; void keeps it fire-and-forget.
            b.run("void navigator.serviceWorker.getRegistration().then((registration) => registration.update())").await?;
            b.poll_for(&format!("caches.keys().then((names) => names.includes({}) && !names.includes({}))", js(&updated_cache), js(initial_cache)), Duration::from_secs(20)).await
        }
        .await;
        r.unwrap_or_else(|e| panic!("activate service-worker update and remove stale cache: {e}"));

        failure.store(true, Ordering::SeqCst);
        let r: R<String> = async {
            b.navigate(&format!("{}/offline-probe", server.url)).await?;
            b.text("body").await
        }
        .await;
        let body = r.unwrap_or_else(|e| panic!("navigate through service worker while offline: {e}"));
        assert!(body.to_lowercase().contains("private vault need a network connection"), "offline navigation body = {body:?}");
    });
}
