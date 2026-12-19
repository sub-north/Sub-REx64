// Static HTML assembly mirrors the vendored viewer.py. Substitute only original template tokens.
use anyhow::Result;
use serde::Serialize;
use serde_json::{Value, json, ser::Formatter};
use std::io::{self, Write};
macro_rules! asset {
    ($file:literal) => {
        include_str!(concat!("../assets/", $file))
    };
}
struct Spaced;
impl Formatter for Spaced {
    fn begin_array_value<W: Write + ?Sized>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_key<W: Write + ?Sized>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_value<W: Write + ?Sized>(&mut self, w: &mut W) -> io::Result<()> {
        w.write_all(b": ")
    }
}
fn public(value: &mut Value) {
    match value {
        Value::Array(a) => a.iter_mut().for_each(public),
        Value::Object(o) => {
            o.shift_remove("knowledge");
            o.shift_remove("task_effort");
            o.values_mut().for_each(public);
        }
        _ => {}
    }
}
pub fn html(mut plan: Value) -> Result<String> {
    public(&mut plan);
    let title = plan["name"]
        .as_str()
        .unwrap_or("Capability plan")
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;");
    let mut buf = vec![];
    json!({"plan":plan,"verification":null}).serialize(
        &mut serde_json::Serializer::with_formatter(&mut buf, Spaced),
    )?;
    let data = String::from_utf8(buf)?
        .replace('&', r"\u0026")
        .replace('<', r"\u003c")
        .replace('>', r"\u003e")
        .replace('\u{2028}', r"\u2028")
        .replace('\u{2029}', r"\u2029");
    let css = [
        asset!("theme-assets.css"),
        asset!("theme.css"),
        asset!("viewer.css"),
        asset!("planner-theme.css"),
    ]
    .join("\n");
    let tree = [
        asset!("tree-layout.js"),
        asset!("function-tree.js"),
        asset!("progressive-graph.js"),
        asset!("semantic-zoom.js"),
        asset!("understanding-graph.js"),
    ]
    .join("\n");
    let app = [
        asset!("wordmark.js"),
        asset!("execution.js"),
        asset!("viewer.js"),
    ]
    .join("\n");
    let tokens = regex::Regex::new("__NANOLIZE_(TITLE|STYLE|DATA|PLANNER|TREE|APP)__")?;
    Ok(tokens
        .replace_all(asset!("viewer.html"), |c: &regex::Captures<'_>| {
            match &c[1] {
                "TITLE" => title.as_str(),
                "DATA" => &data,
                "STYLE" => &css,
                "PLANNER" => asset!("planner.js"),
                "TREE" => &tree,
                _ => &app,
            }
        })
        .replace("\r\n", "\n"))
}
#[test]
fn inert_payload() {
    let html=html(json!({"name":"</script>__NANOLIZE_APP__","knowledge":"not-public-123","sub":{"task_effort":"not-public-456"}})).unwrap();
    assert!(html.contains(r"\u003c/script\u003e__NANOLIZE_APP__"));
    assert!(!html.contains("not-public-"));
}
