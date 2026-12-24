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

//! Log lines in Go's slog shape (text: `time=… level=INFO msg="…" k=v`, or JSON), on
//! stdout, so the deploy check that greps `level=ERROR` / `status=5xx` keeps working.
use std::{fmt::Write as _, io::Write as _, sync::OnceLock, time::Duration};

static JSON: OnceLock<bool> = OnceLock::new();
static DEBUG: OnceLock<bool> = OnceLock::new();

pub fn init(format: &str, debug: bool) {
    let _ = JSON.set(format.trim().eq_ignore_ascii_case("json"));
    let _ = DEBUG.set(debug);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    fn name(self) -> &'static str {
        match self {
            Level::Debug => "DEBUG",
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        }
    }
}

/// slog's text handler quotes values that are empty or contain space, `=`, `"` or control chars.
fn text_value(v: &str) -> String {
    if v.is_empty() || v.chars().any(|c| c == ' ' || c == '=' || c == '"' || c.is_control() || !c.is_ascii() && c.is_whitespace()) {
        format!("{v:?}")
    } else {
        v.to_string()
    }
}

/// Go's time.Duration String (e.g. 327.978µs, 1.892s, 44.454678ms).
pub fn go_duration(d: Duration) -> String {
    let ns = d.as_nanos();
    let fmt = |v: u128, unit: u128, suffix: &str| {
        let whole = v / unit;
        let frac = v % unit;
        if frac == 0 {
            format!("{whole}{suffix}")
        } else {
            let digits = unit.to_string().len() - 1;
            let s = format!("{frac:0digits$}");
            format!("{whole}.{}{suffix}", s.trim_end_matches('0'))
        }
    };
    match ns {
        0 => "0s".into(),
        n if n < 1_000 => format!("{n}ns"),
        n if n < 1_000_000 => fmt(n, 1_000, "µs"),
        n if n < 1_000_000_000 => fmt(n, 1_000_000, "ms"),
        n => fmt(n, 1_000_000_000, "s"),
    }
}

pub fn line(level: Level, msg: &str, attrs: &[(&str, &str)], now: chrono::DateTime<chrono::Utc>) -> String {
    let time = now.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
    if *JSON.get().unwrap_or(&false) {
        let mut m = serde_json::Map::new();
        m.insert("time".into(), time.into());
        m.insert("level".into(), level.name().into());
        m.insert("msg".into(), msg.into());
        for (k, v) in attrs {
            m.insert((*k).into(), (*v).into());
        }
        serde_json::Value::Object(m).to_string()
    } else {
        let mut s = format!("time={time} level={} msg={}", level.name(), text_value(msg));
        for (k, v) in attrs {
            let _ = write!(s, " {k}={}", text_value(v));
        }
        s
    }
}

pub fn log(level: Level, msg: &str, attrs: &[(&str, &str)]) {
    if level == Level::Debug && !*DEBUG.get().unwrap_or(&false) {
        return;
    }
    let l = line(level, msg, attrs, chrono::Utc::now());
    let _ = writeln!(std::io::stdout().lock(), "{l}");
}

pub fn error(msg: &str, attrs: &[(&str, &str)]) {
    log(Level::Error, msg, attrs)
}

pub fn warn(msg: &str, attrs: &[(&str, &str)]) {
    log(Level::Warn, msg, attrs)
}

pub fn info(msg: &str, attrs: &[(&str, &str)]) {
    log(Level::Info, msg, attrs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_match_go() {
        for (ns, want) in [(0, "0s"), (999, "999ns"), (327_978, "327.978µs"), (44_454_678, "44.454678ms"), (1_892_000_000, "1.892s"), (2_000_000_000, "2s"), (1_500, "1.5µs")] {
            assert_eq!(go_duration(Duration::from_nanos(ns)), want);
        }
    }

    #[test]
    fn text_lines_match_slog() {
        let t = chrono::DateTime::parse_from_rfc3339("2026-12-18T19:53:53.252Z").unwrap().with_timezone(&chrono::Utc);
        assert_eq!(
            line(Level::Info, "HTTP Request", &[("method", "GET"), ("path", "/health/ready"), ("status", "204"), ("ip", "127.0.0.1:60774")], t),
            "time=2026-12-18T19:53:53.252Z level=INFO msg=\"HTTP Request\" method=GET path=/health/ready status=204 ip=127.0.0.1:60774"
        );
        assert_eq!(line(Level::Warn, "x", &[("slug", ""), ("e", "a=b")], t), "time=2026-12-18T19:53:53.252Z level=WARN msg=x slug=\"\" e=\"a=b\"");
    }
}
