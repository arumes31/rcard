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

//! POST /api/scan: handlers/scan_handler.go, scan_logging.go, Handler.executeScan
//! and the scan route middleware (ConcurrentLimitMiddleware, MaxBytesMiddlewareWithLimit).
use crate::{
    app::App,
    auth::UserId,
    models::Card,
    scan::{
        self, ScanLog,
        claude::go_escape,
        detect::{DetectError, DetectionResult, ScanScope},
        go_json_float,
        prepare::{PrepareConfig, validate_scan_image},
        scope,
    },
    web::http_error,
};
use axum::{
    body::Body,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use base64::Engine as _;
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;

const MAX_SCAN_REQUEST_BYTES: usize = 10 << 20;

fn max_concurrent() -> usize {
    scan::scanner().settings.max_concurrent.max(1) as usize
}

/// ConcurrentLimitMiddleware(SCAN_MAX_CONCURRENT): rejects instead of queueing.
pub async fn concurrent_limit(req: Request, next: Next) -> Response {
    static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    let slots = SLOTS.get_or_init(|| Arc::new(Semaphore::new(max_concurrent())));
    match slots.clone().try_acquire_owned() {
        Ok(_permit) => next.run(req).await,
        Err(_) => busy(),
    }
}

/// MaxBytesMiddlewareWithLimit(20 MB).
pub async fn max_bytes(req: Request, next: Next) -> Response {
    let (parts, body) = req.into_parts();
    next.run(Request::from_parts(parts, Body::new(http_body_util::Limited::new(body, 20 << 20)))).await
}

fn busy() -> Response {
    let mut r = http_error(StatusCode::TOO_MANY_REQUESTS, "Scanner is busy; retry shortly");
    r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
    r
}

/// mime.ParseMediaType's media type (lower-cased), or None when it is malformed.
fn media_type(v: &str) -> Option<String> {
    let mut it = v.split(';');
    let mt = it.next()?.trim().to_ascii_lowercase();
    let token = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_graphic() && !b"()<>@,;:\\\"/[]?=".contains(&c));
    let (a, b) = mt.split_once('/').unwrap_or((&mt, ""));
    if !token(a) || (mt.contains('/') && !token(b)) {
        return None;
    }
    for p in it {
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        let (k, _) = p.split_once('=')?;
        if !token(k.trim()) {
            return None;
        }
    }
    Some(mt)
}

/// crypto/rand.Text: 26 characters of the standard base32 alphabet.
fn rand_text() -> String {
    use rand::Rng as _;
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut rng = rand::rng();
    (0..26).map(|_| ALPHABET[rng.random_range(0..32)] as char).collect()
}

fn valid_scan_id(id: &str) -> bool {
    (16..=64).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

fn in_flight() -> &'static Mutex<HashSet<String>> {
    static SET: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    SET.get_or_init(Default::default)
}

struct Release(String);
impl Drop for Release {
    fn drop(&mut self) {
        in_flight().lock().unwrap().remove(&self.0);
    }
}

/// APIScan.
pub async fn api_scan(State(app): State<App>, req: Request) -> Response {
    let ct = req.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let mt = media_type(&ct);
    let multipart = mt.as_deref() == Some("multipart/form-data");
    let header_id = req.headers().get("x-scan-id").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let id = if valid_scan_id(&header_id) { header_id } else { rand_text() };
    let log = ScanLog::new(&id, if multipart { "server_image" } else { "invalid" });
    log.info("Scan request received", &[]);
    let started = Instant::now();
    let mut res = scan_inner(&app, &log, req, multipart).await;
    if let Ok(v) = HeaderValue::from_str(&id) {
        res.headers_mut().insert("x-scan-id", v);
    }
    log.info("Scan request finished", &[("http_status", &res.status().as_u16().to_string()), ("duration_ms", &started.elapsed().as_millis().to_string())]);
    res
}

async fn scan_inner(app: &App, log: &ScanLog, req: Request, multipart: bool) -> Response {
    let length = req.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    if length.is_some_and(|n| n > MAX_SCAN_REQUEST_BYTES as u64) {
        return http_error(StatusCode::PAYLOAD_TOO_LARGE, "Card image is too large");
    }
    if !multipart {
        return http_error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Card scan requires multipart form data");
    }
    let uid = req.extensions().get::<UserId>().map(|u| u.0.clone()).unwrap_or_default();
    let _release = if uid.is_empty() {
        None
    } else {
        if !in_flight().lock().unwrap().insert(uid.clone()) {
            return busy();
        }
        Some(Release(uid.clone()))
    };
    execute_scan(app, log, req, &uid).await
}

struct Upload {
    values: Vec<(String, String)>,
    file: Option<bytes::Bytes>,
}

/// r.ParseMultipartForm under http.MaxBytesReader(10 MB): Err(413) or Err(400).
async fn parse_upload(req: Request) -> Result<Upload, StatusCode> {
    let (parts, body) = req.into_parts();
    let mut values: Vec<(String, String)> = url::form_urlencoded::parse(parts.uri.query().unwrap_or("").as_bytes()).into_owned().collect();
    let ct = parts.headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    let boundary = multer::parse_boundary(ct).map_err(|_| StatusCode::BAD_REQUEST)?;
    let bytes = match http_body_util::Limited::new(body, MAX_SCAN_REQUEST_BYTES).collect().await {
        Ok(c) => c.to_bytes(),
        Err(e) => {
            let mut src: Option<&(dyn std::error::Error + 'static)> = Some(e.as_ref());
            while let Some(err) = src {
                if err.is::<http_body_util::LengthLimitError>() {
                    return Err(StatusCode::PAYLOAD_TOO_LARGE);
                }
                src = err.source();
            }
            return Err(StatusCode::BAD_REQUEST);
        }
    };
    let stream = futures_util::stream::once(async move { Ok::<_, std::io::Error>(bytes) });
    let mut mp = multer::Multipart::new(stream, boundary);
    let mut file = None;
    loop {
        match mp.next_field().await {
            Ok(Some(field)) => {
                let name = field.name().unwrap_or("").to_string();
                let is_file = field.file_name().is_some_and(|f| !f.is_empty());
                let data = field.bytes().await.map_err(|_| StatusCode::BAD_REQUEST)?;
                if is_file {
                    if name == "card_image" && file.is_none() {
                        file = Some(data);
                    }
                } else {
                    values.push((name, String::from_utf8_lossy(&data).into_owned()));
                }
            }
            Ok(None) => break,
            Err(_) => return Err(StatusCode::BAD_REQUEST),
        }
    }
    Ok(Upload { values, file })
}

fn price(card: &Card, currency: &str) -> f64 {
    let d = if currency == "EUR" { card.price_eur } else { card.price_usd };
    d.to_string().parse().unwrap_or(0.0)
}

/// writeDetectionError.
fn detection_error(err: &DetectError) -> Response {
    let (status, msg) = match err {
        DetectError::Timeout => (StatusCode::REQUEST_TIMEOUT, "Scan timed out"),
        DetectError::NoEligible => (StatusCode::UNPROCESSABLE_ENTITY, "No cards are available for the selected TCG and language"),
        DetectError::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, "Card recognition is not configured on this server"),
        DetectError::Invalid(_) | DetectError::Input(..) => (StatusCode::BAD_REQUEST, "Invalid scan request"),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "Detection failed"),
    };
    http_error(status, msg)
}

async fn execute_scan(app: &App, log: &ScanLog, req: Request, uid: &str) -> Response {
    let cards = scan::cards::snapshot(app.db.as_ref()).await;
    let upload = match parse_upload(req).await {
        Ok(u) => u,
        Err(status) => return http_error(status, "Failed to parse form or file too large"),
    };
    let Some(file) = upload.file.clone() else {
        log.warn("APIScan: Failed to get image from form", &[("error", "http: no such file")]);
        return http_error(StatusCode::BAD_REQUEST, "Failed to get image from form");
    };
    log.info("APIScan: Received image", &[("size", &file.len().to_string())]);
    let value = |k: &str| upload.values.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap_or_default();
    let lang = value("lang");
    let game = scope::normalize_game(&value("game"));
    let diagnostics = value("diagnostics").eq_ignore_ascii_case("true");
    let Some(tcg) = scope::parse_tcg(&game) else {
        return http_error(StatusCode::BAD_REQUEST, "Unsupported TCG");
    };
    let game_cards: Vec<Card> = cards.iter().filter(|c| scope::normalize_game(&c.game) == tcg).cloned().collect();
    if game_cards.is_empty() {
        log.warn("Scan scope empty", &[("game", &tcg), ("eligible_cards", "0")]);
        return http_error(StatusCode::UNPROCESSABLE_ENTITY, "No cards are available for the selected TCG");
    }
    let Some(language) = scope::parse_language(&lang) else {
        return http_error(StatusCode::BAD_REQUEST, "Unsupported card language");
    };
    let scan_scope = ScanScope { tcg: tcg.clone(), language };
    log.info("Image scan scope", &[("game", &tcg), ("language", language)]);

    if file.is_empty() {
        log.warn("APIScan: Received empty image bytes", &[]);
        return http_error(StatusCode::BAD_REQUEST, "Empty image received");
    }
    if let Err(e) = validate_scan_image(&file) {
        log.warn("APIScan: Rejected unreadable image", &[("error", &e.to_string())]);
        return http_error(StatusCode::BAD_REQUEST, "Invalid scan request");
    }
    // Keep the uploaded image briefly so saving the card attaches exactly this photo.
    let scan_photo_token = crate::service::photos::global().stage_scan(uid, &file);

    let mut currency = String::new();
    if let (Some(db), false) = (&app.db, uid.is_empty()) {
        currency = sqlx::query_scalar::<_, Option<String>>("SELECT currency FROM users WHERE id = $1::uuid").bind(uid).fetch_one(db).await.ok().flatten().unwrap_or_default();
    }
    if currency.is_empty() {
        currency = "EUR".into();
    }

    let scanner = scan::scanner();
    let secs = if scanner.settings.timeout_seconds <= 0 { 75 } else { scanner.settings.timeout_seconds };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs as u64);
    let prep = PrepareConfig { max_input_bytes: MAX_SCAN_REQUEST_BYTES, ..Default::default() };

    static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    let slots = SLOTS.get_or_init(|| Arc::new(Semaphore::new(max_concurrent())));
    let queue = log.stage("detector_queue");
    let _slot = match tokio::time::timeout_at(deadline, slots.clone().acquire_owned()).await {
        Ok(Ok(p)) => {
            queue.finish(None);
            p
        }
        _ => {
            queue.finish(Some(&DetectError::Timeout));
            return http_error(StatusCode::REQUEST_TIMEOUT, "Scan timed out while waiting for detector capacity");
        }
    };
    let outcome = match tokio::time::timeout_at(deadline, scanner.pipeline.detect_scoped(log, &file, &game_cards, &scan_scope, &prep)).await {
        Ok(o) => o,
        Err(_) => return http_error(StatusCode::REQUEST_TIMEOUT, "Scan timed out; try a clearer image or another language"),
    };
    let result = match outcome {
        Ok(r) => r,
        Err(e) => {
            log.warn("APIScan: Scoped detection failed", &[("error", &e.to_string())]);
            return detection_error(&e);
        }
    };
    let mut res = (StatusCode::OK, scan_json(&result, &currency, diagnostics, &scan_photo_token)).into_response();
    res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    res
}

/// The JSON body executeScan encodes (json.NewEncoder(w).Encode(resp)).
pub fn scan_json(result: &DetectionResult, currency: &str, diagnostics: bool, scan_id: &str) -> String {
    let num = |f: f64| Value::Number(serde_json::Number::from_f64(f).unwrap_or_else(|| 0.into()));
    let top: Vec<Value> = result
        .top_matches
        .iter()
        .map(|m| {
            json!({
                "name": m.card.name, "id": m.card.id, "set": m.card.set, "collector_number": m.card.collector_number,
                "language": m.card.language, "variant": m.card.variant, "rarity": m.card.rarity,
                "confidence": num(m.confidence), "needs_review": m.needs_review, "price": num(price(&m.card, currency)), "image_url": m.card.image_url,
            })
        })
        .collect();
    // Encoded values by key; BTreeMap gives Go's sorted map order.
    let mut resp: std::collections::BTreeMap<&str, String> = std::collections::BTreeMap::new();
    let best = result.best();
    let text = |s: &str| go_str(s);
    resp.insert("text", text(&result.ocr_text.replace('\n', " ")));
    resp.insert("detected", text(best.map(|c| c.name.as_str()).unwrap_or("")));
    resp.insert("id", text(best.map(|c| c.id.as_str()).unwrap_or("")));
    resp.insert("price", go_json_float(best.map(|c| price(c, currency)).unwrap_or(0.0)));
    resp.insert("image_url", text(best.map(|c| c.image_url.as_str()).unwrap_or("")));
    resp.insert("confidence", go_json_float(result.best_confidence()));
    resp.insert("needs_review", result.best_needs_review().to_string());
    resp.insert("top_matches", go_json(&Value::Array(top)));
    if let Some(b) = best {
        resp.insert("set", text(if b.set.is_empty() { &b.set_code } else { &b.set }));
        resp.insert("collector_number", text(&b.collector_number));
        resp.insert("language", text(&b.language));
    }
    resp.insert("status", text(result.status.as_str()));
    if let Some(c) = &result.conflict {
        // A struct: its fields keep declaration order.
        resp.insert("conflict", format!("{{\"field\":{},\"selected\":{},\"detected\":{}}}", text(&c.field), text(&c.selected), text(&c.detected)));
    }
    if diagnostics {
        resp.insert("pipeline_metrics", text(&result.metrics.format()));
        if let Some(img) = &result.processed_image {
            resp.insert("processed_image", text(&format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(img))));
        }
    }
    if !scan_id.is_empty() {
        resp.insert("scan_id", text(scan_id));
    }
    let body: Vec<String> = resp.iter().map(|(k, v)| format!("{}:{v}", go_str(k))).collect();
    format!("{{{}}}\n", body.join(","))
}

fn go_str(s: &str) -> String {
    go_escape(&serde_json::to_string(s).unwrap_or_default())
}

/// encoding/json for maps of plain values: sorted keys, Go float format, HTML escapes.
fn go_json(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) if !n.is_f64() => i.to_string(),
            (_, Some(f)) => go_json_float(f),
            _ => n.to_string(),
        },
        Value::String(s) => go_str(s),
        Value::Array(a) => format!("[{}]", a.iter().map(go_json).collect::<Vec<_>>().join(",")),
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort();
            format!("{{{}}}", keys.iter().map(|k| format!("{}:{}", go_str(k), go_json(&o[*k]))).collect::<Vec<_>>().join(","))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::detect::{CardMatch, Conflict, Metrics, Status};

    #[test]
    fn media_types_and_ids() {
        assert_eq!(media_type("multipart/form-data; boundary=x").as_deref(), Some("multipart/form-data"));
        assert_eq!(media_type("Multipart/Form-Data").as_deref(), Some("multipart/form-data"));
        assert_eq!(media_type(""), None);
        assert_eq!(media_type("multipart/form-data; boundary"), None);
        assert!(valid_scan_id("abcdefghij-12345"));
        assert!(!valid_scan_id("short"));
        let t = rand_text();
        assert_eq!(t.len(), 26);
        assert!(t.bytes().all(|c| c.is_ascii_uppercase() || (b'2'..=b'7').contains(&c)));
    }

    #[test]
    fn scan_json_matches_go_encoding() {
        let card = Card { id: "c1".into(), name: "Glurak & Co".into(), set: String::new(), set_code: "BS".into(), collector_number: "4/102".into(), language: "de".into(), price_eur: "12.50".parse().unwrap(), ..Default::default() };
        let r = DetectionResult {
            status: Status::LanguageConflict,
            top_matches: vec![CardMatch { card, confidence: 99.0, needs_review: true }],
            metrics: Metrics::default(),
            ocr_text: "Glurak\n4/102".into(),
            processed_image: None,
            conflict: Some(Conflict { field: "language".into(), selected: "eng".into(), detected: "deu".into() }),
        };
        assert_eq!(
            scan_json(&r, "EUR", false, ""),
            "{\"collector_number\":\"4/102\",\"confidence\":99,\"conflict\":{\"field\":\"language\",\"selected\":\"eng\",\"detected\":\"deu\"},\"detected\":\"Glurak \\u0026 Co\",\"id\":\"c1\",\"image_url\":\"\",\"language\":\"de\",\"needs_review\":true,\"price\":12.5,\"set\":\"BS\",\"status\":\"language_conflict\",\"text\":\"Glurak 4/102\",\"top_matches\":[{\"collector_number\":\"4/102\",\"confidence\":99,\"id\":\"c1\",\"image_url\":\"\",\"language\":\"de\",\"name\":\"Glurak \\u0026 Co\",\"needs_review\":true,\"price\":12.5,\"rarity\":\"\",\"set\":\"\",\"variant\":\"\"}]}\n"
        );
        assert!(scan_json(&r, "EUR", false, "ab12").contains(",\"scan_id\":\"ab12\",\"set\":"));
    }
}
