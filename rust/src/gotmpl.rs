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

//! A Go html/template interpreter for the app's templates/ folder, so the Rust and Go
//! builds render the same files byte for byte. Supports the subset the templates use:
//! actions with trim markers and comments, pipelines, variables, if/else if/else, range
//! (with $i, $v), with, define/template/block, and the functions and, or, not, len,
//! index, print, printf, eq, ne, lt, le, gt, ge, html, urlquery, div, mul. Escaping
//! follows html/template for text, quoted attributes, URL attributes and style.
use rust_decimal::Decimal;
use std::{collections::BTreeMap, collections::HashMap, fmt::Write as _};

// ---------- values ----------

#[derive(Debug, Clone, PartialEq)]
pub enum V {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    /// shopspring/decimal.Decimal (struct: always truthy, String() trims zeros).
    Dec(Decimal),
    /// template.HTML: trusted, not escaped in text. No handler builds one today; kept
    /// so the interpreter keeps html/template semantics for it.
    #[allow(dead_code)]
    Html(String),
    List(Vec<V>),
    Map(BTreeMap<String, V>),
}

impl V {
    pub fn map() -> V {
        V::Map(BTreeMap::new())
    }
    pub fn set(mut self, k: &str, v: impl Into<V>) -> V {
        if let V::Map(m) = &mut self {
            m.insert(k.to_string(), v.into());
        }
        self
    }
    pub fn truthy(&self) -> bool {
        match self {
            V::Null => false,
            V::Bool(b) => *b,
            V::Int(i) => *i != 0,
            V::Float(f) => *f != 0.0,
            V::Str(s) | V::Html(s) => !s.is_empty(),
            V::Dec(_) => true,
            V::List(l) => !l.is_empty(),
            V::Map(m) => !m.is_empty(),
        }
    }
    fn field(&self, name: &str) -> V {
        match self {
            V::Map(m) => m.get(name).cloned().unwrap_or(V::Null),
            _ => V::Null,
        }
    }
}

macro_rules! from_v {
    ($t:ty, $p:ident, $e:expr) => {
        impl From<$t> for V {
            fn from($p: $t) -> V {
                $e
            }
        }
    };
}
from_v!(bool, v, V::Bool(v));
from_v!(i64, v, V::Int(v));
from_v!(i32, v, V::Int(v as i64));
from_v!(usize, v, V::Int(v as i64));
from_v!(f64, v, V::Float(v));
from_v!(String, v, V::Str(v));
from_v!(&str, v, V::Str(v.to_string()));
from_v!(Decimal, v, V::Dec(v));
from_v!(Vec<V>, v, V::List(v));
impl<T: Into<V>> From<Option<T>> for V {
    fn from(v: Option<T>) -> V {
        v.map(Into::into).unwrap_or(V::Null)
    }
}

/// Go's fmt %v formatting of a float64 (shortest repr, exponent outside [1e-4, 1e21)).
pub fn go_float(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "+Inf".into() } else { "-Inf".into() };
    }
    // strconv 'g' with shortest digits decides the exponent form with precision 6.
    let s = format!("{f:e}");
    let (m, e) = s.split_once('e').unwrap();
    let e: i32 = e.parse().unwrap();
    if f != 0.0 && !(-4..6).contains(&e) {
        return format!("{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs());
    }
    format!("{f}")
}

/// shopspring decimal String(): no trailing zeros, no exponent.
pub fn dec_string(d: &Decimal) -> String {
    let n = d.normalize();
    if n.is_zero() { "0".into() } else { n.to_string() }
}

/// shopspring StringFixed(places): rounds half away from zero, pads with zeros.
pub fn dec_fixed(d: &Decimal, places: u32) -> String {
    let r = d.round_dp_with_strategy(places, rust_decimal::RoundingStrategy::MidpointAwayFromZero);
    let s = r.to_string();
    if places == 0 {
        return s.split('.').next().unwrap().to_string();
    }
    let have = s.split_once('.').map(|(_, f)| f.len() as u32).unwrap_or(0);
    if have >= places {
        s
    } else if have == 0 {
        format!("{s}.{}", "0".repeat(places as usize))
    } else {
        format!("{s}{}", "0".repeat((places - have) as usize))
    }
}

/// fmt.Sprint of one value.
pub fn sprint(v: &V) -> String {
    match v {
        V::Null => String::new(),
        V::Bool(b) => b.to_string(),
        V::Int(i) => i.to_string(),
        V::Float(f) => go_float(*f),
        V::Str(s) | V::Html(s) => s.clone(),
        V::Dec(d) => dec_string(d),
        V::List(l) => format!("[{}]", l.iter().map(sprint).collect::<Vec<_>>().join(" ")),
        V::Map(m) => format!("map[{}]", m.iter().map(|(k, v)| format!("{k}:{}", sprint(v))).collect::<Vec<_>>().join(" ")),
    }
}

/// fmt.Sprint of several operands: a space only between two non-string operands.
fn sprint_args(args: &[V]) -> String {
    let is_str = |v: &V| matches!(v, V::Str(_) | V::Html(_));
    let mut out = String::new();
    for (i, a) in args.iter().enumerate() {
        if i > 0 && !is_str(a) && !is_str(&args[i - 1]) {
            out.push(' ');
        }
        out.push_str(&sprint(a));
    }
    out
}

/// The subset of fmt.Sprintf the templates use: %s %v %d %f %.Nf %q %t %%.
fn sprintf(fmt: &str, args: &[V]) -> String {
    let mut out = String::new();
    let mut it = args.iter();
    let mut chars = fmt.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let mut prec: Option<usize> = None;
        if chars.peek() == Some(&'.') {
            chars.next();
            let mut n = String::new();
            while let Some(d) = chars.peek().copied().filter(char::is_ascii_digit) {
                n.push(d);
                chars.next();
            }
            prec = Some(n.parse().unwrap_or(0));
        }
        let verb = chars.next().unwrap_or('%');
        if verb == '%' {
            out.push('%');
            continue;
        }
        let Some(a) = it.next() else {
            let _ = write!(out, "%!{verb}(MISSING)");
            continue;
        };
        match verb {
            'f' | 'F' => {
                let p = prec.unwrap_or(6);
                match a {
                    V::Int(i) => {
                        let _ = write!(out, "%!f(int={i})");
                    }
                    V::Float(f) => {
                        let _ = write!(out, "{f:.p$}");
                    }
                    _ => {
                        let _ = write!(out, "%!f({})", sprint(a));
                    }
                }
            }
            'd' => match a {
                V::Int(i) => {
                    let _ = write!(out, "{i}");
                }
                _ => {
                    let _ = write!(out, "%!d({})", sprint(a));
                }
            },
            'q' => {
                let _ = write!(out, "{:?}", sprint(a));
            }
            _ => out.push_str(&sprint(a)),
        }
    }
    out
}

// ---------- escaping ----------

pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\0' => out.push('\u{FFFD}'),
            '"' => out.push_str("&#34;"),
            '&' => out.push_str("&amp;"),
            '\'' => out.push_str("&#39;"),
            '+' => out.push_str("&#43;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
    out
}

fn is_safe_url(s: &str) -> bool {
    match s.split_once(':') {
        Some((proto, _)) if !proto.contains(['/', '?', '#']) => ["http", "https", "mailto"].iter().any(|p| proto.eq_ignore_ascii_case(p)),
        _ => true,
    }
}

fn process_url(s: &str, norm: bool) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len() + 16);
    for (i, &c) in b.iter().enumerate() {
        let keep = match c {
            b'!' | b'#' | b'$' | b'&' | b'*' | b'+' | b',' | b'/' | b':' | b';' | b'=' | b'?' | b'@' | b'[' | b']' => norm,
            b'-' | b'.' | b'_' | b'~' => true,
            b'%' => norm && i + 2 < b.len() && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit(),
            c => c.is_ascii_alphanumeric(),
        };
        if keep {
            out.push(c as char);
        } else {
            let _ = write!(out, "%{c:02x}");
        }
    }
    out
}

/// html/template htmlNospaceEscaper for unquoted HTML attributes.
fn html_nospace_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\0' => out.push('\u{FFFD}'),
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\x0c' => out.push_str("&#12;"),
            '\r' => out.push_str("&#13;"),
            ' ' => out.push_str("&#32;"),
            '"' => out.push_str("&#34;"),
            '&' => out.push_str("&amp;"),
            '\'' => out.push_str("&#39;"),
            '+' => out.push_str("&#43;"),
            '<' => out.push_str("&lt;"),
            '=' => out.push_str("&#61;"),
            '>' => out.push_str("&gt;"),
            '`' => out.push_str("&#96;"),
            c => out.push(c),
        }
    }
    out
}

fn css_value_filter(s: &str) -> String {
    let b = s.as_bytes();
    let mut id = Vec::new();
    for (i, &c) in b.iter().enumerate() {
        match c {
            0 | b'"' | b'\'' | b'(' | b')' | b'/' | b';' | b'@' | b'[' | b'\\' | b']' | b'`' | b'{' | b'}' | b'<' | b'>' => return "ZgotmplZ".into(),
            b'-' if i != 0 && b[i - 1] == b'-' => return "ZgotmplZ".into(),
            c if c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c >= 0x80 => id.push(c.to_ascii_lowercase()),
            _ => {}
        }
    }
    let id = String::from_utf8_lossy(&id);
    if id.contains("expression") || id.contains("mozbinding") { "ZgotmplZ".into() } else { s.to_string() }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum UrlPart {
    None,
    PreQuery,
    Query,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Ctx {
    Text,
    Attr,
    AttrUnquoted,
    Url(UrlPart),
    Css,
    /// Bare JS value inside <script>.
    Js,
    /// Inside a JS string literal.
    JsStr,
    /// JS value inside an event-handler attribute (HTML-escaped afterwards).
    AttrJs,
    /// Inside a JS string literal (quote byte, escape pending) in an event-handler attribute.
    AttrJsStr(u8, bool),
    /// Inside a comment: Go drops the output.
    Drop,
}

/// Sub-state of raw text: JS strings and comments, CSS comments.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Sub {
    Code,
    Str(u8),
    Line,
    Block,
}

/// html/template jsStrEscaper.
fn js_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\0' => out.push_str("\\u0000"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\x0b' => out.push_str("\\u000b"),
            '\x0c' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            '"' => out.push_str("\\u0022"),
            '&' => out.push_str("\\u0026"),
            '\'' => out.push_str("\\u0027"),
            '+' => out.push_str("\\u002b"),
            '/' => out.push_str("\\/"),
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '\\' => out.push_str("\\\\"),
            '`' => out.push_str("\\u0060"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    out
}

/// html/template jsValEscaper: JSON, padded with spaces when it would merge with identifiers.
fn js_val(v: &V) -> String {
    let j = match v {
        V::Null => "null".to_string(),
        V::Bool(b) => b.to_string(),
        V::Int(i) => i.to_string(),
        V::Float(f) => serde_json::to_string(f).unwrap_or_else(|_| "null".into()),
        V::Dec(d) => format!("\"{}\"", dec_string(d)),
        _ => serde_json::to_string(&sprint(v))
            .unwrap_or_default()
            .replace('<', "\\u003c")
            .replace('>', "\\u003e")
            .replace('&', "\\u0026")
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029"),
    };
    let ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let (first, last) = (j.chars().next().unwrap_or(' '), j.chars().last().unwrap_or(' '));
    if ident(first) || ident(last) { format!(" {j} ") } else { j }
}

fn escape(ctx: Ctx, v: &V) -> String {
    let s = sprint(v);
    match ctx {
        Ctx::Text => match v {
            V::Html(h) => h.clone(),
            _ => html_escape(&s),
        },
        Ctx::Attr => html_escape(&s),
        Ctx::AttrUnquoted => html_nospace_escape(&s),
        Ctx::Url(UrlPart::None) => {
            let f = if is_safe_url(&s) { s } else { "#ZgotmplZ".into() };
            html_escape(&process_url(&f, true))
        }
        Ctx::Url(UrlPart::PreQuery) => html_escape(&process_url(&s, true)),
        Ctx::Url(UrlPart::Query) => html_escape(&process_url(&s, false)),
        Ctx::Css => html_escape(&css_value_filter(&s)),
        Ctx::Js => js_val(v),
        Ctx::AttrJs => html_escape(&js_val(v)),
        Ctx::AttrJsStr(..) => html_escape(&js_str(&s)),
        Ctx::JsStr => js_str(&s),
        Ctx::Drop => String::new(),
    }
}

/// html/template attrType: which escaper an attribute value gets.
fn attr_ctx(name: &str) -> Ctx {
    let lower = name.to_ascii_lowercase();
    let name = match lower.strip_prefix("data-") {
        Some(rest) => rest.to_string(),
        None => match lower.split_once(':') {
            Some(("xmlns", _)) => "href".into(),
            Some((_, short)) => short.to_string(),
            None => lower.clone(),
        },
    };
    match name.as_str() {
        "action" | "archive" | "background" | "cite" | "classid" | "codebase" | "data" | "formaction" | "href" | "icon" | "longdesc" | "manifest" | "poster" | "profile" | "src" | "usemap" | "xmlns" => Ctx::Url(UrlPart::None),
        "style" => Ctx::Css,
        n if n.starts_with("on") => Ctx::AttrJs,
        n if n.contains("src") || n.contains("uri") || n.contains("url") => Ctx::Url(UrlPart::None),
        _ => Ctx::Attr,
    }
}

/// HTML tokenizer state carried across text and actions to find each action's context.
#[derive(Debug, Clone, PartialEq)]
enum Html {
    Text,
    /// Raw text element body (script/style/textarea/title) and its closing tag name.
    Raw(&'static str, Ctx, Sub),
    Comment,
    TagName(String),
    InTag(String),
    AttrName(String, String),
    AfterAttrName(String, String),
    BeforeValue(String, String),
    Value { tag: String, quote: Option<u8>, ctx: Ctx },
}

impl Html {
    fn ctx(&self) -> Ctx {
        match self {
            Html::Value { quote: None, ctx: Ctx::Attr, .. } => Ctx::AttrUnquoted,
            Html::Value { ctx, .. } => *ctx,
            Html::Raw(_, _, Sub::Line | Sub::Block) | Html::Comment => Ctx::Drop,
            Html::Raw(_, Ctx::Js, Sub::Str(_)) => Ctx::JsStr,
            Html::Raw(_, c, _) => *c,
            Html::BeforeValue(_, a) => match attr_ctx(a) {
                Ctx::Attr => Ctx::AttrUnquoted,
                other => other,
            },
            _ => Ctx::Text,
        }
    }

    /// The state after an action wrote output here.
    fn after_action(self) -> Html {
        match self {
            Html::Value { tag, quote, ctx: Ctx::Url(UrlPart::None) } => Html::Value { tag, quote, ctx: Ctx::Url(UrlPart::PreQuery) },
            s => s,
        }
    }

    /// Advances over static text and returns the text Go's escaper writes for it:
    /// HTML, JS and CSS comments are dropped and a '<' that starts no tag becomes "&lt;".
    fn feed(self, text: &str) -> (Html, String) {
        let mut s = self;
        let b = text.as_bytes();
        let mut out: Vec<u8> = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            let mut emit = true;
            s = match s {
                Html::Text => {
                    if b[i..].starts_with(b"<!--") {
                        i += 4;
                        s = Html::Comment;
                        continue;
                    } else if c == b'<' && i + 1 < b.len() && (b[i + 1].is_ascii_alphabetic() || b[i + 1] == b'/' || b[i + 1] == b'!') {
                        Html::TagName(String::new())
                    } else {
                        if c == b'<' {
                            out.extend_from_slice(b"&lt;");
                            emit = false;
                        }
                        Html::Text
                    }
                }
                Html::Comment => {
                    if b[i..].starts_with(b"-->") {
                        i += 3;
                        s = Html::Text;
                        continue;
                    }
                    emit = false;
                    Html::Comment
                }
                Html::Raw(close, ctx, sub) => {
                    let r = &b[i..];
                    let code_like = ctx == Ctx::Js || ctx == Ctx::Css;
                    match sub {
                        Sub::Code if r.len() >= close.len() + 2 && r[0] == b'<' && r[1] == b'/' && r[2..2 + close.len()].eq_ignore_ascii_case(close.as_bytes()) => Html::TagName(String::new()),
                        Sub::Code if code_like && r.starts_with(b"/*") => {
                            out.push(b' ');
                            i += 2;
                            s = Html::Raw(close, ctx, Sub::Block);
                            continue;
                        }
                        Sub::Code if ctx == Ctx::Js && r.starts_with(b"//") => {
                            i += 2;
                            s = Html::Raw(close, ctx, Sub::Line);
                            continue;
                        }
                        Sub::Code if ctx == Ctx::Js && (c == b'\'' || c == b'"' || c == b'`') => Html::Raw(close, ctx, Sub::Str(c)),
                        Sub::Str(q) if c == b'\\' && i + 1 < b.len() => {
                            out.push(c);
                            out.push(b[i + 1]);
                            i += 2;
                            s = Html::Raw(close, ctx, Sub::Str(q));
                            continue;
                        }
                        Sub::Str(q) if c == q => Html::Raw(close, ctx, Sub::Code),
                        Sub::Line if c == b'\n' => Html::Raw(close, ctx, Sub::Code),
                        Sub::Line => {
                            emit = false;
                            Html::Raw(close, ctx, Sub::Line)
                        }
                        Sub::Block if r.starts_with(b"*/") => {
                            i += 2;
                            s = Html::Raw(close, ctx, Sub::Code);
                            continue;
                        }
                        Sub::Block => {
                            emit = false;
                            Html::Raw(close, ctx, Sub::Block)
                        }
                        sub => Html::Raw(close, ctx, sub),
                    }
                }
                Html::TagName(mut n) => {
                    if c.is_ascii_whitespace() {
                        Html::InTag(n.to_ascii_lowercase())
                    } else if c == b'>' {
                        end_tag(&n)
                    } else {
                        n.push(c as char);
                        Html::TagName(n)
                    }
                }
                Html::InTag(tag) => {
                    if c == b'>' {
                        end_tag(&tag)
                    } else if c.is_ascii_whitespace() || c == b'/' {
                        Html::InTag(tag)
                    } else {
                        Html::AttrName(tag, (c as char).to_string())
                    }
                }
                Html::AttrName(tag, mut a) => {
                    if c == b'=' {
                        Html::BeforeValue(tag, a)
                    } else if c.is_ascii_whitespace() {
                        Html::AfterAttrName(tag, a)
                    } else if c == b'>' {
                        end_tag(&tag)
                    } else {
                        a.push(c as char);
                        Html::AttrName(tag, a)
                    }
                }
                Html::AfterAttrName(tag, a) => {
                    if c == b'=' {
                        Html::BeforeValue(tag, a)
                    } else if c.is_ascii_whitespace() {
                        Html::AfterAttrName(tag, a)
                    } else if c == b'>' {
                        end_tag(&tag)
                    } else {
                        Html::AttrName(tag, (c as char).to_string())
                    }
                }
                Html::BeforeValue(tag, a) => {
                    if c.is_ascii_whitespace() {
                        Html::BeforeValue(tag, a)
                    } else if c == b'"' || c == b'\'' {
                        Html::Value { tag, quote: Some(c), ctx: attr_ctx(&a) }
                    } else {
                        continue_value(Html::Value { tag, quote: None, ctx: attr_ctx(&a) }, c)
                    }
                }
                v @ Html::Value { .. } => continue_value(v, c),
            };
            if emit {
                out.push(c);
            }
            i += 1;
        }
        (s, String::from_utf8(out).unwrap_or_default())
    }
}

fn continue_value(v: Html, c: u8) -> Html {
    let Html::Value { tag, quote, ctx } = v else { return v };
    match quote {
        Some(q) if c == q => return Html::InTag(tag),
        None if c.is_ascii_whitespace() => return Html::InTag(tag),
        None if c == b'>' => return end_tag(&tag),
        _ => {}
    }
    let ctx = match ctx {
        Ctx::Url(_) if c == b'?' || c == b'#' => Ctx::Url(UrlPart::Query),
        Ctx::Url(UrlPart::None) if !c.is_ascii_whitespace() => Ctx::Url(UrlPart::PreQuery),
        // Go tracks JS strings inside on* handlers and switches to jsStrEscaper there.
        Ctx::AttrJs if c == b'\'' || c == b'"' || c == b'`' => Ctx::AttrJsStr(c, false),
        Ctx::AttrJsStr(q, false) if c == b'\\' => Ctx::AttrJsStr(q, true),
        Ctx::AttrJsStr(q, true) => Ctx::AttrJsStr(q, false),
        Ctx::AttrJsStr(q, false) if c == q => Ctx::AttrJs,
        other => other,
    };
    Html::Value { tag, quote, ctx }
}

fn end_tag(tag: &str) -> Html {
    match tag.to_ascii_lowercase().as_str() {
        "script" => Html::Raw("script", Ctx::Js, Sub::Code),
        "style" => Html::Raw("style", Ctx::Css, Sub::Code),
        "textarea" => Html::Raw("textarea", Ctx::Text, Sub::Code),
        "title" => Html::Raw("title", Ctx::Text, Sub::Code),
        _ => Html::Text,
    }
}

// ---------- parsing ----------

#[derive(Debug, Clone)]
enum Arg {
    Field(Vec<String>),
    Var(String, Vec<String>),
    Ident(String),
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Nil,
    Pipe(Box<Pipeline>),
}

#[derive(Debug, Clone)]
struct Cmd(Vec<Arg>);

#[derive(Debug, Clone)]
struct Pipeline {
    /// Variables and whether they are declared (`:=`) rather than assigned (`=`).
    decl: Option<(Vec<String>, bool)>,
    cmds: Vec<Cmd>,
}

#[derive(Debug, Clone)]
enum Node {
    Text(String),
    Action(Pipeline, Ctx),
    If(Vec<(Pipeline, Vec<Node>)>, Vec<Node>),
    Range(Pipeline, Vec<Node>, Vec<Node>),
    With(Pipeline, Vec<Node>, Vec<Node>),
    Template(String, Option<Pipeline>),
}

#[derive(Debug)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

enum Tok {
    Text(String),
    Action(String),
}

fn is_trim_marker(s: &str) -> bool {
    s.len() >= 2 && s.as_bytes()[0] == b'-' && s.as_bytes()[1].is_ascii_whitespace()
}

fn lex(src: &str) -> Result<Vec<Tok>, Error> {
    let mut out = Vec::new();
    let mut rest = src;
    let mut trim_next = false;
    while let Some(start) = rest.find("{{") {
        let mut text = &rest[..start];
        if trim_next {
            text = text.trim_start();
        }
        let after = &rest[start + 2..];
        let trim_left = is_trim_marker(after);
        if trim_left {
            text = text.trim_end();
        }
        if !text.is_empty() {
            out.push(Tok::Text(text.to_string()));
        }
        let end = find_action_end(after).ok_or_else(|| Error("unclosed action".into()))?;
        let mut body = &after[if trim_left { 1 } else { 0 }..end];
        trim_next = body.len() >= 2 && body.ends_with('-') && body.as_bytes()[body.len() - 2].is_ascii_whitespace();
        if trim_next {
            body = &body[..body.len() - 1];
        }
        let body = body.trim();
        if !(body.starts_with("/*") && body.ends_with("*/")) {
            out.push(Tok::Action(body.to_string()));
        }
        rest = &after[end + 2..];
    }
    let text = if trim_next { rest.trim_start() } else { rest };
    if !text.is_empty() {
        out.push(Tok::Text(text.to_string()));
    }
    Ok(out)
}

/// End of an action body, skipping "}}" inside string literals.
fn find_action_end(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i + 1 < b.len() {
        match quote {
            Some(q) => {
                if b[i] == b'\\' && q == b'"' {
                    i += 1;
                } else if b[i] == q {
                    quote = None;
                }
            }
            None => {
                if b[i] == b'"' || b[i] == b'`' {
                    quote = Some(b[i]);
                } else if b[i] == b'}' && b[i + 1] == b'}' {
                    return Some(i);
                }
            }
        }
        i += 1;
    }
    None
}

fn tokenize_action(s: &str) -> Result<Vec<String>, Error> {
    let mut toks = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'"' {
            let mut j = i + 1;
            while j < b.len() && b[j] != b'"' {
                if b[j] == b'\\' {
                    j += 1;
                }
                j += 1;
            }
            let j = j.min(b.len() - 1);
            toks.push(s[i..=j].to_string());
            i = j + 1;
        } else if c == b'`' {
            let j = s[i + 1..].find('`').map(|p| p + i + 1).ok_or_else(|| Error("unclosed raw string".into()))?;
            toks.push(s[i..=j].to_string());
            i = j + 1;
        } else if matches!(c, b'(' | b')' | b'|' | b',') {
            toks.push((c as char).to_string());
            i += 1;
        } else if s[i..].starts_with(":=") {
            toks.push(":=".into());
            i += 2;
        } else if c == b'=' {
            toks.push("=".into());
            i += 1;
        } else {
            let mut j = i;
            while j < b.len() && !b[j].is_ascii_whitespace() && !matches!(b[j], b'(' | b')' | b'|' | b',' | b'=') && !(b[j] == b':' && b.get(j + 1) == Some(&b'=')) {
                j += 1;
            }
            toks.push(s[i..j].to_string());
            i = j;
        }
    }
    Ok(toks)
}

fn parse_pipeline(toks: &[String]) -> Result<Pipeline, Error> {
    let mut decl = None;
    let mut toks = toks;
    if let Some(pos) = toks.iter().position(|t| t == ":=" || t == "=") {
        let vars: Vec<String> = toks[..pos].iter().filter(|t| *t != ",").cloned().collect();
        if !vars.is_empty() && vars.iter().all(|v| v.starts_with('$')) {
            decl = Some((vars, toks[pos] == ":="));
            toks = &toks[pos + 1..];
        }
    }
    let mut cmds = Vec::new();
    let mut cur = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let t = &toks[i];
        if t == "|" {
            cmds.push(Cmd(std::mem::take(&mut cur)));
        } else if t == "(" {
            let mut depth = 1;
            let mut j = i + 1;
            while j < toks.len() && depth > 0 {
                if toks[j] == "(" {
                    depth += 1;
                } else if toks[j] == ")" {
                    depth -= 1;
                }
                j += 1;
            }
            if depth != 0 {
                return Err(Error("unclosed left paren".into()));
            }
            cur.push(Arg::Pipe(Box::new(parse_pipeline(&toks[i + 1..j - 1])?)));
            i = j;
            continue;
        } else {
            cur.push(parse_arg(t)?);
        }
        i += 1;
    }
    if !cur.is_empty() {
        cmds.push(Cmd(cur));
    }
    Ok(Pipeline { decl, cmds })
}

fn parse_arg(t: &str) -> Result<Arg, Error> {
    Ok(if t == "." {
        Arg::Field(vec![])
    } else if let Some(rest) = t.strip_prefix('.') {
        Arg::Field(rest.split('.').map(str::to_string).collect())
    } else if let Some(rest) = t.strip_prefix('$') {
        let mut parts = rest.split('.');
        let name = format!("${}", parts.next().unwrap_or(""));
        Arg::Var(name, parts.map(str::to_string).collect())
    } else if t.starts_with('"') {
        Arg::Str(unquote(t)?)
    } else if t.starts_with('`') {
        Arg::Str(t[1..t.len() - 1].to_string())
    } else if t == "true" || t == "false" {
        Arg::Bool(t == "true")
    } else if t == "nil" {
        Arg::Nil
    } else if let Ok(i) = t.parse::<i64>() {
        Arg::Int(i)
    } else if let Ok(f) = t.parse::<f64>() {
        Arg::Float(f)
    } else {
        Arg::Ident(t.to_string())
    })
}

fn unquote(t: &str) -> Result<String, Error> {
    serde_json::from_str::<String>(t).map_err(|e| Error(format!("bad string {t}: {e}")))
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    state: Html,
    defines: HashMap<String, Vec<Node>>,
}

enum Stop {
    End,
    Else(Option<String>),
    Eof,
}

impl Parser {
    fn take_state(&mut self) -> Html {
        std::mem::replace(&mut self.state, Html::Text)
    }

    fn nodes(&mut self) -> Result<(Vec<Node>, Stop), Error> {
        let mut out = Vec::new();
        while self.pos < self.toks.len() {
            let i = self.pos;
            self.pos += 1;
            let action = match &self.toks[i] {
                Tok::Text(t) => {
                    let t = t.clone();
                    let (state, t) = self.take_state().feed(&t);
                    self.state = state;
                    if !t.is_empty() {
                        out.push(Node::Text(t));
                    }
                    continue;
                }
                Tok::Action(a) => a.clone(),
            };
            let (kw, rest) = action.split_once(char::is_whitespace).map(|(k, r)| (k, r.trim())).unwrap_or((action.as_str(), ""));
            match kw {
                "end" => return Ok((out, Stop::End)),
                "else" => return Ok((out, Stop::Else((!rest.is_empty()).then(|| rest.to_string())))),
                "if" => out.push(self.parse_if(rest)?),
                "range" | "with" => {
                    let p = parse_pipeline(&tokenize_action(rest)?)?;
                    let saved = self.state.clone();
                    let (body, stop) = self.nodes()?;
                    self.state = saved.clone();
                    let els = if let Stop::Else(_) = stop { self.nodes()?.0 } else { vec![] };
                    self.state = saved;
                    out.push(if kw == "range" { Node::Range(p, body, els) } else { Node::With(p, body, els) });
                }
                "define" | "block" => {
                    let toks = tokenize_action(rest)?;
                    let name = unquote(toks.first().ok_or_else(|| Error("define without name".into()))?)?;
                    let saved = self.take_state();
                    let (body, _) = self.nodes()?;
                    self.state = saved;
                    self.defines.insert(name.clone(), body);
                    if kw == "block" {
                        let p = if toks.len() > 1 { Some(parse_pipeline(&toks[1..])?) } else { None };
                        out.push(Node::Template(name, p));
                    }
                }
                "template" => {
                    let toks = tokenize_action(rest)?;
                    let name = unquote(toks.first().ok_or_else(|| Error("template without name".into()))?)?;
                    let p = if toks.len() > 1 { Some(parse_pipeline(&toks[1..])?) } else { None };
                    out.push(Node::Template(name, p));
                }
                _ => {
                    let p = parse_pipeline(&tokenize_action(&action)?)?;
                    let ctx = self.state.ctx();
                    if p.decl.is_none() {
                        self.state = self.take_state().after_action();
                    }
                    out.push(Node::Action(p, ctx));
                }
            }
        }
        Ok((out, Stop::Eof))
    }

    fn parse_if(&mut self, cond: &str) -> Result<Node, Error> {
        let mut branches = Vec::new();
        let mut cond = cond.to_string();
        let saved = self.state.clone();
        loop {
            let p = parse_pipeline(&tokenize_action(&cond)?)?;
            self.state = saved.clone();
            let (body, stop) = self.nodes()?;
            branches.push((p, body));
            match stop {
                Stop::Else(Some(rest)) if rest.starts_with("if ") => cond = rest[3..].to_string(),
                Stop::Else(_) => {
                    self.state = saved.clone();
                    let (els, _) = self.nodes()?;
                    self.state = saved;
                    return Ok(Node::If(branches, els));
                }
                _ => {
                    self.state = saved;
                    return Ok(Node::If(branches, vec![]));
                }
            }
        }
    }
}

// ---------- execution ----------

pub struct Templates {
    defs: HashMap<String, Vec<Node>>,
}

struct Scope {
    vars: Vec<(String, V)>,
}

impl Templates {
    pub fn parse_files(files: &[(String, String)]) -> Result<Templates, Error> {
        let mut defs = HashMap::new();
        for (name, src) in files {
            let toks = lex(src).map_err(|e| Error(format!("{name}: {e}")))?;
            let mut p = Parser { toks, pos: 0, state: Html::Text, defines: HashMap::new() };
            let (nodes, _) = p.nodes().map_err(|e| Error(format!("{name}: {e}")))?;
            // A file whose body is only whitespace may be replaced by a define of the same name.
            defs.insert(name.clone(), nodes);
            defs.extend(p.defines);
        }
        Ok(Templates { defs })
    }

    pub fn load_dir(dir: &str) -> Result<Templates, Error> {
        let mut entries: Vec<_> = std::fs::read_dir(dir).map_err(|e| Error(format!("{dir}: {e}")))?.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        let mut files = Vec::new();
        for e in entries {
            let name = e.file_name().to_string_lossy().to_string();
            if name.ends_with(".html") {
                let src = std::fs::read_to_string(e.path()).map_err(|err| Error(format!("{name}: {err}")))?;
                files.push((name, src));
            }
        }
        Templates::parse_files(&files)
    }

    pub fn render(&self, name: &str, data: &V) -> Result<String, Error> {
        let nodes = self.defs.get(name).ok_or_else(|| Error(format!("html/template: {name:?} is undefined")))?;
        let mut out = String::new();
        let mut scope = Scope { vars: vec![("$".into(), data.clone())] };
        self.exec(nodes, data, &mut scope, &mut out)?;
        Ok(out)
    }

    fn exec(&self, nodes: &[Node], dot: &V, scope: &mut Scope, out: &mut String) -> Result<(), Error> {
        for n in nodes {
            match n {
                Node::Text(t) => out.push_str(t),
                Node::Action(p, ctx) => {
                    let v = self.pipeline(p, dot, scope)?;
                    if p.decl.is_none() {
                        out.push_str(&escape(*ctx, &v));
                    }
                }
                Node::If(branches, els) => {
                    let depth = scope.vars.len();
                    let mut done = false;
                    for (p, body) in branches {
                        if self.pipeline(p, dot, scope)?.truthy() {
                            self.exec(body, dot, scope, out)?;
                            done = true;
                            break;
                        }
                    }
                    if !done {
                        self.exec(els, dot, scope, out)?;
                    }
                    scope.vars.truncate(depth);
                }
                Node::With(p, body, els) => {
                    let depth = scope.vars.len();
                    let v = self.pipeline(p, dot, scope)?;
                    if v.truthy() {
                        self.exec(body, &v, scope, out)?;
                    } else {
                        self.exec(els, dot, scope, out)?;
                    }
                    scope.vars.truncate(depth);
                }
                Node::Range(p, body, els) => {
                    let depth = scope.vars.len();
                    let mut p2 = p.clone();
                    let decl = p2.decl.take();
                    let v = self.pipeline(&p2, dot, scope)?;
                    let items: Vec<(V, V)> = match &v {
                        V::List(l) => l.iter().enumerate().map(|(i, x)| (V::Int(i as i64), x.clone())).collect(),
                        V::Map(m) => m.iter().map(|(k, x)| (V::Str(k.clone()), x.clone())).collect(),
                        V::Int(n) => (0..*n).map(|i| (V::Int(i), V::Int(i))).collect(),
                        _ => vec![],
                    };
                    if items.is_empty() {
                        self.exec(els, dot, scope, out)?;
                    }
                    for (k, item) in items {
                        let inner = scope.vars.len();
                        if let Some((vars, _)) = &decl {
                            if vars.len() == 1 {
                                scope.vars.push((vars[0].clone(), item.clone()));
                            } else {
                                scope.vars.push((vars[0].clone(), k));
                                scope.vars.push((vars[1].clone(), item.clone()));
                            }
                        }
                        self.exec(body, &item, scope, out)?;
                        scope.vars.truncate(inner);
                    }
                    scope.vars.truncate(depth);
                }
                Node::Template(name, p) => {
                    let nodes = self.defs.get(name).ok_or_else(|| Error(format!("html/template: no such template {name:?}")))?;
                    let v = match p {
                        Some(p) => self.pipeline(p, dot, scope)?,
                        None => V::Null,
                    };
                    let mut inner = Scope { vars: vec![("$".into(), v.clone())] };
                    self.exec(nodes, &v, &mut inner, out)?;
                }
            }
        }
        Ok(())
    }

    fn pipeline(&self, p: &Pipeline, dot: &V, scope: &mut Scope) -> Result<V, Error> {
        let mut prev: Option<V> = None;
        for cmd in &p.cmds {
            prev = Some(self.command(cmd, dot, scope, prev)?);
        }
        let v = prev.unwrap_or(V::Null);
        if let Some((vars, declare)) = &p.decl {
            let name = vars.last().cloned().unwrap_or_default();
            if *declare {
                scope.vars.push((name, v.clone()));
            } else if let Some(slot) = scope.vars.iter_mut().rev().find(|(n, _)| *n == name) {
                slot.1 = v.clone();
            } else {
                return Err(Error(format!("undefined variable: {name}")));
            }
        }
        Ok(v)
    }

    fn arg(&self, a: &Arg, dot: &V, scope: &mut Scope) -> Result<V, Error> {
        Ok(match a {
            Arg::Field(path) => walk(dot, path),
            Arg::Var(name, path) => {
                let base = scope.vars.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v.clone()).ok_or_else(|| Error(format!("undefined variable: {name}")))?;
                walk(&base, path)
            }
            Arg::Str(s) => V::Str(s.clone()),
            Arg::Int(i) => V::Int(*i),
            Arg::Float(f) => V::Float(*f),
            Arg::Bool(b) => V::Bool(*b),
            Arg::Nil => V::Null,
            Arg::Pipe(p) => self.pipeline(p, dot, scope)?,
            Arg::Ident(f) => self.call(f, vec![])?,
        })
    }

    fn command(&self, cmd: &Cmd, dot: &V, scope: &mut Scope, prev: Option<V>) -> Result<V, Error> {
        let Some(first) = cmd.0.first() else { return Ok(prev.unwrap_or(V::Null)) };
        let rest = &cmd.0[1..];
        match first {
            Arg::Ident(f) if f == "and" || f == "or" => {
                // Short-circuit like Go 1.18+: return the first operand that decides the result.
                let is_and = f == "and";
                let total = rest.len() + prev.is_some() as usize;
                if total == 0 {
                    return Err(Error(format!("wrong number of args for {f}")));
                }
                let mut last = V::Null;
                for a in rest {
                    last = self.arg(a, dot, scope)?;
                    if last.truthy() != is_and {
                        return Ok(last);
                    }
                }
                Ok(prev.unwrap_or(last))
            }
            Arg::Ident(f) => {
                let mut args = Vec::new();
                for a in rest {
                    args.push(self.arg(a, dot, scope)?);
                }
                args.extend(prev);
                self.call(f, args)
            }
            // `.Dec.StringFixed 2`: a field chain whose last element is a method with arguments.
            Arg::Field(path) if !path.is_empty() && (!rest.is_empty() || is_method(&path[path.len() - 1])) => {
                let (obj_path, method) = path.split_at(path.len() - 1);
                let obj = walk(dot, obj_path);
                let mut args = Vec::new();
                for a in rest {
                    args.push(self.arg(a, dot, scope)?);
                }
                args.extend(prev);
                match method_call(&obj, &method[0], &args) {
                    Some(v) => Ok(v),
                    None if args.is_empty() => Ok(walk(dot, path)),
                    None => Err(Error(format!("can't call method {} on {obj:?}", method[0]))),
                }
            }
            _ => {
                if !rest.is_empty() {
                    return Err(Error("unexpected arguments to a non-function".into()));
                }
                self.arg(first, dot, scope)
            }
        }
    }

    fn call(&self, f: &str, args: Vec<V>) -> Result<V, Error> {
        let num = |v: &V| match v {
            V::Int(i) => *i as f64,
            V::Float(f) => *f,
            _ => 0.0,
        };
        Ok(match (f, args.as_slice()) {
            ("not", [a]) => V::Bool(!a.truthy()),
            ("len", [a]) => V::Int(match a {
                V::Str(s) | V::Html(s) => s.len(),
                V::List(l) => l.len(),
                V::Map(m) => m.len(),
                _ => return Err(Error("len of invalid value".into())),
            } as i64),
            ("index", [a, keys @ ..]) => {
                let mut cur = a.clone();
                for k in keys {
                    cur = match (&cur, k) {
                        (V::List(l), V::Int(i)) => l.get(*i as usize).cloned().ok_or_else(|| Error("index out of range".into()))?,
                        (V::Map(m), k) => m.get(&sprint(k)).cloned().unwrap_or(V::Null),
                        _ => V::Null,
                    };
                }
                cur
            }
            ("print", a) => V::Str(sprint_args(a)),
            ("printf", [V::Str(fmt), rest @ ..]) => V::Str(sprintf(fmt, rest)),
            ("html", a) => V::Str(html_escape(&sprint_args(a))),
            ("urlquery", a) => V::Str(url::form_urlencoded::byte_serialize(sprint_args(a).as_bytes()).collect()),
            ("eq", [a, rest @ ..]) if !rest.is_empty() => V::Bool(rest.iter().any(|b| eq(a, b))),
            ("ne", [a, b]) => V::Bool(!eq(a, b)),
            ("lt", [a, b]) => V::Bool(cmp(a, b)? == std::cmp::Ordering::Less),
            ("le", [a, b]) => V::Bool(cmp(a, b)? != std::cmp::Ordering::Greater),
            ("gt", [a, b]) => V::Bool(cmp(a, b)? == std::cmp::Ordering::Greater),
            ("ge", [a, b]) => V::Bool(cmp(a, b)? != std::cmp::Ordering::Less),
            ("div", [a, b]) => V::Float(if num(b) == 0.0 { 0.0 } else { num(a) / num(b) }),
            ("mul", [a, b]) => V::Float(num(a) * num(b)),
            _ => return Err(Error(format!("function {f:?} not defined or wrong arguments"))),
        })
    }
}

fn is_method(name: &str) -> bool {
    name == "StringFixed" || name == "String"
}

fn method_call(obj: &V, method: &str, args: &[V]) -> Option<V> {
    match (obj, method, args) {
        (V::Dec(d), "StringFixed", [V::Int(n)]) => Some(V::Str(dec_fixed(d, u32::try_from(*n).ok()?))),
        (V::Dec(d), "String", []) => Some(V::Str(dec_string(d))),
        _ => None,
    }
}

fn walk(v: &V, path: &[String]) -> V {
    let mut cur = v.clone();
    for p in path {
        cur = cur.field(p);
    }
    cur
}

fn eq(a: &V, b: &V) -> bool {
    match (a, b) {
        (V::Int(x), V::Float(y)) | (V::Float(y), V::Int(x)) => (*x as f64) == *y,
        (V::Str(x) | V::Html(x), V::Str(y) | V::Html(y)) => x == y,
        _ => a == b,
    }
}

fn cmp(a: &V, b: &V) -> Result<std::cmp::Ordering, Error> {
    let f = |v: &V| match v {
        V::Int(i) => Some(*i as f64),
        V::Float(f) => Some(*f),
        _ => None,
    };
    match (a, b) {
        (V::Str(x), V::Str(y)) => Ok(x.cmp(y)),
        _ => match (f(a), f(b)) {
            (Some(x), Some(y)) => x.partial_cmp(&y).ok_or_else(|| Error("incomparable".into())),
            _ => Err(Error("incompatible types for comparison".into())),
        },
    }
}

#[cfg(test)]
mod tests;
