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

//! LLMService (llm.go, llm_provider.go): binder naming through an OpenAI-compatible
//! primary provider with retries, then Ollama.
#![allow(dead_code)]
use serde_json::{Value, json};
use std::{sync::OnceLock, time::Duration};

const DEFAULT_OLLAMA_HOST: &str = "rcard_ollama";
const DEFAULT_OLLAMA_MODEL: &str = "qwen2.5:1.5b";
const DEFAULT_NUM_PREDICT: i64 = 128;
const DEFAULT_NUM_CONTEXT: i64 = 2048;
const DEFAULT_NUM_THREAD: i64 = 4;
const DEFAULT_SEED: i64 = 42;
const DEFAULT_PRIMARY_MAX_TOKENS: i64 = 1024;
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(50);
const PRIMARY_ATTEMPTS: u32 = 3;
const PRIMARY_RETRY_PAUSE: Duration = Duration::from_secs(5);

#[derive(Default, Clone)]
pub struct LlmConfig {
    pub primary_base_url: String,
    pub primary_model: String,
    pub primary_api_key: String,
    pub primary_max_tokens: i64,
    pub base_url: String,
    pub model: String,
    pub timeout: Option<Duration>,
    pub temperature: f64,
    pub seed: i64,
    pub num_predict: i64,
    pub num_context: i64,
    pub num_thread: i64,
}

pub struct LlmService {
    pub primary_base_url: String,
    pub primary_model: String,
    pub primary_api_key: String,
    pub primary_max_tokens: i64,
    pub timeout: Duration,
    pub base_url: String,
    pub model: String,
    pub temperature: f64,
    pub seed: i64,
    pub num_predict: i64,
    pub num_context: i64,
    pub num_thread: i64,
    client: reqwest::Client,
    primary_client: reqwest::Client,
}

fn env_string(name: &str, fallback: &str) -> String {
    let v = std::env::var(name).unwrap_or_default().trim().to_string();
    if v.is_empty() { fallback.into() } else { v }
}

fn env_int(name: &str, fallback: i64) -> i64 {
    std::env::var(name).unwrap_or_default().trim().parse().unwrap_or(fallback)
}

fn env_float(name: &str, fallback: f64) -> f64 {
    std::env::var(name).unwrap_or_default().trim().parse().unwrap_or(fallback)
}

/// The process-wide service (Go builds one NewLLMService in main).
pub fn shared() -> &'static LlmService {
    static S: OnceLock<LlmService> = OnceLock::new();
    S.get_or_init(LlmService::from_env)
}

impl LlmService {
    /// NewLLMService: the primary provider is enabled only when LLM_BASE_URL is set.
    pub fn from_env() -> LlmService {
        let mut c = LlmConfig {
            primary_base_url: std::env::var("LLM_BASE_URL").unwrap_or_default(),
            primary_model: std::env::var("LLM_MODEL").unwrap_or_default(),
            primary_api_key: std::env::var("LLM_API").unwrap_or_default(),
            primary_max_tokens: env_int("LLM_MAX_TOKENS", DEFAULT_PRIMARY_MAX_TOKENS),
            base_url: std::env::var("OLLAMA_HOST").unwrap_or_default(),
            model: env_string("OLLAMA_MODEL", DEFAULT_OLLAMA_MODEL),
            temperature: env_float("OLLAMA_TEMPERATURE", 0.0),
            seed: env_int("OLLAMA_SEED", DEFAULT_SEED),
            num_predict: env_int("OLLAMA_NUM_PREDICT", DEFAULT_NUM_PREDICT),
            num_context: env_int("OLLAMA_NUM_CTX", DEFAULT_NUM_CONTEXT),
            num_thread: env_int("OLLAMA_NUM_THREAD", DEFAULT_NUM_THREAD),
            timeout: None,
        };
        match Self::with_config(c.clone()) {
            Ok(s) => return s,
            Err(e) => crate::log::warn("LLM: Invalid environment configuration; disabling primary provider", &[("error", &e)]),
        }
        (c.primary_base_url, c.primary_model, c.primary_api_key) = (String::new(), String::new(), String::new());
        Self::with_config(c).or_else(|_| Self::with_config(LlmConfig::default())).expect("default LLM config")
    }

    /// NewLLMServiceWithConfig.
    pub fn with_config(mut c: LlmConfig) -> Result<LlmService, String> {
        let base_url = normalize_ollama_base_url(&c.base_url)?;
        let primary = normalize_primary_base_url(&c.primary_base_url)?;
        if !primary.is_empty() {
            c.primary_model = c.primary_model.trim().into();
            if c.primary_model.is_empty() {
                return Err("llm: primary model is required".into());
            }
            c.primary_api_key = c.primary_api_key.trim().into();
            if c.primary_api_key.contains(['\r', '\n']) {
                return Err("llm: invalid primary API key".into());
            }
        } else {
            (c.primary_model, c.primary_api_key) = (String::new(), String::new());
        }
        let pos = |v: i64, d: i64| if v <= 0 { d } else { v };
        let timeout = c.timeout.filter(|t| !t.is_zero()).unwrap_or(if primary.is_empty() { Duration::from_secs(300) } else { DEFAULT_REQUEST_TIMEOUT });
        if c.temperature < 0.0 || c.temperature > 2.0 || c.temperature.is_nan() {
            return Err(format!("llm: temperature {:.2} outside [0,2]", c.temperature));
        }
        let builder = || reqwest::Client::builder();
        Ok(LlmService {
            primary_base_url: primary,
            primary_model: c.primary_model,
            primary_api_key: c.primary_api_key,
            primary_max_tokens: pos(c.primary_max_tokens, DEFAULT_PRIMARY_MAX_TOKENS),
            timeout,
            base_url,
            model: if c.model.is_empty() { DEFAULT_OLLAMA_MODEL.into() } else { c.model },
            temperature: c.temperature,
            seed: if c.seed == 0 { DEFAULT_SEED } else { c.seed },
            num_predict: pos(c.num_predict, DEFAULT_NUM_PREDICT),
            num_context: pos(c.num_context, DEFAULT_NUM_CONTEXT),
            num_thread: pos(c.num_thread, DEFAULT_NUM_THREAD),
            client: builder().timeout(timeout).build().map_err(|e| e.to_string())?,
            // Never forward the bearer token through a redirect; no client timeout (Go sets 0).
            primary_client: builder().redirect(reqwest::redirect::Policy::none()).build().map_err(|e| e.to_string())?,
        })
    }

    /// AutoSetupContext: pulls the Ollama model when it is missing.
    pub async fn auto_setup(&self) {
        if std::env::var("OLLAMA_HOST").unwrap_or_default().trim().is_empty() && (self.base_url.is_empty() || self.base_url == format!("http://{DEFAULT_OLLAMA_HOST}:11434")) {
            return;
        }
        use crate::log::{error, info};
        info("LLM: Auto-setup started", &[]);
        let resp = match self.client.get(format!("{}/api/tags", self.base_url)).send().await {
            Ok(r) => r,
            Err(e) => return error("LLM: Failed to check models", &[("error", &e.to_string())]),
        };
        if resp.status() != reqwest::StatusCode::OK {
            return error("LLM: API returned error on tags", &[("status", &resp.status().as_u16().to_string())]);
        }
        let body = match read_limited(resp, 8 << 20).await {
            Ok(b) => b,
            Err(e) => return error("LLM: Failed to decode tags response", &[("error", &e)]),
        };
        let tags: Value = match serde_json::Deserializer::from_slice(&body).into_iter::<Value>().next() {
            Some(Ok(v)) => v,
            Some(Err(e)) => return error("LLM: Failed to decode tags response", &[("error", &e.to_string())]),
            None => return error("LLM: Failed to decode tags response", &[("error", "EOF")]),
        };
        let names = tags.get("models").and_then(Value::as_array).cloned().unwrap_or_default();
        if names.iter().any(|m| m.get("name").and_then(Value::as_str).is_some_and(|n| n.starts_with(&self.model))) {
            return info("LLM: Model already exists", &[("model", &self.model)]);
        }
        info("LLM: Model not found, pulling...", &[("model", &self.model)]);
        let resp = match self.client.post(format!("{}/api/pull", self.base_url)).header("Content-Type", "application/json").body(json!({"model": self.model, "stream": false}).to_string()).send().await {
            Ok(r) => r,
            Err(e) => return error("LLM: Failed to pull model", &[("error", &e.to_string())]),
        };
        if resp.status() != reqwest::StatusCode::OK {
            return error("LLM: Pull API returned error", &[("status", &resp.status().as_u16().to_string())]);
        }
        info("LLM: Model pulled successfully", &[("model", &self.model)]);
    }

    async fn query_ollama(&self, prompt: &str) -> Result<String, String> {
        let payload = json!({
            "model": self.model, "prompt": prompt, "stream": false,
            "options": {"temperature": self.temperature, "seed": self.seed, "num_predict": self.num_predict, "num_ctx": self.num_context, "num_thread": self.num_thread},
        });
        let resp = self
            .client
            .post(format!("{}/api/generate", self.base_url.trim_end_matches('/')))
            .header("Content-Type", "application/json")
            .body(payload.to_string())
            .send()
            .await
            .map_err(|e| format!("llm request failed: {e}"))?;
        if resp.status() != reqwest::StatusCode::OK {
            return Err(format!("llm API returned status {}", resp.status().as_u16()));
        }
        let body = read_limited(resp, 1 << 20).await.map_err(|e| format!("llm: decode Ollama response: {e}"))?;
        let v = single_json(&body).map_err(|e| if e == TRAILING { "llm: trailing Ollama response data".to_string() } else { format!("llm: decode Ollama response: {e}") })?;
        let bad = |e: String| format!("llm: decode Ollama response: {e}");
        let response = str_field(&v, "response").map_err(bad)?;
        let done_reason = str_field(&v, "done_reason").map_err(bad)?;
        let done = match v.get("done") {
            None | Some(Value::Null) => None,
            Some(Value::Bool(b)) => Some(*b),
            Some(_) => return Err(bad("done is not a bool".into())),
        };
        if response.trim().is_empty() || done_reason == "length" || done == Some(false) {
            return Err("llm: Ollama returned an incomplete response".into());
        }
        Ok(response)
    }

    async fn query_primary(&self, prompt: &str) -> Result<String, String> {
        let payload = json!({
            "model": self.primary_model,
            "messages": [{"role": "user", "content": prompt}],
            "temperature": self.temperature,
            "max_tokens": if self.primary_max_tokens <= 0 { DEFAULT_PRIMARY_MAX_TOKENS } else { self.primary_max_tokens },
            "stream": false,
        });
        let mut req = self.primary_client.post(format!("{}/chat/completions", self.primary_base_url.trim_end_matches('/'))).header("Content-Type", "application/json").body(payload.to_string());
        if !self.primary_api_key.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", self.primary_api_key));
        }
        let resp = req.send().await.map_err(|e| format!("llm: primary request failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("llm: primary returned status {}", resp.status().as_u16()));
        }
        let malformed = || "llm: malformed primary response".to_string();
        let body = read_limited(resp, 1 << 20).await.map_err(|_| malformed())?;
        let v = single_json(&body).map_err(|e| if e == TRAILING { "llm: trailing primary response data".to_string() } else { malformed() })?;
        let choices = match v.get("choices") {
            None | Some(Value::Null) => vec![],
            Some(Value::Array(a)) => a.clone(),
            Some(_) => return Err(malformed()),
        };
        let none = || "llm: primary response has no complete answer".to_string();
        if choices.len() != 1 {
            return Err(none());
        }
        let msg = choices[0].get("message").cloned().unwrap_or(Value::Null);
        let content = str_field(&msg, "content").map_err(|_| malformed())?;
        let finish = str_field(&choices[0], "finish_reason").map_err(|_| malformed())?;
        if content.trim().is_empty() || finish == "length" {
            return Err(none());
        }
        Ok(content)
    }

    /// queryLLMContext: the primary provider with retries, then Ollama.
    async fn query(&self, prompt: &str) -> Result<String, String> {
        if !self.primary_base_url.is_empty() {
            for attempt in 1..=PRIMARY_ATTEMPTS {
                match tokio::time::timeout(self.timeout, self.query_primary(prompt)).await.unwrap_or_else(|_| Err("llm: primary request timed out".into())) {
                    Ok(r) => {
                        crate::log::info("LLM: primary request succeeded", &[("provider", "openai-compatible"), ("model", &self.primary_model), ("attempt", &attempt.to_string())]);
                        return Ok(r);
                    }
                    // Provider errors can contain private response text or URLs.
                    Err(_) => crate::log::warn("LLM: primary attempt did not produce a usable response", &[("attempt", &attempt.to_string()), ("max_attempts", &PRIMARY_ATTEMPTS.to_string())]),
                }
                if attempt < PRIMARY_ATTEMPTS {
                    tokio::time::sleep(PRIMARY_RETRY_PAUSE).await;
                }
            }
            crate::log::warn("LLM: primary attempts exhausted; trying Ollama", &[]);
        }
        let r = tokio::time::timeout(self.timeout, self.query_ollama(prompt)).await.unwrap_or_else(|_| Err("llm request failed: context deadline exceeded".into()));
        if !self.primary_base_url.is_empty() && r.is_ok() {
            crate::log::info("LLM: fallback request succeeded", &[("provider", "ollama"), ("model", &self.model)]);
        }
        r
    }

    /// GenerateBinderNameContext (the request future is the Go context: dropping it cancels).
    pub async fn generate_binder_name(&self, names: &[String]) -> Result<String, String> {
        if names.is_empty() {
            return Ok("New Empty Binder".into());
        }
        let list = names.iter().take(20).map(String::as_str).collect::<Vec<_>>().join(", ");
        let prompt = format!("Based on the following cards in a binder, suggest a single, creative, and premium-sounding name for the binder: {list}.\nRespond ONLY with the name, no quotes or explanations.");
        Ok(self.query(&prompt).await?.trim().to_string())
    }
}

const TRAILING: &str = "trailing";

/// json.Decoder: one value, then only whitespace (io.EOF) may follow.
fn single_json(b: &[u8]) -> Result<Value, String> {
    let mut it = serde_json::Deserializer::from_slice(b).into_iter::<Value>();
    let v = match it.next() {
        Some(Ok(v)) => v,
        Some(Err(e)) => return Err(e.to_string()),
        None => return Err("EOF".into()),
    };
    if it.next().is_some() {
        return Err(TRAILING.into());
    }
    Ok(v)
}

/// A string struct field: missing or null decode to "", any other type is an error.
fn str_field(v: &Value, k: &str) -> Result<String, String> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => Err(format!("{k} is not a string")),
    }
}

/// io.LimitReader: at most `limit` bytes of the body.
async fn read_limited(mut resp: reqwest::Response, limit: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while let Some(c) = resp.chunk().await.map_err(|e| e.to_string())? {
        out.extend_from_slice(&c);
        if out.len() >= limit {
            out.truncate(limit);
            break;
        }
    }
    Ok(out)
}

fn fallback_ollama_host() -> String {
    let h = std::env::var("OLLAMA_HOST").unwrap_or_default().trim().to_string();
    if h.is_empty() || h == "0.0.0.0" { DEFAULT_OLLAMA_HOST.into() } else { h }
}

/// normalizeOllamaBaseURL.
pub fn normalize_ollama_base_url(raw: &str) -> Result<String, String> {
    let fallback = fallback_ollama_host();
    let mut raw = raw.trim().to_string();
    if raw.is_empty() {
        raw = fallback.clone();
    }
    if !raw.contains("://") {
        raw = format!("http://{raw}");
    }
    let invalid = || format!("llm: invalid Ollama host {raw:?}");
    let mut u = url::Url::parse(&raw).map_err(|_| invalid())?;
    if u.host_str().unwrap_or("").is_empty() {
        return Err(invalid());
    }
    if u.scheme() != "http" && u.scheme() != "https" {
        return Err(format!("llm: unsupported Ollama URL scheme {:?}", u.scheme()));
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err("llm: Ollama URL must not contain user information".into());
    }
    // shortcut: url drops an explicit default port (":80"), so it becomes 11434 here; Go keeps it.
    if u.host_str() == Some("0.0.0.0") {
        let port = u.port().unwrap_or(11434);
        u.set_host(Some(&fallback)).map_err(|_| invalid())?;
        let _ = u.set_port(Some(port));
    } else if u.port().is_none() {
        let _ = u.set_port(Some(11434));
    }
    Ok(u.as_str().trim_end_matches('/').to_string())
}

/// normalizePrimaryLLMBaseURL: HTTPS, or HTTP on loopback only.
pub fn normalize_primary_base_url(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(String::new());
    }
    let u = url::Url::parse(raw).map_err(|_| "llm: invalid primary base URL".to_string())?;
    let Some(host) = u.host() else { return Err("llm: invalid primary base URL".into()) };
    if !u.username().is_empty() || u.password().is_some() || u.query().is_some_and(|q| !q.is_empty()) || u.fragment().is_some_and(|f| !f.is_empty()) {
        return Err("llm: primary URL must not contain credentials, query, or fragment".into());
    }
    let loopback = match host {
        url::Host::Domain(d) => d == "localhost",
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
    };
    if u.scheme() != "https" && !(u.scheme() == "http" && loopback) {
        return Err("llm: primary URL must use HTTPS except on loopback".into());
    }
    Ok(u.as_str().trim_end_matches('/').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_url_rules() {
        assert_eq!(normalize_primary_base_url("").unwrap(), "");
        assert_eq!(normalize_primary_base_url(" https://api.example.com/v1/ ").unwrap(), "https://api.example.com/v1");
        assert_eq!(normalize_primary_base_url("http://127.0.0.1:8080").unwrap(), "http://127.0.0.1:8080");
        assert_eq!(normalize_primary_base_url("http://localhost:8080/v1").unwrap(), "http://localhost:8080/v1");
        for bad in ["http://api.example.com", "https://user:pw@api.example.com", "https://api.example.com/?k=v", "https://api.example.com/#f", "not a url"] {
            assert!(normalize_primary_base_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn ollama_url_rules() {
        assert_eq!(normalize_ollama_base_url("ollama").unwrap(), "http://ollama:11434");
        assert_eq!(normalize_ollama_base_url("http://ollama:9999/").unwrap(), "http://ollama:9999");
        assert!(normalize_ollama_base_url("ftp://ollama").is_err());
        assert!(normalize_ollama_base_url("http://u:p@ollama").is_err());
    }

    #[test]
    fn config_validation() {
        assert!(LlmService::with_config(LlmConfig { primary_base_url: "https://x.example".into(), ..Default::default() }).is_err());
        assert!(LlmService::with_config(LlmConfig { primary_base_url: "https://x.example".into(), primary_model: "m".into(), primary_api_key: "a\nb".into(), ..Default::default() }).is_err());
        assert!(LlmService::with_config(LlmConfig { temperature: 3.0, ..Default::default() }).is_err());
        let s = LlmService::with_config(LlmConfig { base_url: "ollama".into(), ..Default::default() }).unwrap();
        assert_eq!((s.model.as_str(), s.seed, s.num_predict, s.timeout), (DEFAULT_OLLAMA_MODEL, 42, 128, Duration::from_secs(300)));
    }

    #[test]
    fn decoder_rules() {
        assert!(single_json(b"{\"a\":1}\n").is_ok());
        assert_eq!(single_json(b"{} {}").unwrap_err(), TRAILING);
        assert!(single_json(b"").is_err());
        assert!(str_field(&json!({"response": 1}), "response").is_err());
    }
}
