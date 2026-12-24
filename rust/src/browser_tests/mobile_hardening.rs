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

//! Port of cmd/ui_scan_test/mobile_hardening_test.go.
use super::mobile_optimization::{click_misprint_link, submit_misprint_search};
use super::*;

#[test]
#[ignore = "needs Chromium"]
fn mobile_hardening_helper_text_contrast() {
    run_test(90, async {
        let mut errs = Vec::new();
        for (name, route, selector) in [
            ("binder-optional", "/binders", r#"label[for="new-binder-description"] span"#),
            ("settings-default", "/settings", ".currency-options label:first-child p:last-child"),
        ] {
            let Some(b) = hardening_page("/?filled=1").await else { return };
            load_review_route(&b, route).await.unwrap();
            if name == "binder-optional" {
                b.click(r#"[x-ref="newBinderTrigger"]"#).await.unwrap();
                b.wait_visible("#new-binder-name").await.unwrap();
            }
            b.wait_visible(selector).await.unwrap();
            let ratio: f64 = b
                .eval(&format!(
                    r#"(() => {{
				const element = document.querySelector({});
				const canvas = document.createElement('canvas'); canvas.width = canvas.height = 1;
				const context = canvas.getContext('2d', {{willReadFrequently: true}});
				const rgba = value => {{ context.clearRect(0,0,1,1); context.fillStyle = value; context.fillRect(0,0,1,1); return [...context.getImageData(0,0,1,1).data]; }};
				const layers = []; for (let parent = element; parent; parent = parent.parentElement) layers.push(rgba(getComputedStyle(parent).backgroundColor));
				let background = [255,255,255];
				for (const layer of layers.reverse()) background = background.map((value, index) => layer[index] * layer[3] / 255 + value * (1 - layer[3] / 255));
				const text = rgba(getComputedStyle(element).color);
				const foreground = background.map((value, index) => text[index] * text[3] / 255 + value * (1 - text[3] / 255));
				const luminance = color => color.map(value => value / 255).map(value => value <= .04045 ? value / 12.92 : ((value + .055) / 1.055) ** 2.4).reduce((sum, value, index) => sum + value * [.2126,.7152,.0722][index], 0);
				const values = [luminance(foreground), luminance(background)].sort((a,b) => b-a);
				return (values[0] + .05) / (values[1] + .05);
			}})()"#,
                    js(selector)
                ))
                .await
                .unwrap();
            if ratio < 4.5 {
                errs.push(format!("{name}: helper text contrast {ratio:.2}:1 is below 4.5:1"));
            }
        }
        assert!(errs.is_empty(), "{}", errs.join("\n"));
    });
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_hardening_navigation_accessible_names() {
    use chromiumoxide::cdp::browser_protocol::accessibility::GetFullAxTreeParams;
    run_test(40, async {
        let Some(b) = hardening_page("/?filled=1").await else { return };
        let tree = b.exec(GetFullAxTreeParams::default()).await.unwrap();
        let mut names = Vec::new();
        for node in tree.nodes {
            let (Some(role), Some(name)) = (&node.role, &node.name) else { continue };
            if node.ignored {
                continue;
            }
            let role: String = serde_json::from_value(role.value.clone().unwrap_or_default()).unwrap();
            if role != "button" {
                continue;
            }
            let name: String = serde_json::from_value(name.value.clone().unwrap_or_default()).unwrap();
            names.push(name);
        }
        let missing: Vec<String> = ["Vault", "Grails", "Scan", "Binders", "More"]
            .iter()
            .filter(|w| !names.iter().any(|n| n == *w))
            .map(|w| format!("expected clean accessible name {w:?}; browser button names: {names:?}"))
            .collect();
        assert!(missing.is_empty(), "{}", missing.join("\n"));
    });
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_hardening_empty_misprint_focus_return() {
    run_test(80, async {
        let mut errs = Vec::new();
        for close in ["button", "escape"] {
            let Some(b) = hardening_page("/?filled=0&view=errors").await else { return };
            b.run(r#"window.hardeningOpener = document.querySelector('[x-ref="submitErrorTrigger"]')"#).await.unwrap();
            b.click(r#"[x-ref="submitErrorTrigger"]"#).await.unwrap();
            if let Err(e) = b.poll("document.activeElement.id === 'error-card-id'").await {
                let d: String = b.eval("JSON.stringify({active: document.activeElement?.outerHTML?.slice(0,200), field: !!document.querySelector('#error-card-id'), vis: document.querySelector('#error-card-id')?.getClientRects().length, focus: document.hasFocus()})").await.unwrap_or_default();
                panic!("{close}: {e} {d}");
            }
            if close == "button" {
                b.click(r#"[aria-label="Close submission dialog"]"#).await.unwrap();
            } else {
                b.key("Escape").await.unwrap();
            }
            if let Err(e) = b.poll_for("document.activeElement === window.hardeningOpener", Duration::from_secs(2)).await {
                errs.push(format!("{close}: closing empty-state dialog did not restore its opener: {e}"));
            }
        }
        assert!(errs.is_empty(), "{}", errs.join("\n"));
    });
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_clarification_misprint_publication_notice() {
    run_test(80, async {
        let mut errs = Vec::new();
        for font in [16, 32] {
            let Some(b) = hardening_page("/?filled=0&view=errors").await else { return };
            b.viewport(320, 844).await.unwrap();
            b.run(&format!("document.documentElement.style.setProperty('font-size', '{font}px', 'important')")).await.unwrap();
            b.click(r#"[x-ref="submitErrorTrigger"]"#).await.unwrap();
            b.wait_visible("#error-card-id").await.unwrap();
            let issues: Vec<String> = b
                .eval(
                    r#"(() => {
					const issues = [], field = document.querySelector('#error-card-id');
					const form = field.closest('form'), button = form.querySelector('button[type="submit"]');
					const help = document.getElementById(field.getAttribute('aria-describedby'));
					if (field.type === 'search' || /search/i.test(field.placeholder + [...field.labels].map(label => label.textContent).join(' '))) issues.push('catalog ID field implies a search capability');
					if (!help || !help.textContent.includes('scan result')) issues.push('catalog ID guidance is not associated with its field');
					if (button.textContent.trim() !== 'Publish report' || /submit for review/i.test(form.innerText)) issues.push('publish action implies a review queue');
					const notice = [...form.querySelectorAll('p')].find(element => element.textContent.includes('becomes public immediately'));
					if (!notice || !notice.textContent.includes('not reviewed before publication')) return [...issues, 'immediate public publication and lack of review are not disclosed'];
					if (!(notice.compareDocumentPosition(button) & Node.DOCUMENT_POSITION_FOLLOWING)) issues.push('publication disclosure follows the publish button');
					if (!notice.getClientRects().length || notice.closest('[aria-hidden="true"], [inert]') || getComputedStyle(notice).visibility === 'hidden') issues.push('publication disclosure is hidden from readers');
					const box = notice.getBoundingClientRect();
					if (box.left < -1 || box.right > innerWidth + 1 || notice.scrollHeight > notice.clientHeight + 1) issues.push('publication disclosure is clipped');
					return issues;
				})()"#,
                )
                .await
                .unwrap();
            if !issues.is_empty() {
                errs.push(format!("font-{font}: report form copy: {issues:?}"));
            }
        }
        assert!(errs.is_empty(), "{}", errs.join("\n"));
    });
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_hardening_standalone_misprint_focus_trap() {
    run_test(40, async {
        let Some(b) = hardening_page("/errors?hardening=1").await else { return };
        b.click(r#"[x-ref="submitErrorTrigger"]"#).await.unwrap();
        b.poll("document.activeElement.id === 'error-card-id'").await.unwrap();
        let mut errs = Vec::new();
        // CDP modifier mask: 8 = Shift.
        for (name, selector, modifiers) in [("forward", r#"[role="dialog"] button[type="submit"]"#, 0), ("backward", r#"[aria-label="Close submission dialog"]"#, 8)] {
            b.focus(selector).await.unwrap();
            b.key_with("Tab", modifiers).await.unwrap();
            let contained: bool = b.eval(r#"Boolean(document.activeElement.closest('[role="dialog"]'))"#).await.unwrap();
            if !contained {
                errs.push(format!("{name}: Tab escaped the standalone misprint dialog"));
            }
        }
        assert!(errs.is_empty(), "{}", errs.join("\n"));
    });
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_hardening_misprint_filter_recovery() {
    run_test(40, async {
        let Some(b) = hardening_page("/?filled=1&view=errors").await else { return };
        submit_misprint_search(&b, "No matching fixture", "ink").await.unwrap();
        let can_clear: bool = b
            .eval(r#"document.querySelectorAll('[data-misprint]').length === 0 && [...document.querySelectorAll('a[href="/errors"]')].some(link => link.getClientRects().length && link.textContent.includes('Clear filters'))"#)
            .await
            .unwrap();
        assert!(can_clear, "zero matching misprints have no visible Clear filters action");
        click_misprint_link(&b, r#"a[href="/errors"]"#).await.unwrap();
        if let Err(e) = b
            .poll_for(
                "document.querySelector('#misprint-search [name=q]').value === '' && document.querySelector('#misprint-search [name=type]').value === 'all' && document.querySelector('[data-misprint]').getClientRects().length > 0 && document.activeElement === document.querySelector('#misprint-query')",
                Duration::from_secs(3),
            )
            .await
        {
            let state: String = b
                .eval("JSON.stringify({query: document.querySelector('#misprint-query')?.value, type: document.querySelector('#misprint-search [name=type]')?.value, count: document.querySelectorAll('[data-misprint]').length, active: document.activeElement?.outerHTML?.slice(0,150)})")
                .await
                .unwrap_or_default();
            panic!("clear filters did not restore results: {e}\n{state}");
        }
    });
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_hardening_misprint_description_disclosure() {
    run_test(40, async {
        let Some(b) = hardening_page("/errors?hardening=1").await else { return };
        let has: bool = b.eval("[...document.querySelectorAll('summary')].some(summary => summary.textContent.trim() === 'Read description')").await.unwrap();
        assert!(has, "long misprint description has no Read description disclosure");
        let summary = b.page.find_xpath("//summary[normalize-space(.)='Read description']").await.unwrap();
        summary.click().await.unwrap();
        let readable: bool = b
            .eval("(() => { const details = document.querySelector('[data-misprint] details'); const text = [...details.querySelectorAll('p')].find(element => element.textContent.includes('Final diagnostic detail.')); return details.open && !!text && text.getClientRects().length > 0 && text.scrollHeight <= text.clientHeight + 1; })()")
            .await
            .unwrap();
        assert!(readable, "opening description still clips the final diagnostic detail");
    });
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_hardening_unpriced_trade_can_recover() {
    run_test(40, async {
        let Some(b) = hardening_page("/?filled=1").await else { return };
        load_review_route(&b, "/trade?hardening=1").await.unwrap();
        b.run(
            r#"(() => {
		const card = document.querySelector('#my-trade-card'); card.value = 'unpriced-item'; card.dispatchEvent(new Event('change', {bubbles:true}));
		const offer = document.querySelector('#their-offer'); offer.value = '10'; offer.dispatchEvent(new Event('input', {bubbles:true}));
	})()"#,
        )
        .await
        .unwrap();
        let editable: bool = b.eval("Boolean(document.querySelector('#my-offer')?.getClientRects().length)").await.unwrap();
        assert!(editable, "selected card without market price has no editable own-value input");
        b.run("const offer = document.querySelector('#my-offer'); offer.value = '12.50'; offer.dispatchEvent(new Event('input', {bubbles:true}))").await.unwrap();
        b.poll(r#"document.querySelectorAll('[data-testid="trade-verdict"] button').length === 2 && [...document.querySelectorAll('[data-testid="trade-verdict"] button')].every(button => !button.disabled)"#)
            .await
            .unwrap_or_else(|e| panic!("entering own value did not enable exports: {e}"));
        let summary: String = b.eval("Alpine.$data(document.querySelector('#main-content .app-page')).summary()").await.unwrap();
        assert!(summary.contains("12.50") && summary.contains("unpriced-item"), "recovered export lacks selected card or entered value: {summary}");
    });
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_hardening_trade_rejects_invalid_values() {
    run_test(40, async {
        let Some(b) = hardening_page("/?filled=1&view=trade").await else { return };
        let mut errs = Vec::new();
        for field in ["myOffer", "theirOffer"] {
            for value in ["-1", "NaN", "Infinity"] {
                b.run(&format!("(() => {{ const state = Alpine.$data(document.querySelector('#main-content .app-page')); state.myPortfolioId = 'test-item'; state.myOffer = 12.5; state.theirOffer = 10; state[{}] = {value}; }})()", js(field)))
                    .await
                    .unwrap();
                let invalid: bool = b
                    .eval(r#"!Alpine.$data(document.querySelector('#main-content .app-page')).ready && document.querySelectorAll('[data-testid="trade-verdict"] button').length === 2 && [...document.querySelectorAll('[data-testid="trade-verdict"] button')].every(button => button.disabled)"#)
                    .await
                    .unwrap();
                if !invalid {
                    errs.push(format!("{field}/{value}: invalid trade value leaves comparison or exports enabled"));
                }
            }
        }
        assert!(errs.is_empty(), "{}", errs.join("\n"));
    });
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_hardening_binder_initial_order_matches_name_sort() {
    run_test(40, async {
        let Some(b) = hardening_page("/?filled=1").await else { return };
        load_review_route(&b, "/binders?hardening=1").await.unwrap();
        if b.poll_for("[...document.querySelectorAll('[data-binder-card]')].map(card => card.dataset.name).join(',') === 'Alpha,Moon,Zeta'", Duration::from_secs(2)).await.is_err() {
            let names: Vec<String> = b.eval("[...document.querySelectorAll('[data-binder-card]')].map(card => card.dataset.name)").await.unwrap();
            panic!("initial Name sorting does not match rendered order: {names:?}");
        }
    });
}
