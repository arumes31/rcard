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

use super::*;

fn render(src: &str, data: V) -> String {
    Templates::parse_files(&[("t".into(), src.into())]).unwrap().render("t", &data).unwrap()
}

#[test]
fn escapes_like_html_template() {
    let d = V::map().set("N", "<b>a&'\"+</b>").set("U", "javascript:alert(1)").set("Q", "a b&c");
    assert_eq!(render("<p>{{.N}}</p>", d.clone()), "<p>&lt;b&gt;a&amp;&#39;&#34;&#43;&lt;/b&gt;</p>");
    assert_eq!(render(r#"<a href="{{.U}}">"#, d.clone()), r##"<a href="#ZgotmplZ">"##);
    assert_eq!(render(r#"<a href="/s?q={{.Q}}">"#, d.clone()), r#"<a href="/s?q=a%20b%26c">"#);
    assert_eq!(render(r#"<a href="/x/{{.Q}}">"#, d.clone()), r#"<a href="/x/a%20b&amp;c">"#);
    assert_eq!(render(r#"<div style="width: {{.W}}%">"#, V::map().set("W", 40i64)), r#"<div style="width: 40%">"#);
    assert_eq!(render(r#"<div data-n="{{.N}}">"#, d), r#"<div data-n="&lt;b&gt;a&amp;&#39;&#34;&#43;&lt;/b&gt;">"#);
}

#[test]
fn control_flow_and_functions() {
    let d = V::map().set("L", vec![V::from("a"), V::from("b")]).set("C", "EUR").set("P", Decimal::new(12345, 3));
    assert_eq!(render("{{range $i, $v := .L}}{{$i}}={{$v}};{{else}}none{{end}}", d.clone()), "0=a;1=b;");
    assert_eq!(render("{{- if eq .C \"USD\" }}u{{ else if eq .C \"EUR\" }}e{{ else }}x{{ end -}}", d.clone()), "e");
    assert_eq!(render("{{ .P.StringFixed 2 }} {{ printf \"%.2f\" 1.005 }} {{ len .L }}", d.clone()), "12.35 1.00 2");
    assert_eq!(render("{{ $x := 1 }}{{ if true }}{{ $x = 2 }}{{ end }}{{ $x }}", d.clone()), "2");
    assert_eq!(render("{{ define \"p\" }}[{{ . }}]{{ end }}{{ template \"p\" .C }}", d), "[EUR]");
}

#[test]
fn parses_every_app_template() {
    let t = Templates::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../templates")).unwrap();
    assert!(t.defs.len() > 20);
}

fn from_json(v: &serde_json::Value) -> V {
    match v {
        serde_json::Value::Null => V::Null,
        serde_json::Value::Bool(b) => V::Bool(*b),
        serde_json::Value::Number(n) => n.as_i64().map(V::Int).unwrap_or_else(|| V::Float(n.as_f64().unwrap())),
        serde_json::Value::String(s) => V::Str(s.clone()),
        serde_json::Value::Array(a) => V::List(a.iter().map(from_json).collect()),
        serde_json::Value::Object(o) => V::Map(o.iter().map(|(k, v)| (k.clone(), from_json(v))).collect()),
    }
}

/// Every case in testdata/gotmpl_golden.jsonl was rendered by Go's html/template
/// (`go run ./rust/harness/mint render < rust/testdata/gotmpl_cases.jsonl`).
#[test]
fn matches_go_html_template() {
    let mut failures = Vec::new();
    for line in include_str!("../../testdata/gotmpl_golden.jsonl").lines().filter(|l| !l.trim().is_empty()) {
        let c: serde_json::Value = serde_json::from_str(line).unwrap();
        let (t, want) = (c["t"].as_str().unwrap(), c["out"].as_str().unwrap_or(""));
        let got = Templates::parse_files(&[("t".into(), t.into())]).and_then(|ts| ts.render("t", &from_json(&c["d"])));
        match got {
            Ok(got) if got == want => {}
            other => failures.push(format!("{t}\n  want {want:?}\n  got  {other:?}")),
        }
    }
    assert!(failures.is_empty(), "{} mismatches:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn hardens_urls_unquoted_attrs_and_parser() {
    assert_eq!(render(r#"<div data-x={{.V}}>"#, V::map().set("V", "a=b c>d")), r#"<div data-x=a&#61;b&#32;c&gt;d>"#);
    assert_eq!(render(r#"<a href="{{.U}}">"#, V::map().set("U", "javascript:alert(1)")), r##"<a href="#ZgotmplZ">"##);
    assert_eq!(render(r#"<a href="{{.U}}">"#, V::map().set("U", "foo?bar:baz")), r#"<a href="foo?bar:baz">"#);
    assert_eq!(render(r#"<a href="{{.U}}">"#, V::map().set("U", "café")), r#"<a href="caf%c3%a9">"#);
    assert!(Templates::parse_files(&[("t".into(), "{{ (eq 1 1 }}".into())]).is_err());
    assert!(Templates::parse_files(&[("t".into(), "{{ .P.StringFixed -1 }}".into())]).and_then(|t| t.render("t", &V::map().set("P", Decimal::new(125, 2)))).is_err());
    assert_eq!(render("{{ \"ü\" }}", V::Null), "ü");
}
