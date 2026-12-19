// Port of NVlabs nanolize/analysis.py, Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES.
// SPDX-License-Identifier: Apache-2.0
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Deserialize)]
pub struct Snapshot {
    pub root: String,
    scope: String,
    git_head: Option<String>,
    complete: bool,
    warnings: Value,
    unmeasured: Vec<String>,
    notes: Vec<Value>,
    files: Vec<File>,
}
#[derive(Deserialize)]
struct File {
    path: String,
    quoted: String,
    source: bool,
    lines: u64,
    extension: String,
    imports: Option<Vec<Import>>,
    #[serde(default)]
    functions: Vec<Function>,
}
#[derive(Deserialize)]
struct Import {
    module: String,
    level: usize,
    #[serde(default)]
    names: Vec<String>,
}
#[derive(Deserialize)]
struct Function {
    name: String,
    line: u64,
    end_line: u64,
    lines: u64,
    branches: u64,
    nesting: u64,
    body_hash: String,
    body_nodes: u64,
}

type Graph = BTreeMap<usize, BTreeSet<usize>>;

fn module(path: &str) -> String {
    let name = path.strip_suffix(".py").unwrap_or(path);
    let name = name.strip_suffix(".pyi").unwrap_or(name).replace('/', ".");
    let name = name.strip_prefix("src.").unwrap_or(&name);
    name.strip_suffix(".__init__").unwrap_or(name).to_owned()
}
fn graph(files: &[File]) -> Graph {
    let modules: BTreeMap<_, _> = files
        .iter()
        .enumerate()
        .filter(|(_, f)| f.imports.is_some())
        .map(|(i, f)| (module(&f.path), i))
        .collect();
    let mut graph = Graph::new();
    for (name, &i) in &modules {
        let edges = graph.entry(i).or_default();
        let file = &files[i];
        let context = if matches!(
            file.path.rsplit('/').next(),
            Some("__init__.py" | "__init__.pyi")
        ) {
            name.as_str()
        } else {
            name.rsplit_once('.').map_or("", |(p, _)| p)
        };
        for item in file.imports.iter().flatten() {
            let mut parts = vec![];
            if item.level > 0 && !context.is_empty() {
                parts.extend(context.split('.'));
                parts.truncate(parts.len().saturating_sub(item.level - 1));
            }
            if !item.module.is_empty() {
                parts.push(&item.module)
            }
            let target = parts.join(".");
            let mut add = |mut path: &str| {
                while !path.is_empty() {
                    if let Some(&j) = modules.get(path) {
                        if j != i {
                            edges.insert(j);
                        }
                        break;
                    }
                    path = path.rsplit_once('.').map_or("", |(p, _)| p);
                }
            };
            add(&target);
            for child in &item.names {
                if child != "*" {
                    if target.is_empty() {
                        add(child)
                    } else {
                        add(&format!("{target}.{child}"))
                    }
                }
            }
        }
    }
    graph
}

// Two iterative traversals avoid a call stack proportional to import depth.
fn components(graph: &Graph) -> Vec<Vec<usize>> {
    let mut reversed = Graph::new();
    for (&i, neighbors) in graph {
        reversed.entry(i).or_default();
        for &j in neighbors {
            reversed.entry(j).or_default().insert(i);
        }
    }
    let mut seen = BTreeSet::new();
    let mut order = vec![];
    for &start in graph.keys() {
        let mut stack = vec![(start, false)];
        while let Some((i, finished)) = stack.pop() {
            if finished {
                order.push(i);
            } else if seen.insert(i) {
                stack.push((i, true));
                stack.extend(graph[&i].iter().rev().map(|&j| (j, false)));
            }
        }
    }
    seen.clear();
    let mut groups = vec![];
    for &start in order.iter().rev() {
        let mut stack = vec![start];
        let mut group = vec![];
        while let Some(i) = stack.pop() {
            if seen.insert(i) {
                group.push(i);
                stack.extend(&reversed[&i]);
            }
        }
        if group.len() > 1 {
            groups.push(group)
        }
    }
    groups
}

struct Location<'a>(&'a File, Option<&'a Function>);
impl Location<'_> {
    fn value(&self) -> Value {
        match self.1 {
            None => json!({"path":self.0.path}),
            Some(f) => {
                json!({"path":self.0.path,"symbol":f.name,"line":f.line,"end_line":f.end_line})
            }
        }
    }
    // Keep the original tie break on Python's string representation of each location.
    fn key(&self) -> String {
        let path = &self.0.quoted;
        match self.1 {
            None => format!("{{'path': {path}}}"),
            Some(f) => format!(
                "{{'path': {path}, 'symbol': '{}', 'line': {}, 'end_line': {}}}",
                f.name, f.line, f.end_line
            ),
        }
    }
}
struct Candidate {
    score: f64,
    key: String,
    data: Value,
}
impl Candidate {
    fn new(
        score: f64,
        kind: &str,
        locations: &[Location],
        facts: Value,
        reasons: Value,
        hint: &str,
    ) -> Self {
        let shown = &locations[..locations.len().min(10)];
        let key = format!(
            "[{}]",
            shown
                .iter()
                .map(Location::key)
                .collect::<Vec<_>>()
                .join(", ")
        );
        let data = json!({"kind":kind,"locations":shown.iter().map(Location::value).collect::<Vec<_>>(),
                        "facts":facts,"reasons":reasons,"review_hint":hint});
        Self { score, key, data }
    }
}

pub fn inspect(s: &Snapshot, limit: usize) -> Value {
    let mut candidates = vec![];
    let mut duplicates: HashMap<&str, Vec<Location>> = HashMap::new();
    let mut suffixes = BTreeMap::<&str, usize>::new();
    let (mut files, mut lines, mut functions, mut branches) = (0usize, 0u64, 0usize, 0u64);
    for file in s.files.iter().filter(|f| f.source) {
        files += 1;
        lines += file.lines;
        *suffixes.entry(&file.extension).or_default() += 1;
        for f in &file.functions {
            functions += 1;
            branches += f.branches;
            let mut reasons = vec![];
            if f.lines >= 60 {
                reasons.push(format!("Function spans {} physical lines", f.lines))
            }
            if f.branches >= 8 {
                reasons.push(format!("Contains {} branching decisions", f.branches))
            }
            if f.nesting >= 4 {
                reasons.push(format!("Control-flow nesting reaches {}", f.nesting))
            }
            if !reasons.is_empty() {
                candidates.push(Candidate::new((f.branches*3+f.nesting*5) as f64+f.lines as f64/20.,
                    "complex_function",&[Location(file,Some(f))],
                    json!({"lines":f.lines,"branch_count":f.branches,"nesting":f.nesting}),json!(reasons),
                    "Review responsibilities and redundant paths; preserve ordering, exceptions and lazy behavior."));
            }
            if f.body_nodes >= 12 {
                duplicates
                    .entry(&f.body_hash)
                    .or_default()
                    .push(Location(file, Some(f)));
            }
        }
    }
    for locations in duplicates.values().filter(|v| v.len() > 1) {
        let count = locations.len();
        candidates.push(Candidate::new(
            (20 + count * 5) as f64,
            "duplicate_body",
            locations,
            json!({"matching_bodies":count,"shown":count.min(10)}),
            json!(["Function bodies have matching Python ASTs after excluding docstrings"]),
            "Compare signatures, closures and call sites before sharing an implementation.",
        ));
    }
    let imports = graph(&s.files);
    let edges: usize = imports.values().map(BTreeSet::len).sum();
    for mut group in components(&imports) {
        group.sort_by_key(|&i| &s.files[i].path);
        let locations: Vec<_> = group.iter().map(|&i| Location(&s.files[i], None)).collect();
        let count = group.len();
        candidates.push(Candidate::new((15+count*3) as f64,"import_cycle",&locations,
            json!({"module_count":count,"shown":count.min(10)}),
            json!(["Static Python imports form a strongly connected group"]),
            "Check whether imports are conditional or type-only; preserve registration and import side effects."));
    }
    candidates.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.key.cmp(&b.key)));
    let total = candidates.len();
    let mut limitations=vec![
        "Static candidates require review; they do not establish safe deletion or semantic equivalence.".to_owned(),
        "Public Python definitions are an approximate API surface; dynamic exports, reflection and runtime side effects are not resolved.".to_owned(),
        "Exact duplicate bodies may be intentional. Source lines are not a readability score.".to_owned()];
    let other: Vec<_> = suffixes
        .keys()
        .copied()
        .filter(|p| !matches!(*p, ".py" | ".pyi"))
        .collect();
    if !other.is_empty() {
        limitations.push(format!(
            "Non-Python source is inventoried only; no semantic analysis: {}",
            other.join(", ")
        ))
    }
    if !s.unmeasured.is_empty() {
        limitations.push(format!(
            "Not inspected, measured or rewritten (kept unchanged): {}",
            s.unmeasured.join(", ")
        ))
    }
    let mut result = json!({"schema_version":1,"operation":"inspect","root":s.root,"scope":s.scope,
        "git_head":s.git_head,"complete":s.complete,
        "metrics":{"source_files":files,"source_lines":lines,"function_count":functions,"branch_count":branches},
        "source_extensions":suffixes,"python_import_edges":edges,
        "candidates":candidates.into_iter().take(limit).map(|c|c.data).collect::<Vec<_>>(),
        "candidate_count":total,"candidates_truncated":total>limit,"warnings":s.warnings,"limitations":limitations});
    if !s.notes.is_empty() {
        result["notes"] = json!(s.notes)
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn import_names() {
        assert_eq!(module("src/shop/__init__.py"), "shop");
        assert_eq!(module("lib/module.pyi"), "lib.module");
    }
    #[test]
    fn deep_and_one_way() {
        let mut g = Graph::new();
        for i in 0..20000 {
            g.entry(i).or_default().insert(i + 1);
        }
        g.entry(20000).or_default().insert(19999);
        let groups = components(&g);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].len(), 2);
    }
}
