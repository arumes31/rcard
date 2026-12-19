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

//! The catalog CLI's logger. Go's cmd/catalog never configures slog, so it logs through
//! the default handler: `2006/01/02 15:04:05 LEVEL msg k=v` on stderr, Info and above.
//! Same API as crate::log so the shared catalog code compiles against either.
#![allow(dead_code)]
use std::io::Write as _;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

fn text_value(v: &str) -> String {
    if v.is_empty() || v.chars().any(|c| c == ' ' || c == '=' || c == '"' || c.is_control() || !c.is_ascii() && c.is_whitespace()) {
        format!("{v:?}")
    } else {
        v.to_string()
    }
}

pub fn line(level: Level, msg: &str, attrs: &[(&str, &str)], now: chrono::DateTime<chrono::Local>) -> String {
    let name = match level {
        Level::Debug => "DEBUG",
        Level::Info => "INFO",
        Level::Warn => "WARN",
        Level::Error => "ERROR",
    };
    let mut s = format!("{} {name} {msg}", now.format("%Y/%m/%d %H:%M:%S"));
    for (k, v) in attrs {
        s.push_str(&format!(" {k}={}", text_value(v)));
    }
    s
}

pub fn log(level: Level, msg: &str, attrs: &[(&str, &str)]) {
    if level == Level::Debug {
        return;
    }
    let _ = writeln!(std::io::stderr().lock(), "{}", line(level, msg, attrs, chrono::Local::now()));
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

/// Go's time.Duration String for sub-minute values (shared with crate::log).
pub fn go_duration(d: std::time::Duration) -> String {
    let ns = d.as_nanos();
    let fmt = |v: u128, unit: u128, suffix: &str| {
        let (whole, frac) = (v / unit, v % unit);
        if frac == 0 {
            format!("{whole}{suffix}")
        } else {
            let digits = unit.to_string().len() - 1;
            format!("{whole}.{}{suffix}", format!("{frac:0digits$}").trim_end_matches('0'))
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
