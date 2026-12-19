// Native implementation of the desktop all-features planning path.
// The operation identity is the pinned NVlabs 1.0 revision 13 schema, not execution authorization.
use crate::{
    discovery::{WORDS, discover},
    snapshot::{Repo, sha},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.trim().is_empty())
        .with_context(|| format!("Missing {k}"))
}
fn list<'a>(v: &'a Value, k: &str) -> Result<&'a [Value]> {
    match v.get(k) {
        None => Ok(&[]),
        Some(Value::Array(xs)) => Ok(xs),
        _ => anyhow::bail!("{k} must be an array"),
    }
}
fn strings<'a>(v: &'a Value, k: &str) -> Result<Vec<&'a str>> {
    let mut seen = BTreeSet::new();
    list(v, k)?
        .iter()
        .map(|x| {
            x.as_str()
                .filter(|s| !s.is_empty() && seen.insert(*s))
                .with_context(|| format!("Invalid or repeated {k}"))
        })
        .collect()
}
fn selector(path: &str) -> bool {
    path == "."
        || (!path.contains(['\\', ':', '\0'])
            && path.split('/').all(|p| !matches!(p, "" | "." | "..")))
}
fn normalize(m: &Value) -> Result<Value> {
    ensure!(m["schema_version"] == 1, "Expected a schema 1 map");
    let (name, goal) = (text(m, "name")?, text(m, "goal")?);
    let raw = list(m, "capabilities")?;
    ensure!(
        (1..=500).contains(&raw.len()),
        "Expected 1–500 capabilities"
    );
    let mut ids = BTreeSet::new();
    let mut caps = vec![];
    for c in raw {
        let id = text(c, "id")?;
        ensure!(
            ids.insert(id)
                && id.len() <= 100
                && id.as_bytes()[0].is_ascii_alphanumeric()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)),
            "Invalid or repeated capability ID {id}"
        );
        let required = c
            .get("required")
            .unwrap_or(&Value::Bool(false))
            .as_bool()
            .context("Expected boolean required")?;
        let paths = strings(c, "paths")?;
        let evidence = strings(c, "evidence")?;
        ensure!(paths.iter().all(|p| selector(p)), "Invalid relative path");
        let mut node = json!({"id":id,"label":text(c,"label")?,"parent":c["parent"],"required":required,
            "description":c.get("description").map_or(Some(""),Value::as_str).context("Expected description text")?,
            "paths":paths,"depends_on":strings(c,"depends_on")?,"evidence":evidence});
        for key in ["features", "surface", "interface", "interface_proposed"] {
            if let Some(v) = c.get(key) {
                node[key] = v.clone()
            }
        }
        caps.push(node);
    }
    ensure!(
        caps.iter().any(|c| c["required"] == true),
        "Mark at least one capability required"
    );
    for c in &caps {
        ensure!(
            c["parent"].is_null() || c["parent"].as_str().is_some_and(|p| ids.contains(p)),
            "Unknown parent"
        );
        for dep in strings(c, "depends_on")? {
            ensure!(
                ids.contains(dep) && dep != c["id"],
                "Unknown or self dependency {dep}"
            )
        }
    }
    let mut checks = vec![];
    let mut labels = BTreeSet::new();
    ensure!(list(m, "checks")?.len() <= 1000, "Too many checks");
    for c in list(m, "checks")? {
        let check = text(c, "name")?;
        ensure!(labels.insert(check), "Repeated check {check}");
        let args = list(c, "argv")?;
        ensure!(
            !args.is_empty()
                && args
                    .iter()
                    .all(|a| a.as_str().is_some_and(|s| !s.contains('\0'))),
            "Invalid check arguments"
        );
        let targets = strings(c, "capabilities")?;
        ensure!(
            targets.iter().all(|id| ids.contains(id)),
            "Unknown check capability"
        );
        let timeout = c.get("timeout").cloned().unwrap_or(json!(30));
        let compare = c.get("compare").cloned().unwrap_or(json!("exit"));
        let role = c.get("role").cloned().unwrap_or(json!("original"));
        ensure!(
            args[0] != "" && timeout.as_f64().is_some_and(|n| n > 0.0 && n <= 3600.0),
            "Invalid command or timeout"
        );
        ensure!(
            matches!(compare.as_str(), Some("exit" | "output"))
                && matches!(role.as_str(), Some("original" | "adapted" | "contract")),
            "Invalid check mode or role"
        );
        let mut v = json!({"name":check,"argv":args,"compare":compare,"timeout":timeout});
        if let Some(stdin) = c.get("stdin") {
            ensure!(stdin.is_string(), "Expected text for stdin");
            v["stdin"] = stdin.clone();
        }
        if c.get("inputs").is_some() {
            let inputs = strings(c, "inputs")?;
            ensure!(
                inputs.iter().all(|s| selector(s)),
                "Invalid check input path"
            );
            v["inputs"] = json!(inputs);
        }
        v["capabilities"] = json!(targets);
        v["role"] = role;
        for (k, value) in c.as_object().unwrap() {
            if v.get(k).is_none() {
                v[k] = value.clone()
            }
        }
        checks.push(v);
    }
    let mut result =
        json!({"schema_version":1,"name":name,"goal":goal,"capabilities":caps,"checks":checks});
    for (k, value) in m.as_object().unwrap() {
        if result.get(k).is_none() {
            result[k] = value.clone()
        }
    }
    Ok(result)
}
fn measure(repo: &Repo) -> Result<Value> {
    let enc = tiktoken_rs::cl100k_base()?;
    let mut inventory = BTreeMap::new();
    let mut excluded = BTreeMap::new();
    let (mut source, mut config) = (0, 0);
    for e in &repo.rows {
        let name = e.path.rsplit('/').next().unwrap();
        let docname = name.trim_end_matches(".txt").to_ascii_lowercase();
        let known = |key: &str, s: &str| WORDS[key].as_array().unwrap().iter().any(|v| v == s);
        let category = if e.source {
            "source"
        } else if e.test {
            "test"
        } else if matches!(
            name,
            "Makefile"
                | "GNUmakefile"
                | "makefile"
                | "noxfile.py"
                | "tox.ini"
                | "tox.toml"
                | ".npmrc"
                | ".yarnrc"
                | ".yarnrc.yml"
                | "pnpm-workspace.yaml"
        ) {
            "launcher_configuration"
        } else if matches!(
            name,
            "go.mod"
                | "go.sum"
                | "package.json"
                | "package-lock.json"
                | "yarn.lock"
                | "pnpm-lock.yaml"
                | "tsconfig.json"
                | "Cargo.lock"
                | "Cargo.toml"
        ) {
            "verifier_configuration"
        } else if e.kind == "source" {
            "tool_file"
        } else if known("document_suffixes", &e.ext) || known("document_names", &docname) {
            "documentation"
        } else if known("binary_assets", &e.ext) && e.text.as_ref().is_none_or(|s| s.contains('\0'))
        {
            "binary_asset"
        } else {
            "configuration"
        };
        if matches!(category, "source" | "configuration") {
            let raw = e
                .text
                .as_ref()
                .with_context(|| format!("Cannot tokenize {}", e.path))?;
            let count = enc.encode_ordinary(raw).len();
            if e.source {
                source += count
            } else {
                config += count
            }
            inventory.insert(&e.path,json!({"category":category,"tokens":count,"lines":e.lines,"sha256":e.sha,"bytes":e.bytes}));
        } else {
            excluded.insert(
                &e.path,
                json!({"category":category,"sha256":e.sha,"bytes":e.bytes}),
            );
        }
    }
    Ok(
        json!({"schema_version":1,"metric":"tokens","tokenizer":WORDS["tokenizer"],"inventory":inventory,"excluded_files":excluded,
        "source_tokens":source,"configuration_tokens":config,"total_tokens":source+config,"complete":repo.warnings.is_empty(),"warnings":repo.warnings,
        "incomplete_counts_are_observed_subtotals":true}),
    )
}
fn edges(repo: &Repo, inventory: &Value) -> (Value, Value) {
    let mut links = BTreeMap::<String, BTreeSet<String>>::new();
    let discovery = discover(repo);
    for row in discovery["static_evidence"]["imports"].as_array().unwrap() {
        let path = row["path"].as_str().unwrap();
        for to in row["local_targets"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
        {
            if path != to && inventory.get(to).is_some() {
                links.entry(path.into()).or_default().insert(to.into());
            }
        }
    }
    let mut includes = BTreeMap::<String, BTreeSet<String>>::new();
    let mut scopes = json!({"rule":2,"max_tokens":72000});
    let names = inventory.as_object().unwrap();
    for f in &repo.rows {
        if !matches!(
            f.ext.as_str(),
            ".cc" | ".cpp" | ".c" | ".h" | ".hpp" | ".cxx" | ".hxx"
        ) {
            continue;
        }
        for line in f.text.as_deref().unwrap_or("").lines() {
            let Some(rest) = line
                .trim()
                .strip_prefix('#')
                .and_then(|v| v.trim().strip_prefix("include"))
            else {
                continue;
            };
            let Some(name) = rest
                .trim()
                .strip_prefix('"')
                .and_then(|r| r.split_once('"'))
                .map(|p| p.0)
            else {
                continue;
            };
            let direct = f
                .path
                .rsplit_once('/')
                .map_or_else(|| name.to_string(), |(dir, _)| format!("{dir}/{name}"));
            let mut matches = names
                .keys()
                .filter(|k| k.as_str() == name || k.ends_with(&format!("/{name}")));
            let target = if names.contains_key(&direct) {
                Some(&direct)
            } else {
                matches.next().filter(|_| matches.next().is_none())
            };
            if let Some(key) = target
                && key != &f.path
            {
                includes
                    .entry(f.path.clone())
                    .or_default()
                    .insert(key.clone());
            }
        }
    }
    if !includes.is_empty() {
        scopes["includes"] = json!(includes)
    }
    (json!(links), scopes)
}
pub fn plan(repo: &Repo, raw: &Value, scope_mode: &str) -> Result<Value> {
    let manifest = normalize(raw)?;
    let mut canonical = manifest.clone();
    canonical.sort_all_objects();
    let digest = sha(&serde_json::to_vec(&canonical)?);
    let inventory = repo.inventory();
    let files = inventory.as_object().unwrap();
    let nodes = list(&manifest, "capabilities")?;
    let parents: BTreeMap<_, _> = nodes
        .iter()
        .map(|n| (n["id"].as_str().unwrap(), n["parent"].as_str()))
        .collect();
    let mut kept_ids: BTreeSet<&str> = BTreeSet::new();
    if scope_mode == "all" {
        for node in nodes {
            kept_ids.insert(node["id"].as_str().unwrap());
        }
    } else {
        for node in nodes {
            if node["required"] == true {
                kept_ids.insert(node["id"].as_str().unwrap());
            }
        }
        loop {
            let mut changed = false;
            for node in nodes {
                let id = node["id"].as_str().unwrap();
                if kept_ids.contains(id) {
                    if let Some(parent) = node["parent"].as_str() {
                        if kept_ids.insert(parent) {
                            changed = true;
                        }
                    }
                    for dep in strings(node, "depends_on")? {
                        if kept_ids.insert(dep) {
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }
    let mut all: Vec<_> = files.keys().collect();
    all.sort();
    let mut protected: BTreeSet<_> = all.iter().copied().collect();
    let size = measure(repo)?;
    let mut caps = vec![];
    let mut unverified = BTreeSet::new();
    let checks = list(&manifest, "checks")?;
    for node in nodes {
        let id = node["id"].as_str().unwrap();
        let mut depth = 0;
        let mut parent = parents[id];
        while let Some(p) = parent {
            depth += 1;
            ensure!(depth < nodes.len(), "Capability parent cycle");
            parent = parents[p];
        }
        let mut selected = BTreeSet::new();
        for path in strings(node, "paths")? {
            let prefix = format!("{path}/");
            let mut found = false;
            for &name in &all {
                if path == "." || name == path || name.starts_with(&prefix) {
                    found = true;
                    selected.insert(name);
                    protected.remove(name);
                }
            }
            ensure!(found, "Path does not match source files: {path}");
        }
        if kept_ids.contains(id)
            && !selected.is_empty()
            && !checks.iter().any(|c| {
                c["capabilities"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v == id)
            })
        {
            unverified.insert(id);
        }
        let mut cap = node.clone();
        cap["depth"] = json!(depth);
        cap["files"] = json!(selected);
        cap["own_lines"] = json!(
            selected
                .iter()
                .map(|k| inventory[*k]["lines"].as_u64().unwrap())
                .sum::<u64>()
        );
        cap["own_tokens"] = json!(
            selected
                .iter()
                .map(|k| size["inventory"][*k]["tokens"].as_u64().unwrap())
                .sum::<u64>()
        );
        caps.push(cap);
    }
    let all_ids: BTreeSet<&str> = nodes.iter().map(|n| n["id"].as_str().unwrap()).collect();
    let kept: Vec<&str> = all_ids
        .iter()
        .copied()
        .filter(|id| kept_ids.contains(id))
        .collect();
    let excluded: Vec<&str> = all_ids
        .iter()
        .copied()
        .filter(|id| !kept_ids.contains(id))
        .collect();
    let config: Vec<_> = size["inventory"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, r)| r["category"] == "configuration")
        .map(|(p, _)| p)
        .collect();
    let count = all.len();
    let lines = files
        .values()
        .map(|f| f["lines"].as_u64().unwrap())
        .sum::<u64>();
    let total = size["total_tokens"].as_u64().unwrap();
    let source = &size["source_tokens"];
    let cfg = &size["configuration_tokens"];
    let cfg_u64 = cfg.as_u64().unwrap();
    let kept_files: BTreeSet<String> = caps
        .iter()
        .filter(|c| kept_ids.contains(c["id"].as_str().unwrap()))
        .flat_map(|c| {
            c["files"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
        })
        .collect();
    let kept_files: Vec<String> = kept_files.into_iter().collect();
    let kept_file_count = kept_files.len();
    let kept_lines: u64 = kept_files
        .iter()
        .map(|f| inventory[f.as_str()]["lines"].as_u64().unwrap())
        .sum();
    let kept_source: u64 = kept_files
        .iter()
        .map(|f| size["inventory"][f.as_str()]["tokens"].as_u64().unwrap())
        .sum();
    let kept_total = kept_source + cfg_u64;
    let retained_percent = kept_total as f64 * 100.0 / total as f64;
    let source_retained_percent = if lines > 0 {
        kept_lines as f64 * 100.0 / lines as f64
    } else {
        100.0
    };
    let step = json!({"kept":kept,"removed":excluded,"retained_files":kept_files,"source_lines":kept_lines,"source_files":kept_file_count,
        "retained_percent":retained_percent,"removed_now":excluded,"reason":WORDS["selection_reason"],"source_tokens":kept_source,
        "configuration_tokens":cfg,"total_tokens":kept_total,"source_retained_percent":source_retained_percent});
    let mut selected = step.clone();
    selected["step"] = json!(0);
    let mut retained_checks = vec![];
    let mut retired_checks = vec![];
    let mut adaptation_checks = vec![];
    for check in checks {
        let targets = check["capabilities"].as_array().unwrap();
        let inside = targets
            .iter()
            .filter(|t| t.as_str().is_some_and(|s| kept_ids.contains(s)))
            .count();
        if inside == targets.len() && inside > 0 {
            retained_checks.push(check.clone());
        } else if inside == 0 {
            retired_checks.push(check.clone());
        } else {
            adaptation_checks.push(check.clone());
        }
    }
    let (imports, scopes) = edges(repo, &inventory);
    let plan = json!({
        "schema_version":1,"operation":"capability_plan","status":"rewrite_planned","mode":"rewrite","name":manifest["name"],"goal":manifest["goal"],
        "root":repo.root,"git_head":repo.head,"complete":repo.warnings.is_empty(),"warnings":repo.warnings,"manifest":manifest,"manifest_sha256":digest,
        "inventory":inventory,"capabilities":caps,"baseline":{"source_files":count,"source_lines":lines,"source_tokens":source,
        "configuration_tokens":cfg,"total_tokens":total,"tokenizer":WORDS["tokenizer"],"metric":"tokens","complete":size["complete"]},
        "protected_files":protected,"retain_percent":50.0,"locked":[],"excluded":excluded,"steps":[step],"selection":selected,
        "minimum":{"source_lines":kept_lines,"retained_percent":retained_percent,"kept":kept,"source_tokens":kept_source,"configuration_tokens":cfg,"total_tokens":kept_total,"source_retained_percent":source_retained_percent},
        "checks":{"retained":retained_checks,"retired":retired_checks,"needs_adaptation":adaptation_checks},"unverified_capabilities":unverified,"limitations":WORDS["plan_limits"],
        "source_budget":{"kind":"rewrite_target","target_percent":50.0,"target_lines":lines as f64/2.0,"actual_lines":null,"metric":"tokens","tokenizer":WORDS["tokenizer"],
        "baseline_tokens":total,"target_tokens":total/2,"estimate_only":true,"policy":"advisory"},"size_measurement":size,"protected_configuration_files":config,"scope_policy":"explicit",
        "file_imports":imports,"scopes":scopes,"operation_contract_digest":WORDS["operation_contract_digest"]
    });
    Ok(plan)
}
