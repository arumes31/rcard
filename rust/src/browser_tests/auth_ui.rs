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

//! Port of cmd/ui_scan_test/auth_ui_test.go.
use super::*;
use axum::http::Method;
use chromiumoxide::cdp::browser_protocol::emulation::{MediaFeature, SetFocusEmulationEnabledParams};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use tokio::sync::Semaphore;

/// setFocusEmulationEnabled.
pub(super) async fn focus_emulation(b: &B) {
    b.exec(SetFocusEmulationEnabledParams::new(true)).await.expect("focus emulation");
}

/// setEmulatedMediaFeatures with prefers-reduced-motion.
pub(super) async fn reduced_motion(b: &B, value: &str) {
    b.page.emulate_media_features(vec![MediaFeature::new("prefers-reduced-motion", value)]).await.expect("emulate media");
}

#[test]
#[ignore = "needs Chromium"]
fn auth_form_pending_and_recovery() {
    run_test(40, async {
        let Some(b) = browser().await else { return };
        let requests = Arc::new(AtomicI32::new(0));
        let valid = Arc::new(AtomicBool::new(false));
        let release = Arc::new(Semaphore::new(0));
        let (r, v, rel) = (requests.clone(), valid.clone(), release.clone());
        let server = serve_handler(handler(move |req: Request| {
            let (r, v, rel) = (r.clone(), v.clone(), rel.clone());
            async move {
                if req.uri().path() != "/auth/login" {
                    return shell_handle(req).await;
                }
                r.fetch_add(1, Ordering::SeqCst);
                let post = req.method() == Method::POST;
                let body = axum::body::to_bytes(req.into_body(), 1 << 20).await.unwrap_or_default();
                let form: HashMap<String, String> = url::form_urlencoded::parse(&body).into_owned().collect();
                let f = |k: &str| form.get(k).map(String::as_str).unwrap_or("");
                v.store(post && f("email") == "collector@example.invalid" && f("password") == "test-password" && f("gorilla.csrf.Token") == "test" && f("remember") == "on", Ordering::SeqCst);
                let _ = rel.acquire().await.map(|p| p.forget());
                crate::web::http_error(StatusCode::UNAUTHORIZED, "Invalid email or password")
            }
        }))
        .await;
        b.viewport(390, 844).await.unwrap();
        b.navigate(&format!("{}/auth", server.url)).await.unwrap();
        b.wait_visible("#login-email").await.unwrap();
        b.send_keys("#login-email", "collector@example.invalid").await.unwrap();
        b.send_keys("#login-password", "test-password").await.unwrap();
        b.click("#login-panel .auth-password-toggle").await.unwrap();
        b.poll("document.querySelector('#login-password').type === 'text'").await.unwrap();
        b.click("#login-panel .auth-password-toggle").await.unwrap();
        b.click("#login-panel [name=remember]").await.unwrap();
        b.focus("#login-password").await.unwrap();
        b.key("Enter").await.unwrap();
        b.poll("document.querySelector('#login-panel').getAttribute('aria-busy') === 'true' && document.querySelector('#login-panel button[type=submit]').disabled && getComputedStyle(document.querySelector('#login-panel .auth-submit-pending')).display === 'flex'").await.unwrap();
        // Repeated Enter and programmatic submits must not queue a second request.
        b.key("Enter").await.unwrap();
        b.run("document.querySelector('#login-panel').requestSubmit()").await.unwrap();
        release.add_permits(1000);
        b.poll("document.activeElement.id === 'auth-error' && document.querySelector('#auth-error').textContent.includes('Invalid email or password') && !document.querySelector('#login-panel button[type=submit]').disabled").await.unwrap();
        b.poll("!document.querySelector('[data-pack-opening]') && !document.querySelector('.auth-experience').inert").await.unwrap();
        assert!(requests.load(Ordering::SeqCst) == 1 && valid.load(Ordering::SeqCst), "request contract: count={}, valid payload={}", requests.load(Ordering::SeqCst), valid.load(Ordering::SeqCst));
        // The same form can retry after an error.
        b.click("#login-panel button[type=submit]").await.unwrap();
        b.poll("document.activeElement.id === 'auth-error' && document.querySelector('#login-panel').getAttribute('aria-busy') === 'false'").await.unwrap();
        assert_eq!(requests.load(Ordering::SeqCst), 2, "retry sent {} total requests; want 2", requests.load(Ordering::SeqCst));
    });
}

#[test]
#[ignore = "needs Chromium"]
fn auth_motion_and_compact_viewport() {
    run_test(30, async {
        let Some(b) = browser().await else { return };
        let server = serve_handler(shell()).await;
        let phase = |p: &str, r: R| r.unwrap_or_else(|err| panic!("{p}: {err}"));
        b.viewport(320, 568).await.unwrap();
        reduced_motion(&b, "no-preference").await;
        b.navigate(&format!("{}/auth", server.url)).await.unwrap();
        phase("normal motion", b.wait_visible("#login-email").await);
        phase("normal motion", b.poll("document.getAnimations().some(a => a.animationName === 'auth-float' && a.playState === 'running')").await);
        reduced_motion(&b, "reduce").await;
        phase("reduced motion", b.poll("matchMedia('(prefers-reduced-motion: reduce)').matches && document.getAnimations().length === 0").await);
        phase("reduced motion", b.poll("document.documentElement.scrollWidth === innerWidth && document.querySelector('#login-password').getBoundingClientRect().height >= 52").await);
        // Approximate a resized visual viewport when a software keyboard opens.
        phase("keyboard viewport", b.viewport(320, 300).await);
        phase("keyboard viewport", b.focus("#login-password").await);
        phase("keyboard viewport", b.scroll_into_view("#login-panel button[type=submit]").await);
        // Chromium rounds scroll offsets to pixels; the rect can retain a fraction.
        phase("button is reachable", b.poll("document.querySelector('#login-panel button[type=submit]').getBoundingClientRect().bottom <= innerHeight + 1 && document.documentElement.scrollWidth === innerWidth").await);
        phase("keyboard tabs", b.click("#login-tab").await);
        phase("keyboard tabs", b.key("ArrowRight").await);
        phase("keyboard tabs", b.poll("document.activeElement.id === 'register-tab' && document.querySelector('#register-tab').getAttribute('aria-selected') === 'true'").await);
    });
}

#[test]
#[ignore = "needs Chromium"]
fn auth_artwork_changes_while_idle() {
    run_test(40, async {
        let Some(b) = browser().await else { return };
        let server = serve_handler(shell()).await;
        let state = "({hidden:document.hidden,reduced:matchMedia('(prefers-reduced-motion: reduce)').matches,paused:document.querySelector('.auth-experience')?.getAttribute('data-art-paused'),collection:document.querySelector('.auth-experience')?.getAttribute('data-card-design'),contains:document.querySelector('.auth-experience')?.contains(document.activeElement),focus:document.hasFocus(),active:document.activeElement?.id})";
        macro_rules! phase {
            ($p:expr, $r:expr) => {
                match $r {
                    Ok(v) => v,
                    Err(err) => {
                        let s = b.eval_value(state).await.unwrap_or_default();
                        panic!("{}: {err}; state: {s}", $p)
                    }
                }
            };
        }
        b.viewport(1440, 1000).await.unwrap();
        // Focus events are suppressed when the headless window is inactive.
        focus_emulation(&b).await;
        reduced_motion(&b, "no-preference").await;
        // Headless Chromium in a container reports no mouse, so `(hover: hover) and
        // (pointer: fine)` is false and CDP cannot emulate pointer media; report the
        // desktop mouse the Go suite's browser had, for that query only.
        b.page
            .evaluate_on_new_document("(() => { const mm = window.matchMedia.bind(window); window.matchMedia = q => q === '(hover: hover) and (pointer: fine)' ? ({matches: true, media: q, onchange: null, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {}}) : mm(q); })()")
            .await
            .unwrap();
        b.navigate(&format!("{}/auth", server.url)).await.unwrap();
        phase!("initial collection", b.poll_for("Boolean(document.querySelector('.auth-experience')?.dataset.cardDesign)", Duration::from_secs(5)).await);
        let initial: String = phase!("initial collection", b.eval("document.querySelector('.auth-experience').dataset.cardDesign").await);
        phase!("idle rotation", b.poll_for(&format!("document.querySelector('.auth-experience').dataset.cardDesign !== {}", js(&initial)), Duration::from_secs(20)).await);
        phase!(
            "pointer tilt",
            b.run(
                r#"(() => {
			const scene = document.querySelector('[data-foil-scene]');
			const rect = scene.getBoundingClientRect();
			scene.dispatchEvent(new PointerEvent('pointermove', { pointerType: 'mouse', clientX: rect.right - 10, clientY: rect.top + 10 }));
		})()"#
            )
            .await
        );
        phase!("pointer tilt", b.poll_for("parseFloat(document.querySelector('[data-foil-scene]').style.getPropertyValue('--tilt-y')) > 0", Duration::from_secs(3)).await);
        phase!("focus input", b.focus("#login-email").await);
        phase!("focus stops artwork", b.poll_for("document.querySelector('.auth-experience').dataset.artPaused === 'true'", Duration::from_secs(2)).await);
        phase!("focus stops artwork", b.poll("document.querySelectorAll('.auth-showcase button').length === 0").await);
    });
}
