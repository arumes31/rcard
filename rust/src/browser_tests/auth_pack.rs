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

//! Port of cmd/ui_scan_test/auth_pack_test.go.
use super::auth_ui::{focus_emulation, reduced_motion};
use super::*;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::Instant;
use tokio::sync::Semaphore;

/// waitPackDestination: a full navigation destroys the polling context, so read the
/// URL afresh until the real navigation commits.
async fn wait_pack_destination(b: &B, suffix: &str) {
    loop {
        if b.location().await.is_ok_and(|u| u.ends_with(suffix)) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn set_cookie(res: &mut Response, v: &str) {
    res.headers_mut().append(header::SET_COOKIE, HeaderValue::from_str(v).unwrap());
}

#[test]
#[ignore = "needs Chromium"]
fn auth_pack_successful_login() {
    run_test(30, async {
        let Some(b) = browser().await else { return };
        let requests = Arc::new(AtomicI32::new(0));
        let at_destination = Arc::new(AtomicBool::new(false));
        let release = Arc::new(Semaphore::new(0));
        let (r, d, rel) = (requests.clone(), at_destination.clone(), release.clone());
        let server = serve_handler(handler(move |req: Request| {
            let (r, d, rel) = (r.clone(), d.clone(), rel.clone());
            async move {
                let authed = cookie(&req, "pack-test-session").as_deref() == Some("authenticated");
                match req.uri().path() {
                    "/auth/login" => {
                        r.fetch_add(1, Ordering::SeqCst);
                        let _ = rel.acquire().await.map(|p| p.forget());
                        let mut res = StatusCode::OK.into_response();
                        set_cookie(&mut res, "pack-test-session=authenticated; Path=/; HttpOnly");
                        res.headers_mut().insert("HX-Redirect", HeaderValue::from_static("/?entered=collection#cards"));
                        res.headers_mut().insert("HX-Replace-Url", HeaderValue::from_static("/?entered=collection#cards"));
                        return res;
                    }
                    "/session-check" => return if authed { StatusCode::OK } else { StatusCode::UNAUTHORIZED }.into_response(),
                    "/" => d.store(authed, Ordering::SeqCst),
                    _ => {}
                }
                shell_handle(req).await
            }
        }))
        .await;
        b.viewport(320, 568).await.unwrap();
        focus_emulation(&b).await;
        reduced_motion(&b, "no-preference").await;
        b.navigate(&format!("{}/auth", server.url)).await.unwrap();
        b.send_keys("#login-email", "collector@example.invalid").await.unwrap();
        b.send_keys("#login-password", "test-password").await.unwrap();
        b.click("#login-panel button[type=submit]").await.unwrap();
        b.poll("document.querySelector('#login-panel').getAttribute('aria-busy') === 'true' && !document.querySelector('[data-pack-opening]')").await.unwrap();
        release.add_permits(1000);
        let started = Instant::now();
        b.poll_for("!!document.querySelector('[data-pack-opening]')", Duration::from_secs(2)).await.unwrap();
        b.poll("document.querySelector('.auth-experience').inert && document.documentElement.scrollWidth === innerWidth").await.unwrap();
        b.poll("(async () => (await fetch('/session-check')).ok)()").await.unwrap();
        b.key("Enter").await.unwrap();
        b.run("document.querySelector('#login-panel').requestSubmit()").await.unwrap();
        b.poll("document.querySelector('[data-pack-opening]')?.dataset.stage === 'pack-tear'").await.unwrap();
        b.poll("new DOMMatrix(getComputedStyle(document.querySelector('.pack-flipper')).transform).m11 > .99").await.unwrap();
        b.poll("document.querySelector('[data-pack-opening]')?.dataset.stage === 'card-reveal'").await.unwrap();
        b.poll("new DOMMatrix(getComputedStyle(document.querySelector('.pack-flipper')).transform).m11 < -.99 && Number(getComputedStyle(document.querySelector('.pack-top')).opacity) === 0").await.unwrap();
        wait_pack_destination(&b, "?entered=collection#cards").await;
        b.wait_ready("body").await.unwrap();
        b.poll("!document.querySelector('[data-pack-opening]')").await.unwrap();
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(4500) && elapsed <= Duration::from_secs(7), "transition duration: {elapsed:?}");
        assert!(requests.load(Ordering::SeqCst) == 1 && at_destination.load(Ordering::SeqCst), "requests={}, authenticated destination={}", requests.load(Ordering::SeqCst), at_destination.load(Ordering::SeqCst));
        b.reload().await.unwrap();
        b.poll("!document.querySelector('[data-pack-opening]')").await.unwrap();
    });
}

#[test]
#[ignore = "needs Chromium"]
fn auth_pack_short_paths() {
    for mode in ["reduced", "escape", "hidden", "cleanup", "missing-css"] {
        run_test(20, async {
            let Some(b) = browser().await else { return };
            let server = serve_handler(handler(move |req: Request| async move {
                if mode == "missing-css" && req.uri().path() == "/static/css/auth-pack.css" {
                    return crate::web::http_error(StatusCode::NOT_FOUND, "404 page not found");
                }
                if req.uri().path() == "/auth/login" {
                    let mut res = StatusCode::OK.into_response();
                    res.headers_mut().insert("HX-Redirect", HeaderValue::from_str(&format!("/?short={mode}")).unwrap());
                    return res;
                }
                shell_handle(req).await
            }))
            .await;
            let fail = |err: String| -> ! { panic!("{mode}: {err}") };
            b.viewport(390, 844).await.unwrap();
            focus_emulation(&b).await;
            reduced_motion(&b, if mode == "reduced" { "reduce" } else { "no-preference" }).await;
            b.navigate(&format!("{}/auth", server.url)).await.unwrap_or_else(|e| fail(e));
            b.send_keys("#login-email", "collector@example.invalid").await.unwrap_or_else(|e| fail(e));
            b.send_keys("#login-password", "test-password").await.unwrap_or_else(|e| fail(e));
            let started = Instant::now();
            b.click("#login-panel button[type=submit]").await.unwrap_or_else(|e| fail(e));
            if mode != "missing-css" {
                b.poll_for("!!document.querySelector('[data-pack-opening]')", Duration::from_secs(1)).await.unwrap_or_else(|e| fail(e));
            }
            let action = match mode {
                "reduced" => b.poll("document.querySelector('[data-pack-opening]').classList.contains('pack-reduced') && document.querySelector('[data-pack-opening]').getAnimations({subtree:true}).every(a => !a.animationName)").await,
                "escape" => b.key("Escape").await,
                "hidden" => b.run("Object.defineProperty(document,'hidden',{value:true,configurable:true});document.dispatchEvent(new Event('visibilitychange'));").await,
                "cleanup" => b.run("window.dispatchEvent(new PageTransitionEvent('pagehide'));").await,
                _ => Ok(()),
            };
            action.unwrap_or_else(|e| fail(e));
            if mode == "cleanup" {
                b.poll("!document.querySelector('[data-pack-opening]') && !document.querySelector('.auth-experience').inert && !document.documentElement.classList.contains('pack-playing')").await.unwrap_or_else(|e| fail(e));
            } else {
                wait_pack_destination(&b, &format!("?short={mode}")).await;
                b.wait_ready("body").await.unwrap_or_else(|e| fail(e));
                let elapsed = started.elapsed();
                assert!(elapsed <= Duration::from_secs(3), "{mode}: short path took {elapsed:?}");
            }
        });
    }
}
