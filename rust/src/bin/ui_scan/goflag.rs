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

//! The subset of Go's flag package the operator tools use: -name, --name, -name=value,
//! -name value; booleans take no separate value; parsing stops at the first positional.
use std::collections::HashMap;
use std::time::Duration;

#[derive(Debug)]
pub struct Flags {
    bools: Vec<&'static str>,
    values: HashMap<String, String>,
    pub rest: Vec<String>,
}

impl Flags {
    /// `known` lists every flag; `bools` the boolean ones among them.
    pub fn parse(args: &[String], known: &[&'static str], bools: &[&'static str]) -> Result<Flags, String> {
        let mut f = Flags { bools: bools.to_vec(), values: HashMap::new(), rest: Vec::new() };
        let mut i = 0;
        while i < args.len() {
            let a = &args[i];
            if a == "--" {
                f.rest = args[i + 1..].to_vec();
                break;
            }
            let Some(body) = a.strip_prefix("--").or_else(|| a.strip_prefix('-')).filter(|b| !b.is_empty() && a.len() > 1) else {
                f.rest = args[i..].to_vec();
                break;
            };
            i += 1;
            let (name, inline) = match body.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (body, None),
            };
            if name == "h" || name == "help" {
                return Err("flag: help requested".into());
            }
            if !known.contains(&name) {
                return Err(format!("flag provided but not defined: -{name}"));
            }
            let value = if bools.contains(&name) {
                let v = inline.unwrap_or_else(|| "true".into());
                parse_bool(&v).ok_or_else(|| format!("invalid boolean value {v:?} for -{name}: parse error"))?;
                v
            } else if let Some(v) = inline {
                v
            } else if i < args.len() {
                i += 1;
                args[i - 1].clone()
            } else {
                return Err(format!("flag needs an argument: -{name}"));
            };
            f.values.insert(name.to_string(), value);
        }
        Ok(f)
    }

    pub fn str(&self, name: &str, default: &str) -> String {
        self.values.get(name).cloned().unwrap_or_else(|| default.to_string())
    }

    pub fn bool(&self, name: &str, default: bool) -> bool {
        debug_assert!(self.bools.contains(&name));
        self.values.get(name).and_then(|v| parse_bool(v)).unwrap_or(default)
    }

    pub fn int(&self, name: &str, default: i64) -> Result<i64, String> {
        match self.values.get(name) {
            None => Ok(default),
            Some(v) => v.parse().map_err(|_| format!("invalid value {v:?} for flag -{name}: parse error")),
        }
    }

    pub fn duration(&self, name: &str, default: Duration) -> Result<Duration, String> {
        match self.values.get(name) {
            None => Ok(default),
            Some(v) => parse_duration(v).ok_or_else(|| format!("invalid value {v:?} for flag -{name}: parse error")),
        }
    }
}

fn parse_bool(v: &str) -> Option<bool> {
    match v {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
        _ => None,
    }
}

/// time.ParseDuration for non-negative values ("90s", "1m30s", "500ms", "2h").
pub fn parse_duration(s: &str) -> Option<Duration> {
    if s == "0" {
        return Some(Duration::ZERO);
    }
    let mut rest = s.strip_prefix('+').unwrap_or(s);
    if rest.is_empty() || rest.starts_with('-') {
        return None;
    }
    let mut total = 0f64;
    while !rest.is_empty() {
        let n = rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(rest.len());
        if n == 0 {
            return None;
        }
        let num: f64 = rest[..n].parse().ok()?;
        if !num.is_finite() || num < 0.0 {
            return None;
        }
        rest = &rest[n..];
        let u = rest.find(|c: char| c.is_ascii_digit() || c == '.').unwrap_or(rest.len());
        let unit = match &rest[..u] {
            "ns" => 1e-9,
            "us" | "µs" | "μs" => 1e-6,
            "ms" => 1e-3,
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            _ => return None,
        };
        total += num * unit;
        if !total.is_finite() {
            return None;
        }
        rest = &rest[u..];
    }
    Duration::try_from_secs_f64(total).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("45s"), Some(Duration::from_secs(45)));
        assert_eq!(parse_duration("+5s"), Some(Duration::from_secs(5)));
        assert_eq!(parse_duration("1m30s"), Some(Duration::from_secs(90)));
        assert_eq!(parse_duration("500ms"), Some(Duration::from_millis(500)));
        assert_eq!(parse_duration("10μs"), Some(Duration::from_micros(10)));
        assert_eq!(parse_duration("-1s"), None);
        assert_eq!(parse_duration("1e999s"), None);
        assert_eq!(parse_duration("NaNs"), None);
        assert_eq!(parse_duration("ms"), None);
        assert_eq!(parse_duration("x"), None);
    }

    #[test]
    fn forms() {
        let args: Vec<String> = ["-a", "1", "--b=2", "-c", "-d=false", "pos"].iter().map(|s| s.to_string()).collect();
        let f = Flags::parse(&args, &["a", "b", "c", "d"], &["c", "d"]).unwrap();
        assert_eq!((f.str("a", ""), f.str("b", ""), f.bool("c", false), f.bool("d", true)), ("1".into(), "2".into(), true, false));
        assert_eq!(f.rest, vec!["pos".to_string()]);
        assert!(Flags::parse(&["-z".into()], &["a"], &[]).unwrap_err().contains("not defined"));
    }
}
