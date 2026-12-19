// Read JS / TS syntax without invoking a package manager or importing the target.
use crate::snapshot::Repo;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use tree_sitter::{Node, Parser};

fn child_nodes(n: Node<'_>) -> Vec<Node<'_>> {
    let mut c = n.walk();
    n.named_children(&mut c).collect()
}
fn target(module: &str, path: &str, files: &BTreeSet<&str>) -> Option<String> {
    if !module.starts_with('.') {
        return None;
    }
    let mut parts: Vec<_> = path.split('/').collect();
    parts.pop();
    for part in module.split(['?', '#']).next()?.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    let prefix = parts.join("/");
    if files.contains(prefix.as_str()) {
        return Some(prefix);
    }
    let stem = prefix
        .strip_suffix(".js")
        .or_else(|| prefix.strip_suffix(".jsx"))
        .unwrap_or(&prefix);
    for base in [stem.to_string(), format!("{prefix}/index")] {
        for ext in [
            ".ts", ".tsx", ".d.ts", ".js", ".jsx", ".mjs", ".cjs", ".json",
        ] {
            let name = format!("{base}{ext}");
            if files.contains(name.as_str()) {
                return Some(name);
            }
        }
    }
    None
}
fn parse_import(
    n: Node<'_>,
    text: &str,
    path: &str,
    files: &BTreeSet<&str>,
    deps: &BTreeSet<String>,
    inside: bool,
) -> Option<Value> {
    let string = |n: Node<'_>| &text[n.byte_range()];
    let src = string(n);
    let mut names = vec![];
    let mut form = "module";
    let mut typed = false;
    let (literal, how) = match n.kind() {
        "import_statement" | "export_statement" => {
            let literal = n.child_by_field_name("source")?;
            let export = n.kind() == "export_statement";
            let mut how = if export { "reexport" } else { "side_effect" };
            typed = src.starts_with("import type ") || src.starts_with("export type ");
            let mut clause_types = vec![];
            for node in child_nodes(n) {
                let items = match node.kind() {
                    "import_clause" => {
                        how = "static";
                        child_nodes(node)
                    }
                    "export_clause" => vec![node],
                    _ => continue,
                };
                for item in items {
                    match item.kind() {
                        "identifier" => {
                            names.push("default");
                            clause_types.push(false)
                        }
                        "named_imports" | "export_clause" => {
                            for spec in child_nodes(item) {
                                if let Some(id) = spec.child_by_field_name("name") {
                                    names.push(string(id).trim_matches(['\'', '"']));
                                    clause_types.push(string(spec).starts_with("type "));
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            if !names.is_empty() {
                form = "names";
                typed |= clause_types.iter().all(|&x| x)
            } else if export {
                form = "star"
            }
            (literal, how)
        }
        "call_expression" => {
            let how = match string(n.child_by_field_name("function")?) {
                "import" => "dynamic",
                "require" => "require",
                _ => return None,
            };
            (n.child_by_field_name("arguments")?.named_child(0)?, how)
        }
        _ => return None,
    };
    let module = (literal.kind() == "string").then(|| string(literal).trim_matches(['\'', '"']));
    let targets: Vec<_> = module
        .and_then(|s| target(s, path, files))
        .into_iter()
        .collect();
    let local = module.is_some_and(|s| s.starts_with('.'))
        || !targets.is_empty()
        || module.is_some_and(|m| internal_bare(m, deps));
    let mut row = json!({"path":path,"line":n.start_position().row+1,"end_line":n.end_position().row+1,"module":module,
        "how":how,"form":form,"type_only":typed,"inside":inside,"local":local,"local_targets":targets});
    if !names.is_empty() {
        row["names"] = json!(names)
    }
    Some(row)
}
// es_modules.read records declarations, named or bound function expressions and
// class methods; anonymous callbacks/IIFEs and object-literal methods are not
// recorded, so es_imports does not count their body as "inside".
fn has_default_token(node: Node<'_>) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor).any(|child| child.kind() == "default")
}

fn bound_to_name(node: Node<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    match parent.kind() {
        "variable_declarator" => {
            parent
                .child_by_field_name("value")
                .is_some_and(|value| value.id() == node.id())
                && parent
                    .child_by_field_name("name")
                    .is_some_and(|name| matches!(name.kind(), "identifier"))
        }
        "field_definition" => {
            parent
                .child_by_field_name("value")
                .is_some_and(|value| value.id() == node.id())
                && parent.child_by_field_name("property").is_some_and(|property| {
                    matches!(
                        property.kind(),
                        "property_identifier" | "identifier" | "string" | "number"
                    )
                })
        }
        _ => false,
    }
}

fn recorded_function(node: Node<'_>) -> bool {
    match node.kind() {
        "function_declaration" | "generator_function_declaration" => {
            node.child_by_field_name("name").is_some()
                || node.parent().is_some_and(|parent| {
                    parent.kind() == "export_statement" && has_default_token(parent)
                })
        }
        "function_expression" | "generator_function" => {
            node.child_by_field_name("name").is_some()
                || bound_to_name(node)
                || node.parent().is_some_and(|parent| {
                    parent.kind() == "export_statement" && has_default_token(parent)
                })
        }
        "arrow_function" => bound_to_name(node),
        "method_definition" => node
            .parent()
            .is_some_and(|parent| parent.kind() == "class_body"),
        _ => false,
    }
}

pub fn append<'a>(
    repo: &'a Repo,
    imports: &mut Vec<Value>,
    risks: &mut Vec<Value>,
) -> BTreeSet<&'a str> {
    let files: BTreeSet<_> = repo.rows.iter().map(|e| e.path.as_str()).collect();
    let mut deps = BTreeSet::new();
    for entry in &repo.rows {
        if entry.path == "package.json" || entry.path.ends_with("/package.json") {
            let Some(text) = entry.text.as_deref() else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            for key in [
                "dependencies",
                "devDependencies",
                "peerDependencies",
                "optionalDependencies",
            ] {
                if let Some(table) = value.get(key).and_then(Value::as_object) {
                    deps.extend(table.keys().cloned());
                }
            }
        }
    }
    let mut suffixes = BTreeSet::new();
    let mut issues = BTreeMap::new();
    let mut parser = Parser::new();
    let mut sources: Vec<_> = repo
        .rows
        .iter()
        .filter(|r| {
            r.source
                && matches!(
                    r.ext.as_str(),
                    ".ts" | ".tsx" | ".js" | ".jsx" | ".mjs" | ".cjs"
                )
        })
        .collect();
    sources.sort_by_key(|r| &r.path);
    for row in sources {
        let path = row.path.as_str();
        if !files.contains("package.json")
            && !path
                .match_indices('/')
                .any(|(i, _)| files.contains(&format!("{}/package.json", &path[..i]).as_str()))
        {
            continue;
        }
        suffixes.insert(row.ext.as_str());
        let Some(text) = row.text.as_deref() else {
            issues.insert(path, "unread");
            continue;
        };
        let lang = match row.ext.as_str() {
            ".ts" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
            ".tsx" => tree_sitter_typescript::LANGUAGE_TSX,
            _ => tree_sitter_javascript::LANGUAGE,
        };
        parser.set_language(&lang.into()).expect("bundled grammar");
        let Some(tree) = parser.parse(text, None) else {
            issues.insert(path, "incomplete");
            continue;
        };
        let mut stack = vec![(tree.root_node(), false)];
        while let Some((node, inside)) = stack.pop() {
            if let Some(item) = parse_import(node, text, path, &files, &deps, inside) {
                if item["module"].is_null() {
                    issues.insert(path, "computed");
                }
                if item["local"] == true && item["local_targets"] == json!([]) {
                    let mut risk = item.clone();
                    risk["kind"] = json!("unresolved_local_import");
                    risk["unresolved_names"] = json!([]);
                    risk["review_required"] = json!(true);
                    risk["reason"] = json!(
                        "No file of the repository is at this specifier. It may be a file a build makes, or a name the project resolves by a configuration that is not read here."
                    );
                    risks.push(risk);
                }
                imports.push(item);
            }
            let body = recorded_function(node)
                .then(|| node.child_by_field_name("body"))
                .flatten();
            stack.extend(
                child_nodes(node)
                    .into_iter()
                    .rev()
                    .map(|child| {
                        let within = inside
                            || body.is_some_and(|body| body.id() == child.id());
                        (child, within)
                    }),
            );
        }
    }
    for (path, why) in issues {
        risks.push(json!({"path":path,"kind":"may_import_more","why":why,"review_required":true,
       "reason":"The file may import more than its rows say: it could not be read (unread), was not read to its end (incomplete), names a module by an expression (computed), or names something of the project by a name that leads to no file here (alias)."}));
    }
    suffixes
}

fn package_of(module: &str) -> &str {
    if module.starts_with('@') {
        match module.match_indices('/').nth(1) {
            Some((index, _)) => &module[..index],
            None => module,
        }
    } else {
        module.split('/').next().unwrap_or(module)
    }
}

fn is_package(module: &str, deps: &BTreeSet<String>) -> bool {
    if let Some(colon) = module.find(':') {
        let scheme = &module[..colon];
        if !scheme.is_empty()
            && scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        {
            return true;
        }
    }
    const BUILTINS: &[&str] = &[
        "assert", "async_hooks", "buffer", "child_process", "cluster", "console",
        "constants", "crypto", "dgram", "diagnostics_channel", "dns", "domain",
        "events", "fs", "http", "http2", "https", "inspector", "module", "net",
        "os", "path", "perf_hooks", "process", "punycode", "querystring", "readline",
        "repl", "sea", "sqlite", "stream", "string_decoder", "sys", "test", "timers",
        "tls", "trace_events", "tty", "url", "util", "v8", "vm", "wasi",
        "worker_threads", "zlib",
    ];
    let first = module.split('/').next().unwrap_or(module);
    BUILTINS.contains(&first) || deps.contains(package_of(module))
}

fn internal_bare(module: &str, deps: &BTreeSet<String>) -> bool {
    let bare = !module.is_empty() && !module.starts_with('.') && !module.starts_with('/');
    bare && !is_package(module, deps)
}
