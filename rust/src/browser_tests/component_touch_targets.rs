//! Port of cmd/ui_scan_test/component_touch_targets_test.go.
use super::*;

#[derive(serde::Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct Button {
    name: String,
    height: f64,
}

async fn check(b: &B, selector: &str) {
    let buttons: Vec<Button> = b
        .eval(&format!("Array.from(document.querySelectorAll(`{selector}`)).filter(e=>e.getClientRects().length).map(e=>({{Name:e.getAttribute('aria-label')||e.textContent.trim(),Height:e.getBoundingClientRect().height}}))"))
        .await
        .unwrap();
    assert!(!buttons.is_empty(), "no visible buttons matched {selector}");
    let small: Vec<String> = buttons.iter().filter(|x| x.height < 43.5).map(|x| format!("{selector}: button {:?} height {:.2}px, want at least44px", x.name, x.height)).collect();
    assert!(small.is_empty(), "{}", small.join("\n"));
    eprintln!("measured {} visible {selector} controls", buttons.len());
}

#[test]
#[ignore = "needs Chromium"]
fn scoped_component_buttons_preserve_touch_targets() {
    run_test(30, async {
        let Some(b) = browser().await else { return };
        let server = serve_handler(shell()).await;
        b.viewport(320, 568).await.unwrap();
        b.navigate(&format!("{}/auth", server.url)).await.unwrap();
        b.wait_visible("#login-email").await.unwrap();
        check(&b, ".auth-experience button").await;
        b.click("#register-tab").await.unwrap();
        b.wait_visible("#register-email").await.unwrap();
        check(&b, ".auth-experience button").await;
        b.navigate(&format!("{}/?view=scan", server.url)).await.unwrap();
        b.wait_visible("[data-testid=open-measure]").await.unwrap();
        b.click("[data-testid=open-measure]").await.unwrap();
        b.wait_visible(".measure-text-button").await.unwrap();
        check(&b, ".card-tools button").await;
    });
}
