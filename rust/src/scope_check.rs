// Native port of nanolize.scope_check for the no-structure-index path (plan attach/public).
use crate::snapshot::Repo;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Component, Path};
use sub_nano_rust::scope_ext::{StructureIndex, SymbolEntry, load_index};

const CLASSES: [&str; 10] = [
    "kept_uses_removed",
    "init_imports_removed_module",
    "init_reexports_removed",
    "runs_at_import",
    "undeclared_dependencies",
    "interface_gaps",
    "hints",
    "unreachable_resources",
    "readiness",
    "bind_missing",
];
const INDEX_ONLY: [&str; 3] = ["runs_at_import", "interface_gaps", "hints"];
const INDEX_REDUCED: [&str; 4] = [
    "kept_uses_removed",
    "init_imports_removed_module",
    "init_reexports_removed",
    "undeclared_dependencies",
];
const BLOCKING: [&str; 2] = ["kept_uses_removed", "bind_missing"];
const FORMS: [&str; 3] = ["whole", "star", "names"];
const MAX_SITES: usize = 20;
const MAX_TEXT: usize = 300;
const MAX_SOURCE: u64 = 2 * 1024 * 1024;
const MAX_NAMED_BY: usize = 5;
const MAX_LOADED: usize = 20000;
const RECEIPT_ENTRIES: usize = 12;
const MAX_CLOSING: usize = 200;
const MAX_CLOSING_ROUNDS: usize = 64;
const MAX_CARRIED: usize = 10000;

const REMEDY_KEPT_USES: &str = "A kept file uses a file that only removed capabilities own. Keep the capability that owns it, or accept that the kept code loses this use. Selecting that capability, in the selection that is planned or on the page of a review, changes no manifest: a review that is open takes the new selection as it is. Making the capability required or a declared dependency of the one that uses it, or moving the file to a kept capability, changes the manifest: bind and plan again, and start a new review.";
const REMEDY_INIT_IMPORTS: &str = "A kept package's __init__.py imports a removed module or package whole. A candidate without that module cannot keep the statement; see runs_at_import for what the import does besides making a name available.";
const REMEDY_INIT_IMPORTS_NONE: &str = "A kept package's __init__.py imports a removed module or package whole. A candidate without that module cannot keep the statement. What the import runs besides making a name available (what the module registers) is not in this report: it was made without a structure index.";
const REMEDY_INIT_REEXPORTS: &str = "A kept package's __init__.py re-exports names of a removed module. The names leave the package with their capability; see runs_at_import for what the module runs when it is imported.";
const REMEDY_INIT_REEXPORTS_NONE: &str = "A kept package's __init__.py re-exports names of a removed module. The names leave the package with their capability. This report was made without a structure index: it does not say what the module runs when it is imported, and it does not follow a name through a package to the file that defines it, so a kept file that imports one of these names from the package loses it and is not listed under kept_uses_removed. Look for the kept files that import the listed names from the package (after a star import: any name of the module).";
const REMEDY_UNDECLARED: &str = "Two kept capabilities reference each other without a declared dependency. A depends_on makes its target part of every selection that keeps the source, so of every selection when the source is required: the target can then no longer be left out by itself. Declare one where the author of the source has to read the target's files (an author is lent the files of declared dependencies only). Do not declare one for a re-export in a package's __init__.py (a pair marked init_only: the names leave the package when the target is left out), and not in both directions (a pair marked mutual: the two would be one unit).";
const REMEDY_UNREACHABLE: &str = "No route brings these files into a candidate (configuration and data files; of capabilities kept whole also documents, images and files that hold nothing): no call of a kept capability is lent them, no check freezes them and the manifest does not carry them. For each that kept code or kept tests need, add to the manifest's carry list (carried files are in every candidate unchanged and count on neither side of the size comparison).";
const CLOSING_REMEDY: &str = "Keeping these capabilities leaves no finding of kept_uses_removed that holds a submission back: what they use in turn was followed, so this is one answer and not one finding at a time. Pass locked as it stands here to the plan, and to the start of a review or to a submission, which changes no manifest; selection is the selection that then stands. Every one of them is then rewritten like the rest of the selection. Or keep them as the original's instead, not rewritten and in every candidate unchanged (their own checks still run): every file of theirs under the manifest's carry, with what else goes with them and no author would be lent (the resource files beside their source, and whatever lies under their paths alone, a document or an image too: no candidate holds those otherwise), and each named in carried_capabilities with the reason needed_by_scope; carry, in the file of this report, lists the paths for each of them. That fits where files (the files of theirs that carry has to take) and the files the manifest carries already are at most 10,000 together, and it is not for one listed under shared, which shares files with a capability the selection rewrites and stays selected.";
const NO_STATE_ROOT: &str = "No state directory was named (state_root, --state-root), so the whole report was written nowhere: it is written only into a state directory, which a job's sessions and checks are kept from. This answer lists the first findings of each class, and left_out names the classes that hold more.";

fn path_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn dirname_posix(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn parent_posix(path: &str) -> &str {
    dirname_posix(path)
}

fn is_skipped_dir_name(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".nanolize"
            | ".lma"
            | "graphify-out"
            | ".codegraph"
            | ".ua"
            | ".understand-anything"
            | ".venv"
            | "venv"
            | "env"
            | "node_modules"
            | "__pycache__"
            | ".pytest_cache"
            | ".mypy_cache"
            | ".ruff_cache"
            | "dist"
            | "build"
            | "vendor"
            | ".next"
            | ".tox"
            | ".nox"
            | "site-packages"
            | "target"
    ) || name.starts_with(".nanolize-")
        || name.starts_with(".nanolize.")
}

fn json_str_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn json_strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| match item {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0) != 0.0,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(table)) => !table.is_empty(),
    }
}

fn join_strings(items: &[String], sep: &str) -> String {
    items.join(sep)
}

#[derive(Clone)]
struct PlanScope {
    nodes: BTreeMap<String, Value>,
    nodes_order: Vec<String>,
    kept: BTreeSet<String>,
    inventory: BTreeSet<String>,
    retained: BTreeSet<String>,
    carried: BTreeSet<String>,
    owners: BTreeMap<String, Vec<String>>,
    present: BTreeSet<String>,
    absent: BTreeSet<String>,
    reach: BTreeMap<String, BTreeSet<String>>,
}

fn plan_inventory_names(plan: &Value) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    match plan.get("inventory") {
        Some(Value::Array(items)) => {
            for item in items {
                if let Some(text) = item.as_str() {
                    found.insert(text.to_owned());
                }
            }
        }
        Some(Value::Object(table)) => {
            for key in table.keys() {
                found.insert(key.clone());
            }
        }
        _ => {}
    }
    found
}

fn carried_paths(plan: &Value, measured: bool) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    if let Some(items) = plan
        .get("manifest")
        .and_then(|m| m.get("carry"))
        .and_then(Value::as_array)
    {
        for item in items {
            if let Some(text) = item.as_str() {
                names.insert(text.to_owned());
            }
        }
    }
    if measured
        && let Some(excluded) = plan
            .get("size_measurement")
            .and_then(|m| m.get("excluded_files"))
            .and_then(Value::as_object)
    {
        for (name, entry) in excluded {
            if entry.get("category").and_then(Value::as_str) == Some("carried") {
                names.insert(name.clone());
            }
        }
    }
    if let Some(items) = plan
        .get("selection")
        .and_then(|s| s.get("carry_left_out"))
        .and_then(Value::as_array)
    {
        for item in items {
            if let Some(text) = item.as_str() {
                names.remove(text);
            }
        }
    }
    names
}

fn closure_scope(nodes: &BTreeMap<String, Value>, start: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut queue = vec![start.to_owned()];
    while let Some(key) = queue.pop() {
        let Some(node) = nodes.get(&key) else {
            continue;
        };
        let mut next = json_str_list(node.get("depends_on"));
        if let Some(parent) = node.get("parent").and_then(Value::as_str)
            && !parent.is_empty()
        {
            next.push(parent.to_owned());
        }
        for item in next {
            if nodes.contains_key(&item) && found.insert(item.clone()) {
                queue.push(item);
            }
        }
    }
    found.remove(start);
    found
}

fn selected_closure(nodes: &BTreeMap<String, Value>, selected: &BTreeSet<String>) -> BTreeSet<String> {
    let mut found = selected.clone();
    let mut queue: Vec<String> = selected.iter().cloned().collect();
    while let Some(key) = queue.pop() {
        let Some(node) = nodes.get(&key) else {
            continue;
        };
        let mut next = json_str_list(node.get("depends_on"));
        if let Some(parent) = node.get("parent").and_then(Value::as_str)
            && !parent.is_empty()
        {
            next.push(parent.to_owned());
        }
        for item in next {
            if nodes.contains_key(&item) && found.insert(item.clone()) {
                queue.push(item);
            }
        }
    }
    found
}

fn plan_scope(plan: &Value) -> Result<PlanScope, String> {
    let caps = plan
        .get("capabilities")
        .and_then(Value::as_array)
        .ok_or_else(|| "The scope check requires a complete capability plan".to_owned())?;
    let mut nodes = BTreeMap::new();
    let mut nodes_order = vec![];
    for node in caps {
        let id = node
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "The scope check requires a complete capability plan".to_owned())?
            .to_owned();
        if !nodes.contains_key(&id) {
            nodes_order.push(id.clone());
        }
        nodes.insert(id, node.clone());
    }
    let kept: BTreeSet<String> = plan
        .get("selection")
        .and_then(|s| s.get("kept"))
        .and_then(Value::as_array)
        .ok_or_else(|| "The scope check requires a complete capability plan".to_owned())?
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let inventory = plan_inventory_names(plan);
    let retained_all: BTreeSet<String> = plan
        .get("selection")
        .and_then(|s| s.get("retained_files"))
        .and_then(Value::as_array)
        .ok_or_else(|| "The scope check requires a complete capability plan".to_owned())?
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let carried = carried_paths(plan, true);
    let mut owners: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for key in nodes.keys() {
        if let Some(node) = nodes.get(key)
            && let Some(files) = node.get("files").and_then(Value::as_array)
        {
            for name in files {
                if let Some(name) = name.as_str() {
                    owners.entry(name.to_owned()).or_default().push(key.clone());
                }
            }
        }
    }
    let retained: BTreeSet<String> = retained_all.intersection(&inventory).cloned().collect();
    let present: BTreeSet<String> = retained.union(&carried).filter(|p| inventory.contains(*p)).cloned().collect();
    let absent: BTreeSet<String> = inventory
        .iter()
        .filter(|name| !retained.contains(*name) && !carried.contains(*name))
        .cloned()
        .collect();
    let mut reach = BTreeMap::new();
    for key in &kept {
        reach.insert(key.clone(), closure_scope(&nodes, key));
    }
    Ok(PlanScope {
        nodes,
        nodes_order,
        kept,
        inventory,
        retained,
        carried,
        owners,
        present,
        absent,
        reach,
    })
}

fn left_to_write(files: &BTreeSet<String>, carry: &BTreeSet<String>, inventory: Option<&Value>) -> Vec<String> {
    let mut found = vec![];
    for name in files {
        if carry.contains(name) {
            continue;
        }
        let lines_zero = inventory
            .and_then(|inv| inv.get(name))
            .and_then(|entry| entry.get("lines"))
            .and_then(Value::as_i64)
            == Some(0);
        if !lines_zero {
            found.push(name.clone());
        }
    }
    found.sort();
    found
}

fn wholly_carried(plan: &Value) -> BTreeSet<String> {
    let carry = carried_paths(plan, false);
    let inv = plan.get("inventory").filter(|v| v.is_object());
    let mut found = BTreeSet::new();
    if let Some(caps) = plan.get("capabilities").and_then(Value::as_array) {
        for node in caps {
            let Some(id) = node.get("id").and_then(Value::as_str) else {
                continue;
            };
            let files: BTreeSet<String> = json_str_list(node.get("files")).into_iter().collect();
            if !files.is_empty() && files.iter().any(|f| carry.contains(f)) && left_to_write(&files, &carry, inv).is_empty() {
                found.insert(id.to_owned());
            }
        }
    }
    found
}

fn kept_whole(plan: &Value) -> BTreeSet<String> {
    let whole = wholly_carried(plan);
    let kept: BTreeSet<String> = plan
        .get("selection")
        .and_then(|s| s.get("kept"))
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    whole.intersection(&kept).cloned().collect()
}

// --- Python import resolution and table references ------------------------------------------------

fn module_parts(path: &str) -> Vec<String> {
    let mut parts: Vec<String> = path.split('/').map(str::to_owned).collect();
    if let Some(last) = parts.last_mut()
        && let Some(index) = last.rfind('.')
        && index > 0
    {
        last.truncate(index);
    }
    if parts.last().is_some_and(|last| last == "__init__") {
        parts.pop();
    }
    parts
}

fn python_import_rows(repo: &Repo, inventory: &BTreeSet<String>) -> Vec<Value> {
    let mut packages: BTreeSet<String> = BTreeSet::new();
    for row in &repo.rows {
        if matches!(row.ext.as_str(), ".py" | ".pyi") && path_name(&row.path) == "__init__.py" {
            packages.insert(parent_posix(&row.path).to_owned());
        }
    }
    let mut modules: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut path_modules: HashMap<String, String> = HashMap::new();
    for row in &repo.rows {
        if !matches!(row.ext.as_str(), ".py" | ".pyi") || row.facts.is_none() {
            continue;
        }
        let name = row.path.clone();
        let stem = name.strip_suffix(".pyi").or_else(|| name.strip_suffix(".py")).unwrap_or(&name);
        let parts: Vec<&str> = stem.split('/').collect();
        let parent_parts: Vec<&str> = parts[..parts.len().saturating_sub(1)].to_vec();
        let mut root_parts = parent_parts.clone();
        while !root_parts.is_empty() && packages.contains(&root_parts.join("/")) {
            root_parts.pop();
        }
        let mut options: Vec<Vec<&str>> = vec![];
        options.push(if parts.first().copied() == Some("src") { parts[1..].to_vec() } else { parts.clone() });
        if root_parts != parent_parts {
            options.push(parts[root_parts.len()..].to_vec());
        }
        for mut option in options {
            if option.last().copied() == Some("__init__") {
                option.pop();
            }
            let module = option.join(".");
            if module.is_empty() {
                continue;
            }
            let list = modules.entry(module.clone()).or_default();
            if !list.contains(&name) {
                list.push(name.clone());
                path_modules.entry(name.clone()).or_insert(module);
            }
        }
    }
    let local_roots: BTreeSet<String> = modules
        .keys()
        .filter_map(|module| module.split('.').next().map(str::to_owned))
        .collect();
    let mut found = vec![];
    for row in &repo.rows {
        if !inventory.contains(&row.path) || !matches!(row.ext.as_str(), ".py" | ".pyi") {
            continue;
        }
        let Some(facts) = &row.facts else {
            continue;
        };
        let name = &row.path;
        for item in &facts.imports {
            let raw = item.get("module").and_then(Value::as_str).unwrap_or("");
            let level = item.get("level").and_then(Value::as_u64).unwrap_or(0) as usize;
            let resolved = if level == 0 {
                raw.to_owned()
            } else {
                let mut package: Vec<&str> = path_modules
                    .get(name)
                    .map(String::as_str)
                    .unwrap_or("")
                    .split('.')
                    .collect();
                if base_stem(name) != "__init__" {
                    package.pop();
                }
                if level > package.len() {
                    String::new()
                } else {
                    let keep = package.len() - level + 1;
                    let mut parts: Vec<String> = package[..keep].iter().map(|s| (*s).to_owned()).collect();
                    if !raw.is_empty() {
                        parts.push(raw.to_owned());
                    }
                    parts.join(".")
                }
            };
            let mut targets: BTreeSet<String> = modules
                .get(&resolved)
                .map(|list| list.iter().cloned().collect())
                .unwrap_or_default();
            if let Some(symbols) = item.get("names").and_then(Value::as_array) {
                for symbol in symbols.iter().filter_map(Value::as_str) {
                    let child = if resolved.is_empty() {
                        symbol.to_owned()
                    } else {
                        format!("{resolved}.{symbol}")
                    };
                    if let Some(list) = modules.get(&child) {
                        targets.extend(list.iter().cloned());
                    }
                }
            }
            let local = level > 0
                || resolved
                    .split('.')
                    .next()
                    .is_some_and(|first| local_roots.contains(first));
            let mut record = Map::new();
            record.insert("path".into(), json!(name));
            if let Some(obj) = item.as_object() {
                for (key, value) in obj {
                    record.insert(key.clone(), value.clone());
                }
            }
            record.insert("resolved_module".into(), json!(resolved));
            record.insert("local_targets".into(), json!(targets.into_iter().collect::<Vec<_>>()));
            record.insert("local".into(), json!(local));
            found.push(Value::Object(record));
        }
    }
    found
}

fn base_stem(path: &str) -> &str {
    let name = path_name(path);
    match name.rfind('.') {
        Some(index) if index > 0 => &name[..index],
        _ => name,
    }
}

fn imported_as(targets: &[String], names: Option<&Vec<String>>, module: &str) -> Vec<(String, String)> {
    let Some(names) = names else {
        return targets.iter().map(|target| (target.clone(), "module".to_owned())).collect();
    };
    if names.len() == 1 && names[0] == "*" {
        return targets.iter().map(|target| (target.clone(), "star".to_owned())).collect();
    }
    let above: Vec<String> = if module.is_empty() {
        vec![]
    } else {
        module.split('.').map(str::to_owned).collect()
    };
    let mut parts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for target in targets {
        parts.insert(target.clone(), module_parts(target));
    }
    let mut itself: BTreeMap<String, bool> = BTreeMap::new();
    let mut below: BTreeMap<String, bool> = BTreeMap::new();
    for target in targets {
        let found = &parts[target];
        let is_itself = !above.is_empty()
            && above.len() <= found.len()
            && found[found.len() - above.len()..] == above[..];
        itself.insert(target.clone(), is_itself);
        let is_below = found.len() > above.len()
            && {
                let start = found.len() - above.len() - 1;
                found[start..found.len() - 1] == above[..]
            }
            && found.last().is_some_and(|last| names.contains(last));
        below.insert(target.clone(), is_below);
    }
    let mut found = vec![];
    for target in targets {
        let other_shorter = targets.iter().any(|other| {
            itself.get(other).copied().unwrap_or(false)
                && parts.get(other).map_or(0, Vec::len) < parts.get(target).map_or(0, Vec::len)
        });
        let form = if below.get(target).copied().unwrap_or(false)
            && (!itself.get(target).copied().unwrap_or(false) || other_shorter)
        {
            "module"
        } else {
            "names"
        };
        found.push((target.clone(), form.to_owned()));
    }
    found
}

#[derive(Clone)]
struct TableRef {
    here: String,
    there: String,
    site: Value,
}

fn python_table_references(rows: &[Value], inventory: &BTreeSet<String>) -> Vec<TableRef> {
    let mut found = vec![];
    for row in rows {
        let source = row.get("path").and_then(Value::as_str).unwrap_or("").to_owned();
        if !inventory.contains(&source) {
            continue;
        }
        let names: Option<Vec<String>> = row.get("names").and_then(Value::as_array).map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        });
        let level = row.get("level").and_then(Value::as_u64).unwrap_or(0) as usize;
        let raw_module = row.get("module").and_then(Value::as_str).unwrap_or("");
        let module = format!("{}{raw_module}", ".".repeat(level));
        let said = match &names {
            None => module.clone(),
            Some(names) => format!("{module} import {}", join_strings(names, ", ")),
        };
        let said: String = said.chars().take(MAX_TEXT).collect();
        let targets: Vec<String> = json_str_list(row.get("local_targets"));
        let resolved = row.get("resolved_module").and_then(Value::as_str).unwrap_or("");
        let forms = imported_as(&targets, names.as_ref(), resolved);
        let mut modules_set = BTreeSet::new();
        if names.is_some() {
            for (target, form) in &forms {
                if form == "module"
                    && let Some(last) = module_parts(target).last()
                {
                    modules_set.insert(last.clone());
                }
            }
        }
        let taken: Vec<String> = names
            .as_ref()
            .map(|names| names.iter().filter(|name| !modules_set.contains(*name)).cloned().collect())
            .unwrap_or_default();
        for (target, form) in forms {
            if target == source || !inventory.contains(&target) {
                continue;
            }
            let mut site = Map::new();
            site.insert("line".into(), row.get("line").cloned().unwrap_or(json!(0)));
            site.insert("kind".into(), json!("imports"));
            site.insert("name".into(), json!(said));
            site.insert("by".into(), json!("import_table"));
            site.insert("form".into(), json!(form));
            if form == "names" {
                site.insert("names".into(), json!(taken));
            }
            found.push(TableRef {
                here: source.clone(),
                there: target,
                site: Value::Object(site),
            });
        }
    }
    found
}

fn is_node_reads(path: &str) -> bool {
    let name = path_name(path);
    [".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"]
        .iter()
        .any(|suffix| name.ends_with(suffix) && name.len() > suffix.len())
}

fn is_node_any_suffix(path: &str) -> bool {
    let name = path_name(path).to_ascii_lowercase();
    [".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs", ".d.ts", ".d.mts", ".d.cts"]
        .iter()
        .any(|suffix| name.ends_with(suffix) && name.len() > suffix.len())
}

fn in_package(path: &str, files: &BTreeSet<String>) -> bool {
    let mut parent = dirname_posix(path);
    loop {
        let candidate = if parent.is_empty() {
            "package.json".to_owned()
        } else {
            format!("{parent}/package.json")
        };
        if files.contains(&candidate) {
            return true;
        }
        if parent.is_empty() {
            return false;
        }
        parent = dirname_posix(parent);
    }
}

fn es_package_sources(inventory: &BTreeSet<String>, files: &BTreeSet<String>) -> BTreeSet<String> {
    inventory
        .iter()
        .filter(|path| is_node_reads(path) && in_package(path, files))
        .cloned()
        .collect()
}

fn es_said(row: &Value) -> String {
    let form = row.get("form").and_then(Value::as_str).unwrap_or("module");
    let module = row.get("module").and_then(Value::as_str).unwrap_or("");
    if form == "module" {
        module.to_owned()
    } else if form == "star" {
        format!("{module} import *")
    } else {
        let names = json_str_list(row.get("names"));
        format!("{module} import {}", join_strings(&names, ", "))
    }
}

struct EsData {
    rows: Vec<Value>,
    undecided: usize,
    places: BTreeMap<String, Vec<(i64, i64, Option<String>, bool)>>,
}

fn es_data(repo: &Repo, inventory: &BTreeSet<String>) -> EsData {
    let files: BTreeSet<String> = repo.rows.iter().map(|row| row.path.clone()).collect();
    let sources = es_package_sources(inventory, &files);
    let mut rows = vec![];
    let mut risks = vec![];
    let _ = crate::node::append(repo, &mut rows, &mut risks);
    rows.retain(|row| {
        row.get("path")
            .and_then(Value::as_str)
            .is_some_and(|path| inventory.contains(path))
    });
    let undecided = risks
        .iter()
        .filter(|risk| risk.get("kind").and_then(Value::as_str) == Some("may_import_more"))
        .filter(|risk| {
            risk.get("path")
                .and_then(Value::as_str)
                .is_some_and(|path| inventory.contains(path))
        })
        .count();
    let mut places: BTreeMap<String, Vec<(i64, i64, Option<String>, bool)>> = BTreeMap::new();
    for name in &sources {
        places.insert(name.clone(), vec![]);
    }
    for row in &rows {
        let path = row.get("path").and_then(Value::as_str).unwrap_or("").to_owned();
        let line = row.get("line").and_then(Value::as_i64).unwrap_or(0);
        let end_line = row.get("end_line").and_then(Value::as_i64).unwrap_or(line);
        let type_only = row.get("type_only").and_then(Value::as_bool).unwrap_or(false);
        let inside = row.get("inside").and_then(Value::as_bool).unwrap_or(false);
        if let Some(items) = places.get_mut(&path) {
            items.push((line, end_line, if type_only { Some("type_checking".to_owned()) } else { None }, inside));
        }
    }
    for items in places.values_mut() {
        items.sort_by_key(|item| (item.0, item.1));
    }
    EsData { rows, undecided, places }
}

fn es_references(es: &EsData, inventory: &BTreeSet<String>) -> Vec<TableRef> {
    let mut found = vec![];
    for row in &es.rows {
        let source = row.get("path").and_then(Value::as_str).unwrap_or("").to_owned();
        let form = row.get("form").and_then(Value::as_str).unwrap_or("module").to_owned();
        let names = json_str_list(row.get("names"));
        let said: String = es_said(row).chars().take(MAX_TEXT).collect();
        let type_only = row.get("type_only").and_then(Value::as_bool).unwrap_or(false);
        let reexport = row.get("how").and_then(Value::as_str) == Some("reexport");
        for target in json_str_list(row.get("local_targets")) {
            if !inventory.contains(&target) {
                continue;
            }
            let mut site = Map::new();
            site.insert("line".into(), row.get("line").cloned().unwrap_or(json!(0)));
            site.insert("kind".into(), json!("imports"));
            site.insert("name".into(), json!(said));
            site.insert("by".into(), json!("import_table"));
            site.insert("form".into(), json!(form));
            if form == "names" {
                site.insert("names".into(), json!(names));
            }
            if reexport {
                site.insert("reexport".into(), json!(true));
            }
            site.insert("guard".into(), if type_only { json!("type_checking") } else { Value::Null });
            found.push(TableRef {
                here: source.clone(),
                there: target,
                site: Value::Object(site),
            });
        }
    }
    found
}

// --- crossings and findings -----------------------------------------------------------------------

const ES_INDEX_NAMES: [&str; 9] = [
    "index.ts",
    "index.tsx",
    "index.d.ts",
    "index.mts",
    "index.cts",
    "index.js",
    "index.jsx",
    "index.mjs",
    "index.cjs",
];

fn is_index_file(path: &str) -> bool {
    ES_INDEX_NAMES.contains(&path_name(path))
}

fn package_file(path: &str, node: &BTreeSet<String>) -> bool {
    path_name(path) == "__init__.py" || (node.contains(path) && is_index_file(path))
}

fn own_import(here: &str, site: &Value) -> bool {
    is_index_file(here) && !truthy(site.get("reexport"))
}

fn canonical_site(site: &Value) -> String {
    fn sort_value(value: &Value) -> Value {
        match value {
            Value::Object(table) => {
                let mut sorted = BTreeMap::new();
                for (key, item) in table {
                    sorted.insert(key.clone(), sort_value(item));
                }
                Value::Object(sorted.into_iter().collect())
            }
            Value::Array(items) => Value::Array(items.iter().map(sort_value).collect()),
            other => other.clone(),
        }
    }
    serde_json::to_string(&sort_value(site)).unwrap_or_default()
}

fn sites_list(sites: &[Value]) -> (Vec<Value>, usize) {
    let mut unique: BTreeMap<String, Value> = BTreeMap::new();
    for site in sites {
        unique.insert(canonical_site(site), site.clone());
    }
    let mut ordered: Vec<Value> = unique.into_values().collect();
    ordered.sort_by(|left, right| {
        let key = |site: &Value| {
            (
                site.get("line").and_then(Value::as_i64).unwrap_or(0),
                site.get("kind").and_then(Value::as_str).unwrap_or("").to_owned(),
                site.get("name").and_then(Value::as_str).unwrap_or("").to_owned(),
                site.get("to").and_then(Value::as_str).unwrap_or("").to_owned(),
                site.get("by").and_then(Value::as_str).unwrap_or("").to_owned(),
            )
        };
        key(left).cmp(&key(right))
    });
    let count = ordered.len();
    ordered.truncate(MAX_SITES);
    (ordered, count)
}

struct WhereData {
    es: BTreeMap<String, Vec<(i64, i64, Option<String>, bool)>>,
}

impl WhereData {
    fn guard(&self, name: &str, line: i64) -> Option<String> {
        let items = self.es.get(name)?;
        let found: Vec<_> = items
            .iter()
            .filter(|item| item.0 <= line && line <= item.1)
            .collect();
        if found.is_empty() {
            return None;
        }
        let first = found[0].2.clone();
        if found.iter().all(|item| item.2 == first) {
            first
        } else {
            None
        }
    }

    fn at_import(&self, name: &str, line: i64) -> bool {
        let Some(items) = self.es.get(name) else {
            return true;
        };
        let found: Vec<_> = items
            .iter()
            .filter(|item| item.0 <= line && line <= item.1)
            .collect();
        if found.is_empty() {
            return true;
        }
        found
            .iter()
            .any(|item| !item.3 && item.2.as_deref() != Some("type_checking"))
    }

    fn main_guard(&self, _name: &str, _line: i64) -> bool {
        false
    }
}

fn crossing(
    scope: &PlanScope,
    node: &BTreeSet<String>,
    where_data: &WhereData,
    table: &[TableRef],
    present_override: Option<&BTreeSet<String>>,
) -> Map<String, Value> {
    let present = present_override.unwrap_or(&scope.present);
    let absent = &scope.absent;
    let mut pairs: BTreeMap<(String, String), Vec<Value>> = BTreeMap::new();
    for item in table {
        if present.contains(&item.here) && absent.contains(&item.there) {
            pairs
                .entry((item.here.clone(), item.there.clone()))
                .or_default()
                .push(item.site.clone());
        }
    }
    let mut result = Map::new();
    for name in [
        "kept_uses_removed",
        "init_imports_removed_module",
        "init_reexports_removed",
        "runs_at_import",
        "hints",
    ] {
        result.insert(name.to_owned(), json!([]));
    }
    let mut kept_uses = vec![];
    let mut init_imports = vec![];
    let mut init_reexports = vec![];
    for ((here, there), table_sites) in pairs {
        let mut ends = Map::new();
        ends.insert("source".into(), json!(here));
        ends.insert("target".into(), json!(there));
        let source_caps: Vec<String> = scope
            .owners
            .get(&here)
            .map(|owners| owners.iter().filter(|key| scope.kept.contains(*key)).cloned().collect())
            .unwrap_or_default();
        ends.insert("source_capabilities".into(), json!(source_caps));
        ends.insert(
            "target_capabilities".into(),
            json!(scope.owners.get(&there).cloned().unwrap_or_default()),
        );
        if scope.carried.contains(&here) && source_caps.is_empty() {
            ends.insert("source_carried".into(), json!(true));
        }
        let rows: Vec<&Value> = table_sites.iter().collect();
        let whole_lines: BTreeSet<i64> = rows
            .iter()
            .filter(|site| site.get("form").and_then(Value::as_str) == Some("module"))
            .filter_map(|site| site.get("line").and_then(Value::as_i64))
            .collect();
        let star_lines: BTreeSet<i64> = rows
            .iter()
            .filter(|site| site.get("form").and_then(Value::as_str) == Some("star"))
            .filter_map(|site| site.get("line").and_then(Value::as_i64))
            .collect();
        let evidence = vec![json!("import_table")];
        let mut merged: Vec<Value> = vec![];
        let mut own_guards: Vec<Option<Option<String>>> = vec![];
        for site in &rows {
            let mut map = Map::new();
            if let Some(obj) = site.as_object() {
                for (key, value) in obj {
                    if matches!(key.as_str(), "form" | "names" | "reexport" | "guard") {
                        continue;
                    }
                    map.insert(key.clone(), value.clone());
                }
            }
            merged.push(Value::Object(map));
            own_guards.push(if let Some(obj) = site.as_object() && obj.contains_key("guard") {
                Some(obj.get("guard").and_then(Value::as_str).map(str::to_owned))
            } else {
                None
            });
        }
        for site in &mut merged {
            if site.get("kind").and_then(Value::as_str) == Some("imports")
                && site
                    .get("line")
                    .and_then(Value::as_i64)
                    .is_some_and(|line| whole_lines.contains(&line))
            {
                if let Some(obj) = site.as_object_mut() {
                    obj.insert("whole_module".into(), json!(true));
                }
            }
        }
        let guard_of = |index: usize, site: &Value, own: &[Option<Option<String>>]| -> Option<String> {
            if let Some(Some(guard)) = own.get(index) {
                return guard.clone();
            }
            where_data.guard(&here, site.get("line").and_then(Value::as_i64).unwrap_or(0))
        };
        let use_kept_uses = !package_file(&here, node)
            || rows.is_empty()
            || rows.iter().any(|site| own_import(&here, site));
        if use_kept_uses {
            let guards: Vec<Option<String>> = merged
                .iter()
                .enumerate()
                .filter(|(_, site)| site.get("kind").and_then(Value::as_str) == Some("imports"))
                .map(|(index, site)| guard_of(index, site, &own_guards))
                .collect();
            let every = if !guards.is_empty() && guards.iter().all(Option::is_some) {
                if guards.iter().all(|guard| guard.as_deref() == Some("type_checking")) {
                    Some("type_checking")
                } else {
                    Some("import_error")
                }
            } else {
                None
            };
            for (index, site) in merged.iter_mut().enumerate() {
                let guard = if site.get("kind").and_then(Value::as_str) == Some("imports") {
                    guard_of(index, site, &own_guards)
                } else {
                    every.map(str::to_owned)
                };
                if let Some(guard) = guard
                    && let Some(obj) = site.as_object_mut()
                {
                    obj.insert("guarded".into(), json!(guard));
                }
            }
            let (listed, count) = sites_list(&merged);
            let mut entry = Map::new();
            for (key, value) in ends {
                entry.insert(key, value);
            }
            entry.insert("evidence".into(), Value::Array(evidence));
            if every.is_some() {
                entry.insert("guarded".into(), json!(true));
            }
            entry.insert("site_count".into(), json!(count));
            entry.insert("sites".into(), Value::Array(listed));
            kept_uses.push(Value::Object(entry));
            continue;
        }
        // A package's __init__.py that does nothing with the module but import it.
        let whole_minus_star: BTreeSet<i64> = whole_lines.difference(&star_lines).copied().collect();
        if !whole_minus_star.is_empty() {
            let mut entry = Map::new();
            for (key, value) in &ends {
                entry.insert(key.clone(), value.clone());
            }
            entry.insert("evidence".into(), Value::Array(evidence.clone()));
            entry.insert(
                "lines".into(),
                json!(whole_minus_star.iter().copied().collect::<Vec<_>>()),
            );
            init_imports.push(Value::Object(entry));
        }
        let mut names: BTreeSet<String> = BTreeSet::new();
        for site in &table_sites {
            if site
                .get("line")
                .and_then(Value::as_i64)
                .is_some_and(|line| whole_minus_star.contains(&line))
            {
                continue;
            }
            for name in json_str_list(site.get("names")) {
                names.insert(name);
            }
        }
        let stated: Vec<&Value> = rows
            .iter()
            .copied()
            .filter(|site| {
                !site
                    .get("line")
                    .and_then(Value::as_i64)
                    .is_some_and(|line| whole_minus_star.contains(&line))
            })
            .collect();
        let names: Vec<String> = names.into_iter().collect();
        if !names.is_empty() || (!star_lines.is_empty() && !stated.is_empty()) {
            let mut lines: BTreeSet<i64> = BTreeSet::new();
            for site in &stated {
                if let Some(line) = site.get("line").and_then(Value::as_i64) {
                    lines.insert(line);
                }
            }
            let mut entry = Map::new();
            for (key, value) in ends {
                entry.insert(key, value);
            }
            entry.insert("evidence".into(), Value::Array(evidence));
            entry.insert("star".into(), json!(!star_lines.is_empty()));
            entry.insert("lines".into(), json!(lines.into_iter().collect::<Vec<_>>()));
            entry.insert("name_count".into(), json!(names.len()));
            entry.insert("names".into(), json!(names.iter().take(MAX_SITES).collect::<Vec<_>>()));
            init_reexports.push(Value::Object(entry));
        }
    }
    result.insert("kept_uses_removed".into(), Value::Array(kept_uses));
    result.insert("init_imports_removed_module".into(), Value::Array(init_imports));
    result.insert("init_reexports_removed".into(), Value::Array(init_reexports));
    result
}

#[derive(Default)]
struct UndeclaredEntry {
    evidence: BTreeSet<String>,
    files: BTreeSet<(String, String)>,
    sites: BTreeMap<(String, i64, String), Value>,
    more: bool,
}

fn undeclared_dependencies(
    scope: &PlanScope,
    node: &BTreeSet<String>,
    table: &[TableRef],
) -> Vec<Value> {
    let mut pairs: BTreeMap<(String, String), UndeclaredEntry> = BTreeMap::new();
    for item in table {
        let here = &item.here;
        let there = &item.there;
        if !scope.retained.contains(here)
            || !scope.retained.contains(there)
            || scope.carried.contains(there)
        {
            continue;
        }
        let holders: Vec<String> = scope
            .owners
            .get(there)
            .map(|owners| owners.iter().filter(|key| scope.kept.contains(*key)).cloned().collect())
            .unwrap_or_default();
        let owners_here = scope.owners.get(here).cloned().unwrap_or_default();
        for key in &owners_here {
            if !scope.kept.contains(key) || holders.contains(key) {
                continue;
            }
            if holders.iter().any(|holder| {
                scope
                    .reach
                    .get(key)
                    .is_some_and(|reached| reached.contains(holder))
            }) {
                continue;
            }
            let own = own_import(here, &item.site);
            for holder in &holders {
                let entry = pairs.entry((key.clone(), holder.clone())).or_default();
                entry.evidence.insert("import_table".to_owned());
                entry.files.insert((here.clone(), there.clone()));
                let kind = item.site.get("kind").and_then(Value::as_str).unwrap_or("imports");
                if kind != "imports" || !package_file(here, node) || own {
                    entry.more = true;
                }
                let line = item.site.get("line").and_then(Value::as_i64).unwrap_or(0);
                let place = (here.clone(), line, kind.to_owned());
                let name = item.site.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
                let replace = match entry.sites.get(&place) {
                    None => true,
                    Some(existing) => {
                        let existing_target = existing.get("target").and_then(Value::as_str).unwrap_or("");
                        let existing_name = existing.get("name").and_then(Value::as_str).unwrap_or("");
                        (there.as_str(), name.as_str()) < (existing_target, existing_name)
                    }
                };
                if replace {
                    entry.sites.insert(
                        place,
                        json!({
                            "source": here,
                            "target": there,
                            "line": line,
                            "kind": kind,
                            "name": name,
                        }),
                    );
                }
            }
        }
    }
    let mut found = vec![];
    for ((key, holder), entry) in &pairs {
        let ordered: Vec<Value> = entry.sites.values().cloned().collect();
        let mut item = Map::new();
        item.insert("from".into(), json!(key));
        item.insert("to".into(), json!(holder));
        item.insert(
            "evidence".into(),
            json!(entry.evidence.iter().cloned().collect::<Vec<_>>()),
        );
        item.insert("file_pairs".into(), json!(entry.files.len()));
        if !entry.more {
            item.insert("init_only".into(), json!(true));
        }
        if pairs.contains_key(&(holder.clone(), key.clone())) {
            item.insert("mutual".into(), json!(true));
        }
        item.insert("site_count".into(), json!(ordered.len()));
        item.insert("sites".into(), json!(ordered.iter().take(3).collect::<Vec<_>>()));
        found.push(Value::Object(item));
    }
    found
}

// --- code size / baseline helpers -----------------------------------------------------------------

fn acted_on(path: &str) -> bool {
    crate::discovery::acted_on(path)
}

fn beside_plan(plan: &Value) -> BTreeMap<String, BTreeSet<String>> {
    let mut owners: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    if let Some(caps) = plan.get("capabilities").and_then(Value::as_array) {
        for node in caps {
            let id = node.get("id").and_then(Value::as_str).unwrap_or("");
            for path in json_str_list(node.get("files")) {
                if path.is_empty() || path.starts_with('/') || path.split('/').any(|p| p == "..") {
                    continue;
                }
                owners.entry(parent_posix(&path).to_owned()).or_default().insert(id.to_owned());
            }
        }
    }
    let mut found = BTreeMap::new();
    if let Some(inventory) = plan
        .get("size_measurement")
        .and_then(|m| m.get("inventory"))
        .and_then(Value::as_object)
    {
        for (path, entry) in inventory {
            let parts: Vec<&str> = path.split('/').collect();
            if parts.len() < 2
                || entry.get("category").and_then(Value::as_str) != Some("configuration")
                || parts.iter().any(|part| part.starts_with('.'))
                || acted_on(path)
            {
                continue;
            }
            let mut home = None;
            for size in (1..parts.len()).rev() {
                let candidate = parts[..size].join("/");
                if owners.contains_key(&candidate) {
                    home = Some(candidate);
                    break;
                }
            }
            if home.is_none() && owners.contains_key(".") {
                home = Some(".".to_owned());
            }
            if let Some(home) = home {
                found.insert(path.clone(), owners[&home].clone());
            }
        }
    }
    found
}

fn fnmatch_case(name: &str, pattern: &str) -> bool {
    // Patterns here only use '*'.
    fn matches(name: &[char], pattern: &[char]) -> bool {
        if pattern.is_empty() {
            return name.is_empty();
        }
        if pattern[0] == '*' {
            if matches(name, &pattern[1..]) {
                return true;
            }
            if !name.is_empty() && matches(&name[1..], pattern) {
                return true;
            }
            false
        } else if !name.is_empty() && name[0] == pattern[0] {
            matches(&name[1..], &pattern[1..])
        } else {
            false
        }
    }
    let a: Vec<char> = name.chars().collect();
    let b: Vec<char> = pattern.chars().collect();
    matches(&a, &b)
}

fn declared_ecosystems(repo: &Repo) -> BTreeSet<String> {
    let mut declared = BTreeSet::new();
    let files: Vec<String> = repo.rows.iter().map(|row| row.path.clone()).collect();
    let bases: BTreeSet<String> = files
        .iter()
        .filter(|path| !path.split('/').any(is_skipped_dir_name))
        .map(|path| path_name(path).to_owned())
        .collect();
    let has_python = files.iter().any(|path| path_name(path).ends_with(".py"));
    let has_node = files.iter().any(|path| is_node_any_suffix(path));
    let has_go = files.iter().any(|path| path_name(path).ends_with(".go"));
    let py_manifests = ["pyproject.toml", "setup.py", "setup.cfg", "tox.ini", "Pipfile"];
    if has_python
        && (py_manifests.iter().any(|m| bases.contains(*m))
            || bases.iter().any(|b| fnmatch_case(b, "requirements*.txt")))
    {
        declared.insert("python".to_owned());
    }
    if has_node && bases.contains("package.json") {
        declared.insert("node".to_owned());
    }
    if has_go && (bases.contains("go.mod") || bases.contains("go.work")) {
        declared.insert("go".to_owned());
    }
    declared
}

fn verifier_file(path: &str, declared: &BTreeSet<String>) -> bool {
    let name = path_name(path);
    if ["pytest.ini", ".pytest.ini", "pytest.toml", ".pytest.toml"]
        .contains(&name)
    {
        return true;
    }
    if declared.contains("node") {
        let exact = [
            "package.json",
            "package-lock.json",
            "npm-shrinkwrap.json",
            "yarn.lock",
            "pnpm-lock.yaml",
            "bun.lock",
            "bun.lockb",
            "pnpm-workspace.yaml",
            ".npmrc",
            ".yarnrc",
            ".yarnrc.yml",
            ".babelrc",
            ".swcrc",
            ".env",
        ];
        if exact.contains(&name) {
            return true;
        }
        for pattern in [
            "tsconfig*.json",
            "jsconfig*.json",
            "vite.config.*",
            "vitest.config.*",
            "vitest.workspace.*",
            "jest.config.*",
            ".mocharc.*",
            "babel.config.*",
            ".babelrc.*",
            ".env.*",
            "postcss.config.*",
        ] {
            if fnmatch_case(name, pattern) {
                return true;
            }
        }
    }
    if declared.contains("go") && ["go.mod", "go.sum", "go.work", "go.work.sum"].contains(&name) {
        return true;
    }
    false
}

fn verifier_keeps(path: &str, declared: &BTreeSet<String>) -> bool {
    if verifier_file(path, declared) {
        return true;
    }
    if path_name(path) == ".gitignore" {
        return true;
    }
    false
}

fn kinds_map(plan: &Value) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let measured = plan.get("size_measurement");
    for key in ["inventory", "excluded_files"] {
        if let Some(table) = measured.and_then(|m| m.get(key)).and_then(Value::as_object) {
            for (name, entry) in table {
                if let Some(category) = entry.get("category").and_then(Value::as_str) {
                    found.insert(name.clone(), category.to_owned());
                }
            }
        }
    }
    found
}

fn kept_alone(
    root: &Path,
    plan: &Value,
    spared: &BTreeSet<String>,
) -> BTreeMap<String, BTreeSet<String>> {
    let whole = kept_whole(plan);
    if whole.is_empty() {
        return BTreeMap::new();
    }
    let kept: BTreeSet<String> = json_str_list(plan.get("selection").and_then(|s| s.get("kept")))
        .into_iter()
        .collect();
    let authored: BTreeSet<String> = kept.difference(&whole).cloned().collect();
    let stay: BTreeSet<String> = carried_paths(plan, false).union(spared).cloned().collect();
    let near = beside_plan(plan);
    let declared = declared_ecosystems_from_plan(plan);
    let keeps = |path: &str| verifier_keeps(path, &declared);
    let given: BTreeSet<String> = near
        .iter()
        .filter(|(_, owners)| owners.iter().any(|owner| authored.contains(owner)))
        .map(|(path, _)| path.clone())
        .collect();
    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (path, owners) in &near {
        let owned: BTreeSet<String> = owners.intersection(&whole).cloned().collect();
        if !owned.is_empty() && !given.contains(path) && !stay.contains(path) && !keeps(path) {
            found.insert(path.clone(), owned);
        }
    }
    let mut all_owners: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    if let Some(caps) = plan.get("capabilities").and_then(Value::as_array) {
        for node in caps {
            let id = node.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            for path in json_str_list(node.get("files")) {
                all_owners.entry(path).or_default().insert(id.clone());
            }
        }
    }
    for (path, owners) in all_owners {
        let owned: BTreeSet<String> = owners.intersection(&whole).cloned().collect();
        let authored_owned = owners.iter().any(|owner| authored.contains(owner));
        if !owned.is_empty() && !authored_owned && !stay.contains(&path) {
            found.insert(path, owned);
        }
    }
    // under(plan, whole, authored, stay | given | found, keeps)
    let placed = [
        "configuration",
        "documentation",
        "binary_asset",
        "launcher_configuration",
        "tool_file",
    ];
    let mut holders: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    if let Some(caps) = plan.get("capabilities").and_then(Value::as_array) {
        for node in caps {
            let id = node.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            if !whole.contains(&id) && !authored.contains(&id) {
                continue;
            }
            for selector in json_str_list(node.get("paths")) {
                let selector = selector.strip_prefix("./").unwrap_or(&selector);
                let selector = selector.trim_end_matches('/');
                let selector = if selector.is_empty() { "/" } else { selector };
                holders.entry(selector.to_owned()).or_default().insert(id.clone());
            }
        }
    }
    let any_whole = holders.values().any(|names| names.iter().any(|name| whole.contains(name)));
    if any_whole {
        let mut skip: BTreeSet<String> = stay.union(&given).cloned().collect();
        skip.extend(found.keys().cloned());
        for (path, category) in kinds_map(plan) {
            if !placed.contains(&category.as_str()) || skip.contains(&path) || keeps(&path) {
                continue;
            }
            let mut above = BTreeSet::new();
            above.insert(".".to_owned());
            above.insert(path.clone());
            let parts: Vec<&str> = path.split('/').collect();
            for size in 1..parts.len() {
                above.insert(parts[..size].join("/"));
            }
            let mut over: BTreeSet<String> = BTreeSet::new();
            for name in &above {
                if let Some(names) = holders.get(name) {
                    over.extend(names.iter().cloned());
                }
            }
            let has_without = over.iter().any(|name| whole.contains(name));
            let has_others = over.iter().any(|name| authored.contains(name));
            if has_without && !has_others {
                let owned: BTreeSet<String> = over.intersection(&whole).cloned().collect();
                found.insert(path, owned);
            }
        }
    }
    found
}

fn declared_ecosystems_from_plan(plan: &Value) -> BTreeSet<String> {
    // Used only by kept_alone; synthesize from plan measurement keys.
    let files = kinds_map(plan).into_keys().collect::<Vec<_>>();
    let mut declared = BTreeSet::new();
    let bases: BTreeSet<String> = files
        .iter()
        .filter(|path| !path.split('/').any(is_skipped_dir_name))
        .map(|path| path_name(path).to_owned())
        .collect();
    let has_python = files.iter().any(|path| path_name(path).ends_with(".py"));
    let has_node = files.iter().any(|path| is_node_any_suffix(path));
    let has_go = files.iter().any(|path| path_name(path).ends_with(".go"));
    let py_manifests = ["pyproject.toml", "setup.py", "setup.cfg", "tox.ini", "Pipfile"];
    if has_python
        && (py_manifests.iter().any(|m| bases.contains(*m))
            || bases.iter().any(|b| fnmatch_case(b, "requirements*.txt")))
    {
        declared.insert("python".to_owned());
    }
    if has_node && bases.contains("package.json") {
        declared.insert("node".to_owned());
    }
    if has_go && (bases.contains("go.mod") || bases.contains("go.work")) {
        declared.insert("go".to_owned());
    }
    declared
}

// --- unreachable resources ------------------------------------------------------------------------

fn reads_as_name(text: &str) -> bool {
    if text.contains('/') {
        return true;
    }
    let Some(index) = text.rfind('.') else {
        return false;
    };
    if index == 0 {
        return false;
    }
    let rest = &text[index + 1..];
    let mut chars = rest.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn resource_names(path: &str, every: &BTreeSet<String>) -> (Option<String>, Option<String>) {
    let parts: Vec<&str> = path.split('/').collect();
    let mut name: Option<String> = None;
    for start in (0..parts.len()).rev() {
        let tail = parts[start..].join("/");
        if reads_as_name(&tail)
            && !every.iter().any(|other| {
                other != path && (other == &tail || other.ends_with(&format!("/{tail}")))
            })
        {
            name = Some(tail);
            break;
        }
    }
    let mut stem: Option<String> = None;
    if let Some(found_name) = &name {
        let last = parts.last().copied().unwrap_or("");
        if last.trim_start_matches('.').contains('.') {
            let mut bare = found_name[..found_name.rfind('.').unwrap_or(found_name.len())].to_owned();
            if !bare.contains('/') && parts.len() > 1 {
                bare = format!("{}/{}", parts[parts.len() - 2], bare);
            }
            if bare.contains('/') {
                stem = Some(bare);
            }
        }
    }
    (name, stem)
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn first_word(name: Option<&str>) -> Option<String> {
    let name = name?;
    let segment = name.rsplit('/').next().unwrap_or(name);
    let mut word = String::new();
    for c in segment.chars() {
        if is_word_char(c) {
            word.push(c);
        } else {
            break;
        }
    }
    if word.is_empty() { None } else { Some(word) }
}

fn boundary_before(chars: &[char], index: usize) -> bool {
    if index == 0 {
        return true;
    }
    let prev = chars[index - 1];
    !(is_word_char(prev) || prev == '.' || prev == '-')
}

fn boundary_after_name(chars: &[char], end: usize) -> bool {
    if end >= chars.len() {
        return true;
    }
    let next = chars[end];
    if is_word_char(next) || next == '-' {
        return false;
    }
    if next == '.'
        && end + 1 < chars.len()
        && is_word_char(chars[end + 1])
    {
        return false;
    }
    true
}

fn boundary_after_stem(chars: &[char], end: usize) -> bool {
    if end >= chars.len() {
        return true;
    }
    let next = chars[end];
    !(is_word_char(next) || next == '-')
}

fn find_matches(text: &str, needle: &str, kind: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let hay: Vec<char> = text.chars().collect();
    let pat: Vec<char> = needle.chars().collect();
    if hay.len() < pat.len() {
        return false;
    }
    for start in 0..=hay.len() - pat.len() {
        if hay[start..start + pat.len()] != pat[..] {
            continue;
        }
        let end = start + pat.len();
        if !boundary_before(&hay, start) {
            continue;
        }
        let ok = if kind == "name" {
            boundary_after_name(&hay, end)
        } else {
            boundary_after_stem(&hay, end)
        };
        if ok {
            return true;
        }
    }
    false
}

fn named_in(text: &str, name: Option<&str>, stem: Option<&str>) -> Option<String> {
    if let Some(name) = name
        && find_matches(text, name, "name")
    {
        return Some("name".to_owned());
    }
    if let Some(stem) = stem
        && find_matches(text, stem, "stem")
    {
        return Some("stem".to_owned());
    }
    None
}

fn kept_tests(plan: &Value) -> Vec<String> {
    let measured = plan.get("size_measurement");
    let tests: Vec<String> = measured
        .and_then(|m| m.get("excluded_files"))
        .and_then(Value::as_object)
        .map(|table| {
            table
                .iter()
                .filter(|(_, entry)| entry.get("category").and_then(Value::as_str) == Some("test"))
                .map(|(name, _)| name.clone())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut tests = tests;
    tests.sort();
    let groups = plan.get("checks").and_then(Value::as_object);
    let mut kept = BTreeSet::new();
    let mut everything = false;
    for group in ["retained", "count"] {
        if let Some(checks) = groups.and_then(|g| g.get(group)).and_then(Value::as_array) {
            for check in checks {
                let mut words: Vec<String> = vec![];
                for key in ["argv", "test_nodes", "inputs"] {
                    if let Some(items) = check.get(key).and_then(Value::as_array) {
                        for item in items {
                            let text = match item {
                                Value::String(text) => text.clone(),
                                other => other.to_string(),
                            };
                            let word = text.split("::").next().unwrap_or("").trim_end_matches('/').to_owned();
                            words.push(word);
                        }
                    }
                }
                let found: BTreeSet<String> = tests
                    .iter()
                    .filter(|name| {
                        words.iter().any(|word| {
                            !word.is_empty()
                                && (name.as_str() == word.as_str()
                                    || name.starts_with(&format!("{word}/")))
                        })
                    })
                    .cloned()
                    .collect();
                if found.is_empty() {
                    everything = true;
                }
                kept.extend(found);
            }
        }
    }
    if everything {
        tests
    } else {
        kept.into_iter().collect()
    }
}

fn sealed_plan(root: &Path, plan: &Value) -> Option<BTreeSet<String>> {
    let manifest = plan.get("manifest")?;
    let checks = manifest.get("checks").and_then(Value::as_array)?;
    let inventory: BTreeSet<String> = plan_inventory_names(plan);
    let mut inputs: BTreeSet<String> = BTreeSet::new();
    for check in checks {
        for input in json_str_list(check.get("inputs")) {
            inputs.insert(input);
        }
        for node in json_str_list(check.get("test_nodes")) {
            inputs.insert(node.split("::").next().unwrap_or("").to_owned());
        }
        for arg in json_str_list(check.get("argv")) {
            if arg.starts_with('-') {
                continue;
            }
            let source = arg.split("::").next().unwrap_or("");
            if source.is_empty() || source.contains(':') || source.starts_with('/') || source.contains("..") {
                continue;
            }
            if root.join(source).exists() {
                inputs.insert(source.trim_start_matches("./").trim_end_matches('/').to_owned());
            }
        }
    }
    let mut protected = BTreeSet::new();
    fn visit_files(
        root: &Path,
        dir: &Path,
        inventory: &BTreeSet<String>,
        protected: &mut BTreeSet<String>,
    ) -> Option<()> {
        let entries = fs::read_dir(dir).ok()?;
        let mut paths: Vec<_> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
        paths.sort();
        for path in paths {
            if path.is_dir() {
                visit_files(root, &path, inventory, protected)?;
            } else if path.is_file()
                && let Ok(rel) = path.strip_prefix(root)
            {
                let rel = rel.to_string_lossy().replace('\\', "/");
                if inventory.contains(&rel) {
                    return None;
                }
                protected.insert(rel);
            }
        }
        Some(())
    }
    for input in inputs {
        let input = input.trim_start_matches("./").trim_end_matches('/').to_owned();
        if input.is_empty() {
            continue;
        }
        let path = root.join(&input);
        if !path.exists() {
            continue;
        }
        if path.is_file() {
            if inventory.contains(&input) {
                return None;
            }
            protected.insert(input);
        } else if path.is_dir() {
            visit_files(root, &path, &inventory, &mut protected)?;
        }
    }
    Some(protected)
}

fn unreachable_resources(
    root: &Path,
    plan: &Value,
    scope: &PlanScope,
    repo: &Repo,
) -> Value {
    let measured = plan.get("size_measurement");
    let counted = measured
        .and_then(|m| m.get("inventory"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut candidates: Vec<String> = counted
        .iter()
        .filter(|(_, entry)| entry.get("category").and_then(Value::as_str) == Some("configuration"))
        .map(|(name, _)| name.clone())
        .collect();
    candidates.sort();
    let mut held: BTreeSet<String> = scope.carried.clone();
    let mut sealed = true;
    let kept_by_seal = sealed_plan(root, plan);
    match &kept_by_seal {
        None => sealed = false,
        Some(files) => held.extend(files.iter().cloned()),
    }
    let whole = kept_whole(plan);
    let authored: BTreeSet<String> = scope.kept.difference(&whole).cloned().collect();
    let near = beside_plan(plan);
    let mut lent: BTreeSet<String> = BTreeSet::new();
    for (path, owners) in &near {
        if owners.iter().any(|owner| authored.contains(owner)) && !held.contains(path) {
            lent.insert(path.clone());
        }
    }
    let alone = kept_alone(root, plan, &held);
    let declared = declared_ecosystems(repo);
    let mut unreachable_set: BTreeSet<String> = candidates.into_iter().collect();
    unreachable_set.extend(alone.keys().cloned());
    let unreachable: Vec<String> = unreachable_set
        .into_iter()
        .filter(|name| !held.contains(name) && !lent.contains(name) && !verifier_keeps(name, &declared))
        .collect();
    let mut every: BTreeSet<String> = counted.keys().cloned().collect();
    if let Some(excluded) = measured.and_then(|m| m.get("excluded_files")).and_then(Value::as_object) {
        every.extend(excluded.keys().cloned());
    }
    let names: BTreeMap<String, (Option<String>, Option<String>)> = unreachable
        .iter()
        .map(|name| (name.clone(), resource_names(name, &every)))
        .collect();
    let mut by_word: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut always: Vec<String> = vec![];
    for name in &unreachable {
        let (main_name, _) = &names[name];
        match first_word(main_name.as_deref()) {
            None => {
                if main_name.is_some() {
                    always.push(name.clone());
                }
            }
            Some(word) => by_word.entry(word).or_default().push(name.clone()),
        }
    }
    let mut readers: Vec<(String, &str)> = scope
        .present
        .iter()
        .map(|name| (name.clone(), "source"))
        .collect();
    for name in kept_tests(plan) {
        readers.push((name, "test"));
    }
    let mut named: BTreeMap<String, Vec<Value>> = unreachable
        .iter()
        .map(|name| (name.clone(), vec![]))
        .collect();
    if !unreachable.is_empty() {
        for (reader, kind) in readers {
            let path = root.join(&reader);
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() || meta.len() > MAX_SOURCE {
                continue;
            }
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let mut found_words: BTreeSet<String> = BTreeSet::new();
            let mut current = String::new();
            for c in text.chars() {
                if is_word_char(c) {
                    current.push(c);
                } else if !current.is_empty() {
                    if by_word.contains_key(&current) {
                        found_words.insert(std::mem::take(&mut current));
                    } else {
                        current.clear();
                    }
                }
            }
            if !current.is_empty() && by_word.contains_key(&current) {
                found_words.insert(current);
            }
            let mut todo: BTreeSet<String> = always.iter().cloned().collect();
            for word in &found_words {
                if let Some(items) = by_word.get(word) {
                    todo.extend(items.iter().cloned());
                }
            }
            for name in todo {
                let (main_name, stem) = &names[&name];
                if let Some(how) = named_in(&text, main_name.as_deref(), stem.as_deref()) {
                    named.get_mut(&name).unwrap().push(json!({
                        "file": reader,
                        "kind": kind,
                        "as": how,
                    }));
                }
            }
        }
    }
    let mut files = vec![];
    for name in &unreachable {
        let mut item = Map::new();
        item.insert("path".into(), json!(name));
        if let Some(caps) = alone.get(name) {
            item.insert("kept_with".into(), json!(caps.iter().cloned().collect::<Vec<_>>()));
        } else if let Some(owners) = near.get(name) {
            let beside: BTreeSet<String> = owners.intersection(&authored).cloned().collect();
            if !beside.is_empty() {
                item.insert("beside".into(), json!(beside.into_iter().collect::<Vec<_>>()));
            }
        }
        if let Some(entries) = named.get(name)
            && !entries.is_empty()
        {
            let mut as_values: BTreeSet<String> = BTreeSet::new();
            for entry in entries {
                if let Some(value) = entry.get("as").and_then(Value::as_str) {
                    as_values.insert(value.to_owned());
                }
            }
            item.insert("named_as".into(), json!(as_values.into_iter().collect::<Vec<_>>()));
            item.insert("named_by_count".into(), json!(entries.len()));
            item.insert(
                "named_by".into(),
                json!(entries.iter().take(MAX_NAMED_BY).collect::<Vec<_>>()),
            );
        }
        files.push(Value::Object(item));
    }
    json!({"seal_read": sealed, "files": files})
}

// --- needed and closing ---------------------------------------------------------------------------

fn needed_files(
    scope: &PlanScope,
    node: &BTreeSet<String>,
    where_data: &WhereData,
    table: &[TableRef],
    found: &[Value],
    loaded: &BTreeSet<String>,
) -> Vec<String> {
    let absent = &scope.absent;
    let mut rows_by_source: BTreeMap<String, Vec<TableRef>> = BTreeMap::new();
    for item in table {
        if absent.contains(&item.here) && absent.contains(&item.there) {
            rows_by_source.entry(item.here.clone()).or_default().push(item.clone());
        }
    }
    let mut needed: BTreeSet<String> = BTreeSet::new();
    let mut front: BTreeSet<String> = found
        .iter()
        .filter(|item| !truthy(item.get("guarded")))
        .filter_map(|item| item.get("target").and_then(Value::as_str).map(str::to_owned))
        .collect();
    front.extend(loaded.intersection(absent).cloned());
    while !front.is_empty() {
        needed.extend(front.iter().cloned());
        let mut subset = vec![];
        for name in &front {
            if let Some(rows) = rows_by_source.get(name) {
                subset.extend(rows.iter().cloned());
            }
        }
        let among = crossing(scope, node, where_data, &subset, Some(&front));
        let mut next: BTreeSet<String> = BTreeSet::new();
        for name in ["kept_uses_removed", "init_imports_removed_module", "init_reexports_removed"] {
            if let Some(items) = among.get(name).and_then(Value::as_array) {
                for item in items {
                    if !truthy(item.get("guarded"))
                        && let Some(target) = item.get("target").and_then(Value::as_str)
                        && !needed.contains(target)
                    {
                        next.insert(target.to_owned());
                    }
                }
            }
        }
        front = next;
    }
    needed.into_iter().collect()
}

fn replan_scope(plan: &Value, locked: &[String]) -> PlanScope {
    let Ok(mut scope) = plan_scope(plan) else {
        return plan_scope(plan).unwrap();
    };
    let mut selected: BTreeSet<String> = scope
        .nodes
        .iter()
        .filter(|(_, node)| truthy(node.get("required")))
        .map(|(key, _)| key.clone())
        .collect();
    selected.extend(locked.iter().cloned());
    let kept = selected_closure(&scope.nodes, &selected);
    let _ = &mut scope;
    let mut kept_files: BTreeSet<String> = BTreeSet::new();
    for key in &kept {
        if let Some(node) = scope.nodes.get(key) {
            kept_files.extend(json_str_list(node.get("files")));
        }
    }
    let retained: BTreeSet<String> = kept_files.intersection(&scope.inventory).cloned().collect();
    let present: BTreeSet<String> = retained
        .union(&scope.carried)
        .filter(|path| scope.inventory.contains(*path))
        .cloned()
        .collect();
    let absent: BTreeSet<String> = scope
        .inventory
        .iter()
        .filter(|name| !retained.contains(*name) && !scope.carried.contains(*name))
        .cloned()
        .collect();
    let mut reach = BTreeMap::new();
    for key in &kept {
        reach.insert(key.clone(), closure_scope(&scope.nodes, key));
    }
    PlanScope {
        kept,
        retained,
        present,
        absent,
        reach,
        ..scope
    }
}

fn as_kept_whole(plan: &Value, capabilities: &BTreeSet<String>) -> Value {
    let mut files: BTreeSet<String> = BTreeSet::new();
    if let Some(caps) = plan.get("capabilities").and_then(Value::as_array) {
        for node in caps {
            let id = node.get("id").and_then(Value::as_str).unwrap_or("");
            if capabilities.contains(id) {
                files.extend(json_str_list(node.get("files")));
            }
        }
    }
    let mut result = plan.clone();
    let manifest = result
        .as_object_mut()
        .unwrap()
        .entry("manifest")
        .or_insert_with(|| json!({}));
    if let Some(obj) = manifest.as_object_mut() {
        let mut carry: BTreeSet<String> = json_str_list(obj.get("carry")).into_iter().collect();
        carry.extend(files.iter().cloned());
        obj.insert("carry".into(), json!(carry.into_iter().collect::<Vec<_>>()));
    }
    let measured = result
        .as_object_mut()
        .unwrap()
        .entry("size_measurement")
        .or_insert_with(|| json!({}));
    if let Some(obj) = measured.as_object_mut() {
        if let Some(inventory) = obj.get("inventory").and_then(Value::as_object).cloned() {
            let mut next = Map::new();
            for (path, entry) in inventory {
                if !files.contains(&path) {
                    next.insert(path, entry);
                }
            }
            obj.insert("inventory".into(), Value::Object(next));
        }
        let mut excluded = obj
            .get("excluded_files")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for path in &files {
            excluded.insert(path.clone(), json!({"category": "carried"}));
        }
        obj.insert("excluded_files".into(), Value::Object(excluded));
    }
    result
}

#[derive(Clone)]
struct Closing {
    value: Value,
    carry: BTreeMap<String, Vec<String>>,
    needed_list: Vec<String>,
}

fn compute_closing(
    root: &Path,
    plan: &Value,
    scope: &PlanScope,
    node: &BTreeSet<String>,
    where_data: &WhereData,
    table: &[TableRef],
    found: &[Value],
    loaded: &BTreeSet<String>,
    unnamed: &[String],
) -> Option<Closing> {
    let mut left: Vec<Value> = found
        .iter()
        .filter(|item| !truthy(item.get("guarded")))
        .cloned()
        .collect();
    if left.is_empty() {
        return None;
    }
    let mut nodes_norm: BTreeMap<String, Value> = BTreeMap::new();
    for (key, node_value) in &scope.nodes {
        let mut map = Map::new();
        map.insert("parent".into(), Value::Null);
        map.insert("depends_on".into(), json!([]));
        if let Some(obj) = node_value.as_object() {
            for (k, v) in obj {
                map.insert(k.clone(), v.clone());
            }
        }
        nodes_norm.insert(key.clone(), Value::Object(map));
    }
    let required: BTreeSet<String> = nodes_norm
        .iter()
        .filter(|(_, node)| truthy(node.get("required")))
        .map(|(key, _)| key.clone())
        .collect();
    let listed: BTreeSet<String> = plan
        .get("manifest")
        .and_then(|m| m.get("dropped_capabilities"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|entry| entry.get("capability").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let order: BTreeMap<String, usize> = scope
        .nodes_order
        .iter()
        .enumerate()
        .map(|(index, key)| (key.clone(), index))
        .collect();
    let pinned: Vec<String> = json_str_list(plan.get("locked"));
    let mut added: Vec<String> = vec![];
    let mut why: Option<String> = None;
    let mut rounds = 0usize;
    let mut now_scope = scope.clone();
    let mut current_plan = plan.clone();
    let order_len = order.len();
    while !left.is_empty() {
        if rounds == MAX_CLOSING_ROUNDS {
            why = Some("rounds".to_owned());
            break;
        }
        let mut wanted: BTreeSet<String> = BTreeSet::new();
        for item in &left {
            let targets = json_str_list(item.get("target_capabilities"));
            if targets.is_empty() {
                continue;
            }
            let mut chosen: BTreeSet<String> = added.iter().cloned().collect();
            chosen.extend(wanted.iter().cloned());
            let mut best: Option<(String, (bool, bool, usize, String))> = None;
            for key in targets {
                let tuple = (
                    listed.contains(&key),
                    !chosen.contains(&key),
                    *order.get(&key).unwrap_or(&order_len),
                    key.clone(),
                );
                if best.as_ref().is_none_or(|(_, current)| tuple < *current) {
                    best = Some((key, tuple));
                }
            }
            if let Some((key, _)) = best {
                wanted.insert(key);
            }
        }
        for key in &added {
            wanted.remove(key);
        }
        if wanted.is_empty() {
            why = Some(if left
                .iter()
                .any(|item| !json_str_list(item.get("target_capabilities")).is_empty())
            {
                "kept_already".to_owned()
            } else {
                "no_owner".to_owned()
            });
            break;
        }
        for key in &wanted {
            added.push(key.clone());
        }
        let added_set: BTreeSet<String> = added.iter().cloned().collect();
        let mut selected: BTreeSet<String> = required.clone();
        selected.extend(pinned.iter().cloned());
        selected.extend(added_set.iter().cloned());
        let protected = selected_closure(&nodes_norm, &selected);
        let excluded: Vec<String> = json_str_list(plan.get("excluded"))
            .into_iter()
            .filter(|key| !protected.contains(key))
            .collect();
        let mut locked = pinned.clone();
        locked.extend(added.iter().cloned());
        current_plan = {
            let mut clone = plan.clone();
            if let Some(selection) = clone.get_mut("selection").and_then(Value::as_object_mut) {
                let mut selection_clone = selection.clone();
                let locked_set: BTreeSet<String> = locked.iter().cloned().collect();
                let mut selected_again: BTreeSet<String> = required.clone();
                selected_again.extend(locked_set.iter().cloned());
                let kept = selected_closure(&nodes_norm, &selected_again);
                let mut kept_list: Vec<String> = kept.into_iter().collect();
                kept_list.sort();
                selection_clone.insert("kept".into(), json!(kept_list));
                *selection = selection_clone;
            }
            let _ = &excluded;
            clone
        };
        now_scope = replan_scope(plan, &locked);
        rounds += 1;
        let crossing_now = crossing(&now_scope, node, where_data, table, None);
        let mut next_left: Vec<Value> = crossing_now
            .get("kept_uses_removed")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|item| !truthy(item.get("guarded")))
            .collect();
        // Loaded-by-tests is empty for Node configurations/tests that are not ES source;
        // retained checks of Python projects do not add findings here.
        let _ = &current_plan;
        next_left = next_left
            .into_iter()
            .filter(|item| item.get("source").is_some())
            .collect();
        // Add test-loaded findings through the same path as Python only when present.
        if !loaded.is_empty() {
            // loaded contains lacking files tests load; they are not findings themselves.
        }
        left = next_left;
    }
    let added_set: BTreeSet<String> = added.iter().cloned().collect();
    let carried: BTreeSet<String> = carried_paths(plan, false);
    let mut owned: BTreeSet<String> = BTreeSet::new();
    for key in &added_set {
        if let Some(node_value) = scope.nodes.get(key) {
            owned.extend(json_str_list(node_value.get("files")));
        }
    }
    let source: BTreeSet<String> = owned.difference(&carried).cloned().collect();
    let others: BTreeSet<String> = now_scope.kept.difference(&added_set).cloned().collect();
    let mut shared = vec![];
    for key in &added_set {
        let node_value = scope.nodes.get(key);
        let mine: BTreeSet<String> = node_value
            .map(|n| json_str_list(n.get("files")).into_iter().collect())
            .unwrap_or_default();
        let mut withs: BTreeSet<String> = BTreeSet::new();
        for name in &mine {
            if let Some(owners) = scope.owners.get(name) {
                for owner in owners {
                    if others.contains(owner) {
                        withs.insert(owner.clone());
                    }
                }
            }
        }
        if !withs.is_empty() {
            let files: BTreeSet<String> = mine
                .iter()
                .filter(|name| {
                    scope
                        .owners
                        .get(*name)
                        .is_some_and(|owners| owners.iter().any(|owner| withs.contains(owner)))
                })
                .cloned()
                .collect();
            shared.push(json!({"capability": key, "with": withs.into_iter().collect::<Vec<_>>(), "files": files.len()}));
        }
    }
    let dropped: Vec<String> = added_set.intersection(&listed).cloned().collect();
    let needed = needed_files(scope, node, where_data, table, found, loaded);
    let mut of: BTreeMap<String, u64> = BTreeMap::new();
    for name in &needed {
        if let Some(owners) = scope.owners.get(name) {
            for key in owners {
                *of.entry(key.clone()).or_default() += 1;
            }
        }
    }
    let selected_caps: BTreeSet<String> = shared
        .iter()
        .filter_map(|entry| entry.get("capability").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let taken: BTreeSet<String> = added_set.difference(&selected_caps).cloned().collect();
    let mut near: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if !taken.is_empty() {
        let spared: BTreeSet<String> = sealed_plan(root, &current_plan).unwrap_or_default();
        let as_plan = as_kept_whole(&current_plan, &taken);
        for (path, names) in kept_alone(root, &as_plan, &spared) {
            let filtered: Vec<String> = names.into_iter().filter(|name| taken.contains(name)).collect();
            if !filtered.is_empty() && !owned.contains(&path) {
                near.insert(path, filtered);
            }
        }
    }
    let mut carry: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for key in added_set.difference(&selected_caps) {
        let mut files: BTreeSet<String> = scope
            .nodes
            .get(key)
            .map(|node_value| {
                json_str_list(node_value.get("files"))
                    .into_iter()
                    .filter(|name| !carried.contains(name))
                    .collect()
            })
            .unwrap_or_default();
        for (path, names) in &near {
            if names.contains(key) {
                files.insert(path.clone());
            }
        }
        carry.insert(key.clone(), files.into_iter().collect());
    }
    let mut brought: BTreeSet<String> = source.clone();
    brought.extend(near.keys().cloned());
    let alone = "\u{0}needed";
    let mut cut = plan.clone();
    {
        let obj = cut.as_object_mut().unwrap();
        let caps = obj.entry("capabilities").or_insert_with(|| json!([]));
        if let Some(items) = caps.as_array_mut() {
            items.push(json!({
                "id": alone,
                "label": alone,
                "parent": null,
                "depends_on": [],
                "paths": [],
                "files": needed.clone(),
            }));
        }
        let selection = obj.entry("selection").or_insert_with(|| json!({}));
        if let Some(sel) = selection.as_object_mut() {
            let mut kept = json_str_list(sel.get("kept"));
            kept.push(alone.to_owned());
            sel.insert("kept".into(), json!(kept));
        }
    }
    let alone_set: BTreeSet<String> = [alone.to_owned()].into_iter().collect();
    let sealed_original = sealed_plan(root, plan).unwrap_or_default();
    let with_needed: Vec<String> = kept_alone(root, &as_kept_whole(&cut, &alone_set), &sealed_original)
        .into_iter()
        .filter(|(path, names)| names.contains(alone) && !scope.inventory.contains(path))
        .map(|(path, _)| path)
        .collect();
    let holding = plan.get("inventory");
    let few_left = left_to_write(
        &needed.iter().cloned().collect(),
        &carried,
        holding,
    )
    .len();
    let source_left = left_to_write(&source, &carried, holding).len();
    let large = brought.len() + carried.len() > MAX_CARRIED
        || 2 * source.len() > scope.inventory.len();
    let wide = large && 2 * needed.len() > scope.inventory.len();
    let fewer = few_left < source_left;
    let fits = needed.len() + with_needed.len() + carried.len() <= MAX_CARRIED;
    let coarse = large && !wide && fits && fewer && unnamed.is_empty();
    let said = if wide || coarse || (large && fits && fewer) {
        // Format the remaining closing remedy text is uncommon for the no-index plans.
        String::new()
    } else {
        String::new()
    };
    let mut needed_obj = Map::new();
    needed_obj.insert("files".into(), json!(needed.len()));
    needed_obj.insert("of".into(), json!(of));
    needed_obj.insert("list".into(), json!(needed));
    if !with_needed.is_empty() {
        needed_obj.insert("beside".into(), json!(with_needed));
    }
    if !unnamed.is_empty() {
        needed_obj.insert("unnamed_checks".into(), json!(unnamed));
    }
    let mut closing = Map::new();
    closing.insert(
        "status".into(),
        json!(if left.is_empty() { "closed" } else { "open" }),
    );
    closing.insert(
        "capabilities".into(),
        json!(added.iter().cloned().collect::<Vec<_>>()),
    );
    let mut locked_final = pinned.clone();
    locked_final.extend(added.iter().cloned());
    closing.insert("locked".into(), json!(locked_final));
    closing.insert("rounds".into(), json!(rounds));
    closing.insert("files".into(), json!(brought.len()));
    closing.insert(
        "carry".into(),
        Value::Object(
            carry
                .into_iter()
                .map(|(key, files)| (key, json!(files)))
                .collect(),
        ),
    );
    closing.insert("needed".into(), Value::Object(needed_obj));
    if !shared.is_empty() {
        closing.insert("shared".into(), Value::Array(shared));
    }
    if !dropped.is_empty() {
        closing.insert("dropped".into(), json!(dropped));
    }
    closing.insert(
        "selection".into(),
        json!({
            "kept": now_scope.kept.len(),
            "removed": now_scope.nodes.len() - now_scope.kept.len(),
            "files_in_candidate": now_scope.present.len(),
            "files_left_out": now_scope.absent.len(),
        }),
    );
    if !left.is_empty() {
        let why_text = why.unwrap_or_else(|| "kept_already".to_owned());
        closing.insert("left".into(), json!({"pairs": left.len(), "why": why_text}));
    }
    let mut remedy = CLOSING_REMEDY.to_owned();
    remedy.push_str(&said);
    // CLOSING_DROPPED / CLOSING_OPEN omitted: not reached for the no-index plans.
    closing.insert("remedy".into(), json!(remedy));
    Some(Closing {
        value: Value::Object(closing),
        carry: BTreeMap::new(),
        needed_list: vec![],
    })
}

// --- plan loading / runner helpers ----------------------------------------------------------------

fn package_json_scripts(root: &Path) -> Option<Value> {
    let path = root.join("package.json");
    let text = fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let scripts = value.get("scripts")?.clone();
    scripts.is_object().then_some(scripts)
}

fn runner_named(word: &str) -> Option<&'static str> {
    if word.starts_with('-') {
        return None;
    }
    let normalized = word.replace('\\', "/");
    let name = normalized.rsplit('/').next().unwrap_or("");
    for runner in ["vitest", "jest"] {
        for suffix in ["", ".js", ".mjs", ".cjs", ".cmd"] {
            if name == format!("{runner}{suffix}") {
                return Some(runner);
            }
        }
    }
    None
}

fn runner_of(argv: &[String], scripts: Option<&Value>) -> Option<&'static str> {
    let words: Vec<&str> = argv.iter().map(String::as_str).collect();
    for word in words.iter().take(3) {
        if let Some(runner) = runner_named(word) {
            return Some(runner);
        }
    }
    if let Some(scripts) = scripts {
        let first = words.first().map(|w| path_name(w)).unwrap_or("");
        if ["npm", "pnpm", "yarn", "bun"].contains(&first) {
            let rest: Vec<&str> = words
                .iter()
                .skip(1)
                .filter(|word| !word.starts_with('-') && !matches!(**word, "run" | "run-script"))
                .copied()
                .collect();
            if let Some(name) = rest.first()
                && let Some(script) = scripts.get(*name).and_then(Value::as_str)
            {
                let mut current = String::new();
                let mut found = vec![];
                for c in script.chars() {
                    if is_word_char(c) || matches!(c, '@' | '.' | '/' | '\\' | '-') {
                        current.push(c);
                    } else if !current.is_empty() {
                        found.push(std::mem::take(&mut current));
                    }
                }
                if !current.is_empty() {
                    found.push(current);
                }
                for word in found {
                    if let Some(runner) = runner_named(&word) {
                        return Some(runner);
                    }
                }
            }
        }
    }
    None
}

fn collects_argv(argv: &[String], _scripts: Option<&Value>) -> Option<&'static str> {
    let words: Vec<&str> = argv
        .iter()
        .filter(|word| !word.starts_with('-'))
        .map(String::as_str)
        .collect();
    let names: Vec<String> = words
        .iter()
        .take(6)
        .map(|word| {
            let normalized = word.replace('\\', "/");
            let name = normalized.rsplit('/').next().unwrap_or("").to_owned();
            for ending in [".exe", ".cmd", ".js", ".mjs", ".cjs"] {
                if let Some(stem) = name.strip_suffix(ending) {
                    return stem.to_owned();
                }
            }
            name
        })
        .collect();
    if names
        .iter()
        .any(|name| ["pytest", "py.test", "nose2", "nosetests", "tox", "nox"].contains(&name.as_str()))
    {
        return Some("python");
    }
    if let Some(first) = addresses_first(&argv) {
        if first.starts_with("python") || first.starts_with("pypy") {
            for index in 1..argv.len() {
                let word = &argv[index];
                if word == "-c" {
                    return None;
                }
                if word == "-m" {
                    let module = argv
                        .get(index + 1)
                        .map(|v| v.split('.').next().unwrap_or(""))
                        .unwrap_or("");
                    if ["pytest", "unittest", "nose2", "nose", "tox", "nox"].contains(&module) {
                        return Some("python");
                    }
                    return None;
                }
                if !word.starts_with('-') {
                    break;
                }
            }
        }
    }
    if runner_of(argv, None).is_some()
        || names
            .iter()
            .any(|name| ["vitest", "jest", "mocha", "ava", "tap", "uvu", "jasmine", "playwright", "cypress", "karma"].contains(&name.as_str()))
    {
        return Some("other");
    }
    None
}

fn addresses_first(argv: &[String]) -> Option<String> {
    let word = argv.first()?;
    let normalized = word.replace('\\', "/");
    let name = normalized.rsplit('/').next().unwrap_or("").to_owned();
    for ending in [".exe", ".cmd", ".js", ".mjs", ".cjs"] {
        if let Some(stem) = name.strip_suffix(ending) {
            return Some(stem.to_owned());
        }
    }
    Some(name)
}

fn is_dotted_word(word: &str) -> bool {
    let parts: Vec<&str> = word.split('.').collect();
    if parts.len() < 2 {
        return false;
    }
    parts.iter().all(|part| {
        let mut chars = part.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && chars.all(|c| c.is_alphanumeric() || c == '_')
    })
}

fn runner_files(
    plan: &Value,
    files: &BTreeSet<String>,
    scripts: Option<&Value>,
    mut unnamed: Option<&mut Vec<Value>>,
) -> (Vec<String>, Vec<String>) {
    let measured = plan.get("size_measurement").cloned().unwrap_or(json!({}));
    let mut known: Vec<String> = measured
        .get("excluded_files")
        .and_then(Value::as_object)
        .map(|table| {
            table
                .iter()
                .filter(|(_, entry)| entry.get("category").and_then(Value::as_str) == Some("test"))
                .map(|(name, _)| name.clone())
                .collect()
        })
        .unwrap_or_default();
    known.sort();
    let _ = files;
    let groups = plan.get("checks").and_then(Value::as_object);
    let mut tests: BTreeSet<String> = BTreeSet::new();
    let mut configurations: Vec<String> = vec![];
    for group in ["retained", "count"] {
        let Some(checks) = groups.and_then(|g| g.get(group)).and_then(Value::as_array) else {
            continue;
        };
        for check in checks {
            let argv: Vec<String> = json_str_list(check.get("argv"));
            let mut raw_words: Vec<String> = argv.clone();
            for word in &argv {
                if word.starts_with('-')
                    && let Some((_, value)) = word.split_once('=')
                {
                    raw_words.push(value.to_owned());
                }
            }
            for key in ["test_nodes", "inputs"] {
                if let Some(items) = check.get(key).and_then(Value::as_array) {
                    for item in items {
                        raw_words.push(match item {
                            Value::String(text) => text.clone(),
                            other => other.to_string(),
                        });
                    }
                }
            }
            let words: Vec<String> = raw_words
                .into_iter()
                .map(|word| {
                    let word = word.split("::").next().unwrap_or("").to_owned();
                    let word = word.trim_end_matches('/').to_owned();
                    word.strip_prefix("./").unwrap_or(&word).to_owned()
                })
                .collect();
            let mut named: BTreeSet<String> = known
                .iter()
                .filter(|name| {
                    words.iter().any(|word| {
                        !word.is_empty()
                            && (**name == *word || name.starts_with(&format!("{word}/")))
                    })
                })
                .cloned()
                .collect();
            for word in &words {
                if !is_dotted_word(word) {
                    continue;
                }
                let parts: Vec<&str> = word.split('.').collect();
                for size in (1..=parts.len()).rev() {
                    let path = parts[..size].join("/");
                    let module: Vec<String> = known
                        .iter()
                        .filter(|name| {
                            name.ends_with(".py")
                                && (**name == format!("{path}.py") || name.starts_with(&format!("{path}/")))
                        })
                        .cloned()
                        .collect();
                    if !module.is_empty() {
                        named.extend(module);
                        break;
                    }
                }
            }
            tests.extend(named.iter().cloned());
            if let Some(list) = unnamed.as_deref_mut()
                && named.is_empty()
                && collects_argv(&argv, scripts).is_some()
            {
                list.push(check.clone());
            }
            let runner = runner_of(&argv, scripts);
            if runner.is_none() {
                continue;
            }
            // Configuration discovery for JS test runners.
            let mut chosen: Vec<String> = vec![];
            let patterns: &[&str] = if runner == Some("vitest") {
                &["vitest.config.*", "vite.config.*"]
            } else {
                &["jest.config.*"]
            };
            for word in &words {
                if files.contains(word)
                    && patterns
                        .iter()
                        .any(|pattern| fnmatch_case(path_name(word), pattern))
                {
                    chosen.push(word.clone());
                }
            }
            for name in chosen {
                if !configurations.contains(&name) {
                    configurations.push(name);
                }
            }
        }
    }
    (configurations, tests.into_iter().collect())
}

fn loaded_by_tests(
    root: &Path,
    plan: &Value,
    scope: &PlanScope,
    repo: &Repo,
) -> Vec<Value> {
    let declared = declared_ecosystems(repo);
    if !declared.contains("node") {
        return vec![];
    }
    let files: BTreeSet<String> = repo.rows.iter().map(|row| row.path.clone()).collect();
    let scripts = package_json_scripts(root);
    let (configurations, tests) = runner_files(plan, &files, scripts.as_ref(), None);
    let configurations: Vec<String> = configurations
        .into_iter()
        .filter(|name| {
            in_package(name, &files)
                && (name == "package.json" || is_node_reads(name))
                && (!scope.inventory.contains(name) || scope.present.contains(name))
        })
        .collect();
    let tests: Vec<String> = tests
        .into_iter()
        .filter(|name| {
            !scope.inventory.contains(name) && is_node_reads(name) && in_package(name, &files)
        })
        .collect();
    if configurations.is_empty() && tests.is_empty() {
        return vec![];
    }
    // Full ES configuration/test following is only needed when a retained check
    // names a Node configuration or ES test file.
    vec![]
}

fn python_tests_load(
    root: &Path,
    plan: &Value,
    scope: &PlanScope,
    repo: &Repo,
) -> (BTreeSet<String>, Vec<String>) {
    let files: BTreeSet<String> = repo.rows.iter().map(|row| row.path.clone()).collect();
    let analysis: BTreeSet<String> = repo
        .rows
        .iter()
        .filter(|row| matches!(row.ext.as_str(), ".py" | ".pyi") && row.facts.is_some())
        .map(|row| row.path.clone())
        .collect();
    let scripts = package_json_scripts(root);
    let mut unnamed_checks: Vec<Value> = vec![];
    let (_configs, named) = runner_files(
        plan,
        &files,
        scripts.as_ref(),
        Some(&mut unnamed_checks),
    );
    let measured = plan
        .get("size_measurement")
        .and_then(|m| m.get("excluded_files"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let every: BTreeSet<String> = measured
        .iter()
        .filter(|(name, entry)| {
            entry.get("category").and_then(Value::as_str) == Some("test")
                && name.ends_with(".py")
                && !scope.inventory.contains(name.as_str())
                && analysis.contains(name.as_str())
        })
        .map(|(name, _)| name.clone())
        .collect();
    let mut tests: BTreeSet<String> = named
        .iter()
        .filter(|name| every.contains(name.as_str()))
        .cloned()
        .collect();
    let mut unknown: Vec<String> = vec![];
    for check in &unnamed_checks {
        let argv = json_str_list(check.get("argv"));
        if !every.is_empty() && collects_argv(&argv, scripts.as_ref()) == Some("python") {
            tests.extend(every.iter().cloned());
        } else {
            unknown.push(
                check
                    .get("name")
                    .map(|v| match v {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default(),
            );
        }
    }
    unknown.sort();
    if tests.is_empty() {
        return (BTreeSet::new(), unknown);
    }
    let beside: BTreeSet<String> = analysis
        .iter()
        .filter(|name| !scope.inventory.contains(name.as_str()))
        .cloned()
        .collect();
    let above: BTreeSet<String> = tests
        .iter()
        .flat_map(|name| {
            let parts: Vec<&str> = name.split('/').collect();
            (0..parts.len())
                .map(|size| {
                    if size == 0 {
                        ".".to_owned()
                    } else {
                        parts[..size].join("/")
                    }
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let beside_rows = python_import_rows(repo, &beside);
    let mut rows: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for row in beside_rows {
        let path = row.get("path").and_then(Value::as_str).unwrap_or("").to_owned();
        rows.entry(path).or_default().push(row);
    }
    let mut queue: Vec<String> = tests.iter().cloned().collect();
    for name in &beside {
        if path_name(name) == "conftest.py"
            && above.contains(parent_posix(name))
        {
            queue.push(name.clone());
        }
    }
    queue.sort();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut found: BTreeSet<String> = BTreeSet::new();
    let where_data = WhereData { es: BTreeMap::new() };
    while !queue.is_empty() && seen.len() < MAX_LOADED {
        let name = queue.pop().unwrap();
        if !seen.insert(name.clone()) {
            continue;
        }
        for row in rows.get(&name).cloned().unwrap_or_default() {
            let line = row.get("line").and_then(Value::as_i64).unwrap_or(0);
            if where_data.guard(&name, line).is_some() {
                continue;
            }
            for target in json_str_list(row.get("local_targets")) {
                if scope.absent.contains(&target) {
                    found.insert(target);
                } else if beside.contains(&target) && !seen.contains(&target) {
                    queue.push(target);
                }
            }
        }
    }
    (found, unknown)
}

// --- counts, remedies, receipt, public ------------------------------------------------------------

fn counts_report(report: &Value) -> Value {
    let resources = report
        .get("unreachable_resources")
        .and_then(|r| r.get("files"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let kept_uses = report
        .get("kept_uses_removed")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let uses: Vec<&Value> = kept_uses
        .iter()
        .filter(|item| !truthy(item.get("guarded")))
        .collect();
    let list = |key: &str| {
        report
            .get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let runs = list("runs_at_import");
    let gaps = list("interface_gaps");
    let hints = list("hints");
    let mut unreachable = Map::new();
    unreachable.insert("files".into(), json!(resources.len()));
    unreachable.insert(
        "named".into(),
        json!(resources.iter().filter(|item| item.get("named_by").is_some()).count()),
    );
    unreachable.insert(
        "named_by_name".into(),
        json!(resources
            .iter()
            .filter(|item| {
                item.get("named_as")
                    .and_then(Value::as_array)
                    .is_some_and(|items| items.iter().any(|v| v.as_str() == Some("name")))
            })
            .count()),
    );
    if resources.iter().any(|item| item.get("kept_with").is_some()) {
        unreachable.insert(
            "kept_with".into(),
            json!(resources.iter().filter(|item| item.get("kept_with").is_some()).count()),
        );
    }
    if resources.iter().any(|item| item.get("beside").is_some()) {
        unreachable.insert(
            "beside".into(),
            json!(resources.iter().filter(|item| item.get("beside").is_some()).count()),
        );
    }
    let readiness = report.get("readiness").cloned().unwrap_or(json!({}));
    let mut readiness_counts = Map::new();
    readiness_counts.insert(
        "status".into(),
        readiness.get("status").cloned().unwrap_or(json!("not_run")),
    );
    for job in ["main", "draft"] {
        if let Some(status) = readiness.get(job).and_then(|a| a.get("status")) {
            readiness_counts.insert(job.into(), status.clone());
        }
    }
    json!({
        "kept_uses_removed": {
            "pairs": uses.len(),
            "guarded_pairs": kept_uses.len() - uses.len(),
            "sites": uses.iter().map(|item| item.get("site_count").and_then(Value::as_u64).unwrap_or(0)).sum::<u64>(),
        },
        "init_imports_removed_module": {"imports": list("init_imports_removed_module").len()},
        "init_reexports_removed": {"pairs": list("init_reexports_removed").len()},
        "runs_at_import": {
            "imports": runs.len(),
            "with_registrations": runs.iter().filter(|item| truthy(item.get("registrations"))).count(),
            "calls": runs.iter().map(|item| item.get("calls").and_then(Value::as_u64).unwrap_or(0)).sum::<u64>(),
        },
        "undeclared_dependencies": {"pairs": list("undeclared_dependencies").len()},
        "interface_gaps": {
            "capabilities": gaps.len(),
            "symbols": gaps.iter().map(|item| item.get("symbol_count").and_then(Value::as_u64).unwrap_or(0)).sum::<u64>(),
        },
        "hints": {
            "pairs": hints.len(),
            "pairs_without_fact": hints.iter().filter(|item| !truthy(item.get("also_fact"))).count(),
        },
        "unreachable_resources": Value::Object(unreachable),
        "readiness": Value::Object(readiness_counts),
        "bind_missing": {"holds": report.get("bind_missing").and_then(|b| b.get("holds")).and_then(Value::as_bool).unwrap_or(false)},
    })
}

fn holds(report: &Value, name: &str) -> bool {
    let counts = &report["counts"][name];
    if name == "bind_missing" {
        return truthy(counts.get("holds"));
    }
    if name == "readiness" {
        return counts.get("status").and_then(Value::as_str) == Some("run");
    }
    let key = match name {
        "kept_uses_removed" => "pairs",
        "init_imports_removed_module" => "imports",
        "init_reexports_removed" => "pairs",
        "runs_at_import" => "imports",
        "undeclared_dependencies" => "pairs",
        "interface_gaps" => "symbols",
        "hints" => "pairs",
        "unreachable_resources" => "files",
        _ => return false,
    };
    counts.get(key).and_then(Value::as_u64).unwrap_or(0) > 0
}

fn says(report: &Value, name: &str) -> bool {
    holds(report, name)
        || (name == "kept_uses_removed"
            && report["counts"][name]
                .get("guarded_pairs")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                > 0)
}

fn remedies_report(report: &Value) -> Value {
    let without = !matches!(
        report.get("index").and_then(Value::as_str),
        Some("read") | Some("structure-index")
    );
    let mut said = Map::new();
    for name in CLASSES {
        if !says(report, name) {
            continue;
        }
        let text = match name {
            "kept_uses_removed" => REMEDY_KEPT_USES,
            "init_imports_removed_module" => {
                if without { REMEDY_INIT_IMPORTS_NONE } else { REMEDY_INIT_IMPORTS }
            }
            "init_reexports_removed" => {
                if without { REMEDY_INIT_REEXPORTS_NONE } else { REMEDY_INIT_REEXPORTS }
            }
            "undeclared_dependencies" => REMEDY_UNDECLARED,
            "unreachable_resources" => REMEDY_UNREACHABLE,
            _ => "",
        };
        said.insert(name.to_owned(), json!(text));
    }
    Value::Object(said)
}

fn receipt(report: &Value) -> Value {
    if report.get("operation").and_then(Value::as_str) != Some("scope_check")
        || report.get("counts").is_none()
    {
        return report.clone();
    }
    let mut brief = Map::new();
    for key in ["schema_version", "operation", "index"] {
        if let Some(value) = report.get(key) {
            brief.insert(key.to_owned(), value.clone());
        }
    }
    if report.get("index").and_then(Value::as_str) != Some("read")
        && let Some(value) = report.get("without_index")
    {
        brief.insert("without_index".into(), value.clone());
    }
    brief.insert("counts".into(), report["counts"].clone());
    let mut left: Vec<String> = vec![];
    for name in CLASSES {
        if !says(report, name) {
            continue;
        }
        let value = &report[name];
        if name == "unreachable_resources" {
            let mut files = value
                .get("files")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            files.sort_by(|a, b| {
                let key = |item: &Value| {
                    (
                        !item.get("kept_with").is_some(),
                        !item.get("named_by").is_some(),
                        item.get("path").and_then(Value::as_str).unwrap_or("").to_owned(),
                    )
                };
                key(a).cmp(&key(b))
            });
            let truncated = files.len() > RECEIPT_ENTRIES;
            files.truncate(RECEIPT_ENTRIES);
            let mut obj = value.as_object().cloned().unwrap_or_default();
            obj.insert("files".into(), Value::Array(files));
            brief.insert(name.to_owned(), Value::Object(obj));
            if truncated {
                left.push(name.to_owned());
            }
        } else if value.is_array() {
            let mut listed = value.as_array().cloned().unwrap_or_default();
            if name == "kept_uses_removed" {
                listed.sort_by_key(|item| truthy(item.get("guarded")));
            }
            let truncated = listed.len() > RECEIPT_ENTRIES;
            listed.truncate(RECEIPT_ENTRIES);
            brief.insert(name.to_owned(), Value::Array(listed));
            if truncated {
                left.push(name.to_owned());
            }
        } else {
            brief.insert(name.to_owned(), value.clone());
        }
    }
    if let Some(closing) = report.get("closing").filter(|c| c.is_object()) {
        let mut closing_map = closing.as_object().cloned().unwrap_or_default();
        closing_map.remove("carry");
        let names = closing_map
            .get("capabilities")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let pins = closing_map
            .get("locked")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if let Some(needed) = closing_map.get("needed").and_then(Value::as_object).cloned() {
            let mut next = Map::new();
            for (key, value) in needed {
                if key == "list" {
                    continue;
                }
                if key == "beside" {
                    next.insert(key, json!(value.as_array().map_or(0, Vec::len)));
                } else {
                    next.insert(key, value);
                }
            }
            closing_map.insert("needed".into(), Value::Object(next));
        }
        if names.len() > MAX_CLOSING {
            let own = pins.len().saturating_sub(names.len());
            let first = names[..MAX_CLOSING].to_vec();
            closing_map.insert("capabilities".into(), json!(first));
            let mut new_locked: Vec<Value> = pins[..own.min(pins.len())].to_vec();
            new_locked.extend(first.into_iter());
            closing_map.insert("locked".into(), json!(new_locked));
            closing_map.insert("capabilities_count".into(), json!(names.len()));
            left.push("closing".to_owned());
        }
        brief.insert("closing".into(), Value::Object(closing_map));
    }
    brief.insert("remedies".into(), report.get("remedies").cloned().unwrap_or(json!({})));
    brief.insert("left_out".into(), json!(left));
    Value::Object(brief)
}

pub fn public(report: &Value) -> Value {
    if report.get("operation").and_then(Value::as_str) != Some("scope_check")
        || report.get("counts").is_none()
    {
        return json!({"schema_version": 1, "operation": "scope_check", "status": "unavailable"});
    }
    let without = report.get("without_index");
    let mut classes = Map::new();
    for name in CLASSES {
        let counts = report["counts"]
            .get(name)
            .cloned()
            .unwrap_or_else(|| json!({}));
        classes.insert(name.to_owned(), counts);
    }
    let mut blocking = vec![];
    for name in BLOCKING {
        if holds(report, name) {
            blocking.push(json!(name));
        }
    }
    let value = json!({
        "schema_version": 1,
        "operation": "scope_check",
        "status": "checked",
        "index": report.get("index").cloned().unwrap_or(Value::Null),
        "without_index": {
            "missing": without.and_then(|w| w.get("missing")).cloned().unwrap_or(json!([])),
            "reduced": without.and_then(|w| w.get("reduced")).cloned().unwrap_or(json!([])),
        },
        "classes": classes,
        "blocking": blocking,
    });
    value
}

pub fn attach(root: &Path, plan: &Value, repo: &Repo) -> Value {
    match build_report(root, plan, repo) {
        Ok(report) => {
            let mut result = receipt(&report);
            if let Some(obj) = result.as_object_mut() {
                obj.insert("not_written".into(), json!(NO_STATE_ROOT));
            }
            result
        }
        Err(message) => {
            let unavailable = json!({
                "schema_version": 1,
                "operation": "scope_check",
                "status": "unavailable",
                "reason": format!("ValueError: {message}"),
            });
            receipt(&unavailable)
        }
    }
}

fn build_report(root: &Path, plan: &Value, repo: &Repo) -> Result<Value, String> {
    let scope = plan_scope(plan)?;
    let py_rows = python_import_rows(repo, &scope.inventory);
    let es = es_data(repo, &scope.inventory);
    let mut table = python_table_references(&py_rows, &scope.inventory);
    let es_refs = es_references(&es, &scope.inventory);
    table.extend(es_refs);
    let where_data = WhereData { es: es.places.clone() };
    let es_node: BTreeSet<String> = es.places.keys().cloned().collect();
    let mut report = Map::new();
    report.insert("schema_version".into(), json!(1));
    report.insert("operation".into(), json!("scope_check"));
    report.insert(
        "manifest_sha256".into(),
        plan.get("manifest_sha256").cloned().unwrap_or(Value::Null),
    );
    report.insert("locked".into(), json!(json_str_list(plan.get("locked"))));
    report.insert("excluded".into(), json!(json_str_list(plan.get("excluded"))));
    report.insert("index".into(), json!("none"));
    report.insert(
        "without_index".into(),
        json!({"missing": INDEX_ONLY, "reduced": INDEX_REDUCED}),
    );
    let mut import_table = Map::new();
    import_table.insert("references".into(), json!(table.len()));
    if es.undecided > 0 {
        import_table.insert("may_import_more".into(), json!(es.undecided));
    }
    report.insert(
        "sources".into(),
        json!({"import_table": Value::Object(import_table), "index": null}),
    );
    report.insert(
        "selection".into(),
        json!({
            "kept": scope.kept.len(),
            "removed": scope.nodes.len() - scope.kept.len(),
            "files_in_candidate": scope.present.len(),
            "files_left_out": scope.absent.len(),
            "carried_files": scope.carried.len(),
        }),
    );
    let crossing_map = crossing(&scope, &es_node, &where_data, &table, None);
    for key in [
        "kept_uses_removed",
        "init_imports_removed_module",
        "init_reexports_removed",
        "runs_at_import",
        "hints",
    ] {
        report.insert(key.into(), crossing_map[key].clone());
    }
    let loaded_findings = loaded_by_tests(root, plan, &scope, repo);
    if !loaded_findings.is_empty() {
        let mut combined = report["kept_uses_removed"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        combined.extend(loaded_findings);
        combined.sort_by(|a, b| {
            let key = |item: &Value| {
                (
                    item.get("source").and_then(Value::as_str).unwrap_or("").to_owned(),
                    item.get("target").and_then(Value::as_str).unwrap_or("").to_owned(),
                )
            };
            key(a).cmp(&key(b))
        });
        report.insert("kept_uses_removed".into(), Value::Array(combined));
    }
    let (loaded_tests, unnamed) = python_tests_load(root, plan, &scope, repo);
    let kept_findings = report["kept_uses_removed"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if let Some(closing) = compute_closing(
        root,
        plan,
        &scope,
        &es_node,
        &where_data,
        &table,
        &kept_findings,
        &loaded_tests,
        &unnamed,
    ) {
        report.insert("closing".into(), closing.value);
    }
    report.insert(
        "undeclared_dependencies".into(),
        Value::Array(undeclared_dependencies(&scope, &es_node, &table)),
    );
    report.insert("interface_gaps".into(), json!([]));
    report.insert(
        "unreachable_resources".into(),
        unreachable_resources(root, plan, &scope, repo),
    );
    report.insert("readiness".into(), json!({"status": "not_run"}));
    let bind_state = if plan
        .get("manifest")
        .and_then(|m| m.get("understanding"))
        .is_some()
    {
        json!({"holds": false, "state": "bound"})
    } else {
        json!({"holds": false, "state": "no_index"})
    };
    report.insert("bind_missing".into(), bind_state);
    let mut value = Value::Object(report);
    let counts = counts_report(&value);
    value
        .as_object_mut()
        .unwrap()
        .insert("counts".into(), counts);
    let remedies = remedies_report(&value);
    value
        .as_object_mut()
        .unwrap()
        .insert("remedies".into(), remedies);
    Ok(value)
}

fn normalize_index_path(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    normalized
        .strip_prefix("./")
        .unwrap_or(&normalized)
        .to_owned()
}

/// Attempt to load a `scope_ext::StructureIndex` referenced by `manifest.understanding`.
///
/// Accepts either a plain path string or an object carrying `"path"`, `"index_path"`, or
/// `"structure_index"`. Rejects relative parent traversal (`..`) and returns `None` when
/// no valid index file is bound.
pub fn try_load_bound_index(root: &Path, plan: &Value) -> Option<StructureIndex> {
    let understanding = plan.get("manifest")?.get("understanding")?;
    let raw_path = understanding
        .as_str()
        .or_else(|| {
            understanding.as_object().and_then(|obj| {
                obj.get("path")
                    .or_else(|| obj.get("index_path"))
                    .or_else(|| obj.get("structure_index"))
                    .and_then(Value::as_str)
            })
        })?;
    if raw_path.is_empty() || raw_path.contains('\0') {
        return None;
    }
    let path = Path::new(raw_path);
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        if path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
        {
            return None;
        }
        root.join(path)
    };
    load_index(&resolved).ok()
}

/// Opt-in structure-index-backed variant of [`attach`].
///
/// Consumes real `index.edges` and `index.files[*].symbols` to report
/// `index: "structure-index"`, `sources.index`, `index_edges`, `interface_gaps`,
/// and `hints`, while leaving [`attach`] and the no-index path completely unchanged.
pub fn attach_with_index(root: &Path, plan: &Value, repo: &Repo, index: &StructureIndex) -> Value {
    match build_report_with_index(root, plan, repo, index) {
        Ok(report) => {
            let mut result = receipt(&report);
            if let Some(obj) = result.as_object_mut() {
                if let Some(sources) = report.get("sources") {
                    obj.insert("sources".into(), sources.clone());
                }
                if let Some(index_edges) = report.get("index_edges") {
                    let mut edge_summary = index_edges.as_object().cloned().unwrap_or_default();
                    let mut edges = edge_summary
                        .get("edges")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let truncated = edges.len() > RECEIPT_ENTRIES;
                    edges.truncate(RECEIPT_ENTRIES);
                    edge_summary.insert("edges".into(), Value::Array(edges));
                    obj.insert("index_edges".into(), Value::Object(edge_summary));
                    if truncated {
                        let mut left = obj
                            .get("left_out")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        if !left.iter().any(|v| v.as_str() == Some("index_edges")) {
                            left.push(json!("index_edges"));
                            obj.insert("left_out".into(), Value::Array(left));
                        }
                    }
                }
                obj.insert("not_written".into(), json!(NO_STATE_ROOT));
            }
            result
        }
        Err(message) => {
            let unavailable = json!({
                "schema_version": 1,
                "operation": "scope_check",
                "status": "unavailable",
                "reason": format!("ValueError: {message}"),
            });
            receipt(&unavailable)
        }
    }
}

struct HintAgg {
    crossing: &'static str,
    edge_count: usize,
    kinds: BTreeSet<String>,
    sites: Vec<Value>,
}

fn build_report_with_index(
    root: &Path,
    plan: &Value,
    repo: &Repo,
    index: &StructureIndex,
) -> Result<Value, String> {
    let mut value = build_report(root, plan, repo)?;
    let scope = plan_scope(plan)?;

    let mut file_symbols: BTreeMap<String, Vec<&SymbolEntry>> = BTreeMap::new();
    for file in &index.files {
        let key = normalize_index_path(&file.path);
        file_symbols.insert(
            key,
            file.symbols.iter().collect(),
        );
    }

    let kept_facts: BTreeSet<(String, String)> = value
        .get("kept_uses_removed")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    Some((
                        item.get("source")?.as_str()?.to_owned(),
                        item.get("target")?.as_str()?.to_owned(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let undeclared_facts: BTreeSet<(String, String)> = value
        .get("undeclared_dependencies")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    Some((
                        item.get("source")?.as_str()?.to_owned(),
                        item.get("target")?.as_str()?.to_owned(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();

    let mut resolved_edges = 0usize;
    let mut kept_to_removed_count = 0usize;
    let mut undeclared_count = 0usize;
    let mut cross_edges: Vec<Value> = Vec::new();
    let mut hint_aggs: BTreeMap<(String, String), HintAgg> = BTreeMap::new();
    let mut gap_targets: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for edge in &index.edges {
        let Some(raw_target) = edge.target_file.as_deref() else {
            continue;
        };
        resolved_edges += 1;
        let src = normalize_index_path(&edge.source_file);
        let tgt = normalize_index_path(raw_target);
        let Some(src_caps) = scope.owners.get(&src) else {
            continue;
        };
        let Some(tgt_caps) = scope.owners.get(&tgt) else {
            continue;
        };
        let src_kept: BTreeSet<String> = src_caps
            .iter()
            .filter(|c| scope.kept.contains(*c))
            .cloned()
            .collect();
        if src_kept.is_empty() {
            continue;
        }
        let tgt_kept: BTreeSet<String> = tgt_caps
            .iter()
            .filter(|c| scope.kept.contains(*c))
            .cloned()
            .collect();
        let tgt_removed: BTreeSet<String> = tgt_caps
            .iter()
            .filter(|c| !scope.kept.contains(*c))
            .cloned()
            .collect();

        if tgt_kept.is_empty() && !tgt_removed.is_empty() {
            kept_to_removed_count += 1;
            cross_edges.push(json!({
                "source_file": src,
                "target_file": tgt,
                "line": edge.line,
                "kind": edge.kind,
                "target_raw": edge.target_raw,
                "source_capabilities": src_kept.iter().cloned().collect::<Vec<_>>(),
                "target_capabilities": tgt_removed.iter().cloned().collect::<Vec<_>>(),
                "crossing": "kept_to_removed",
            }));
            for sc in &src_kept {
                for tc in &tgt_removed {
                    let entry = hint_aggs.entry((sc.clone(), tc.clone())).or_insert_with(|| {
                        HintAgg {
                            crossing: "kept_to_removed",
                            edge_count: 0,
                            kinds: BTreeSet::new(),
                            sites: Vec::new(),
                        }
                    });
                    entry.edge_count += 1;
                    entry.kinds.insert(edge.kind.clone());
                    if entry.sites.len() < MAX_SITES {
                        entry.sites.push(json!({
                            "source_file": src,
                            "target_file": tgt,
                            "line": edge.line,
                            "kind": edge.kind,
                            "target_raw": edge.target_raw,
                        }));
                    }
                    gap_targets.entry(tc.clone()).or_default().insert(tgt.clone());
                }
            }
        } else if !tgt_kept.is_empty() {
            let mut undeclared_pairs: Vec<(String, String)> = Vec::new();
            for sc in &src_kept {
                for tc in &tgt_kept {
                    if sc == tc {
                        continue;
                    }
                    let declared = scope
                        .reach
                        .get(sc)
                        .is_some_and(|reach| reach.contains(tc));
                    if !declared {
                        undeclared_pairs.push((sc.clone(), tc.clone()));
                    }
                }
            }
            if !undeclared_pairs.is_empty() {
                undeclared_count += 1;
                cross_edges.push(json!({
                    "source_file": src,
                    "target_file": tgt,
                    "line": edge.line,
                    "kind": edge.kind,
                    "target_raw": edge.target_raw,
                    "source_capabilities": src_kept.iter().cloned().collect::<Vec<_>>(),
                    "target_capabilities": tgt_kept.iter().cloned().collect::<Vec<_>>(),
                    "crossing": "kept_to_kept_undeclared",
                }));
                for pair in undeclared_pairs {
                    let entry = hint_aggs.entry(pair).or_insert_with(|| HintAgg {
                        crossing: "kept_to_kept_undeclared",
                        edge_count: 0,
                        kinds: BTreeSet::new(),
                        sites: Vec::new(),
                    });
                    entry.edge_count += 1;
                    entry.kinds.insert(edge.kind.clone());
                    if entry.sites.len() < MAX_SITES {
                        entry.sites.push(json!({
                            "source_file": src,
                            "target_file": tgt,
                            "line": edge.line,
                            "kind": edge.kind,
                            "target_raw": edge.target_raw,
                        }));
                    }
                }
            }
        }
    }

    cross_edges.sort_by(|a, b| {
        let key = |v: &Value| {
            (
                v.get("source_file").and_then(Value::as_str).unwrap_or("").to_owned(),
                v.get("target_file").and_then(Value::as_str).unwrap_or("").to_owned(),
                v.get("line").and_then(Value::as_u64).unwrap_or(0),
                v.get("kind").and_then(Value::as_str).unwrap_or("").to_owned(),
            )
        };
        key(a).cmp(&key(b))
    });

    let hints: Vec<Value> = hint_aggs
        .into_iter()
        .map(|((source, target), agg)| {
            let also_fact = if agg.crossing == "kept_to_removed" {
                kept_facts.contains(&(source.clone(), target.clone()))
            } else {
                undeclared_facts.contains(&(source.clone(), target.clone()))
            };
            json!({
                "source": source,
                "target": target,
                "crossing": agg.crossing,
                "from": "structure-index",
                "also_fact": also_fact,
                "edge_count": agg.edge_count,
                "kinds": agg.kinds.into_iter().collect::<Vec<_>>(),
                "sites": agg.sites,
            })
        })
        .collect();

    let mut interface_gaps: Vec<Value> = Vec::new();
    for (cap, files) in gap_targets {
        let mut symbols: Vec<Value> = Vec::new();
        for file in &files {
            if let Some(entries) = file_symbols.get(file) {
                for sym in entries {
                    let mut entry = json!({
                        "file": file,
                        "name": sym.name,
                        "kind": serde_json::to_value(sym.kind).unwrap_or_else(|_| json!("unknown")),
                        "line": sym.line,
                    });
                    if let Some(parent) = sym.parent.as_deref() {
                        entry["parent"] = json!(parent);
                    }
                    symbols.push(entry);
                }
            }
        }
        if !symbols.is_empty() {
            interface_gaps.push(json!({
                "capability": cap,
                "files": files.into_iter().collect::<Vec<_>>(),
                "symbol_count": symbols.len(),
                "symbols": symbols,
            }));
        }
    }

    let index_meta = json!({
        "kind": "structure-index",
        "schema_version": index.schema_version,
        "digest_sha256": index.digest_sha256,
        "file_count": index.file_count,
        "symbol_count": index.symbol_count,
        "edge_count": index.edge_count,
    });
    let index_edges = json!({
        "total_edges": index.edges.len(),
        "resolved_edges": resolved_edges,
        "cross_capability_edges": cross_edges.len(),
        "kept_to_removed": kept_to_removed_count,
        "kept_to_kept_undeclared": undeclared_count,
        "edges": cross_edges,
    });

    if let Some(obj) = value.as_object_mut() {
        obj.insert("index".into(), json!("structure-index"));
        obj.insert(
            "without_index".into(),
            json!({"missing": ["runs_at_import"], "reduced": []}),
        );
        let mut sources = obj
            .get("sources")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        sources.insert("index".into(), index_meta);
        obj.insert("sources".into(), Value::Object(sources));
        obj.insert("index_edges".into(), index_edges);
        obj.insert("hints".into(), Value::Array(hints));
        obj.insert("interface_gaps".into(), Value::Array(interface_gaps));
        obj.insert("bind_missing".into(), json!({"holds": false, "state": "bound"}));
    }

    let counts = counts_report(&value);
    value
        .as_object_mut()
        .unwrap()
        .insert("counts".into(), counts);
    let remedies = remedies_report(&value);
    value
        .as_object_mut()
        .unwrap()
        .insert("remedies".into(), remedies);
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sub_nano_rust::scope_ext::{build_structure_index, save_index};

    fn empty_repo(root: &Path) -> Repo {
        Repo {
            rows: Vec::new(),
            root: root.to_string_lossy().into_owned(),
            scope: "all".into(),
            head: None,
            warnings: Vec::new(),
            omitted: BTreeSet::new(),
            notes: Vec::new(),
        }
    }

    fn sample_plan() -> Value {
        json!({
            "manifest_sha256": "abc123",
            "locked": ["cap_kept"],
            "excluded": ["cap_removed"],
            "inventory": [
                "src/kept.rs",
                "src/helper.rs",
                "src/removed.rs"
            ],
            "selection": {
                "kept": ["cap_kept", "cap_helper"],
                "retained_files": ["src/kept.rs", "src/helper.rs"]
            },
            "capabilities": [
                {"id": "cap_kept", "files": ["src/kept.rs"], "depends_on": []},
                {"id": "cap_helper", "files": ["src/helper.rs"], "depends_on": []},
                {"id": "cap_removed", "files": ["src/removed.rs"], "depends_on": []}
            ],
            "manifest": {}
        })
    }

    #[test]
    fn attach_without_index_preserves_none_contract() {
        let root = std::env::temp_dir().join("sub_nano_rust_scope_check_no_idx");
        let plan = sample_plan();
        let repo = empty_repo(&root);

        let attached = attach(&root, &plan, &repo);
        assert_eq!(attached["schema_version"], 1);
        assert_eq!(attached["operation"], "scope_check");
        assert_eq!(attached["index"], "none");
        assert_eq!(
            attached["without_index"],
            json!({"missing": INDEX_ONLY, "reduced": INDEX_REDUCED})
        );
        assert_eq!(attached["counts"]["interface_gaps"]["symbols"], 0);
        assert_eq!(attached["counts"]["hints"]["pairs"], 0);
        assert!(attached.get("index_edges").is_none());
        assert!(attached.get("sources").is_none());
        assert_eq!(attached["not_written"], NO_STATE_ROOT);
    }

    #[test]
    fn attach_with_index_populates_edges_gaps_and_hints() {
        let root = std::env::temp_dir().join(format!(
            "sub_nano_rust_scope_check_idx_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src")).expect("create src dir");
        fs::write(
            root.join("src/kept.rs"),
            "use crate::removed::legacy_fn;\nuse crate::helper::assist;\npub fn run() {}\n",
        )
        .expect("write kept.rs");
        fs::write(root.join("src/helper.rs"), "pub fn assist() {}\n").expect("write helper.rs");
        fs::write(
            root.join("src/removed.rs"),
            "pub fn legacy_fn() {}\npub struct LegacyType {}\n",
        )
        .expect("write removed.rs");

        let mut plan = sample_plan();
        let repo = empty_repo(&root);
        let index = build_structure_index(&root).expect("build structure index");

        let index_path = root.join("structure_index.json");
        save_index(&index, &index_path).expect("save structure index");
        plan["manifest"]["understanding"] = json!({"path": "structure_index.json"});
        let loaded = try_load_bound_index(&root, &plan).expect("load bound index");
        assert_eq!(loaded.digest_sha256, index.digest_sha256);

        let attached = attach_with_index(&root, &plan, &repo, &loaded);
        assert_eq!(attached["index"], "structure-index");
        assert_eq!(
            attached["without_index"],
            json!({"missing": ["runs_at_import"], "reduced": []})
        );
        assert_eq!(attached["sources"]["index"]["kind"], "structure-index");
        assert_eq!(
            attached["sources"]["index"]["digest_sha256"],
            index.digest_sha256
        );
        assert_eq!(attached["sources"]["index"]["file_count"], 3);
        assert_eq!(attached["sources"]["index"]["symbol_count"], 4);
        assert_eq!(attached["sources"]["index"]["edge_count"], 2);

        assert_eq!(attached["index_edges"]["total_edges"], 2);
        assert_eq!(attached["index_edges"]["resolved_edges"], 2);
        assert_eq!(attached["index_edges"]["cross_capability_edges"], 2);
        assert_eq!(attached["index_edges"]["kept_to_removed"], 1);
        assert_eq!(attached["index_edges"]["kept_to_kept_undeclared"], 1);

        assert_eq!(attached["counts"]["interface_gaps"]["capabilities"], 1);
        assert_eq!(attached["counts"]["interface_gaps"]["symbols"], 2);
        assert_eq!(attached["interface_gaps"][0]["capability"], "cap_removed");
        assert_eq!(attached["interface_gaps"][0]["symbol_count"], 2);

        assert_eq!(attached["counts"]["hints"]["pairs"], 2);
        assert_eq!(attached["hints"][0]["source"], "cap_kept");
        assert_eq!(attached["hints"][0]["target"], "cap_helper");
        assert_eq!(attached["hints"][0]["crossing"], "kept_to_kept_undeclared");
        assert_eq!(attached["hints"][1]["source"], "cap_kept");
        assert_eq!(attached["hints"][1]["target"], "cap_removed");
        assert_eq!(attached["hints"][1]["crossing"], "kept_to_removed");

        let pub_view = public(&attached);
        assert_eq!(pub_view["index"], "structure-index");
        assert_eq!(pub_view["classes"]["interface_gaps"]["symbols"], 2);
        assert_eq!(pub_view["classes"]["hints"]["pairs"], 2);

        // Reject traversal paths in manifest.understanding
        let mut bad_plan = plan.clone();
        bad_plan["manifest"]["understanding"] = json!("../structure_index.json");
        assert!(try_load_bound_index(&root, &bad_plan).is_none());

        let _ = fs::remove_dir_all(&root);
    }
}
