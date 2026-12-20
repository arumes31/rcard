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

//! MailService: confirmation emails over SMTP with mandatory STARTTLS on port 587.
use crate::app::Inner;
use lettre::{
    AsyncSmtpTransport, AsyncTransport, Tokio1Executor,
    address::Envelope,
    transport::smtp::{
        authentication::{Credentials, Mechanism},
        client::{Tls, TlsParameters, TlsVersion},
        extension::ClientId,
    },
};
use std::time::Duration;

/// NewMailService: read from the environment on every send, like Go.
struct MailService {
    host: String,
    port: String,
    username: String,
    password: String,
    from: String,
    base_url: String,
}

impl MailService {
    fn from_env() -> MailService {
        let env = |k: &str| std::env::var(k).unwrap_or_default();
        let mut base_url = env("BASE_URL");
        if base_url.is_empty() {
            base_url = "http://localhost:18066".into();
        }
        let base_url = base_url.strip_suffix('/').map(str::to_string).unwrap_or(base_url);
        let mut port = env("SMTP_PORT");
        if port.is_empty() {
            port = "587".into();
        }
        MailService { host: env("SMTP_HOST"), port, username: env("SMTP_USER"), password: env("SMTP_PASS"), from: env("SMTP_FROM"), base_url }
    }
}

/// Starts the send in the background; failures are logged (Go's go func in sendConfirmation).
pub fn send_confirmation(app: &Inner, to: &str, token: &str) {
    let _ = app;
    let (to, token) = (to.to_string(), token.to_string());
    tokio::spawn(async move {
        if let Err(e) = send_confirmation_email(&MailService::from_env(), &to, &token).await {
            crate::log::error("Failed to send confirmation email", &[("error", &e)]);
        }
    });
}

async fn send_confirmation_email(s: &MailService, to: &str, token: &str) -> Result<(), String> {
    let body = confirmation_body(&s.base_url, token)?;
    crate::log::info("Sending confirmation email", &[]);
    let (to, subject) = (strip_crlf(to), strip_crlf("Verify your Rcard account"));
    if s.port != "587" {
        return Err(format!("mail: only STARTTLS-capable port 587 is supported for secure mail transmission (got port {})", s.port));
    }
    let msg = message(&s.from, &to, &subject, &body);
    send_secure(s, &to, msg.as_bytes()).await
}

/// sendMailSecure: STARTTLS required (TLS 1.2+, verified certificate and host name), PLAIN auth.
async fn send_secure(s: &MailService, to: &str, msg: &[u8]) -> Result<(), String> {
    let tls = TlsParameters::builder(s.host.clone()).set_min_tls_version(TlsVersion::Tlsv12).build_rustls().map_err(|e| format!("mail: STARTTLS negotiation failed: {e}"))?;
    let transport = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(s.host.as_str())
        .port(587)
        .tls(Tls::Required(tls))
        .hello_name(ClientId::Domain("localhost".into()))
        .credentials(Credentials::new(s.username.clone(), s.password.clone()))
        .authentication(vec![Mechanism::Plain])
        .timeout(Some(Duration::from_secs(30)))
        .build();
    let from = s.from.parse().map_err(|e| format!("mail: MAIL FROM failed: {e}"))?;
    let rcpt = to.parse().map_err(|e| format!("mail: RCPT TO failed: {e}"))?;
    let envelope = Envelope::new(Some(from), vec![rcpt]).map_err(|e| format!("mail: {e}"))?;
    transport.send_raw(&envelope, msg).await.map(|_| ()).map_err(|e| format!("mail: {e}"))
}

/// The raw message exactly as Go's sendMail formats it.
fn message(from: &str, to: &str, subject: &str, body: &str) -> String {
    format!("From: {from}\r\nTo: {to}\r\nSubject: {subject}\r\nMIME-version: 1.0;\r\nContent-Type: text/html; charset=\"UTF-8\";\r\n\r\n{body}\r\n")
}

/// stripCRLF: no header or SMTP command injection through recipient or subject.
fn strip_crlf(v: &str) -> String {
    v.replace(['\r', '\n'], "")
}

/// The html/template rendering of confirmEmailTemplate.
fn confirmation_body(base_url: &str, token: &str) -> Result<String, String> {
    let t = crate::gotmpl::Templates::parse_files(&[("confirm".into(), CONFIRM_TEMPLATE.into())]).map_err(|e| e.to_string())?;
    let data = crate::gotmpl::V::map().set("ConfirmURL", format!("{base_url}/auth/confirm?token={token}"));
    t.render("confirm", &data).map_err(|e| e.to_string())
}

const CONFIRM_TEMPLATE: &str = r#"
<!DOCTYPE html>
<html>
<head>
    <style>
        body { font-family: 'Inter', -apple-system, sans-serif; background-color: #0a0a0a; color: #ffffff; padding: 40px; }
        .card { background: rgba(255, 255, 255, 0.05); border: 1px solid rgba(255, 255, 255, 0.1); border-radius: 24px; padding: 32px; max-width: 500px; margin: 0 auto; text-align: center; }
        .logo { font-size: 24px; font-weight: 800; background: linear-gradient(to right, #a855f7, #3b82f6); -webkit-background-clip: text; -webkit-text-fill-color: transparent; margin-bottom: 24px; }
        .btn { display: inline-block; background: #9333ea; color: white; padding: 16px 32px; border-radius: 12px; text-decoration: none; font-weight: bold; margin-top: 24px; box-shadow: 0 10px 15px -3px rgba(147, 51, 234, 0.3); }
        .footer { margin-top: 32px; color: rgba(255, 255, 255, 0.4); font-size: 12px; }
    </style>
</head>
<body>
    <div class="card">
        <div class="logo">RCARD</div>
        <h1>Welcome to the collection!</h1>
        <p>You're one step away from tracking your TCG portfolio like a pro. Click the button below to verify your email.</p>
        <a href="{{.ConfirmURL}}" class="btn">Verify Account</a>
        <div class="footer">
            If you didn't create an account, you can safely ignore this email.
        </div>
    </div>
</body>
</html>
"#;

#[cfg(test)]
mod tests {
    use super::*;

    /// Golden output of Go's SendConfirmationEmail message (captured via sendMailFunc).
    const GOLDEN: &str = include_str!("testdata/confirm_mail.golden");

    #[test]
    fn message_matches_go_golden() {
        let body = confirmation_body("https://ex.test/a b\"<x>", "abc123").unwrap();
        let msg = message("rcard@example.com", &strip_crlf("to@example.com\r\nBcc: v@x"), &strip_crlf("Verify your Rcard account"), &body);
        assert_eq!(msg, GOLDEN);
        assert!(!msg.contains("\r\nBcc:"));
    }

    #[tokio::test]
    async fn refuses_ports_other_than_587() {
        let s = MailService { host: "127.0.0.1".into(), port: "25".into(), username: String::new(), password: String::new(), from: "a@b.c".into(), base_url: "http://x".into() };
        let e = send_confirmation_email(&s, "to@example.com", "t").await.unwrap_err();
        assert_eq!(e, "mail: only STARTTLS-capable port 587 is supported for secure mail transmission (got port 25)");
    }

    #[tokio::test]
    async fn refuses_servers_without_starttls() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = ln.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (c, _) = ln.accept().await.unwrap();
            let (r, mut w) = c.into_split();
            let mut r = BufReader::new(r);
            w.write_all(b"220 mock.smtp.test ESMTP Service Ready\r\n").await.unwrap();
            let mut line = String::new();
            r.read_line(&mut line).await.unwrap();
            w.write_all(b"250-mock.smtp.test\r\n250 8BITMIME\r\n").await.unwrap();
            // Anything after this would be cleartext credentials or mail.
            line.clear();
            let _ = r.read_line(&mut line).await;
            line
        });
        let tls = TlsParameters::builder("localhost".into()).build_rustls().unwrap();
        let t = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous("127.0.0.1")
            .port(port)
            .tls(Tls::Required(tls))
            .credentials(Credentials::new("u".into(), "p".into()))
            .authentication(vec![Mechanism::Plain])
            .build();
        let env = Envelope::new(Some("a@b.c".parse().unwrap()), vec!["t@b.c".parse().unwrap()]).unwrap();
        assert!(t.send_raw(&env, b"Subject: x\r\n\r\nbody").await.is_err());
        let after = server.await.unwrap();
        assert!(!after.to_uppercase().starts_with("AUTH") && !after.to_uppercase().starts_with("MAIL"), "sent in cleartext: {after}");
    }
}
