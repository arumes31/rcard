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

//! internal/claudedetect: the Anthropic Messages API client used by the detector.
//! The request body is built like Go's json.Marshal of the same maps: sorted keys
//! and HTML-safe escaping.
use super::detect::DetectError;
use base64::Engine as _;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub const DEFAULT_MODEL: &str = "claude-sonnet-5-5";
pub const DEFAULT_BASE_URL: &str = "https://api.anthropic.com/v1/messages";
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
pub const ANTHROPIC_VERSION: &str = "2023-06-01";
pub const PROMPT_CACHING_BETA: &str = "prompt-caching-2024-07-31";
const MAX_IMAGE_BYTES: usize = 12 << 20;
const MAX_RESPONSE_BYTES: usize = 2 << 20;
pub const MAX_IMAGES: usize = 3;

pub const SYSTEM_PROMPT: &str = include_str!("system_prompt.txt");

/// DetectedCardInfo.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DetectedCardInfo {
    pub game: String,
    pub name: String,
    pub collector_number: String,
    pub set: String,
    pub set_code: String,
    pub language: String,
    pub variant: String,
    pub confidence: f64,
    pub notes: String,
    pub cache_creation_tokens: i64,
    pub cache_read_tokens: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub model_used: String,
    pub duration: Duration,
    pub raw_text: String,
}

pub struct Client {
    api_key: String,
    model: String,
    endpoint: String,
    timeout: Duration,
    prompt_caching: bool,
    http: reqwest::Client,
}

pub struct Config {
    pub api_key: String,
    pub model: String,
    pub base_url: String,
    pub timeout: Duration,
    pub prompt_caching: bool,
}

impl Client {
    /// claudedetect.New.
    pub fn new(cfg: Config) -> Result<Client, String> {
        if cfg.api_key.trim().is_empty() {
            return Err("claude detect: API key is required".into());
        }
        let endpoint = if cfg.base_url.is_empty() { DEFAULT_BASE_URL.into() } else { cfg.base_url };
        let parsed = url::Url::parse(&endpoint).map_err(|e| format!("claude detect: invalid base URL: {e}"))?;
        if !matches!(parsed.scheme(), "http" | "https") || !parsed.username().is_empty() || parsed.password().is_some() {
            return Err("claude detect: base URL must use http/https without credentials".into());
        }
        let timeout = if cfg.timeout.is_zero() { DEFAULT_TIMEOUT } else { cfg.timeout };
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timeout + Duration::from_secs(5))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Client {
            api_key: cfg.api_key.trim().to_string(),
            model: if cfg.model.is_empty() { DEFAULT_MODEL.into() } else { cfg.model },
            endpoint,
            timeout,
            prompt_caching: cfg.prompt_caching,
            http,
        })
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn prompt_caching_enabled(&self) -> bool {
        self.prompt_caching
    }

    /// The JSON body DetectImages sends.
    pub fn request_body(&self, images: &[Vec<u8>], game_hint: &str, lang_hint: &str) -> String {
        let mut content = Vec::with_capacity(images.len() * 2 + 1);
        for (i, image) in images.iter().enumerate() {
            content.push(json!({"type": "image", "source": {"type": "base64", "media_type": detect_image_mime_type(image), "data": base64::engine::general_purpose::STANDARD.encode(image)}}));
            content.push(json!({"type": "text", "text": image_label(i, images.len())}));
        }
        content.push(json!({"type": "text", "text": user_prompt(game_hint, lang_hint)}));
        let system = if self.prompt_caching {
            json!([{"type": "text", "text": SYSTEM_PROMPT, "cache_control": {"type": "ephemeral"}}])
        } else {
            json!([{"type": "text", "text": SYSTEM_PROMPT}])
        };
        let body = json!({"model": self.model, "max_tokens": 2048, "messages": [{"role": "user", "content": content}], "system": system});
        go_marshal(&body)
    }

    /// DetectImages: images[0] is the full card, then the title and info strips.
    pub async fn detect_images(&self, images: &[Vec<u8>], game_hint: &str, lang_hint: &str) -> Result<DetectedCardInfo, DetectError> {
        if images.is_empty() {
            return Err(DetectError::Claude("claude detect: image bytes are empty".into()));
        }
        if images.len() > MAX_IMAGES {
            return Err(DetectError::PayloadRejected("claude detect: too many images for one request".into()));
        }
        for image in images {
            if image.is_empty() {
                return Err(DetectError::Claude("claude detect: image bytes are empty".into()));
            }
            if image.len() > MAX_IMAGE_BYTES {
                return Err(DetectError::PayloadRejected("claude detect: image exceeds maximum permitted size".into()));
            }
        }
        let started = Instant::now();
        let body = self.request_body(images, game_hint, lang_hint);
        match tokio::time::timeout(self.timeout, self.call(body)).await {
            Ok(r) => r.map(|mut info| {
                info.duration = started.elapsed();
                info
            }),
            Err(_) => Err(DetectError::Timeout),
        }
    }

    async fn call(&self, body: String) -> Result<DetectedCardInfo, DetectError> {
        let mut req = self
            .http
            .post(&self.endpoint)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", ANTHROPIC_VERSION)
            .header("content-type", "application/json")
            .body(body);
        if self.prompt_caching {
            req = req.header("anthropic-beta", PROMPT_CACHING_BETA);
        }
        let mut resp = req.send().await.map_err(|e| if e.is_timeout() { DetectError::Timeout } else { DetectError::Claude(format!("claude detect: request failed: {e}")) })?;
        let status = resp.status().as_u16();
        let limit = if status != 200 { 1024 } else { MAX_RESPONSE_BYTES + 1 };
        if status == 200 && resp.content_length().is_some_and(|n| n > MAX_RESPONSE_BYTES as u64) {
            return Err(DetectError::Claude("claude detect: response body too large".into()));
        }
        let mut data = Vec::new();
        while data.len() < limit {
            match resp.chunk().await {
                Ok(Some(c)) => {
                    let take = (limit - data.len()).min(c.len());
                    data.extend_from_slice(&c[..take]);
                }
                Ok(None) => break,
                Err(e) if status != 200 => {
                    let _ = e;
                    break;
                }
                Err(e) => return Err(if e.is_timeout() { DetectError::Timeout } else { DetectError::Claude(format!("claude detect: read response: {e}")) }),
            }
        }
        if status != 200 {
            let body = String::from_utf8_lossy(&data).into_owned();
            let lower = body.to_ascii_lowercase();
            let size_400 = status == 400 && ["image", "size", "large", "pixel", "dimension", "base64", "bytes", "exceeds", "payload"].iter().any(|k| lower.contains(k));
            return Err(if status == 413 || size_400 {
                DetectError::PayloadRejected(format!("claude detect: API status {status}: {body}"))
            } else {
                DetectError::Claude(format!("claude detect: API status {status}: {body}"))
            });
        }
        if data.len() > MAX_RESPONSE_BYTES {
            return Err(DetectError::Claude("claude detect: response body too large".into()));
        }
        parse_response(&data)
    }
}

/// The response decoding of DetectImages, after the HTTP status check.
pub fn parse_response(data: &[u8]) -> Result<DetectedCardInfo, DetectError> {
    let mut stream = serde_json::Deserializer::from_slice(data).into_iter::<Value>();
    let api: Value = match stream.next() {
        Some(Ok(v)) => v,
        Some(Err(e)) => return Err(DetectError::Claude(format!("claude detect: unmarshal response: {e}"))),
        None => return Err(DetectError::Claude("claude detect: unmarshal response: EOF".into())),
    };
    if stream.next().is_some() {
        return Err(DetectError::Claude("claude detect: trailing response data".into()));
    }
    let field = |v: &Value, k: &str| -> Value { v.get(k).cloned().unwrap_or(Value::Null) };
    let s = |v: Value| v.as_str().unwrap_or("").to_string();
    let n = |v: Value| v.as_i64().unwrap_or(0);
    let mut raw_text = String::new();
    for block in field(&api, "content").as_array().into_iter().flatten() {
        let text = s(field(block, "text"));
        if s(field(block, "type")) == "text" && !text.trim().is_empty() {
            raw_text = text;
            break;
        }
    }
    if raw_text.trim().is_empty() {
        if s(field(&api, "stop_reason")) == "max_tokens" {
            return Err(DetectError::Claude("claude detect: response truncated by max_tokens limit (stop_reason=max_tokens)".into()));
        }
        return Err(DetectError::Claude("claude detect: invalid or unparseable response from Claude API".into()));
    }
    let clean = extract_json_string(&raw_text);
    let mut info = parse_card_json(&clean).map_err(|e| DetectError::Claude(format!("claude detect: parse card JSON: {e} (raw: {raw_text})")))?;
    if info.confidence <= 0.0 {
        info.confidence = 0.50;
    }
    if info.confidence > 1.0 {
        info.confidence = 1.0;
    }
    let usage = field(&api, "usage");
    info.model_used = s(field(&api, "model"));
    info.raw_text = raw_text;
    info.input_tokens = n(field(&usage, "input_tokens"));
    info.output_tokens = n(field(&usage, "output_tokens"));
    info.cache_creation_tokens = n(field(&usage, "cache_creation_input_tokens"));
    info.cache_read_tokens = n(field(&usage, "cache_read_input_tokens"));
    Ok(info)
}

/// json.Unmarshal into DetectedCardInfo: case-insensitive keys, null keeps zero.
fn parse_card_json(s: &str) -> Result<DetectedCardInfo, String> {
    let v: Value = serde_json::from_str(s).map_err(|e| e.to_string())?;
    let Value::Object(obj) = v else {
        return Err("json: cannot unmarshal non-object into Go value of type claudedetect.DetectedCardInfo".into());
    };
    let get = |k: &str| obj.get(k).or_else(|| obj.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v));
    let text = |k: &str| -> Result<String, String> {
        match get(k) {
            None | Some(Value::Null) => Ok(String::new()),
            Some(Value::String(s)) => Ok(s.clone()),
            Some(_) => Err(format!("json: cannot unmarshal into Go struct field DetectedCardInfo.{k} of type string")),
        }
    };
    let confidence = match get("confidence") {
        None | Some(Value::Null) => 0.0,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(_) => return Err("json: cannot unmarshal into Go struct field DetectedCardInfo.confidence of type float64".into()),
    };
    Ok(DetectedCardInfo {
        game: text("game")?,
        name: text("name")?,
        collector_number: text("collector_number")?,
        set: text("set")?,
        set_code: text("set_code")?,
        language: text("language")?,
        variant: text("variant")?,
        notes: text("notes")?,
        confidence,
        ..Default::default()
    })
}

/// json.Marshal output: serde_json's sorted map keys plus Go's HTML-safe escapes.
pub fn go_marshal(v: &Value) -> String {
    go_escape(&v.to_string())
}

/// Go's encoder escapes <, >, & and U+2028/U+2029 inside strings; outside strings
/// these characters never occur in JSON, so a plain replace is exact.
pub fn go_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    out
}

pub fn image_label(index: usize, total: usize) -> &'static str {
    match (total, index) {
        (1, _) => "Image 1: the complete trading card.",
        (_, 0) => "Image 1: the complete trading card. Use it for layout, artwork, symbols and foil.",
        (_, 1) => "Image 2: magnified crop of the card's title area. Read the printed name here glyph by glyph.",
        _ => "Image 3: magnified crop of the card's bottom information line. Read the collector number, set code, rarity and copyright here.",
    }
}

pub fn user_prompt(game_hint: &str, lang_hint: &str) -> String {
    let mut p = String::from("Identify the trading card in these images. Return only the JSON object from the output contract.");
    p.push_str("\n\nCollector scope hint (the photo may differ; report what you actually see):");
    if !game_hint.is_empty() {
        p.push_str(&format!("\n- expected game: {game_hint} (report the game printed on the card; if it is a different game, use that game)"));
    } else {
        p.push_str("\n- game: infer from the card frame and symbols");
    }
    if !lang_hint.is_empty() {
        p.push_str(&format!("\n- expected printed language: {lang_hint} (report the language actually printed; if it differs, use the printed language)"));
    }
    p.push_str("\n\nReading rules:");
    p.push_str("\n1. Transcribe the name exactly as printed, in the printed script. Never translate, romanize or localize it.");
    p.push_str("\n2. For Japanese kana, one small mark changes the card: ヒ/ビ/ピ, ハ/バ/パ, フ/ブ/プ, ヘ/ベ/ペ, ホ/ボ/ポ, カ/ガ, キ/ギ, ク/グ, ケ/ゲ, コ/ゴ, サ/ザ, シ/ジ, ス/ズ, セ/ゼ, ソ/ゾ, タ/ダ, チ/ヂ, ツ/ヅ, テ/デ, ト/ド. Re-read the marks in the magnified title crop before answering.");
    p.push_str("\n3. Read the collector number and set code from the bottom crop. Never invent them; leave them empty when they are unreadable.");
    p.push_str("\n4. If the title crop is unreadable, lower \"confidence\" below 0.7 instead of guessing a similar-looking name.");
    p
}

pub fn detect_image_mime_type(d: &[u8]) -> &'static str {
    if d.len() >= 3 && d[0] == 0xFF && d[1] == 0xD8 && d[2] == 0xFF {
        return "image/jpeg";
    }
    if d.len() >= 8 && &d[..8] == b"\x89PNG\r\n\x1a\n" {
        return "image/png";
    }
    if d.len() >= 12 && &d[..4] == b"RIFF" && &d[8..12] == b"WEBP" {
        return "image/webp";
    }
    if d.len() >= 6 && (&d[..6] == b"GIF87a" || &d[..6] == b"GIF89a") {
        return "image/gif";
    }
    "image/jpeg"
}

fn valid(s: &str) -> bool {
    serde_json::from_str::<serde::de::IgnoredAny>(s).is_ok()
}

/// extractJSONString.
pub fn extract_json_string(s: &str) -> String {
    let s = s.trim();
    if let Some(idx) = s.find("```json") {
        let start = idx + 7;
        if let Some(end) = s[start..].find("```") {
            let c = s[start..start + end].trim();
            if valid(c) {
                return c.to_string();
            }
        }
    } else if let Some(idx) = s.find("```") {
        let start = idx + 3;
        if let Some(end) = s[start..].find("```") {
            let c = s[start..start + end].trim();
            if valid(c) {
                return c.to_string();
            }
        }
    }
    for o in complete_json_objects(s).iter().rev() {
        if valid(o) {
            return o.to_string();
        }
    }
    if let (Some(start), Some(end)) = (s.find('{'), s.rfind('}'))
        && end > start
    {
        return s[start..=end].to_string();
    }
    s.to_string()
}

/// completeJSONObjects.
fn complete_json_objects(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start, mut in_string, mut escaped) = (0usize, None::<usize>, false, false);
    for (i, r) in s.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if r == '\\' {
                escaped = true;
            } else if r == '"' {
                in_string = false;
            }
            continue;
        }
        match r {
            '"' => in_string = true,
            '{' => {
                if depth == 0 {
                    start = Some(i);
                }
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0
                    && let Some(st) = start.take()
                {
                    out.push(&s[st..=i]);
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_json_like_go() {
        assert_eq!(extract_json_string("```json\n{\"name\":\"a\"}\n```"), "{\"name\":\"a\"}");
        assert_eq!(extract_json_string("first {\"name\":\"a\"} then {\"name\":\"b\"} done"), "{\"name\":\"b\"}");
        assert_eq!(extract_json_string("{\"notes\":\"a } b\",\"name\":\"x\"}"), "{\"notes\":\"a } b\",\"name\":\"x\"}");
        assert_eq!(extract_json_string("no json"), "no json");
    }

    #[test]
    fn parses_responses() {
        let ok = br#"{"model":"m","stop_reason":"end_turn","content":[{"type":"thinking","thinking":"x"},{"type":"text","text":"{\"name\":\"Glurak\",\"confidence\":1.4,\"Game\":\"pokemon\"}"}],"usage":{"input_tokens":3,"cache_read_input_tokens":9}}"#;
        let info = parse_response(ok).unwrap();
        assert_eq!((info.name.as_str(), info.game.as_str(), info.confidence, info.cache_read_tokens, info.model_used.as_str()), ("Glurak", "pokemon", 1.0, 9, "m"));
        let zero = br#"{"content":[{"type":"text","text":"{\"name\":\"x\"}"}]}"#;
        assert_eq!(parse_response(zero).unwrap().confidence, 0.5);
        assert!(parse_response(br#"{"content":[]} {}"#).unwrap_err().to_string().contains("trailing response data"));
        assert!(parse_response(br#"{"stop_reason":"max_tokens","content":[]}"#).unwrap_err().to_string().contains("max_tokens"));
    }

    #[test]
    fn request_body_matches_go_marshal() {
        // Golden bodies captured from the Go client (httptest server) for the same input.
        let images = [vec![0xff, 0xd8, 0xff, 1, 2], b"\x89PNG\r\n\x1a\nxx".to_vec(), b"RIFF0000WEBPzz".to_vec()];
        for (caching, want) in [(true, include_str!("testdata/body_cache.json")), (false, include_str!("testdata/body_nocache.json"))] {
            let c = Client::new(Config { api_key: " k ".into(), model: String::new(), base_url: String::new(), timeout: Duration::ZERO, prompt_caching: caching }).unwrap();
            assert_eq!(c.request_body(&images, "pokemon", "Japanese (ja, jpn)"), want);
        }
    }

    #[test]
    fn rejects_invalid_base_url_schemes_or_credentials() {
        let cfg = |base_url: &str| Config { api_key: "k".into(), model: String::new(), base_url: base_url.into(), timeout: Duration::ZERO, prompt_caching: false };
        assert!(Client::new(cfg("ftp://example.com")).is_err());
        assert!(Client::new(cfg("https://u:p@example.com")).is_err());
        assert!(Client::new(cfg("https://example.com/v1/messages")).is_ok());
    }
}
