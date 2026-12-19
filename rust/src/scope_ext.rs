//! Structure-index (codegraph) builder and index-backed `scope_check`.
//!
//! Pure-Rust static source indexer (zero Python/JS runtime, zero `unsafe`):
//! - Walks repositories via `ignore::WalkBuilder` (respecting `.gitignore`).
//! - Parses **Python** (`.py`, `.pyi`) via `rustpython-parser` / `rustpython-ast`.
//! - Parses **JS/TS** (`.js`, `.jsx`, `.mjs`, `.cjs`, `.ts`, `.tsx`, `.mts`, `.cts`)
//!   via `tree-sitter` + `tree-sitter-javascript` / `tree-sitter-typescript`.
//! - Extracts **Rust** (`.rs`) and **C/C++** (`.c`, `.h`, `.cc`, `.cpp`, `.cxx`,
//!   `.hh`, `.hpp`, `.hxx`) declarations and imports/includes via lexical/regex scanning.
//! - Resolves intra-repo import/include/module edges and computes a deterministic
//!   SHA-256 index digest.
//! - Evaluates cross-boundary kept -> retired imports via [`scope_check_with_index`].
//! - Provides JSON persistence (`save_index` / `load_index`) and CLI entry point
//!   ([`run_scope_ext_cli`]).

use anyhow::{Context, Result, bail, ensure};
use ignore::WalkBuilder;
use regex::Regex;
use rustpython_ast::{self as ast, Ranged, Stmt};
use rustpython_parser::Parse;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use tree_sitter::{Node, Parser};

/// Current schema version for serialized [`StructureIndex`] documents.
pub const STRUCTURE_INDEX_SCHEMA_VERSION: u32 = 1;

/// Symbol classification emitted by the structure indexer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SymbolKind {
    Function,
    AsyncFunction,
    Class,
    Struct,
    Enum,
    Impl,
    Module,
    Interface,
    TypeAlias,
    Namespace,
    Const,
}

/// One symbol declaration extracted from a source file.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SymbolEntry {
    pub name: String,
    pub kind: SymbolKind,
    pub line: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

/// Raw import/include/module reference found in a file prior to graph resolution.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct RawEdge {
    line: usize,
    kind: String,
    target_raw: String,
    /// Relative import level for Python `from ...x import y`.
    py_level: usize,
    /// Imported names for Python `from pkg import sub` fallback resolution.
    py_names: Vec<String>,
}

/// Indexed representation of a single repository source file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileNode {
    /// Repo-relative POSIX path (`/` separators).
    pub path: String,
    pub language: String,
    pub sha256: String,
    pub bytes: usize,
    pub lines: usize,
    pub symbols: Vec<SymbolEntry>,
}

/// Directed dependency edge between a source file and an imported/included target.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EdgeEntry {
    pub source_file: String,
    pub line: usize,
    pub kind: String,
    pub target_raw: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_file: Option<String>,
    pub reason: String,
}

/// Deterministic repository structure index (codegraph).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructureIndex {
    pub schema_version: u32,
    pub repo_root: String,
    pub file_count: usize,
    pub symbol_count: usize,
    pub edge_count: usize,
    pub files: Vec<FileNode>,
    pub edges: Vec<EdgeEntry>,
    /// Deterministic SHA-256 digest over `(schema_version, files, edges)`.
    /// Intentionally excludes `repo_root` so identical trees hash identically.
    pub digest_sha256: String,
}

/// One cross-boundary reference from a kept file into a retired file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeViolation {
    pub source_file: String,
    pub line: usize,
    pub target_raw: String,
    pub target_file: String,
    pub edge_kind: String,
    pub reason: String,
}

/// Report produced by [`scope_check_with_index`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeCheckIndexReport {
    pub clean: bool,
    pub index_digest_sha256: String,
    pub kept_files: Vec<String>,
    pub retired_files: Vec<String>,
    pub edges_checked: usize,
    pub violations: Vec<ScopeViolation>,
}

// ---------------------------------------------------------------------------
// Path & hashing utilities
// ---------------------------------------------------------------------------

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn normalize_rel_path(path: &str) -> String {
    let slash = path.replace('\\', "/");
    let mut parts = Vec::new();
    for part in slash.split('/') {
        match part {
            "" | "." => continue,
            ".." => {
                let _ = parts.pop();
            }
            seg => parts.push(seg),
        }
    }
    parts.join("/")
}

fn parent_dir_posix(rel_path: &str) -> &str {
    match rel_path.rfind('/') {
        Some(idx) => &rel_path[..idx],
        None => "",
    }
}

fn join_posix(dir: &str, child: &str) -> String {
    if dir.is_empty() {
        normalize_rel_path(child)
    } else {
        normalize_rel_path(&format!("{dir}/{child}"))
    }
}

fn detect_language(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "py" | "pyi" => Some("python"),
        "ts" | "mts" | "cts" => Some("typescript"),
        "tsx" => Some("tsx"),
        "js" | "jsx" | "mjs" | "cjs" => Some("javascript"),
        "rs" => Some("rust"),
        "c" | "h" => Some("c"),
        "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" => Some("cpp"),
        _ => None,
    }
}

fn line_offsets(text: &str) -> Vec<usize> {
    let mut offsets = vec![0usize];
    for (idx, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            offsets.push(idx + 1);
        }
    }
    offsets
}

fn offset_to_line(offsets: &[usize], byte_offset: usize) -> usize {
    match offsets.binary_search(&byte_offset) {
        Ok(idx) => idx + 1,
        Err(idx) => idx.max(1),
    }
}

fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        text.lines().count()
    }
}

// ---------------------------------------------------------------------------
// Python extractor (rustpython-parser / rustpython-ast)
// ---------------------------------------------------------------------------

fn extract_python(
    path: &str,
    source: &str,
) -> (Vec<SymbolEntry>, Vec<RawEdge>) {
    let mut symbols = Vec::new();
    let mut edges = Vec::new();
    let Ok(suite) = ast::Suite::parse(source, path) else {
        return (symbols, edges);
    };
    let offsets = line_offsets(source);
    walk_py_stmts(&suite, None, &offsets, &mut symbols, &mut edges);
    (symbols, edges)
}

fn walk_py_stmts(
    stmts: &[Stmt],
    parent: Option<&str>,
    offsets: &[usize],
    symbols: &mut Vec<SymbolEntry>,
    edges: &mut Vec<RawEdge>,
) {
    for stmt in stmts {
        let line = offset_to_line(offsets, stmt.start().into());
        match stmt {
            Stmt::FunctionDef(func) => {
                let name = func.name.to_string();
                symbols.push(SymbolEntry {
                    name: name.clone(),
                    kind: SymbolKind::Function,
                    line,
                    parent: parent.map(ToOwned::to_owned),
                });
                let next_parent = match parent {
                    Some(p) => format!("{p}.{name}"),
                    None => name,
                };
                walk_py_stmts(&func.body, Some(&next_parent), offsets, symbols, edges);
            }
            Stmt::AsyncFunctionDef(func) => {
                let name = func.name.to_string();
                symbols.push(SymbolEntry {
                    name: name.clone(),
                    kind: SymbolKind::AsyncFunction,
                    line,
                    parent: parent.map(ToOwned::to_owned),
                });
                let next_parent = match parent {
                    Some(p) => format!("{p}.{name}"),
                    None => name,
                };
                walk_py_stmts(&func.body, Some(&next_parent), offsets, symbols, edges);
            }
            Stmt::ClassDef(cls) => {
                let name = cls.name.to_string();
                symbols.push(SymbolEntry {
                    name: name.clone(),
                    kind: SymbolKind::Class,
                    line,
                    parent: parent.map(ToOwned::to_owned),
                });
                let next_parent = match parent {
                    Some(p) => format!("{p}.{name}"),
                    None => name,
                };
                walk_py_stmts(&cls.body, Some(&next_parent), offsets, symbols, edges);
            }
            Stmt::Import(import) => {
                for alias in &import.names {
                    edges.push(RawEdge {
                        line,
                        kind: "py_import".to_string(),
                        target_raw: alias.name.to_string(),
                        py_level: 0,
                        py_names: Vec::new(),
                    });
                }
            }
            Stmt::ImportFrom(import_from) => {
                let level = import_from.level.map_or(0, |lvl| lvl.to_usize());
                let module = import_from
                    .module
                    .as_ref()
                    .map(|m| m.to_string())
                    .unwrap_or_default();
                let dots = ".".repeat(level);
                let target_raw = format!("{dots}{module}");
                let py_names = import_from
                    .names
                    .iter()
                    .map(|alias| alias.name.to_string())
                    .collect();
                edges.push(RawEdge {
                    line,
                    kind: "py_import_from".to_string(),
                    target_raw,
                    py_level: level,
                    py_names,
                });
            }
            Stmt::If(node) => {
                walk_py_stmts(&node.body, parent, offsets, symbols, edges);
                walk_py_stmts(&node.orelse, parent, offsets, symbols, edges);
            }
            Stmt::For(node) => {
                walk_py_stmts(&node.body, parent, offsets, symbols, edges);
                walk_py_stmts(&node.orelse, parent, offsets, symbols, edges);
            }
            Stmt::AsyncFor(node) => {
                walk_py_stmts(&node.body, parent, offsets, symbols, edges);
                walk_py_stmts(&node.orelse, parent, offsets, symbols, edges);
            }
            Stmt::While(node) => {
                walk_py_stmts(&node.body, parent, offsets, symbols, edges);
                walk_py_stmts(&node.orelse, parent, offsets, symbols, edges);
            }
            Stmt::With(node) => {
                walk_py_stmts(&node.body, parent, offsets, symbols, edges);
            }
            Stmt::AsyncWith(node) => {
                walk_py_stmts(&node.body, parent, offsets, symbols, edges);
            }
            Stmt::Try(node) => {
                walk_py_stmts(&node.body, parent, offsets, symbols, edges);
                for handler in &node.handlers {
                    let ast::ExceptHandler::ExceptHandler(h) = handler;
                    walk_py_stmts(&h.body, parent, offsets, symbols, edges);
                }
                walk_py_stmts(&node.orelse, parent, offsets, symbols, edges);
                walk_py_stmts(&node.finalbody, parent, offsets, symbols, edges);
            }
            Stmt::TryStar(node) => {
                walk_py_stmts(&node.body, parent, offsets, symbols, edges);
                for handler in &node.handlers {
                    let ast::ExceptHandler::ExceptHandler(h) = handler;
                    walk_py_stmts(&h.body, parent, offsets, symbols, edges);
                }
                walk_py_stmts(&node.orelse, parent, offsets, symbols, edges);
                walk_py_stmts(&node.finalbody, parent, offsets, symbols, edges);
            }
            Stmt::Match(node) => {
                for case in &node.cases {
                    walk_py_stmts(&case.body, parent, offsets, symbols, edges);
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// JS / TS extractor (tree-sitter)
// ---------------------------------------------------------------------------

fn strip_quotes(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\''))
            || (trimmed.starts_with('`') && trimmed.ends_with('`')))
    {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

fn node_text<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    source.get(node.byte_range()).unwrap_or("")
}

fn extract_js_ts(
    language: &str,
    source: &str,
) -> (Vec<SymbolEntry>, Vec<RawEdge>) {
    let mut symbols = Vec::new();
    let mut edges = Vec::new();

    let grammar: tree_sitter::Language = match language {
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "typescript" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        _ => tree_sitter_javascript::LANGUAGE.into(),
    };
    let mut parser = Parser::new();
    if parser.set_language(&grammar).is_err() {
        return (symbols, edges);
    }
    let Some(tree) = parser.parse(source, None) else {
        return (symbols, edges);
    };

    walk_ts_node(tree.root_node(), source, None, &mut symbols, &mut edges);
    (symbols, edges)
}

fn walk_ts_node(
    node: Node<'_>,
    source: &str,
    parent: Option<&str>,
    symbols: &mut Vec<SymbolEntry>,
    edges: &mut Vec<RawEdge>,
) {
    let kind = node.kind();
    let line = node.start_position().row + 1;
    let mut next_parent: Option<String> = None;

    match kind {
        "function_declaration" | "generator_function_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = node_text(name_node, source).to_string();
                let is_async = node_text(node, source)
                    .trim_start()
                    .starts_with("async ");
                symbols.push(SymbolEntry {
                    name,
                    kind: if is_async {
                        SymbolKind::AsyncFunction
                    } else {
                        SymbolKind::Function
                    },
                    line,
                    parent: parent.map(ToOwned::to_owned),
                });
            }
        }
        "class_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = node_text(name_node, source).to_string();
                symbols.push(SymbolEntry {
                    name: name.clone(),
                    kind: SymbolKind::Class,
                    line,
                    parent: parent.map(ToOwned::to_owned),
                });
                next_parent = Some(match parent {
                    Some(p) => format!("{p}.{name}"),
                    None => name,
                });
            }
        }
        "method_definition" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = node_text(name_node, source).to_string();
                symbols.push(SymbolEntry {
                    name,
                    kind: SymbolKind::Function,
                    line,
                    parent: parent.map(ToOwned::to_owned),
                });
            }
        }
        "interface_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                symbols.push(SymbolEntry {
                    name: node_text(name_node, source).to_string(),
                    kind: SymbolKind::Interface,
                    line,
                    parent: parent.map(ToOwned::to_owned),
                });
            }
        }
        "type_alias_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                symbols.push(SymbolEntry {
                    name: node_text(name_node, source).to_string(),
                    kind: SymbolKind::TypeAlias,
                    line,
                    parent: parent.map(ToOwned::to_owned),
                });
            }
        }
        "enum_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                symbols.push(SymbolEntry {
                    name: node_text(name_node, source).to_string(),
                    kind: SymbolKind::Enum,
                    line,
                    parent: parent.map(ToOwned::to_owned),
                });
            }
        }
        "import_statement" => {
            if let Some(src_node) = node.child_by_field_name("source") {
                let target = strip_quotes(node_text(src_node, source));
                if !target.is_empty() {
                    edges.push(RawEdge {
                        line,
                        kind: "js_import".to_string(),
                        target_raw: target,
                        py_level: 0,
                        py_names: Vec::new(),
                    });
                }
            }
        }
        "export_statement" => {
            if let Some(src_node) = node.child_by_field_name("source") {
                let target = strip_quotes(node_text(src_node, source));
                if !target.is_empty() {
                    edges.push(RawEdge {
                        line,
                        kind: "js_reexport".to_string(),
                        target_raw: target,
                        py_level: 0,
                        py_names: Vec::new(),
                    });
                }
            }
        }
        "call_expression" => {
            if let Some(func_node) = node.child_by_field_name("function")
                && node_text(func_node, source) == "require"
                && let Some(args_node) = node.child_by_field_name("arguments")
            {
                let mut cursor = args_node.walk();
                for child in args_node.named_children(&mut cursor) {
                    if child.kind() == "string" {
                        let target = strip_quotes(node_text(child, source));
                        if !target.is_empty() {
                            edges.push(RawEdge {
                                line,
                                kind: "js_require".to_string(),
                                target_raw: target,
                                py_level: 0,
                                py_names: Vec::new(),
                            });
                        }
                    }
                    break;
                }
            }
        }
        _ => {}
    }

    let child_parent = next_parent.as_deref().or(parent);
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_ts_node(child, source, child_parent, symbols, edges);
    }
}

// ---------------------------------------------------------------------------
// Rust / C / C++ lexical-regex extractors
// ---------------------------------------------------------------------------

/// Replace C-style line/block comments with spaces while preserving newlines
/// so regex extraction stays accurate and keeps original line numbers.
///
/// Correctly skips Rust raw strings (`r"..."`, `r#"..."#`, `br#"..."#`) and
/// distinguishes Rust lifetimes (`'a`, `'static`) from character literals.
fn strip_c_like_comments(source: &str) -> String {
    strip_c_like_comments_inner(source, false)
}

fn strip_rust_comments(source: &str) -> String {
    strip_c_like_comments_inner(source, true)
}

fn strip_c_like_comments_inner(source: &str, is_rust: bool) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut i = 0;
    let mut in_block = false;
    let mut in_string = false;

    while i < bytes.len() {
        let b = bytes[i];
        if in_block {
            if b == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                in_block = false;
                out.push_str("  ");
                i += 2;
            } else {
                out.push(if b == b'\n' { '\n' } else { ' ' });
                i += 1;
            }
            continue;
        }
        if in_string {
            if b == b'\\' && i + 1 < bytes.len() {
                let ch = source[i..].chars().next().unwrap_or(' ');
                out.push(ch);
                i += ch.len_utf8();
                if i < bytes.len() {
                    let next_ch = source[i..].chars().next().unwrap_or(' ');
                    out.push(next_ch);
                    i += next_ch.len_utf8();
                }
                continue;
            }
            let ch = source[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
            if b == b'"' {
                in_string = false;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                out.push(' ');
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            in_block = true;
            out.push_str("  ");
            i += 2;
            continue;
        }
        // Rust raw strings: r"...", r#"..."#, br"...", br#"..."#, cr"...", cr#"..."#
        if is_rust && b == b'r' {
            let prev_is_ident = i > 0 && {
                let pb = bytes[i - 1];
                if pb == b'b' || pb == b'c' {
                    i >= 2 && (bytes[i - 2].is_ascii_alphanumeric() || bytes[i - 2] == b'_')
                } else {
                    pb.is_ascii_alphanumeric() || pb == b'_'
                }
            };
            if !prev_is_ident {
                let mut h = i + 1;
                while h < bytes.len() && bytes[h] == b'#' {
                    h += 1;
                }
                if h < bytes.len() && bytes[h] == b'"' {
                    let hashes = h - (i + 1);
                    out.push_str(&source[i..=h]);
                    i = h + 1;
                    while i < bytes.len() {
                        let ch = source[i..].chars().next().unwrap_or(' ');
                        out.push(ch);
                        let is_quote = ch == '"';
                        i += ch.len_utf8();
                        if is_quote
                            && i + hashes <= bytes.len()
                            && bytes[i..i + hashes].iter().all(|&hb| hb == b'#')
                        {
                            for _ in 0..hashes {
                                out.push('#');
                            }
                            i += hashes;
                            break;
                        }
                    }
                    continue;
                }
            }
        }
        if b == b'"' {
            in_string = true;
            out.push('"');
            i += 1;
            continue;
        }
        // Distinguish char literals ('a', '\n', '\'', '\u{...}') from Rust
        // lifetimes ('a, 'static, 'foo) and C++ digit separators (1'000).
        if b == b'\'' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                out.push('\'');
                i += 1;
                // Consume escaped char literal body up to closing single quote.
                while i < bytes.len() {
                    let ch = source[i..].chars().next().unwrap_or(' ');
                    out.push(ch);
                    i += ch.len_utf8();
                    if ch == '\\' && i < bytes.len() {
                        let esc = source[i..].chars().next().unwrap_or(' ');
                        out.push(esc);
                        i += esc.len_utf8();
                    } else if ch == '\'' {
                        break;
                    } else if ch == '\n' {
                        break;
                    }
                }
                continue;
            }
            if let Some(ch) = source[i + 1..].chars().next() {
                let after = i + 1 + ch.len_utf8();
                if ch != '\n' && ch != '\'' && after < bytes.len() && bytes[after] == b'\'' {
                    out.push('\'');
                    out.push(ch);
                    out.push('\'');
                    i = after + 1;
                    continue;
                }
            }
            // Lifetime or stray apostrophe: emit literally without entering quote state.
            out.push('\'');
            i += 1;
            continue;
        }
        let ch = source[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

struct RustRegexes {
    re_fn: Regex,
    re_struct: Regex,
    re_enum: Regex,
    re_impl: Regex,
    re_mod_decl: Regex,
    re_mod_inline: Regex,
    re_use: Regex,
    re_const: Regex,
}

fn rust_regexes() -> Result<&'static RustRegexes> {
    static RE: OnceLock<RustRegexes> = OnceLock::new();
    if let Some(cached) = RE.get() {
        return Ok(cached);
    }
    let compiled = RustRegexes {
        re_fn: Regex::new(
            r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:unsafe\s+)?(?:extern\s+\S+\s+)?(async\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)",
        )?,
        re_struct: Regex::new(r"^\s*(?:pub(?:\([^)]*\))?\s+)?struct\s+([A-Za-z_][A-Za-z0-9_]*)")?,
        re_enum: Regex::new(r"^\s*(?:pub(?:\([^)]*\))?\s+)?enum\s+([A-Za-z_][A-Za-z0-9_]*)")?,
        re_impl: Regex::new(
            r"^\s*impl(?:<[^>]*>)?\s+(?:[A-Za-z_][A-Za-z0-9_:]*\s+for\s+)?([A-Za-z_][A-Za-z0-9_]*)",
        )?,
        re_mod_decl: Regex::new(
            r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;",
        )?,
        re_mod_inline: Regex::new(
            r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*\{",
        )?,
        re_use: Regex::new(r"^\s*(?:pub(?:\([^)]*\))?\s+)?use\s+([^;]+);")?,
        re_const: Regex::new(
            r"^\s*(?:pub(?:\([^)]*\))?\s+)?const\s+([A-Za-z_][A-Za-z0-9_]*)\s*:",
        )?,
    };
    Ok(RE.get_or_init(|| compiled))
}

struct CCppRegexes {
    re_include: Regex,
    re_struct: Regex,
    re_class: Regex,
    re_enum: Regex,
    re_ns: Regex,
    re_fn: Regex,
}

fn c_cpp_regexes() -> Result<&'static CCppRegexes> {
    static RE: OnceLock<CCppRegexes> = OnceLock::new();
    if let Some(cached) = RE.get() {
        return Ok(cached);
    }
    let compiled = CCppRegexes {
        re_include: Regex::new(r#"^\s*#\s*include\s*([<"])([^>"]+)[>"]"#)?,
        re_struct: Regex::new(r"^\s*(?:typedef\s+)?struct\s+([A-Za-z_][A-Za-z0-9_]*)\b")?,
        re_class: Regex::new(r"^\s*class\s+([A-Za-z_][A-Za-z0-9_]*)\b")?,
        re_enum: Regex::new(
            r"^\s*(?:typedef\s+)?enum(?:\s+class)?\s+([A-Za-z_][A-Za-z0-9_]*)\b",
        )?,
        re_ns: Regex::new(r"^\s*namespace\s+([A-Za-z_][A-Za-z0-9_:]*)\s*\{?")?,
        re_fn: Regex::new(
            r"^\s*(?:(?:static|inline|extern|virtual|constexpr|const|unsigned|signed|struct|class)\s+)*[A-Za-z_][A-Za-z0-9_:*&<>]*\s+([A-Za-z_][A-Za-z0-9_]*)\s*\([^;]*\)\s*(?:const\s*)?(?:noexcept\s*)?(?:override\s*)?\{",
        )?,
    };
    Ok(RE.get_or_init(|| compiled))
}

/// Expand braced Rust `use` paths such as `crate::{foo, bar::Baz, sub::{a, b}}`
/// into individual flat `use` paths.
fn expand_rust_use_targets(raw: &str) -> Vec<String> {
    let trimmed = raw.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let Some(open_idx) = trimmed.find('{') else {
        let no_alias = trimmed.split(" as ").next().unwrap_or(trimmed).trim();
        let cleaned = no_alias.trim_end_matches("::*").trim_end_matches("::").trim();
        if cleaned.is_empty() {
            return Vec::new();
        }
        return vec![cleaned.to_string()];
    };
    let Some(close_idx) = trimmed.rfind('}') else {
        return vec![trimmed.to_string()];
    };
    if close_idx <= open_idx {
        return vec![trimmed.to_string()];
    }

    let prefix = trimmed[..open_idx].trim().trim_end_matches("::").trim();
    let inner = &trimmed[open_idx + 1..close_idx];

    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in inner.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(inner[start..idx].trim());
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(inner[start..].trim());

    let mut out = Vec::new();
    for part in parts {
        if part.is_empty() || part == "*" {
            continue;
        }
        if part == "self" || part.starts_with("self ") {
            if !prefix.is_empty() {
                out.push(prefix.to_string());
            }
            continue;
        }
        let joined = if prefix.is_empty() {
            part.to_string()
        } else {
            format!("{prefix}::{part}")
        };
        out.extend(expand_rust_use_targets(&joined));
    }
    out
}

fn extract_rust(source: &str) -> Result<(Vec<SymbolEntry>, Vec<RawEdge>)> {
    let cleaned = strip_rust_comments(source);
    let rx = rust_regexes()?;

    let mut symbols = Vec::new();
    let mut edges = Vec::new();

    for (idx, line_text) in cleaned.lines().enumerate() {
        let line = idx + 1;
        if let Some(cap) = rx.re_fn.captures(line_text) {
            let kind = if cap.get(1).is_some() {
                SymbolKind::AsyncFunction
            } else {
                SymbolKind::Function
            };
            symbols.push(SymbolEntry {
                name: cap[2].to_string(),
                kind,
                line,
                parent: None,
            });
        } else if let Some(cap) = rx.re_struct.captures(line_text) {
            symbols.push(SymbolEntry {
                name: cap[1].to_string(),
                kind: SymbolKind::Struct,
                line,
                parent: None,
            });
        } else if let Some(cap) = rx.re_enum.captures(line_text) {
            symbols.push(SymbolEntry {
                name: cap[1].to_string(),
                kind: SymbolKind::Enum,
                line,
                parent: None,
            });
        } else if let Some(cap) = rx.re_impl.captures(line_text) {
            symbols.push(SymbolEntry {
                name: cap[1].to_string(),
                kind: SymbolKind::Impl,
                line,
                parent: None,
            });
        } else if let Some(cap) = rx.re_mod_decl.captures(line_text) {
            let mod_name = cap[1].to_string();
            symbols.push(SymbolEntry {
                name: mod_name.clone(),
                kind: SymbolKind::Module,
                line,
                parent: None,
            });
            edges.push(RawEdge {
                line,
                kind: "rust_mod".to_string(),
                target_raw: mod_name,
                py_level: 0,
                py_names: Vec::new(),
            });
        } else if let Some(cap) = rx.re_mod_inline.captures(line_text) {
            symbols.push(SymbolEntry {
                name: cap[1].to_string(),
                kind: SymbolKind::Module,
                line,
                parent: None,
            });
        } else if let Some(cap) = rx.re_use.captures(line_text) {
            let expanded = expand_rust_use_targets(cap[1].trim());
            for target in expanded {
                edges.push(RawEdge {
                    line,
                    kind: "rust_use".to_string(),
                    target_raw: target,
                    py_level: 0,
                    py_names: Vec::new(),
                });
            }
        } else if let Some(cap) = rx.re_const.captures(line_text) {
            symbols.push(SymbolEntry {
                name: cap[1].to_string(),
                kind: SymbolKind::Const,
                line,
                parent: None,
            });
        }
    }

    Ok((symbols, edges))
}

fn extract_c_cpp(source: &str) -> Result<(Vec<SymbolEntry>, Vec<RawEdge>)> {
    let cleaned = strip_c_like_comments(source);
    let rx = c_cpp_regexes()?;

    let mut symbols = Vec::new();
    let mut edges = Vec::new();

    for (idx, line_text) in cleaned.lines().enumerate() {
        let line = idx + 1;
        if let Some(cap) = rx.re_include.captures(line_text) {
            let delimiter = &cap[1];
            let target = cap[2].trim().to_string();
            edges.push(RawEdge {
                line,
                kind: if delimiter == "\"" {
                    "c_include_local".to_string()
                } else {
                    "c_include_system".to_string()
                },
                target_raw: target,
                py_level: 0,
                py_names: Vec::new(),
            });
        } else if let Some(cap) = rx.re_struct.captures(line_text) {
            symbols.push(SymbolEntry {
                name: cap[1].to_string(),
                kind: SymbolKind::Struct,
                line,
                parent: None,
            });
        } else if let Some(cap) = rx.re_class.captures(line_text) {
            symbols.push(SymbolEntry {
                name: cap[1].to_string(),
                kind: SymbolKind::Class,
                line,
                parent: None,
            });
        } else if let Some(cap) = rx.re_enum.captures(line_text) {
            symbols.push(SymbolEntry {
                name: cap[1].to_string(),
                kind: SymbolKind::Enum,
                line,
                parent: None,
            });
        } else if let Some(cap) = rx.re_ns.captures(line_text) {
            symbols.push(SymbolEntry {
                name: cap[1].to_string(),
                kind: SymbolKind::Namespace,
                line,
                parent: None,
            });
        } else if let Some(cap) = rx.re_fn.captures(line_text) {
            let name = &cap[1];
            if !matches!(name, "if" | "for" | "while" | "switch" | "catch" | "return") {
                symbols.push(SymbolEntry {
                    name: name.to_string(),
                    kind: SymbolKind::Function,
                    line,
                    parent: None,
                });
            }
        }
    }

    Ok((symbols, edges))
}

// ---------------------------------------------------------------------------
// Cross-language edge resolution
// ---------------------------------------------------------------------------

fn resolve_python_target(
    source_file: &str,
    edge: &RawEdge,
    all_files: &BTreeSet<String>,
) -> (Option<String>, String) {
    let mut base_dir = parent_dir_posix(source_file).to_string();
    let module_part = edge.target_raw.trim_start_matches('.');
    if edge.py_level > 0 {
        for _ in 1..edge.py_level {
            base_dir = parent_dir_posix(&base_dir).to_string();
        }
    }

    let mut candidates = Vec::new();
    let rel_prefix = if edge.py_level > 0 {
        if module_part.is_empty() {
            base_dir.clone()
        } else {
            join_posix(&base_dir, &module_part.replace('.', "/"))
        }
    } else {
        module_part.replace('.', "/")
    };

    if !rel_prefix.is_empty() {
        candidates.push(format!("{rel_prefix}.py"));
        candidates.push(format!("{rel_prefix}.pyi"));
        candidates.push(format!("{rel_prefix}/__init__.py"));
    }
    for name in &edge.py_names {
        if name == "*" {
            continue;
        }
        let sub = if rel_prefix.is_empty() {
            name.clone()
        } else {
            format!("{rel_prefix}/{name}")
        };
        candidates.push(format!("{sub}.py"));
        candidates.push(format!("{sub}/__init__.py"));
    }

    for candidate in candidates {
        let normalized = normalize_rel_path(&candidate);
        if all_files.contains(&normalized) {
            return (
                Some(normalized),
                format!("resolved python import `{}`", edge.target_raw),
            );
        }
    }

    (
        None,
        format!("external or unresolved python import `{}`", edge.target_raw),
    )
}

fn resolve_js_target(
    source_file: &str,
    target_raw: &str,
    all_files: &BTreeSet<String>,
) -> (Option<String>, String) {
    if !target_raw.starts_with('.') {
        return (
            None,
            format!("package or external JS/TS specifier `{target_raw}`"),
        );
    }
    let base_dir = parent_dir_posix(source_file);
    let base = join_posix(base_dir, target_raw);
    let exts = [
        "",
        ".ts",
        ".tsx",
        ".mts",
        ".cts",
        ".js",
        ".jsx",
        ".mjs",
        ".cjs",
        "/index.ts",
        "/index.tsx",
        "/index.js",
        "/index.jsx",
    ];
    for ext in exts {
        let candidate = normalize_rel_path(&format!("{base}{ext}"));
        if all_files.contains(&candidate) {
            return (
                Some(candidate),
                format!("resolved JS/TS import `{target_raw}`"),
            );
        }
    }
    (
        None,
        format!("unresolved relative JS/TS import `{target_raw}`"),
    )
}

fn resolve_rust_target(
    source_file: &str,
    edge: &RawEdge,
    all_files: &BTreeSet<String>,
) -> (Option<String>, String) {
    let dir = parent_dir_posix(source_file);
    if edge.kind == "rust_mod" {
        let name = edge.target_raw.trim();
        let candidates = [
            join_posix(dir, &format!("{name}.rs")),
            join_posix(dir, &format!("{name}/mod.rs")),
        ];
        for candidate in candidates {
            if all_files.contains(&candidate) {
                return (
                    Some(candidate),
                    format!("resolved rust module declaration `mod {name};`"),
                );
            }
        }
        return (
            None,
            format!("unresolved rust module declaration `mod {name};`"),
        );
    }

    // rust_use: inspect crate:: / super:: / self:: paths (also expand braced imports if called directly)
    let raw = edge.target_raw.trim();
    if raw.contains('{') {
        let expanded = expand_rust_use_targets(raw);
        let mut first_unresolved = None;
        for single in expanded {
            let sub_edge = RawEdge {
                line: edge.line,
                kind: edge.kind.clone(),
                target_raw: single,
                py_level: 0,
                py_names: Vec::new(),
            };
            let (resolved, reason) = resolve_rust_target(source_file, &sub_edge, all_files);
            if resolved.is_some() {
                return (resolved, reason);
            }
            if first_unresolved.is_none() {
                first_unresolved = Some(reason);
            }
        }
        return (
            None,
            first_unresolved.unwrap_or_else(|| format!("unresolved rust use `{raw}`")),
        );
    }
    let trimmed = raw
        .split(" as ")
        .next()
        .unwrap_or(raw)
        .trim()
        .trim_end_matches("::*")
        .trim_end_matches("::");
    let segments: Vec<&str> = trimmed.split("::").filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return (None, format!("unresolved rust use `{raw}`"));
    }

    let (root_dir, start_idx) = match segments[0] {
        "crate" => {
            if let Some(src_idx) = source_file.rfind("/src/") {
                (source_file[..src_idx + 4].to_string(), 1)
            } else if source_file.starts_with("src/") {
                ("src".to_string(), 1)
            } else {
                ("".to_string(), 1)
            }
        }
        "self" => (dir.to_string(), 1),
        "super" => (parent_dir_posix(dir).to_string(), 1),
        _ => {
            return (None, format!("external or prelude rust use `{raw}`"));
        }
    };

    if start_idx >= segments.len() {
        return (None, format!("crate/module root rust use `{raw}`"));
    }

    let tail = &segments[start_idx..];
    for len in (1..=tail.len()).rev() {
        let joined = tail[..len].join("/");
        let c1 = join_posix(&root_dir, &format!("{joined}.rs"));
        let c2 = join_posix(&root_dir, &format!("{joined}/mod.rs"));
        if all_files.contains(&c1) {
            return (Some(c1), format!("resolved rust use `{raw}`"));
        }
        if all_files.contains(&c2) {
            return (Some(c2), format!("resolved rust use `{raw}`"));
        }
    }

    (None, format!("unresolved internal rust use `{raw}`"))
}

fn resolve_c_include_target(
    source_file: &str,
    edge: &RawEdge,
    all_files: &BTreeSet<String>,
) -> (Option<String>, String) {
    if edge.kind == "c_include_system" {
        return (
            None,
            format!("system header `#include <{}>`", edge.target_raw),
        );
    }
    let dir = parent_dir_posix(source_file);
    let local = join_posix(dir, &edge.target_raw);
    if all_files.contains(&local) {
        return (
            Some(local),
            format!("resolved local include `\"{}\"`", edge.target_raw),
        );
    }
    let root_rel = normalize_rel_path(&edge.target_raw);
    if all_files.contains(&root_rel) {
        return (
            Some(root_rel),
            format!("resolved repo-root include `\"{}\"`", edge.target_raw),
        );
    }
    (
        None,
        format!("unresolved local include `\"{}\"`", edge.target_raw),
    )
}

fn compute_index_digest(schema_version: u32, files: &[FileNode], edges: &[EdgeEntry]) -> Result<String> {
    #[derive(Serialize)]
    struct DigestPayload<'a> {
        schema_version: u32,
        files: &'a [FileNode],
        edges: &'a [EdgeEntry],
    }
    let canonical = serde_json::to_vec(&DigestPayload {
        schema_version,
        files,
        edges,
    })
    .context("serializing structure index for digest computation")?;
    Ok(sha256_hex(&canonical))
}

/// Build a deterministic [`StructureIndex`] for `repo_root`.
pub fn build_structure_index(repo_root: impl AsRef<Path>) -> Result<StructureIndex> {
    let repo_root = repo_root.as_ref();
    ensure!(
        repo_root.is_dir(),
        "repository root is not a directory: {}",
        repo_root.display()
    );
    let canonical_root = fs::canonicalize(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());

    let mut walker = WalkBuilder::new(&canonical_root);
    walker.hidden(false).filter_entry(|entry| {
        let name = entry.file_name().to_string_lossy();
        name != ".git" && name != "target" && name != "node_modules" && name != "__pycache__"
    });

    let mut discovered: BTreeMap<String, (String, &'static str, Vec<u8>)> = BTreeMap::new();
    for entry in walker.build() {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let path = entry.path();
        let Some(language) = detect_language(path) else {
            continue;
        };
        let Ok(rel) = path.strip_prefix(&canonical_root) else {
            continue;
        };
        let rel_posix = normalize_rel_path(&rel.to_string_lossy());
        if rel_posix.is_empty() {
            continue;
        }
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(_) => continue,
        };
        let text = String::from_utf8_lossy(&bytes).into_owned();
        discovered.insert(rel_posix, (text, language, bytes));
    }

    let all_files: BTreeSet<String> = discovered.keys().cloned().collect();
    let mut files = Vec::with_capacity(discovered.len());
    let mut edges = Vec::new();

    for (rel_posix, (text, language, bytes)) in discovered {
        let (mut symbols, raw_edges) = match language {
            "python" => extract_python(&rel_posix, &text),
            "typescript" | "tsx" | "javascript" => extract_js_ts(language, &text),
            "rust" => extract_rust(&text)?,
            "c" | "cpp" => extract_c_cpp(&text)?,
            _ => (Vec::new(), Vec::new()),
        };
        symbols.sort();

        for raw in raw_edges {
            let (target_file, reason) = match raw.kind.as_str() {
                "py_import" | "py_import_from" => {
                    resolve_python_target(&rel_posix, &raw, &all_files)
                }
                "js_import" | "js_reexport" | "js_require" => {
                    resolve_js_target(&rel_posix, &raw.target_raw, &all_files)
                }
                "rust_mod" | "rust_use" => resolve_rust_target(&rel_posix, &raw, &all_files),
                "c_include_local" | "c_include_system" => {
                    resolve_c_include_target(&rel_posix, &raw, &all_files)
                }
                _ => (None, format!("unhandled edge kind `{}`", raw.kind)),
            };
            edges.push(EdgeEntry {
                source_file: rel_posix.clone(),
                line: raw.line,
                kind: raw.kind,
                target_raw: raw.target_raw,
                target_file,
                reason,
            });
        }

        files.push(FileNode {
            path: rel_posix,
            language: language.to_string(),
            sha256: sha256_hex(&bytes),
            bytes: bytes.len(),
            lines: count_lines(&text),
            symbols,
        });
    }

    files.sort_by(|a, b| a.path.cmp(&b.path));
    edges.sort();

    let file_count = files.len();
    let symbol_count: usize = files.iter().map(|f| f.symbols.len()).sum();
    let edge_count = edges.len();
    let digest_sha256 = compute_index_digest(STRUCTURE_INDEX_SCHEMA_VERSION, &files, &edges)?;

    Ok(StructureIndex {
        schema_version: STRUCTURE_INDEX_SCHEMA_VERSION,
        repo_root: repo_root.to_string_lossy().into_owned(),
        file_count,
        symbol_count,
        edge_count,
        files,
        edges,
        digest_sha256,
    })
}

/// Check kept files against retired files using a prebuilt [`StructureIndex`].
///
/// Reports every edge whose `source_file` is in `kept` and whose resolved
/// `target_file` is in `retired`.
pub fn scope_check_with_index(
    index: &StructureIndex,
    kept: &[String],
    retired: &[String],
) -> ScopeCheckIndexReport {
    let kept_set: BTreeSet<String> = kept
        .iter()
        .map(|p| normalize_rel_path(p))
        .filter(|p| !p.is_empty())
        .collect();
    let retired_set: BTreeSet<String> = retired
        .iter()
        .map(|p| normalize_rel_path(p))
        .filter(|p| !p.is_empty())
        .collect();

    let mut edges_checked = 0usize;
    let mut violations = Vec::new();

    for edge in &index.edges {
        if !kept_set.contains(&edge.source_file) {
            continue;
        }
        edges_checked += 1;
        if let Some(target_file) = edge.target_file.as_deref()
            && retired_set.contains(target_file)
        {
            violations.push(ScopeViolation {
                source_file: edge.source_file.clone(),
                line: edge.line,
                target_raw: edge.target_raw.clone(),
                target_file: target_file.to_string(),
                edge_kind: edge.kind.clone(),
                reason: format!(
                    "kept file `{}` references retired file `{}` via {} `{}`",
                    edge.source_file, target_file, edge.kind, edge.target_raw
                ),
            });
        }
    }

    ScopeCheckIndexReport {
        clean: violations.is_empty(),
        index_digest_sha256: index.digest_sha256.clone(),
        kept_files: kept_set.into_iter().collect(),
        retired_files: retired_set.into_iter().collect(),
        edges_checked,
        violations,
    }
}

/// Save a [`StructureIndex`] as pretty JSON using atomic temp-file + rename.
pub fn save_index(index: &StructureIndex, path: impl AsRef<Path>) -> Result<()> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    let path = path.as_ref();
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("creating parent directory {}", parent.display()))?;

    let encoded = serde_json::to_string_pretty(index).context("serializing structure index")?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("index.json");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));

    let write_res = (|| -> Result<()> {
        let mut file = fs::File::create(&tmp_path)
            .with_context(|| format!("creating temp index file {}", tmp_path.display()))?;
        file.write_all(encoded.as_bytes())
            .with_context(|| format!("writing temp index file {}", tmp_path.display()))?;
        file.sync_all()
            .with_context(|| format!("syncing temp index file {}", tmp_path.display()))?;
        drop(file);
        fs::rename(&tmp_path, path).with_context(|| {
            format!(
                "atomically replacing structure index {} with {}",
                path.display(),
                tmp_path.display()
            )
        })?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

/// Load a [`StructureIndex`] from JSON and verify its SHA-256 digest.
pub fn load_index(path: impl AsRef<Path>) -> Result<StructureIndex> {
    let path = path.as_ref();
    let raw = fs::read_to_string(path)
        .with_context(|| format!("reading structure index from {}", path.display()))?;
    let index: StructureIndex = serde_json::from_str(&raw)
        .with_context(|| format!("parsing structure index JSON from {}", path.display()))?;
    let expected = compute_index_digest(index.schema_version, &index.files, &index.edges)?;
    ensure!(
        index.digest_sha256 == expected,
        "structure index digest mismatch in {}: stored={}, computed={expected}",
        path.display(),
        index.digest_sha256
    );
    Ok(index)
}

fn split_csv_paths(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

/// CLI handler for `codegraph` subcommands:
/// - `codegraph build <repo> [--out <index.json>]`
/// - `codegraph check <index.json> --kept <a,b> --retired <c,d>`
pub fn run_scope_ext_cli(args: &[String]) -> Result<String> {
    let Some(cmd) = args.first().map(String::as_str) else {
        bail!("usage: codegraph <build|check> ...");
    };
    if cmd != "codegraph" {
        bail!("unknown scope_ext command `{cmd}`; expected `codegraph`");
    }
    let Some(sub) = args.get(1).map(String::as_str) else {
        bail!("usage: codegraph <build|check> ...");
    };

    match sub {
        "build" => {
            let Some(repo) = args.get(2) else {
                bail!("usage: codegraph build <repo> [--out <index.json>]");
            };
            let mut out_path: Option<&str> = None;
            let mut i = 3;
            while i < args.len() {
                match args[i].as_str() {
                    "--out" => {
                        let Some(val) = args.get(i + 1) else {
                            bail!("--out requires a file path");
                        };
                        out_path = Some(val.as_str());
                        i += 2;
                    }
                    other => bail!("unknown argument to `codegraph build`: `{other}`"),
                }
            }
            let index = build_structure_index(repo)?;
            if let Some(path) = out_path {
                save_index(&index, path)?;
            }
            serde_json::to_string_pretty(&index).context("serializing structure index output")
        }
        "check" => {
            let Some(index_path) = args.get(2) else {
                bail!("usage: codegraph check <index.json> --kept <a,b> --retired <c,d>");
            };
            let mut kept: Vec<String> = Vec::new();
            let mut retired: Vec<String> = Vec::new();
            let mut i = 3;
            while i < args.len() {
                match args[i].as_str() {
                    "--kept" => {
                        let Some(val) = args.get(i + 1) else {
                            bail!("--kept requires a comma-separated file list");
                        };
                        kept.extend(split_csv_paths(val));
                        i += 2;
                    }
                    "--retired" => {
                        let Some(val) = args.get(i + 1) else {
                            bail!("--retired requires a comma-separated file list");
                        };
                        retired.extend(split_csv_paths(val));
                        i += 2;
                    }
                    other => bail!("unknown argument to `codegraph check`: `{other}`"),
                }
            }
            let index = load_index(index_path)?;
            let report = scope_check_with_index(&index, &kept, &retired);
            let rendered = serde_json::to_string_pretty(&report)
                .context("serializing scope check report")?;
            if !report.clean {
                bail!("{rendered}");
            }
            Ok(rendered)
        }
        other => bail!("unknown codegraph subcommand `{other}`; expected `build` or `check`"),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(prefix: &str) -> Self {
            let seq = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "subnano-scope-ext-{prefix}-{}-{nanos}-{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        fn write(&self, rel: &str, contents: &str) {
            let full = self.path.join(rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).expect("create parent");
            }
            fs::write(full, contents).expect("write fixture");
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn build_multilang_fixture(dir: &TempDir) {
        dir.write(
            "py/kept.py",
            "from .retired import legacy_helper\n\nclass Service:\n    async def run(self):\n        return legacy_helper()\n",
        );
        dir.write(
            "py/retired.py",
            "def legacy_helper():\n    return 42\n",
        );
        dir.write(
            "web/app.ts",
            "import { oldThing } from './old';\nexport interface AppConfig { port: number; }\nexport function startApp(): number { return oldThing(); }\n",
        );
        dir.write(
            "web/old.ts",
            "export function oldThing(): number { return 7; }\n",
        );
        dir.write(
            "src/lib.rs",
            "pub mod legacy;\nuse crate::legacy::helper;\npub struct Engine {}\nimpl Engine { pub fn go(&self) {} }\n",
        );
        dir.write(
            "src/legacy.rs",
            "pub fn helper() -> u32 { 9 }\n",
        );
        dir.write(
            "native/main.cpp",
            "#include \"old.hpp\"\n#include <vector>\nint compute() { return old_val(); }\n",
        );
        dir.write(
            "native/old.hpp",
            "inline int old_val() { return 1; }\n",
        );
    }

    #[test]
    fn indexes_python_ts_rust_cpp_symbols_and_edges() {
        let dir = TempDir::new("multilang");
        build_multilang_fixture(&dir);

        let index = build_structure_index(&dir.path).expect("build index");
        assert_eq!(index.file_count, 8);
        assert!(index.symbol_count >= 10);
        assert!(index.edge_count >= 6);

        let find_file = |p: &str| {
            index
                .files
                .iter()
                .find(|f| f.path == p)
                .unwrap_or_else(|| panic!("missing file {p}"))
        };

        let py_kept = find_file("py/kept.py");
        assert_eq!(py_kept.language, "python");
        assert!(py_kept.symbols.iter().any(|s| s.name == "Service" && s.kind == SymbolKind::Class));
        assert!(
            py_kept
                .symbols
                .iter()
                .any(|s| s.name == "run" && s.kind == SymbolKind::AsyncFunction)
        );

        let ts_app = find_file("web/app.ts");
        assert_eq!(ts_app.language, "typescript");
        assert!(
            ts_app
                .symbols
                .iter()
                .any(|s| s.name == "AppConfig" && s.kind == SymbolKind::Interface)
        );
        assert!(
            ts_app
                .symbols
                .iter()
                .any(|s| s.name == "startApp" && s.kind == SymbolKind::Function)
        );

        let rs_lib = find_file("src/lib.rs");
        assert_eq!(rs_lib.language, "rust");
        assert!(rs_lib.symbols.iter().any(|s| s.name == "Engine" && s.kind == SymbolKind::Struct));
        assert!(rs_lib.symbols.iter().any(|s| s.name == "legacy" && s.kind == SymbolKind::Module));

        let cpp_main = find_file("native/main.cpp");
        assert_eq!(cpp_main.language, "cpp");
        assert!(
            cpp_main
                .symbols
                .iter()
                .any(|s| s.name == "compute" && s.kind == SymbolKind::Function)
        );

        let has_edge = |src: &str, dst: &str| {
            index
                .edges
                .iter()
                .any(|e| e.source_file == src && e.target_file.as_deref() == Some(dst))
        };
        assert!(has_edge("py/kept.py", "py/retired.py"));
        assert!(has_edge("web/app.ts", "web/old.ts"));
        assert!(has_edge("src/lib.rs", "src/legacy.rs"));
        assert!(has_edge("native/main.cpp", "native/old.hpp"));
    }

    #[test]
    fn scope_check_catches_retired_imports_and_passes_when_clean() {
        let dir = TempDir::new("scope-check");
        build_multilang_fixture(&dir);

        let index = build_structure_index(&dir.path).expect("build index");
        let kept = vec![
            "py/kept.py".to_string(),
            "web/app.ts".to_string(),
            "src/lib.rs".to_string(),
            "native/main.cpp".to_string(),
        ];
        let retired = vec![
            "py/retired.py".to_string(),
            "web/old.ts".to_string(),
            "src/legacy.rs".to_string(),
            "native/old.hpp".to_string(),
        ];

        let report = scope_check_with_index(&index, &kept, &retired);
        assert!(!report.clean);
        assert!(
            report
                .violations
                .iter()
                .any(|v| v.source_file == "py/kept.py" && v.target_file == "py/retired.py")
        );
        assert!(
            report
                .violations
                .iter()
                .any(|v| v.source_file == "web/app.ts" && v.target_file == "web/old.ts")
        );
        assert!(
            report
                .violations
                .iter()
                .any(|v| v.source_file == "src/lib.rs" && v.target_file == "src/legacy.rs")
        );
        assert!(
            report
                .violations
                .iter()
                .any(|v| v.source_file == "native/main.cpp" && v.target_file == "native/old.hpp")
        );

        // Clean check when retired set contains no referenced files.
        let clean_report =
            scope_check_with_index(&index, &["py/kept.py".to_string()], &["web/old.ts".to_string()]);
        assert!(clean_report.clean);
        assert!(clean_report.violations.is_empty());
    }

    #[test]
    fn digest_is_deterministic_across_separate_temp_roots() {
        let dir_a = TempDir::new("digest-a");
        let dir_b = TempDir::new("digest-b");
        build_multilang_fixture(&dir_a);
        build_multilang_fixture(&dir_b);

        let idx_a = build_structure_index(&dir_a.path).expect("index a");
        let idx_b = build_structure_index(&dir_b.path).expect("index b");
        assert_eq!(idx_a.digest_sha256, idx_b.digest_sha256);
        assert_eq!(idx_a.file_count, idx_b.file_count);
        assert_eq!(idx_a.edge_count, idx_b.edge_count);
    }

    #[test]
    fn persistence_and_cli_roundtrip() {
        let dir = TempDir::new("cli");
        build_multilang_fixture(&dir);
        let index_file = dir.path.join("out").join("index.json");

        let build_args = vec![
            "codegraph".to_string(),
            "build".to_string(),
            dir.path.to_string_lossy().into_owned(),
            "--out".to_string(),
            index_file.to_string_lossy().into_owned(),
        ];
        let build_json = run_scope_ext_cli(&build_args).expect("cli build");
        let built: StructureIndex = serde_json::from_str(&build_json).expect("parse build json");
        let loaded = load_index(&index_file).expect("load index");
        assert_eq!(built.digest_sha256, loaded.digest_sha256);

        let check_args = vec![
            "codegraph".to_string(),
            "check".to_string(),
            index_file.to_string_lossy().into_owned(),
            "--kept".to_string(),
            "py/kept.py,web/app.ts".to_string(),
            "--retired".to_string(),
            "py/retired.py".to_string(),
        ];
        let check_err = run_scope_ext_cli(&check_args)
            .expect_err("non-clean codegraph check must return Err");
        let report: ScopeCheckIndexReport =
            serde_json::from_str(&check_err.to_string()).expect("parse check json from err");
        assert!(!report.clean);
        assert_eq!(report.violations.len(), 1);
        assert_eq!(report.violations[0].target_file, "py/retired.py");

        let clean_check_args = vec![
            "codegraph".to_string(),
            "check".to_string(),
            index_file.to_string_lossy().into_owned(),
            "--kept".to_string(),
            "py/kept.py".to_string(),
            "--retired".to_string(),
            "web/old.ts".to_string(),
        ];
        let clean_json = run_scope_ext_cli(&clean_check_args).expect("clean check returns Ok");
        let clean_report: ScopeCheckIndexReport =
            serde_json::from_str(&clean_json).expect("parse clean report");
        assert!(clean_report.clean);

        // Tampering with index must fail digest verification on load.
        let mut tampered = loaded;
        tampered.files[0].lines += 999;
        save_index(&tampered, &index_file).expect("save tampered");
        let err = load_index(&index_file).expect_err("tampered digest must fail");
        assert!(err.to_string().contains("digest mismatch"));
    }

    #[test]
    fn rust_extractor_handles_lifetimes_raw_strings_and_comments() {
        let src = r##"
pub struct Holder<'a, 'b> {
    // pub fn fake_inside_comment_after_lifetime() {}
    pub text: &'a str,
    pub alt: &'b str,
}
pub fn use_raw() {
    let s = r#"// not a comment /* also not */ "#;
    let c = '\'';
    let _ = (s, c);
}
/* block comment with ' apostrophe
pub fn fake_inside_block_comment() {}
*/
pub fn after_all<'static>(x: &'static str) -> &'static str { x }
"##;
        let (symbols, _edges) = extract_rust(src).expect("extract rust");
        let names: BTreeSet<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains("Holder"));
        assert!(names.contains("use_raw"));
        assert!(names.contains("after_all"));
        assert!(!names.contains("fake_inside_comment_after_lifetime"));
        assert!(!names.contains("fake_inside_block_comment"));
    }

    #[test]
    fn rust_braced_use_resolves_all_targets() {
        let dir = TempDir::new("rust-braced-use");
        dir.write(
            "src/lib.rs",
            "use crate::{foo, bar, nested::{baz, qux as q}};\n",
        );
        dir.write("src/foo.rs", "pub fn foo() {}\n");
        dir.write("src/bar.rs", "pub fn bar() {}\n");
        dir.write("src/nested/mod.rs", "pub mod baz;\npub mod qux;\n");
        dir.write("src/nested/baz.rs", "pub fn baz() {}\n");
        dir.write("src/nested/qux.rs", "pub fn qux() {}\n");

        let index = build_structure_index(&dir.path).expect("build index");
        let resolved_targets: BTreeSet<&str> = index
            .edges
            .iter()
            .filter(|e| e.source_file == "src/lib.rs" && e.kind == "rust_use")
            .filter_map(|e| e.target_file.as_deref())
            .collect();

        assert!(resolved_targets.contains("src/foo.rs"), "got {resolved_targets:?}");
        assert!(resolved_targets.contains("src/bar.rs"), "got {resolved_targets:?}");
        assert!(
            resolved_targets.contains("src/nested/baz.rs"),
            "got {resolved_targets:?}"
        );
        assert!(
            resolved_targets.contains("src/nested/qux.rs"),
            "got {resolved_targets:?}"
        );

        let report = scope_check_with_index(
            &index,
            &["src/lib.rs".to_string()],
            &["src/bar.rs".to_string()],
        );
        assert!(!report.clean);
        assert!(report.violations.iter().any(|v| v.target_file == "src/bar.rs"));
    }
}
