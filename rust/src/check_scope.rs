// Native port of nanolize.check_scope.inspect_check_scope for Python, ES-module and designed
// compiled test sources.
use crate::syntax;
use regex::Regex;
use rustpython_ast::{self as ast, Alias, Constant, Expr, Ranged, Stmt};
use rustpython_parser::Parse;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
#[cfg(windows)]
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use tree_sitter::{Node, Parser};

const LIMITATIONS: [&str; 3] = [
    "Static imports are review evidence, not proof of executed coverage; dynamic imports and transitive helpers may be missing.",
    "Shared modules do not establish use of every capability owning that file.",
    "No target module, pytest collector, conftest or repository command was executed.",
];
const MAX_NODES: usize = 1000;
const MAX_SOURCE_BYTES: usize = 2 * 1024 * 1024;

type ScopeResult<T> = Result<T, String>;

fn err<T>(message: impl Into<String>) -> ScopeResult<T> {
    Err(message.into())
}

fn base_name(arg: &str) -> &str {
    arg.rsplit(['/', '\\']).next().unwrap_or(arg)
}

fn windows_absolute(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'/' | b'\\') {
        return true;
    }
    if value.starts_with("\\\\") || value.starts_with("//") {
        // UNC paths are absolute when they have a server/share; Python's Path treats \\x as non-absolute.
        return value.trim_start_matches(['\\', '/']).contains(['\\', '/']);
    }
    false
}

fn split_path_parts(value: &str) -> Vec<&str> {
    value.split(['/', '\\']).collect()
}

fn has_parent_part(value: &str) -> bool {
    split_path_parts(value).iter().any(|part| *part == "..")
}

fn suffix_of(value: &str) -> &str {
    let name = base_name(value);
    match name.rfind('.') {
        Some(index) if index > 0 && index + 1 < name.len() => &name[index..],
        _ => "",
    }
}

fn node_source_suffixes() -> (/*source*/ &'static [&'static str], /*decl*/ &'static [&'static str]) {
    (
        &[".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"],
        &[".d.ts", ".d.mts", ".d.cts"],
    )
}

fn is_node_source(source: &str) -> bool {
    let name = base_name(source);
    let (sources, declarations) = node_source_suffixes();
    if declarations.iter().any(|s| name.ends_with(s) && name.len() > s.len()) {
        return false;
    }
    sources.iter().any(|s| name.ends_with(s) && name.len() > s.len())
}

fn is_node_of_path(path: &str) -> bool {
    let name = base_name(path).to_ascii_lowercase();
    let (sources, declarations) = node_source_suffixes();
    (sources.iter().chain(declarations.iter()))
        .any(|s| name.ends_with(s) && name.len() > s.len())
}

fn is_node_test_name(path: &str) -> bool {
    if !is_node_of_path(path) {
        return false;
    }
    let name = base_name(path);
    name.contains(".test.") || name.contains(".spec.")
}

// --- designed compiled test files (nanolize.languages.designed for compiled generators) ---------

fn is_designed_stem(stem: &str) -> bool {
    !stem.is_empty()
        && stem
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// `(language, kind)` for a designed file of a compiled language by its file name
/// (`test_<name>.cpp`, `<name>_test.go`, scenarios and benchmarks), or None.
fn designed(path: &str) -> Option<(&'static str, &'static str)> {
    let name = base_name(path);
    if let Some(body) = name.strip_suffix(".cpp") {
        for (prefix, kind) in [
            ("bench_", "benchmark"),
            ("scenario_", "scenario"),
            ("test_", "test"),
        ] {
            if let Some(stem) = body.strip_prefix(prefix)
                && is_designed_stem(stem)
            {
                return Some(("cpp", kind));
            }
        }
    }
    if let Some(body) = name.strip_suffix(".rs") {
        for (prefix, kind) in [
            ("bench_", "benchmark"),
            ("scenario_", "scenario"),
            ("test_", "test"),
        ] {
            if let Some(stem) = body.strip_prefix(prefix)
                && is_designed_stem(stem)
            {
                return Some(("rust", kind));
            }
        }
    }
    if let Some(body) = name.strip_suffix(".go") {
        for (prefix, kind) in [("bench_", "benchmark"), ("scenario_", "scenario")] {
            if let Some(stem) = body.strip_prefix(prefix)
                && is_designed_stem(stem)
            {
                return Some(("go", kind));
            }
        }
        if let Some(stem) = name.strip_suffix("_test.go")
            && is_designed_stem(stem)
        {
            return Some(("go", "test"));
        }
    }
    None
}

// --- compiled designed files: case names read from text without compiling ----------------------

fn cpp_code(text: &str) -> String {
    let bytes = text.as_bytes();
    let size = bytes.len();
    let mut out = bytes.to_vec();
    let mut index = 0;
    let blank = |out: &mut Vec<u8>, start: usize, end: usize| {
        let len = out.len();
        for byte in out.iter_mut().take(end.min(len)).skip(start.min(len)) {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    while index < size {
        if bytes[index] == b'/' && index + 1 < size && bytes[index + 1] == b'/' {
            let start = index;
            index += 2;
            while index < size && bytes[index] != b'\n' {
                index += 1;
            }
            blank(&mut out, start, index);
        } else if bytes[index] == b'/' && index + 1 < size && bytes[index + 1] == b'*' {
            let start = index;
            index += 2;
            let mut end = None;
            while index + 1 < size {
                if bytes[index] == b'*' && bytes[index + 1] == b'/' {
                    index += 2;
                    end = Some(index);
                    break;
                }
                index += 1;
            }
            let end = end.unwrap_or(size);
            index = end;
            blank(&mut out, start, end);
        } else if bytes[index] == b'"' || bytes[index] == b'\'' {
            let quote = bytes[index];
            let content_start = index + 1;
            index += 1;
            while index < size && bytes[index] != quote && bytes[index] != b'\n' {
                if bytes[index] == b'\\' && index + 1 < size {
                    index += 2;
                } else {
                    index += 1;
                }
            }
            let end = index;
            blank(&mut out, content_start, end);
            if index < size && bytes[index] == quote {
                index += 1;
            }
        } else {
            index += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

fn cpp_live(code: &str) -> String {
    let mut dead: Vec<bool> = Vec::new();
    let mut out: Vec<String> = Vec::new();
    for line in code.split('\n') {
        let trimmed = line.trim_start_matches([' ', '\t']);
        let mut handled = false;
        if let Some(after_hash) = trimmed.strip_prefix('#') {
            let after_hash = after_hash.trim_start_matches([' ', '\t']);
            let word_len = after_hash
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            let word = &after_hash[..word_len];
            let rest = after_hash[word_len..].trim();
            match word {
                "if" | "ifdef" | "ifndef" => {
                    dead.push(word == "if" && rest == "0");
                    handled = true;
                }
                "elif" | "else" => {
                    if let Some(last) = dead.last_mut() {
                        if *last {
                            *last = false;
                        }
                    }
                    handled = true;
                }
                "endif" => {
                    dead.pop();
                    handled = true;
                }
                _ => {}
            }
        }
        if handled {
            out.push(line.to_owned());
        } else if dead.iter().any(|&value| value) {
            out.push(String::new());
        } else {
            out.push(line.to_owned());
        }
    }
    out.join("\n")
}

fn cpp_cases(kind: &str, text: &str) -> Vec<String> {
    let (macro_name, prefix) = match kind {
        "test" => ("TEST", "test_"),
        "scenario" => ("SCENARIO", "scenario_"),
        "benchmark" => ("BENCH", "bench_"),
        _ => return vec![],
    };
    let code = cpp_live(&cpp_code(text));
    static REGISTRATION: OnceLock<Regex> = OnceLock::new();
    let regex = REGISTRATION.get_or_init(|| {
        Regex::new(r"(?m)(?:^|[;}])[ \t]*NANOLIZE_(TEST|SCENARIO|BENCH|SETUP)[ \t]*\([ \t]*([A-Za-z_][A-Za-z0-9_]*)[ \t]*\)")
            .expect("cpp registration regex")
    });
    let mut cases = Vec::new();
    for captures in regex.captures_iter(&code) {
        if captures.get(1).map(|m| m.as_str()) == Some(macro_name)
            && let Some(name) = captures.get(2)
        {
            cases.push(format!("{prefix}{}", name.as_str()));
        }
    }
    cases
}

fn go_view(text: &str) -> (String, HashMap<usize, Option<String>>) {
    let bytes = text.as_bytes();
    let size = bytes.len();
    let mut out = bytes.to_vec();
    let mut strings: HashMap<usize, Option<String>> = HashMap::new();
    let mut index = 0;
    let blank = |out: &mut Vec<u8>, start: usize, end: usize| {
        let len = out.len();
        for byte in out.iter_mut().take(end.min(len)).skip(start.min(len)) {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    while index < size {
        if bytes[index] == b'/' && index + 1 < size && bytes[index + 1] == b'/' {
            let start = index;
            index += 2;
            while index < size && bytes[index] != b'\n' {
                index += 1;
            }
            blank(&mut out, start, index);
        } else if bytes[index] == b'/' && index + 1 < size && bytes[index + 1] == b'*' {
            let start = index;
            let close = text[index + 2..].find("*/").map(|offset| index + 2 + offset + 2);
            let end = close.unwrap_or(size);
            blank(&mut out, start, end);
            index = end;
        } else if bytes[index] == b'`' {
            let close = text[index + 1..].find('`').map(|offset| index + 1 + offset);
            let end = close.map(|position| position + 1).unwrap_or(size);
            let value = if end > index + 1 {
                Some(text[index + 1..end - 1].to_owned())
            } else {
                Some(String::new())
            };
            strings.insert(index, value);
            blank(&mut out, index + 1, end.saturating_sub(1).max(index + 1));
            index = end;
        } else if bytes[index] == b'"' || bytes[index] == b'\'' {
            let quote = bytes[index];
            let mut end = index + 1;
            let mut escaped = false;
            while end < size && bytes[end] != quote && bytes[end] != b'\n' {
                if bytes[end] == b'\\' {
                    escaped = true;
                    end += 1;
                }
                end += 1;
            }
            let content_end = end.min(size);
            let end = (end + 1).min(size);
            if quote == b'"' {
                let value = if escaped {
                    None
                } else {
                    Some(text.get(index + 1..content_end).unwrap_or("").to_owned())
                };
                strings.insert(index, value);
            }
            blank(&mut out, index + 1, end.saturating_sub(1).max(index + 1));
            index = end;
        } else {
            index += 1;
        }
    }
    (String::from_utf8(out).unwrap_or_else(|_| text.to_owned()), strings)
}

fn go_cases(kind: &str, text: &str) -> Vec<String> {
    let (view, strings) = go_view(text);
    if kind == "test" {
        static TEST: OnceLock<Regex> = OnceLock::new();
        let regex = TEST.get_or_init(|| {
            Regex::new(r"(?m)^func[ \t]+(Test(?:[^a-z\W]\w*)?)[ \t]*\([ \t]*\w+[ \t]+\*[ \t]*testing[ \t]*\.[ \t]*T[ \t]*\)")
                .expect("go test regex")
        });
        return regex
            .captures_iter(&view)
            .filter_map(|captures| captures.get(1).map(|m| m.as_str().to_owned()))
            .collect();
    }
    let (macro_name, prefix) = match kind {
        "scenario" => ("Scenario", "scenario_"),
        "benchmark" => ("Bench", "bench_"),
        _ => return vec![],
    };
    let pattern = format!(r"\bnanolize[ \t]*\.[ \t]*{macro_name}[ \t\n]*\(");
    let regex = Regex::new(&pattern).expect("go registration regex");
    let bytes = view.as_bytes();
    let mut cases = Vec::new();
    for matched in regex.find_iter(&view) {
        let mut at = matched.end();
        while at < bytes.len() && matches!(bytes[at], b' ' | b'\t' | b'\n') {
            at += 1;
        }
        if let Some(Some(value)) = strings.get(&at) {
            cases.push(format!("{prefix}{value}"));
        }
    }
    cases
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RustTokKind {
    Word,
    String,
    Char,
    Life,
    Number,
    Punct,
}

#[derive(Clone, Debug)]
struct RustTok {
    kind: RustTokKind,
    start: usize,
    end: usize,
}

fn rust_tokens(text: &str) -> Vec<RustTok> {
    let bytes = text.as_bytes();
    let size = bytes.len();
    let mut found = Vec::new();
    let mut at = 0usize;
    while at < size {
        let ch = text[at..].chars().next().unwrap();
        if ch.is_whitespace() {
            at += ch.len_utf8();
        } else if text[at..].starts_with("//") {
            at = text[at..]
                .find('\n')
                .map(|offset| at + offset)
                .unwrap_or(size);
        } else if text[at..].starts_with("/*") {
            let mut depth = 1usize;
            at += 2;
            while at < size && depth > 0 {
                if text[at..].starts_with("/*") {
                    depth += 1;
                    at += 2;
                } else if text[at..].starts_with("*/") {
                    depth -= 1;
                    at += 2;
                } else {
                    at += text[at..].chars().next().unwrap().len_utf8();
                }
            }
        } else if ch == '"' {
            let mut end = at + 1;
            while end < size {
                let current = text[end..].chars().next().unwrap();
                if current == '"' {
                    end += 1;
                    break;
                }
                if current == '\\' {
                    end += 1;
                    if end < size {
                        end += text[end..].chars().next().unwrap().len_utf8();
                    }
                } else {
                    end += current.len_utf8();
                }
            }
            let end = end.min(size);
            found.push(RustTok {
                kind: RustTokKind::String,
                start: at,
                end,
            });
            at = end;
        } else if ch == '\'' {
            if text[at + 1..].starts_with('\\') {
                let after_bs = at + 2;
                let mut end = if after_bs < size {
                    after_bs + text[after_bs..].chars().next().unwrap().len_utf8()
                } else {
                    size
                };
                let close = text.get(end..).and_then(|tail| tail.find("'")).map(|offset| end + offset);
                let end2 = close.map(|position| position + 1).unwrap_or(size);
                end = end2;
                found.push(RustTok {
                    kind: RustTokKind::Char,
                    start: at,
                    end,
                });
                at = end;
            } else {
                let after = at + 1;
                let mut handled = false;
                if after < size {
                    let current = text[after..].chars().next().unwrap();
                    let len = current.len_utf8();
                    if current != '\'' && after + len < size && bytes[after + len] == b'\'' {
                        let end = after + len + 1;
                        found.push(RustTok {
                            kind: RustTokKind::Char,
                            start: at,
                            end,
                        });
                        at = end;
                        handled = true;
                    }
                }
                if !handled {
                    let mut end = at + 1;
                    while end < size {
                        let current = text[end..].chars().next().unwrap();
                        if current == '_' || current.is_alphanumeric() {
                            end += current.len_utf8();
                        } else {
                            break;
                        }
                    }
                    let kind = if end > at + 1 {
                        RustTokKind::Life
                    } else {
                        RustTokKind::Punct
                    };
                    found.push(RustTok { kind, start: at, end });
                    at = end;
                }
            }
        } else if ch == '_' || ch.is_alphabetic() {
            let mut end = at + ch.len_utf8();
            while end < size {
                let current = text[end..].chars().next().unwrap();
                if current == '_' || current.is_alphanumeric() {
                    end += current.len_utf8();
                } else {
                    break;
                }
            }
            let mut kind = RustTokKind::Word;
            let word = &text[at..end];
            if matches!(word, "r" | "br" | "cr")
                && end < size
                && matches!(bytes[end], b'"' | b'#')
            {
                let mut hashes = end;
                while hashes < size && bytes[hashes] == b'#' {
                    hashes += 1;
                }
                if hashes < size && bytes[hashes] == b'"' {
                    let closing = format!("\"{}", "#".repeat(hashes - end));
                    let close = text[hashes + 1..]
                        .find(&closing)
                        .map(|offset| hashes + 1 + offset);
                    end = close
                        .map(|position| position + closing.len())
                        .unwrap_or(size);
                    kind = RustTokKind::String;
                } else if word == "r" && hashes == end + 1 && hashes < size {
                    let current = text[hashes..].chars().next().unwrap();
                    if current == '_' || current.is_alphabetic() {
                        let mut raw_end = hashes + current.len_utf8();
                        while raw_end < size {
                            let next = text[raw_end..].chars().next().unwrap();
                            if next == '_' || next.is_alphanumeric() {
                                raw_end += next.len_utf8();
                            } else {
                                break;
                            }
                        }
                        end = raw_end;
                    }
                }
            }
            found.push(RustTok {
                kind,
                start: at,
                end,
            });
            at = end;
        } else if ch.is_ascii_digit() {
            let mut end = at + ch.len_utf8();
            while end < size {
                let current = text[end..].chars().next().unwrap();
                if current == '_' || current.is_alphanumeric() {
                    end += current.len_utf8();
                } else if current == '.'
                    && end + 1 < size
                    && text[end + 1..]
                        .chars()
                        .next()
                        .is_some_and(|next| next.is_ascii_digit())
                {
                    end += 1;
                } else {
                    break;
                }
            }
            found.push(RustTok {
                kind: RustTokKind::Number,
                start: at,
                end,
            });
            at = end;
        } else {
            let end = if text[at..].starts_with("->") || text[at..].starts_with("=>") {
                at + 2
            } else {
                at + ch.len_utf8()
            };
            found.push(RustTok {
                kind: RustTokKind::Punct,
                start: at,
                end,
            });
            at = end;
        }
    }
    found
}

struct RustSource<'a> {
    text: &'a str,
    tokens: Vec<RustTok>,
}

impl<'a> RustSource<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            tokens: rust_tokens(text),
        }
    }

    fn said(&self, index: isize) -> &'a str {
        if index < 0 || index as usize >= self.tokens.len() {
            return "";
        }
        let token = &self.tokens[index as usize];
        &self.text[token.start..token.end]
    }

    fn kind(&self, index: isize) -> Option<RustTokKind> {
        if index < 0 || index as usize >= self.tokens.len() {
            None
        } else {
            Some(self.tokens[index as usize].kind)
        }
    }

    fn punct(&self, index: isize, characters: &str) -> bool {
        self.kind(index) == Some(RustTokKind::Punct) && characters.contains(self.said(index))
    }

    fn closing(&self, index: isize) -> usize {
        let mut depth = 0i32;
        for at in (index.max(0) as usize)..self.tokens.len() {
            if self.punct(at as isize, "([{") {
                depth += 1;
            } else if self.punct(at as isize, ")]}") {
                depth -= 1;
                if depth == 0 {
                    return at;
                }
            }
        }
        self.tokens.len()
    }

    fn name(&self, index: isize) -> (Option<String>, usize) {
        if self.kind(index + 1) == Some(RustTokKind::Word) {
            return (Some(self.said(index + 1).to_owned()), 1);
        }
        if self.punct(index + 1, "$") && self.kind(index + 2) == Some(RustTokKind::Word) {
            return (Some(format!("${}", self.said(index + 2))), 2);
        }
        if self.punct(index + 1, "[") && self.punct(index + 2, "<") {
            let closed = self.closing(index + 1);
            if closed < self.tokens.len() && self.punct(closed as isize - 1, ">") {
                let start = self.tokens[(index + 1) as usize].start;
                let end = self.tokens[closed].end;
                return (
                    Some(self.text[start..end].to_owned()),
                    closed - index as usize,
                );
            }
        }
        (None, 0)
    }

    fn body(&self, index: isize, named: usize) -> Option<usize> {
        let mut round = 0i32;
        let mut angle = 0i32;
        let mut at = index + 1 + named as isize;
        let size = self.tokens.len() as isize;
        while at < size {
            if self.kind(at) == Some(RustTokKind::Punct) {
                let character = self.said(at);
                if character == "(" || character == "[" {
                    round += 1;
                } else if character == ")" || character == "]" {
                    round -= 1;
                    if round < 0 {
                        return None;
                    }
                } else if round == 0 {
                    if character == "<" {
                        angle += 1;
                    } else if character == ">" {
                        angle -= 1;
                        if angle < 0 {
                            return None;
                        }
                    } else if character == "{" {
                        if angle == 0
                            && !(self.punct(at - 1, "!")
                                && self.kind(at - 2) == Some(RustTokKind::Word))
                        {
                            return Some(at as usize);
                        }
                        at = self.closing(at) as isize;
                    } else if character == ";" {
                        return None;
                    } else if character == "}" {
                        return None;
                    }
                }
            } else if round == 0
                && angle == 0
                && self.said(at) == "fn"
                && self.name(at).0.is_some()
            {
                return None;
            }
            at += 1;
        }
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum RustListKey {
    At(usize),
    Push,
}

fn rust_cases(kind: &str, text: &str) -> Vec<String> {
    let (collector, prefix) = match kind {
        "test" => ("tests", "test_"),
        "scenario" => ("scenarios", "scenario_"),
        "benchmark" => ("benches", "bench_"),
        _ => return vec![],
    };
    let source = RustSource::new(text);
    let mut depth = 0i32;
    let mut body = None;
    for index in 0..source.tokens.len() {
        let at = index as isize;
        if source.kind(at) == Some(RustTokKind::Punct) {
            let token = source.said(at);
            if token == "{" {
                depth += 1;
            } else if token == "}" {
                depth -= 1;
            }
        } else if depth == 0
            && source.kind(at) == Some(RustTokKind::Word)
            && source.said(at) == "fn"
            && source.said(at + 1) == collector
        {
            if let Some(found) = source.body(at, 1) {
                body = Some(found);
                break;
            }
        }
    }
    let Some(body) = body else {
        return vec![];
    };
    let close = source.closing(body as isize);
    let mut stack: Vec<(char, usize)> = Vec::new();
    let mut lists: BTreeMap<RustListKey, (Vec<(String, usize)>, usize)> = BTreeMap::new();
    let mut at = body + 1;
    while at < close {
        if source.kind(at as isize) == Some(RustTokKind::Punct) {
            let character = source.said(at as isize);
            if character == "#"
                && (source.punct(at as isize + 1, "[")
                    || (source.punct(at as isize + 1, "!")
                        && source.punct(at as isize + 2, "[")))
            {
                let bracket = if source.punct(at as isize + 1, "[") {
                    at + 1
                } else {
                    at + 2
                };
                at = source.closing(bracket as isize) + 1;
                continue;
            }
            if character == "("
                && !stack.is_empty()
                && !stack.iter().any(|(opened, _)| *opened == '{')
            {
                let (opened, where_index) = *stack.last().unwrap();
                let key = if opened == '[' && source.punct(at as isize - 1, "[,") {
                    Some(RustListKey::At(where_index))
                } else if opened == '('
                    && where_index == at - 1
                    && source.said(where_index as isize - 1) == "push"
                {
                    Some(RustListKey::Push)
                } else {
                    None
                };
                if let Some(key) = key {
                    let entry = lists.entry(key).or_insert_with(|| (Vec::new(), 0));
                    let name = source.said(at as isize + 1);
                    if source.kind(at as isize + 1) == Some(RustTokKind::String)
                        && name.starts_with('"')
                        && !name.contains('\\')
                        && source.punct(at as isize + 2, ",")
                    {
                        if name.len() >= 2 {
                            entry.0.push((
                                name[1..name.len() - 1].to_owned(),
                                source.tokens[at].start,
                            ));
                        } else {
                            entry.1 += 1;
                        }
                    } else {
                        entry.1 += 1;
                    }
                }
            }
            if let Some(first) = character.chars().next() {
                if character == "(" || character == "[" || character == "{" {
                    stack.push((first, at));
                } else if (character == ")" || character == "]" || character == "}")
                    && !stack.is_empty()
                {
                    stack.pop();
                }
            }
        }
        at += 1;
    }
    let mut read: Vec<(String, usize)> = lists
        .into_values()
        .flat_map(|(registrations, _)| registrations)
        .collect();
    read.sort_by_key(|(_, offset)| *offset);
    read.into_iter()
        .map(|(name, _)| format!("{prefix}{name}"))
        .collect()
}

fn compiled_cases(language: &str, kind: &str, text: &str) -> Option<Vec<String>> {
    match language {
        "cpp" => Some(cpp_cases(kind, text)),
        "go" => Some(go_cases(kind, text)),
        "rust" => Some(rust_cases(kind, text)),
        _ => None,
    }
}

// --- compiled source import/include/use extraction ---------------------------------------------

fn line_offsets(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(pos, _)| pos + 1))
        .collect()
}

fn line_of_offset(offsets: &[usize], offset: usize) -> u64 {
    match offsets.binary_search(&offset) {
        Ok(idx) => (idx + 1) as u64,
        Err(idx) => idx.max(1) as u64,
    }
}

fn blank_range(out: &mut [u8], start: usize, end: usize) {
    let len = out.len();
    for byte in out.iter_mut().take(end.min(len)).skip(start.min(len)) {
        if *byte != b'\n' {
            *byte = b' ';
        }
    }
}

/// Strip C/C++ `//`, `/* ... */` comments and raw string literal interiors while preserving
/// `#include "..."` string literals and exact line numbers.
fn cpp_strip_comments(text: &str) -> String {
    let bytes = text.as_bytes();
    let size = bytes.len();
    let mut out = bytes.to_vec();
    let mut index = 0;
    while index < size {
        if bytes[index] == b'/' && index + 1 < size && bytes[index + 1] == b'/' {
            let start = index;
            index += 2;
            while index < size && bytes[index] != b'\n' {
                index += 1;
            }
            blank_range(&mut out, start, index);
        } else if bytes[index] == b'/' && index + 1 < size && bytes[index + 1] == b'*' {
            let start = index;
            index += 2;
            let mut end = size;
            while index + 1 < size {
                if bytes[index] == b'*' && bytes[index + 1] == b'/' {
                    index += 2;
                    end = index;
                    break;
                }
                index += 1;
            }
            blank_range(&mut out, start, end);
            index = end;
        } else if bytes[index] == b'R' && index + 1 < size && bytes[index + 1] == b'"' {
            let delim_start = index + 2;
            let mut d = delim_start;
            while d < size && bytes[d] != b'(' && bytes[d] != b'\n' && d - delim_start <= 16 {
                d += 1;
            }
            if d < size && bytes[d] == b'(' {
                let mut closer = Vec::with_capacity(d - delim_start + 2);
                closer.push(b')');
                closer.extend_from_slice(&bytes[delim_start..d]);
                closer.push(b'"');
                let body_start = d + 1;
                let mut body_end = size;
                let mut next = size;
                if let Some(pos) = text[body_start..]
                    .find(std::str::from_utf8(&closer).unwrap_or(")\""))
                {
                    body_end = body_start + pos;
                    next = body_end + closer.len();
                }
                blank_range(&mut out, body_start, body_end);
                index = next;
            } else {
                index += 1;
            }
        } else if bytes[index] == b'"' || bytes[index] == b'\'' {
            let quote = bytes[index];
            index += 1;
            while index < size && bytes[index] != quote && bytes[index] != b'\n' {
                if bytes[index] == b'\\' && index + 1 < size {
                    index += 2;
                } else {
                    index += 1;
                }
            }
            if index < size && bytes[index] == quote {
                index += 1;
            }
        } else {
            index += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

fn extract_cpp_imports(text: &str) -> Vec<ImportRow> {
    static INCLUDE_RE: OnceLock<Regex> = OnceLock::new();
    let regex = INCLUDE_RE.get_or_init(|| {
        Regex::new(r#"^[ \t]*#[ \t]*include[ \t]*(?:"([^"]+)"|<([^>]+)>)"#)
            .expect("cpp include regex")
    });
    let live = cpp_live(&cpp_strip_comments(text));
    let mut imports = Vec::new();
    for (idx, line) in live.split('\n').enumerate() {
        if let Some(caps) = regex.captures(line)
            && let Some(target) = caps.get(1).or_else(|| caps.get(2))
        {
            let module = target.as_str().trim();
            if !module.is_empty() {
                imports.push(ImportRow {
                    module: module.to_owned(),
                    lineno: (idx + 1) as u64,
                    conditional: false,
                });
            }
        }
    }
    imports
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn extract_go_imports(text: &str) -> Vec<ImportRow> {
    let (view, strings) = go_view(text);
    let offsets = line_offsets(text);
    let bytes = view.as_bytes();
    let size = bytes.len();
    let mut imports = Vec::new();
    let mut i = 0usize;
    while i < size {
        if bytes[i..].starts_with(b"import")
            && (i == 0 || (!is_ident_byte(bytes[i - 1]) && bytes[i - 1] != b'.'))
            && (i + 6 >= size || !is_ident_byte(bytes[i + 6]))
        {
            let mut j = i + 6;
            while j < size && matches!(bytes[j], b' ' | b'\t') {
                j += 1;
            }
            if j < size && bytes[j] == b'(' {
                j += 1;
                while j < size && bytes[j] != b')' {
                    if matches!(bytes[j], b'"' | b'`') {
                        let quote = bytes[j];
                        if let Some(Some(path)) = strings.get(&j)
                            && !path.is_empty()
                        {
                            imports.push(ImportRow {
                                module: path.clone(),
                                lineno: line_of_offset(&offsets, j),
                                conditional: false,
                            });
                        }
                        j += 1;
                        while j < size && bytes[j] != quote {
                            if quote == b'"' && bytes[j] == b'\n' {
                                break;
                            }
                            if quote == b'"' && bytes[j] == b'\\' && j + 1 < size {
                                j += 2;
                            } else {
                                j += 1;
                            }
                        }
                        if j < size && bytes[j] == quote {
                            j += 1;
                        }
                    } else {
                        j += 1;
                    }
                }
                i = if j < size { j + 1 } else { j };
                continue;
            }
            // Optional single-import alias: ident, `_`, or `.`
            if j < size && (bytes[j] == b'.' || bytes[j] == b'_' || bytes[j].is_ascii_alphabetic()) {
                j += 1;
                while j < size && is_ident_byte(bytes[j]) {
                    j += 1;
                }
                while j < size && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
            }
            if j < size && matches!(bytes[j], b'"' | b'`') {
                let quote = bytes[j];
                if let Some(Some(path)) = strings.get(&j)
                    && !path.is_empty()
                {
                    imports.push(ImportRow {
                        module: path.clone(),
                        lineno: line_of_offset(&offsets, j),
                        conditional: false,
                    });
                }
                j += 1;
                while j < size && bytes[j] != quote {
                    if quote == b'"' && bytes[j] == b'\n' {
                        break;
                    }
                    if quote == b'"' && bytes[j] == b'\\' && j + 1 < size {
                        j += 2;
                    } else {
                        j += 1;
                    }
                }
                if j < size && bytes[j] == quote {
                    j += 1;
                }
                i = j;
                continue;
            }
            i += 6;
        } else {
            i += 1;
        }
    }
    imports
}

fn rust_tok_text<'a>(text: &'a str, tok: &RustTok) -> &'a str {
    text.get(tok.start..tok.end).unwrap_or("")
}

fn rust_join_prefix(text: &str, toks: &[RustTok]) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for tok in toks {
        match tok.kind {
            RustTokKind::Word => {
                let word = rust_tok_text(text, tok);
                if word == "as" {
                    break;
                }
                parts.push(word);
            }
            RustTokKind::Punct => {
                let p = rust_tok_text(text, tok);
                if p == "*" {
                    break;
                }
            }
            _ => break,
        }
    }
    parts.join("::")
}

fn expand_rust_use_tokens(text: &str, toks: &[RustTok]) -> Vec<String> {
    let mut depth = 0usize;
    let mut open = None;
    let mut close = None;
    for (idx, tok) in toks.iter().enumerate() {
        if tok.kind == RustTokKind::Punct {
            match rust_tok_text(text, tok) {
                "{" => {
                    if depth == 0 && open.is_none() {
                        open = Some(idx);
                    }
                    depth += 1;
                }
                "}" => {
                    if depth > 0 {
                        depth -= 1;
                        if depth == 0 && open.is_some() {
                            close = Some(idx);
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let Some(open_idx) = open else {
        let joined = rust_join_prefix(text, toks);
        return if joined.is_empty() {
            Vec::new()
        } else {
            vec![joined]
        };
    };
    let close_idx = close.unwrap_or(toks.len());
    let prefix = rust_join_prefix(text, &toks[..open_idx]);
    let inner = toks.get(open_idx + 1..close_idx).unwrap_or(&[]);
    let mut parts: Vec<&[RustTok]> = Vec::new();
    let mut start = 0usize;
    let mut inner_depth = 0usize;
    for (idx, tok) in inner.iter().enumerate() {
        if tok.kind == RustTokKind::Punct {
            match rust_tok_text(text, tok) {
                "{" => inner_depth += 1,
                "}" => inner_depth = inner_depth.saturating_sub(1),
                "," if inner_depth == 0 => {
                    parts.push(&inner[start..idx]);
                    start = idx + 1;
                }
                _ => {}
            }
        }
    }
    parts.push(&inner[start..]);
    let mut out = Vec::new();
    for part in parts {
        if part.is_empty() {
            continue;
        }
        if part.len() == 1
            && part[0].kind == RustTokKind::Punct
            && rust_tok_text(text, &part[0]) == "*"
        {
            continue;
        }
        if part[0].kind == RustTokKind::Word
            && rust_tok_text(text, &part[0]) == "self"
            && (part.len() == 1
                || (part[1].kind == RustTokKind::Word && rust_tok_text(text, &part[1]) == "as"))
        {
            if !prefix.is_empty() {
                out.push(prefix.clone());
            }
            continue;
        }
        for item in expand_rust_use_tokens(text, part) {
            if prefix.is_empty() {
                out.push(item);
            } else {
                out.push(format!("{prefix}::{item}"));
            }
        }
    }
    out
}

fn extract_rust_imports(text: &str) -> Vec<ImportRow> {
    let tokens = rust_tokens(text);
    let offsets = line_offsets(text);
    let mut imports = Vec::new();
    let len = tokens.len();
    let mut i = 0usize;
    let mut at_item_start = true;
    let mut pending_cfg = false;

    while i < len {
        let tok = &tokens[i];
        let word = rust_tok_text(text, tok);

        if tok.kind == RustTokKind::Punct && word == "#" {
            let mut j = i + 1;
            let inner_attr = j < len
                && tokens[j].kind == RustTokKind::Punct
                && rust_tok_text(text, &tokens[j]) == "!";
            if inner_attr {
                j += 1;
            }
            if j < len
                && tokens[j].kind == RustTokKind::Punct
                && rust_tok_text(text, &tokens[j]) == "["
            {
                if !inner_attr
                    && j + 1 < len
                    && tokens[j + 1].kind == RustTokKind::Word
                    && rust_tok_text(text, &tokens[j + 1]) == "cfg"
                {
                    pending_cfg = true;
                }
                let mut depth = 1usize;
                j += 1;
                while j < len && depth > 0 {
                    if tokens[j].kind == RustTokKind::Punct {
                        match rust_tok_text(text, &tokens[j]) {
                            "[" => depth += 1,
                            "]" => depth -= 1,
                            _ => {}
                        }
                    }
                    j += 1;
                }
                i = j;
                at_item_start = true;
                continue;
            }
        }

        if at_item_start && tok.kind == RustTokKind::Word && word == "pub" {
            i += 1;
            if i < len
                && tokens[i].kind == RustTokKind::Punct
                && rust_tok_text(text, &tokens[i]) == "("
            {
                let mut depth = 1usize;
                i += 1;
                while i < len && depth > 0 {
                    if tokens[i].kind == RustTokKind::Punct {
                        match rust_tok_text(text, &tokens[i]) {
                            "(" => depth += 1,
                            ")" => depth -= 1,
                            _ => {}
                        }
                    }
                    i += 1;
                }
            }
            continue;
        }

        if at_item_start && tok.kind == RustTokKind::Word {
            let lineno = line_of_offset(&offsets, tok.start);
            match word {
                "use" => {
                    let start = i + 1;
                    let mut end = start;
                    while end < len
                        && !(tokens[end].kind == RustTokKind::Punct
                            && rust_tok_text(text, &tokens[end]) == ";")
                    {
                        end += 1;
                    }
                    let expanded = expand_rust_use_tokens(text, &tokens[start..end]);
                    for module in expanded {
                        imports.push(ImportRow {
                            module,
                            lineno,
                            conditional: pending_cfg,
                        });
                    }
                    pending_cfg = false;
                    at_item_start = true;
                    i = if end < len { end + 1 } else { end };
                    continue;
                }
                "mod" => {
                    if i + 2 < len
                        && tokens[i + 1].kind == RustTokKind::Word
                        && tokens[i + 2].kind == RustTokKind::Punct
                        && rust_tok_text(text, &tokens[i + 2]) == ";"
                    {
                        let name = rust_tok_text(text, &tokens[i + 1]).to_owned();
                        imports.push(ImportRow {
                            module: name,
                            lineno,
                            conditional: pending_cfg,
                        });
                        pending_cfg = false;
                        at_item_start = true;
                        i += 3;
                        continue;
                    }
                    pending_cfg = false;
                    at_item_start = false;
                    i += 1;
                    continue;
                }
                "extern" => {
                    if i + 2 < len
                        && tokens[i + 1].kind == RustTokKind::Word
                        && rust_tok_text(text, &tokens[i + 1]) == "crate"
                        && tokens[i + 2].kind == RustTokKind::Word
                    {
                        let name = rust_tok_text(text, &tokens[i + 2]).to_owned();
                        let mut end = i + 3;
                        while end < len
                            && !(tokens[end].kind == RustTokKind::Punct
                                && rust_tok_text(text, &tokens[end]) == ";")
                        {
                            end += 1;
                        }
                        imports.push(ImportRow {
                            module: name,
                            lineno,
                            conditional: pending_cfg,
                        });
                        pending_cfg = false;
                        at_item_start = true;
                        i = if end < len { end + 1 } else { end };
                        continue;
                    }
                    pending_cfg = false;
                    at_item_start = false;
                    i += 1;
                    continue;
                }
                _ => {
                    pending_cfg = false;
                    at_item_start = false;
                    i += 1;
                    continue;
                }
            }
        }

        if tok.kind == RustTokKind::Punct && matches!(word, ";" | "{" | "}") {
            at_item_start = true;
            pending_cfg = false;
        } else {
            at_item_start = false;
            pending_cfg = false;
        }
        i += 1;
    }

    imports
}

fn extract_compiled_imports(language: &str, text: &str) -> Vec<ImportRow> {
    match language {
        "rust" | "rs" => extract_rust_imports(text),
        "cpp" | "c" | "cc" | "h" | "hpp" | "cxx" | "hh" | "hxx" => extract_cpp_imports(text),
        "go" => extract_go_imports(text),
        _ => Vec::new(),
    }
}

fn compiled_relative(path: &str) -> Option<String> {
    if path.is_empty() || path.contains('\0') {
        return None;
    }
    if path.starts_with('/')
        || path.starts_with('\\')
        || windows_absolute(path)
    {
        return None;
    }
    let replaced = path.replace('\\', "/");
    let parts: Vec<&str> = replaced
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if parts.iter().any(|part| *part == "..") {
        return None;
    }
    if parts.is_empty() {
        Some(".".to_owned())
    } else {
        Some(parts.join("/"))
    }
}

/// Parse the words of a `nanolize-compiled` check command (the same shape as
/// `nanolize.compiled.parse_command`), returning its repository-relative designed files or None
/// where the command is refused.
fn compiled_command_files(argv: &[String]) -> Option<Vec<String>> {
    if argv.first().map(String::as_str) != Some("nanolize-compiled") {
        return None;
    }
    if argv.get(1).map(String::as_str) != Some("run") {
        return None;
    }
    let options = [
        "--language",
        "--kind",
        "--shell",
        "--jobs",
        "--timeout",
        "--report",
        "--calls",
        "--only",
        "--case",
        "--sample-seconds",
        "--max-call-seconds",
        "--case-seconds",
    ];
    let mut language: Option<String> = None;
    let mut kind: Option<String> = None;
    let mut shell: Option<String> = None;
    let mut report: Option<String> = None;
    let mut files: Vec<String> = Vec::new();
    let mut positional = false;
    let mut index = 2usize;
    while index < argv.len() {
        let arg = &argv[index];
        if positional {
            files.push(arg.clone());
            index += 1;
            continue;
        }
        if arg == "--" {
            positional = true;
            index += 1;
            continue;
        }
        if arg.starts_with("--") {
            let (name, inline) = match arg.split_once('=') {
                Some((name, value)) => (name, Some(value.to_owned())),
                None => (arg.as_str(), None),
            };
            if !options.contains(&name) {
                return None;
            }
            let value = match inline {
                Some(value) => value,
                None => {
                    index += 1;
                    argv.get(index)?.clone()
                }
            };
            match name {
                "--language" => language = Some(value),
                "--kind" => kind = Some(value),
                "--shell" => shell = Some(value),
                "--report" => report = Some(value),
                _ => {}
            }
            index += 1;
            continue;
        }
        if arg.starts_with('-') && arg != "-" {
            return None;
        }
        files.push(arg.clone());
        index += 1;
    }
    let language = language?;
    let kind = kind?;
    let shell = shell?;
    let report = report?;
    if !matches!(language.as_str(), "cpp" | "rust" | "go") {
        return None;
    }
    if !matches!(kind.as_str(), "test" | "scenario" | "benchmark") {
        return None;
    }
    if report.starts_with('/')
        || report.starts_with('\\')
        || windows_absolute(&report)
        || has_parent_part(&report)
    {
        return None;
    }
    if serde_json::from_str::<Value>(&shell).is_err() {
        return None;
    }
    if files.is_empty() {
        return None;
    }
    files
        .iter()
        .map(|path| compiled_relative(path))
        .collect::<Option<Vec<_>>>()
}

// --- ES modules: imports and test names via tree-sitter ----------------------------------------

fn es_node_text<'a>(node: Node<'_>, text: &'a str) -> &'a str {
    &text[node.byte_range()]
}

fn es_children<'tree>(node: Node<'tree>) -> Vec<Node<'tree>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

fn js_unescape(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::new();
    let mut index = 0usize;
    while index < chars.len() {
        let current = chars[index];
        if current != '\\' {
            out.push(current);
            index += 1;
            continue;
        }
        index += 1;
        let Some(&escaped) = chars.get(index) else {
            out.push('\\');
            break;
        };
        index += 1;
        match escaped {
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'b' => out.push('\u{0008}'),
            'f' => out.push('\u{000c}'),
            'v' => out.push('\u{000b}'),
            '0' => out.push('\0'),
            '\n' => {}
            '\r' => {
                if matches!(chars.get(index), Some('\n')) {
                    index += 1;
                }
            }
            'x' => {
                let mut hex = String::new();
                for _ in 0..2 {
                    if let Some(&digit) = chars.get(index) {
                        hex.push(digit);
                        index += 1;
                    }
                }
                if let Ok(value) = u32::from_str_radix(&hex, 16)
                    && let Some(character) = char::from_u32(value)
                {
                    out.push(character);
                }
            }
            'u' => {
                if matches!(chars.get(index), Some('{')) {
                    index += 1;
                    let mut hex = String::new();
                    while index < chars.len() && chars[index] != '}' {
                        hex.push(chars[index]);
                        index += 1;
                    }
                    if matches!(chars.get(index), Some('}')) {
                        index += 1;
                    }
                    if let Ok(value) = u32::from_str_radix(&hex, 16)
                        && let Some(character) = char::from_u32(value)
                    {
                        out.push(character);
                    }
                } else {
                    let mut hex = String::new();
                    for _ in 0..4 {
                        if let Some(&digit) = chars.get(index) {
                            hex.push(digit);
                            index += 1;
                        }
                    }
                    if let Ok(value) = u32::from_str_radix(&hex, 16)
                        && let Some(character) = char::from_u32(value)
                    {
                        out.push(character);
                    }
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn js_string_value(node: Node<'_>, text: &str) -> Option<String> {
    match node.kind() {
        "string" => {
            let raw = es_node_text(node, text);
            if raw.len() < 2 {
                return None;
            }
            Some(js_unescape(&raw[1..raw.len() - 1]))
        }
        "template_string" => {
            if es_children(node)
                .iter()
                .any(|child| child.kind() == "template_substitution")
            {
                return None;
            }
            let raw = es_node_text(node, text);
            if raw.len() < 2 {
                return None;
            }
            Some(js_unescape(&raw[1..raw.len() - 1]))
        }
        _ => None,
    }
}

fn es_keyword_rest<'a>(statement: &'a str, keyword: &str) -> &'a str {
    statement
        .trim_start()
        .strip_prefix(keyword)
        .unwrap_or("")
        .trim_start()
}

fn es_import_prefix_typed(statement: &str) -> bool {
    let rest = es_keyword_rest(statement, "import");
    for keyword in ["typeof", "type"] {
        if let Some(after) = rest.strip_prefix(keyword)
            && after.starts_with(|c: char| c.is_whitespace())
        {
            if keyword == "typeof" {
                return true;
            }
            let after = after.trim_start();
            if after.starts_with(',') || after.starts_with('=') {
                return false;
            }
            if let Some(after_from) = after.strip_prefix("from")
                && after_from.starts_with(|c: char| c.is_whitespace())
            {
                let tail = after_from.trim_start();
                if tail.starts_with('"') || tail.starts_with('\'') {
                    return false;
                }
            }
            return true;
        }
    }
    false
}

fn es_export_prefix_typed(statement: &str) -> bool {
    let rest = es_keyword_rest(statement, "export");
    if let Some(after) = rest.strip_prefix("type")
        && after.starts_with(|c: char| c.is_whitespace())
    {
        return true;
    }
    false
}

fn es_specifier_typed(specifier: Node<'_>, text: &str) -> bool {
    let raw = es_node_text(specifier, text);
    let words: Vec<&str> = raw.split_whitespace().collect();
    matches!(words.first().copied(), Some("type") | Some("typeof"))
        && matches!(words.len(), 2 | 4)
}

fn es_binding_flags(statement: Node<'_>, text: &str) -> Vec<bool> {
    fn visit(node: Node<'_>, text: &str, in_import_clause: bool, flags: &mut Vec<bool>) {
        for child in es_children(node) {
            match child.kind() {
                "import_clause" => visit(child, text, true, flags),
                "named_imports" => {
                    for specifier in es_children(child) {
                        if specifier.kind() == "import_specifier" {
                            flags.push(es_specifier_typed(specifier, text));
                        }
                    }
                }
                "export_clause" => {
                    for specifier in es_children(child) {
                        if specifier.kind() == "export_specifier" {
                            flags.push(es_specifier_typed(specifier, text));
                        }
                    }
                }
                "namespace_import" => flags.push(false),
                "identifier" if in_import_clause => flags.push(false),
                _ => {}
            }
        }
    }
    let mut flags = Vec::new();
    visit(statement, text, false, &mut flags);
    flags
}

fn es_first_string_descendant<'tree>(node: Node<'tree>) -> Option<Node<'tree>> {
    let mut stack = vec![node];
    let mut found = None;
    while let Some(current) = stack.pop() {
        if matches!(current.kind(), "string" | "template_string") {
            found = Some(current);
        }
        for child in es_children(current).into_iter().rev() {
            stack.push(child);
        }
    }
    found
}

fn es_call_name(func: Node<'_>, text: &str) -> Option<String> {
    match func.kind() {
        "identifier" => Some(es_node_text(func, text).to_owned()),
        "member_expression" => {
            let object = func.child_by_field_name("object")?;
            let property = func.child_by_field_name("property")?;
            if !matches!(property.kind(), "property_identifier" | "identifier") {
                return None;
            }
            let object_name = es_call_name(object, text)?;
            Some(format!("{object_name}.{}", es_node_text(property, text)))
        }
        "call_expression" => {
            let inner = func.child_by_field_name("function")?;
            let inner_name = es_call_name(inner, text)?;
            Some(format!("{inner_name}()"))
        }
        _ => None,
    }
}

#[derive(Clone, Debug)]
struct EsCall {
    name: String,
    first: Option<String>,
    start: usize,
    end: usize,
}

fn es_test_names(mut calls: Vec<EsCall>) -> Vec<String> {
    calls.sort_by_key(|call| call.start);
    struct NamedCall {
        parts: Vec<String>,
        first: Option<String>,
        start: usize,
        end: usize,
    }
    let named: Vec<NamedCall> = calls
        .into_iter()
        .map(|call| NamedCall {
            parts: call
                .name
                .replace("()", "")
                .split('.')
                .map(str::to_owned)
                .collect(),
            first: call.first,
            start: call.start,
            end: call.end,
        })
        .collect();
    const TESTS: [&str; 3] = ["test", "it", "fit"];
    const SUITES: [&str; 4] = ["describe", "suite", "fdescribe", "xdescribe"];
    const NOT_RUN: [&str; 2] = ["skip", "todo"];
    let suites: Vec<&NamedCall> = named
        .iter()
        .filter(|call| call.parts.first().is_some_and(|head| SUITES.contains(&head.as_str())))
        .collect();
    let within = |suite: &NamedCall, call: &NamedCall| {
        suite.start < call.start && call.end <= suite.end
    };
    let mut names = Vec::new();
    for call in &named {
        let Some(head) = call.parts.first() else {
            continue;
        };
        if !TESTS.contains(&head.as_str()) {
            continue;
        }
        if call
            .parts
            .iter()
            .skip(1)
            .any(|part| NOT_RUN.contains(&part.as_str()))
        {
            continue;
        }
        let skipped = suites.iter().any(|suite| {
            within(suite, call)
                && (suite.parts.first().is_some_and(|head| head == "xdescribe")
                    || suite
                        .parts
                        .iter()
                        .skip(1)
                        .any(|part| NOT_RUN.contains(&part.as_str())))
        });
        if skipped {
            continue;
        }
        let Some(first) = call.first.as_ref() else {
            continue;
        };
        let around: Vec<&str> = suites
            .iter()
            .filter(|suite| within(suite, call) && suite.first.is_some())
            .filter_map(|suite| suite.first.as_deref())
            .collect();
        let mut name = around.join(" > ");
        if !name.is_empty() {
            name.push_str(" > ");
        }
        name.push_str(first);
        names.push(name);
    }
    names
}

fn es_lexically_complete(text: &str) -> bool {
    let bytes = text.as_bytes();
    let size = bytes.len();
    let mut index = 0usize;
    let mut stack: Vec<u8> = Vec::new();
    let mut in_template = false;
    while index < size {
        if in_template {
            match bytes[index] {
                b'\\' => index = (index + 2).min(size),
                b'`' => {
                    in_template = false;
                    index += 1;
                }
                b'$' if index + 1 < size && bytes[index + 1] == b'{' => {
                    stack.push(b'`');
                    in_template = false;
                    index += 2;
                }
                _ => index += 1,
            }
            continue;
        }
        match bytes[index] {
            b'/' if index + 1 < size && bytes[index + 1] == b'/' => {
                index += 2;
                while index < size && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'/' if index + 1 < size && bytes[index + 1] == b'*' => {
                index += 2;
                let mut closed = false;
                while index + 1 < size {
                    if bytes[index] == b'*' && bytes[index + 1] == b'/' {
                        index += 2;
                        closed = true;
                        break;
                    }
                    index += 1;
                }
                if !closed {
                    return false;
                }
            }
            b'"' | b'\'' => {
                let quote = bytes[index];
                index += 1;
                let mut closed = false;
                while index < size {
                    let byte = bytes[index];
                    if byte == b'\\' {
                        index = (index + 2).min(size);
                        continue;
                    }
                    if byte == quote {
                        index += 1;
                        closed = true;
                        break;
                    }
                    if byte == b'\n' || byte == b'\r' {
                        return false;
                    }
                    index += 1;
                }
                if !closed {
                    return false;
                }
            }
            b'`' => {
                in_template = true;
                index += 1;
            }
            b'(' | b'[' | b'{' => {
                stack.push(bytes[index]);
                index += 1;
            }
            b')' | b']' | b'}' => {
                let byte = bytes[index];
                if byte == b'}' && stack.last() == Some(&b'`') {
                    stack.pop();
                    in_template = true;
                    index += 1;
                    continue;
                }
                let expected = match byte {
                    b')' => b'(',
                    b']' => b'[',
                    _ => b'{',
                };
                match stack.pop() {
                    Some(open) if open == expected => {}
                    _ => return false,
                }
                index += 1;
            }
            _ => index += 1,
        }
    }
    !in_template && stack.is_empty()
}

struct EsModule {
    complete: bool,
    imports: Vec<ImportRow>,
    tests: Option<Vec<String>>,
}

fn es_parse_module(text: &str, source: &str) -> ScopeResult<EsModule> {
    let suffix = suffix_of(source);
    let grammar: tree_sitter::Language = match suffix {
        ".tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        ".ts" | ".mts" | ".cts" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        _ => tree_sitter_javascript::LANGUAGE.into(),
    };
    let mut parser = Parser::new();
    parser
        .set_language(&grammar)
        .map_err(|_| format!("Unsupported non-Python test source: {source}"))?;
    let Some(tree) = parser.parse(text, None) else {
        return err("SyntaxError");
    };
    let root = tree.root_node();
    let complete = !root.has_error() || es_lexically_complete(text);
    if !complete {
        return Ok(EsModule {
            complete: false,
            imports: Vec::new(),
            tests: None,
        });
    }

    let mut raw_imports: Vec<(u64, usize, usize, String, bool)> = Vec::new();
    let mut calls: Vec<EsCall> = Vec::new();
    let mut stack: Vec<(Node<'_>, bool)> = vec![(root, false)];
    while let Some((node, inside_import_statement)) = stack.pop() {
        match node.kind() {
            "import_statement" => {
                let statement = es_node_text(node, text);
                let position = node.start_position();
                let line = position.row as u64 + 1;
                let prefix_typed = es_import_prefix_typed(statement);
                if let Some(source_node) = node.child_by_field_name("source") {
                    if let Some(specifier) = js_string_value(source_node, text) {
                        let flags = es_binding_flags(node, text);
                        let type_only = prefix_typed
                            || (!flags.is_empty() && flags.iter().all(|&flag| flag));
                        raw_imports.push((
                            line,
                            position.column,
                            node.start_byte(),
                            specifier,
                            type_only,
                        ));
                    }
                } else if statement.contains("require")
                    && let Some(literal) = es_first_string_descendant(node)
                    && let Some(specifier) = js_string_value(literal, text)
                {
                    raw_imports.push((
                        line,
                        position.column,
                        node.start_byte(),
                        specifier,
                        true,
                    ));
                }
            }
            "export_statement" => {
                if let Some(source_node) = node.child_by_field_name("source")
                    && let Some(specifier) = js_string_value(source_node, text)
                {
                    let statement = es_node_text(node, text);
                    let position = node.start_position();
                    let prefix_typed = es_export_prefix_typed(statement);
                    let flags = es_binding_flags(node, text);
                    let type_only = prefix_typed
                        || (!flags.is_empty() && flags.iter().all(|&flag| flag));
                    raw_imports.push((
                        position.row as u64 + 1,
                        position.column,
                        node.start_byte(),
                        specifier,
                        type_only,
                    ));
                }
            }
            "call_expression" if !inside_import_statement => {
                if let Some(function) = node.child_by_field_name("function") {
                    let function_name = es_node_text(function, text);
                    if function_name == "import" || function_name == "require" {
                        if let Some(arguments) = node.child_by_field_name("arguments")
                            && let Some(first) = es_children(arguments).into_iter().next()
                            && let Some(specifier) = js_string_value(first, text)
                        {
                            let position = node.start_position();
                            raw_imports.push((
                                position.row as u64 + 1,
                                position.column,
                                node.start_byte(),
                                specifier,
                                true,
                            ));
                        }
                    }
                    if let Some(name) = es_call_name(function, text) {
                        let first = node
                            .child_by_field_name("arguments")
                            .and_then(|arguments| es_children(arguments).into_iter().next())
                            .and_then(|argument| js_string_value(argument, text));
                        calls.push(EsCall {
                            name,
                            first,
                            start: node.start_byte(),
                            end: node.end_byte(),
                        });
                    }
                }
            }
            _ => {}
        }
        let child_inside = inside_import_statement || node.kind() == "import_statement";
        for child in es_children(node).into_iter().rev() {
            stack.push((child, child_inside));
        }
    }
    raw_imports.sort_by_key(|(line, column, start, _, _)| (*line, *column, *start));
    let imports = raw_imports
        .into_iter()
        .map(|(line, _, _, module, conditional)| ImportRow {
            module,
            lineno: line,
            conditional,
        })
        .collect();
    let tests = Some(es_test_names(calls));
    Ok(EsModule {
        complete: true,
        imports,
        tests,
    })
}

fn es_is_relative(specifier: &str) -> bool {
    specifier == "." || specifier == ".." || specifier.starts_with("./") || specifier.starts_with("../")
}

fn posix_dirname(path: &str) -> &str {
    match path.rfind('/') {
        None => "",
        Some(0) => "/",
        Some(index) => &path[..index],
    }
}

fn posix_splitext(path: &str) -> (&str, &str) {
    let Some(dot) = path.rfind('.') else {
        return (path, "");
    };
    let name_start = path.rfind('/').map(|index| index + 1).unwrap_or(0);
    if dot <= name_start || path[name_start..dot].chars().all(|c| c == '.') {
        return (path, "");
    }
    (&path[..dot], &path[dot..])
}

fn posix_normpath(value: &str) -> String {
    let absolute = value.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in value.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_owned()
    } else {
        joined
    }
}

fn es_resolve(
    specifier: &str,
    importer: &str,
    inventory: &BTreeSet<String>,
) -> Option<String> {
    if !es_is_relative(specifier) {
        return None;
    }
    let dirname = posix_dirname(importer);
    let joined = if dirname.is_empty() {
        specifier.to_owned()
    } else {
        format!("{dirname}/{specifier}")
    };
    let mut base = posix_normpath(&joined);
    if base == "." {
        base = String::new();
    }
    let tried = [
        ".ts", ".tsx", ".d.ts", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs", ".json",
    ];
    let mut candidates: Vec<String> = Vec::new();
    if !base.is_empty() && !specifier.ends_with('/') {
        let (stem, suffix) = posix_splitext(&base);
        let written: &[&str] = match suffix {
            ".js" => &[".ts", ".tsx", ".d.ts"],
            ".jsx" => &[".tsx"],
            ".mjs" => &[".mts", ".d.mts"],
            ".cjs" => &[".cts", ".d.cts"],
            _ => &[],
        };
        for extension in written {
            candidates.push(format!("{stem}{extension}"));
        }
        candidates.push(base.clone());
        for extension in tried {
            candidates.push(format!("{base}{extension}"));
        }
    }
    for extension in tried {
        if base.is_empty() {
            candidates.push(format!("index{extension}"));
        } else {
            candidates.push(format!("{base}/index{extension}"));
        }
    }
    candidates
        .into_iter()
        .find(|candidate| inventory.contains(candidate))
}

fn plan_inventory(plan: &Value) -> BTreeSet<String> {
    let mut inventory = BTreeSet::new();
    match plan.get("inventory") {
        Some(Value::Array(items)) => {
            for item in items {
                if let Some(path) = item.as_str() {
                    inventory.insert(path.to_owned());
                }
            }
        }
        Some(Value::Object(table)) => {
            inventory.extend(table.keys().cloned());
        }
        _ => {}
    }
    inventory
}

fn posix_clean(value: &str) -> String {
    let leading = value.starts_with('/');
    let mut parts = vec![];
    for part in value.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        parts.push(part);
    }
    let joined = parts.join("/");
    if leading {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_owned()
    } else {
        joined
    }
}

fn directory_posix(directory: &str) -> String {
    let mut parts = vec![];
    for part in directory.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        parts.push(part);
    }
    if parts.is_empty() {
        ".".to_owned()
    } else {
        parts.join("/")
    }
}

pub fn node_source(node: &Value) -> ScopeResult<String> {
    let Some(node) = node.as_str() else {
        return err("test_nodes must contain repository-local Python node IDs");
    };
    if node.is_empty() || node.contains('\0') || node.contains('\\') {
        return err("test_nodes must contain repository-local Python node IDs");
    }
    let source = node.split("::").next().unwrap_or("");
    if windows_absolute(source)
        || has_parent_part(source)
        || source.contains(':')
        || !(suffix_of(source) == ".py"
            || is_node_source(source)
            || designed(source).is_some())
    {
        return err("test_nodes must remain inside the repository and name Python files, or TypeScript or JavaScript files");
    }
    if node.split("::").any(|part| part.is_empty()) {
        return err("test_nodes cannot have empty node selectors");
    }
    Ok(posix_clean(source))
}

fn line_of(offsets: &[usize], offset: usize) -> u64 {
    offsets.partition_point(|&start| start <= offset) as u64
}

fn lexical_absolute(base: &Path, value: &str) -> PathBuf {
    let raw = if windows_absolute(value) {
        PathBuf::from(value)
    } else {
        base.join(value)
    };
    let mut parts: Vec<Component> = vec![];
    for component in raw.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(parts.last(), Some(Component::Normal(_))) {
                    parts.pop();
                } else if !matches!(parts.last(), Some(Component::RootDir | Component::Prefix(_))) {
                    parts.push(component);
                }
            }
            other => parts.push(other),
        }
    }
    parts.iter().collect()
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        meta.file_type().is_symlink() || meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn input_path(root: &Path, value: &str) -> ScopeResult<String> {
    let joined = if windows_absolute(value) {
        PathBuf::from(value)
    } else {
        root.join(value)
    };
    let absolute = lexical_absolute(root, value);
    let relative = absolute
        .strip_prefix(root)
        .map_err(|_| "Verification inputs must remain inside the repository".to_owned())?;
    if relative
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        return err("Verification inputs cannot traverse parent directories");
    }
    let mut current = root.to_path_buf();
    for part in relative.components() {
        current.push(part);
        if let Ok(meta) = fs::symlink_metadata(&current)
            && is_symlink_or_reparse(&meta)
        {
            let rel = relative.to_string_lossy().replace('\\', "/");
            return err(format!("Verification inputs cannot follow symlinks: {rel}"));
        }
    }
    let exists = fs::metadata(&joined)
        .map(|meta| meta.is_file() || meta.is_dir())
        .unwrap_or(false);
    if !exists {
        return err(format!(
            "Verification input must be an existing file or directory: {}",
            relative.to_string_lossy().replace('\\', "/")
        ));
    }
    Ok(relative.to_string_lossy().replace('\\', "/"))
}

fn read_source(root: &Path, source: &str) -> ScopeResult<String> {
    let source = input_path(root, source)?;
    let path = root.join(&source);
    let metadata = fs::metadata(&path).map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > MAX_SOURCE_BYTES as u64 {
        return err(format!(
            "Test scope source must be a bounded regular file: {source}"
        ));
    }
    let bytes = fs::read(&path).map_err(|e| e.to_string())?;
    String::from_utf8(bytes).map_err(|_| "UnicodeDecodeError".to_owned())
}

#[derive(Clone, Debug)]
enum Lit {
    Str(String),
    Dict(Vec<(Lit, Lit)>),
    List(Vec<Lit>),
    Tuple(Vec<Lit>),
    Num(f64),
    Bool(bool),
    None,
    Other,
}

impl Lit {
    fn as_str(&self) -> Option<&str> {
        if let Lit::Str(s) = self {
            Some(s)
        } else {
            None
        }
    }
}

fn literal_eval(expr: &Expr) -> Option<Lit> {
    match expr {
        Expr::Constant(c) => Some(match &c.value {
            Constant::Str(s) => Lit::Str(s.clone()),
            Constant::Int(i) => Lit::Num(i.to_string().parse::<f64>().unwrap_or(0.0)),
            Constant::Float(f) => Lit::Num(*f),
            Constant::Bool(b) => Lit::Bool(*b),
            Constant::None => Lit::None,
            _ => Lit::Other,
        }),
        Expr::List(list) => Some(Lit::List(
            list.elts.iter().map(literal_eval).collect::<Option<Vec<_>>>()?,
        )),
        Expr::Tuple(tuple) => Some(Lit::Tuple(
            tuple.elts.iter().map(literal_eval).collect::<Option<Vec<_>>>()?,
        )),
        Expr::Set(set) => Some(Lit::List(
            set.elts.iter().map(literal_eval).collect::<Option<Vec<_>>>()?,
        )),
        Expr::Dict(dict) => {
            let mut pairs = vec![];
            for (key, value) in dict.keys.iter().zip(&dict.values) {
                // Dict unpacking and non-literal keys are not literal_eval-able.
                let key = literal_eval(key.as_ref()?)?;
                let value = literal_eval(value)?;
                pairs.push((key, value));
            }
            Some(Lit::Dict(pairs))
        }
        Expr::UnaryOp(u) => {
            let value = literal_eval(&u.operand)?;
            let Lit::Num(n) = value else {
                return Some(Lit::Other);
            };
            Some(match u.op {
                ast::UnaryOp::USub => Lit::Num(-n),
                ast::UnaryOp::UAdd => Lit::Num(n),
                _ => Lit::Other,
            })
        }
        _ => None,
    }
}

struct PyModule {
    suite: ast::Suite,
    offsets: Vec<usize>,
}

enum ParsedSource {
    Py(PyModule),
    Es(EsModule),
    Compiled {
        cases: Option<Vec<String>>,
        imports: Vec<ImportRow>,
    },
}

fn parse_source(text: &str, source: &str) -> ScopeResult<ParsedSource> {
    if source.ends_with(".py") {
        let suite = ast::Suite::parse(text, source).map_err(|_| "SyntaxError".to_owned())?;
        let offsets = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(pos, _)| pos + 1))
            .collect();
        return Ok(ParsedSource::Py(PyModule { suite, offsets }));
    }
    if let Some((language, kind)) = designed(source) {
        return Ok(ParsedSource::Compiled {
            cases: compiled_cases(language, kind, text),
            imports: extract_compiled_imports(language, text),
        });
    }
    if is_node_source(source) {
        return es_parse_module(text, source).map(ParsedSource::Es);
    }
    err(format!("Unsupported non-Python test source: {source}"))
}

fn collect_calls<'a>(stmts: &'a [Stmt], found: &mut Vec<&'a ast::ExprCall>) {
    fn expr_calls<'a>(expr: &'a Expr, found: &mut Vec<&'a ast::ExprCall>) {
        if let Expr::Call(call) = expr {
            found.push(call);
        }
        match expr {
            Expr::BoolOp(x) => x.values.iter().for_each(|e| expr_calls(e, found)),
            Expr::NamedExpr(x) => {
                expr_calls(&x.target, found);
                expr_calls(&x.value, found);
            }
            Expr::BinOp(x) => {
                expr_calls(&x.left, found);
                expr_calls(&x.right, found);
            }
            Expr::UnaryOp(x) => expr_calls(&x.operand, found),
            Expr::Lambda(x) => expr_calls(&x.body, found),
            Expr::IfExp(x) => {
                expr_calls(&x.test, found);
                expr_calls(&x.body, found);
                expr_calls(&x.orelse, found);
            }
            Expr::Dict(x) => {
                for key in x.keys.iter().flatten() {
                    expr_calls(key, found);
                }
                for value in &x.values {
                    expr_calls(value, found);
                }
            }
            Expr::Set(x) => x.elts.iter().for_each(|e| expr_calls(e, found)),
            Expr::ListComp(x) => {
                expr_calls(&x.elt, found);
                for g in &x.generators {
                    expr_calls(&g.target, found);
                    expr_calls(&g.iter, found);
                    for cond in &g.ifs {
                        expr_calls(cond, found);
                    }
                }
            }
            Expr::SetComp(x) => {
                expr_calls(&x.elt, found);
                for g in &x.generators {
                    expr_calls(&g.target, found);
                    expr_calls(&g.iter, found);
                    for cond in &g.ifs {
                        expr_calls(cond, found);
                    }
                }
            }
            Expr::DictComp(x) => {
                expr_calls(&x.key, found);
                expr_calls(&x.value, found);
                for g in &x.generators {
                    expr_calls(&g.target, found);
                    expr_calls(&g.iter, found);
                    for cond in &g.ifs {
                        expr_calls(cond, found);
                    }
                }
            }
            Expr::GeneratorExp(x) => {
                expr_calls(&x.elt, found);
                for g in &x.generators {
                    expr_calls(&g.target, found);
                    expr_calls(&g.iter, found);
                    for cond in &g.ifs {
                        expr_calls(cond, found);
                    }
                }
            }
            Expr::Await(x) => expr_calls(&x.value, found),
            Expr::Yield(x) => {
                if let Some(v) = &x.value {
                    expr_calls(v, found);
                }
            }
            Expr::YieldFrom(x) => expr_calls(&x.value, found),
            Expr::Compare(x) => {
                expr_calls(&x.left, found);
                for c in &x.comparators {
                    expr_calls(c, found);
                }
            }
            Expr::Call(x) => {
                expr_calls(&x.func, found);
                for arg in &x.args {
                    expr_calls(arg, found);
                }
                for kw in &x.keywords {
                    expr_calls(&kw.value, found);
                }
            }
            Expr::FormattedValue(x) => {
                expr_calls(&x.value, found);
                if let Some(spec) = &x.format_spec {
                    expr_calls(spec, found);
                }
            }
            Expr::JoinedStr(x) => x.values.iter().for_each(|e| expr_calls(e, found)),
            Expr::Constant(_) | Expr::Name(_) => {}
            Expr::Attribute(x) => expr_calls(&x.value, found),
            Expr::Subscript(x) => {
                expr_calls(&x.value, found);
                expr_calls(&x.slice, found);
            }
            Expr::Starred(x) => expr_calls(&x.value, found),
            Expr::List(x) => x.elts.iter().for_each(|e| expr_calls(e, found)),
            Expr::Tuple(x) => x.elts.iter().for_each(|e| expr_calls(e, found)),
            Expr::Slice(x) => {
                if let Some(v) = &x.lower {
                    expr_calls(v, found);
                }
                if let Some(v) = &x.upper {
                    expr_calls(v, found);
                }
                if let Some(v) = &x.step {
                    expr_calls(v, found);
                }
            }
        }
    }
    for stmt in stmts {
        match stmt {
            Stmt::FunctionDef(x) => {
                for d in &x.decorator_list {
                    expr_calls(d, found);
                }
                for arg in x.args.posonlyargs.iter().chain(&x.args.args) {
                    if let Some(d) = &arg.default {
                        expr_calls(d, found);
                    }
                }
                collect_calls(&x.body, found);
            }
            Stmt::AsyncFunctionDef(x) => {
                for d in &x.decorator_list {
                    expr_calls(d, found);
                }
                collect_calls(&x.body, found);
            }
            Stmt::ClassDef(x) => {
                for d in &x.decorator_list {
                    expr_calls(d, found);
                }
                for base in &x.bases {
                    expr_calls(base, found);
                }
                collect_calls(&x.body, found);
            }
            Stmt::Return(x) => {
                if let Some(v) = &x.value {
                    expr_calls(v, found);
                }
            }
            Stmt::Delete(x) => x.targets.iter().for_each(|e| expr_calls(e, found)),
            Stmt::Assign(x) => {
                for t in &x.targets {
                    expr_calls(t, found);
                }
                expr_calls(&x.value, found);
            }
            Stmt::AugAssign(x) => {
                expr_calls(&x.target, found);
                expr_calls(&x.value, found);
            }
            Stmt::AnnAssign(x) => {
                expr_calls(&x.target, found);
                expr_calls(&x.annotation, found);
                if let Some(v) = &x.value {
                    expr_calls(v, found);
                }
            }
            Stmt::For(x) => {
                expr_calls(&x.iter, found);
                collect_calls(&x.body, found);
                collect_calls(&x.orelse, found);
            }
            Stmt::AsyncFor(x) => {
                expr_calls(&x.iter, found);
                collect_calls(&x.body, found);
                collect_calls(&x.orelse, found);
            }
            Stmt::While(x) => {
                expr_calls(&x.test, found);
                collect_calls(&x.body, found);
                collect_calls(&x.orelse, found);
            }
            Stmt::If(x) => {
                expr_calls(&x.test, found);
                collect_calls(&x.body, found);
                collect_calls(&x.orelse, found);
            }
            Stmt::With(x) => {
                for item in &x.items {
                    expr_calls(&item.context_expr, found);
                }
                collect_calls(&x.body, found);
            }
            Stmt::AsyncWith(x) => {
                for item in &x.items {
                    expr_calls(&item.context_expr, found);
                }
                collect_calls(&x.body, found);
            }
            Stmt::Match(x) => {
                expr_calls(&x.subject, found);
                for case in &x.cases {
                    if let Some(guard) = &case.guard {
                        expr_calls(guard, found);
                    }
                    collect_calls(&case.body, found);
                }
            }
            Stmt::Raise(x) => {
                if let Some(exc) = &x.exc {
                    expr_calls(exc, found);
                }
                if let Some(cause) = &x.cause {
                    expr_calls(cause, found);
                }
            }
            Stmt::Try(x) => {
                collect_calls(&x.body, found);
                collect_calls(&x.orelse, found);
                collect_calls(&x.finalbody, found);
                for handler in &x.handlers {
                    let ast::ExceptHandler::ExceptHandler(h) = handler;
                    if let Some(t) = &h.type_ {
                        expr_calls(t, found);
                    }
                    collect_calls(&h.body, found);
                }
            }
            Stmt::TryStar(x) => {
                collect_calls(&x.body, found);
                collect_calls(&x.orelse, found);
                collect_calls(&x.finalbody, found);
                for handler in &x.handlers {
                    let ast::ExceptHandler::ExceptHandler(h) = handler;
                    if let Some(t) = &h.type_ {
                        expr_calls(t, found);
                    }
                    collect_calls(&h.body, found);
                }
            }
            Stmt::Assert(x) => {
                expr_calls(&x.test, found);
                if let Some(msg) = &x.msg {
                    expr_calls(msg, found);
                }
            }
            Stmt::Expr(x) => expr_calls(&x.value, found),
            _ => {}
        }
    }
}

fn aliases(root: &Path) -> BTreeMap<String, String> {
    let mut found: BTreeMap<String, Option<String>> = BTreeMap::new();
    let setup = root.join("setup.py");
    if setup.is_file() {
        let parsed = read_source(root, "setup.py")
            .ok()
            .and_then(|text| ast::Suite::parse(&text, "setup.py").ok());
        if let Some(suite) = parsed {
            let mut constants = HashMap::<String, Lit>::new();
            for stmt in &suite {
                if let Stmt::Assign(assign) = stmt
                    && let Some(value) = literal_eval(&assign.value)
                {
                    for target in &assign.targets {
                        if let Expr::Name(name) = target {
                            constants.insert(name.id.to_string(), value.clone());
                        }
                    }
                }
            }
            let mut calls = vec![];
            collect_calls(&suite, &mut calls);
            for call in calls {
                let setup_name = match &*call.func {
                    Expr::Name(name) => Some(name.id.as_str()),
                    Expr::Attribute(attr) => Some(attr.attr.as_str()),
                    _ => None,
                };
                if setup_name != Some("setup") {
                    continue;
                }
                for keyword in &call.keywords {
                    if keyword.arg.as_deref() != Some("package_dir") {
                        continue;
                    }
                    let value = if let Expr::Name(name) = &keyword.value {
                        constants.get(name.id.as_str()).cloned()
                    } else {
                        literal_eval(&keyword.value)
                    };
                    if let Some(Lit::Dict(pairs)) = value {
                        for (key, value) in pairs {
                            if let Some(key) = key.as_str() {
                                found.insert(key.to_owned(), value.as_str().map(str::to_owned));
                            }
                        }
                    }
                }
            }
        }
    }
    let pyproject = root.join("pyproject.toml");
    if pyproject.is_file()
        && let Ok(text) = read_source(root, "pyproject.toml")
        && let Ok(parsed) = toml::from_str::<toml::Table>(&text)
        && let Some(tool) = parsed.get("tool").and_then(toml::Value::as_table)
        && let Some(setuptools) = tool.get("setuptools").and_then(toml::Value::as_table)
        && let Some(table) = setuptools.get("package-dir").and_then(toml::Value::as_table)
    {
        for (key, value) in table {
            found.insert(key.clone(), value.as_str().map(str::to_owned));
        }
    }
    found
        .into_iter()
        .filter(|(key, value)| {
            let key_ok = key.is_empty()
                || (key
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                    && key.split('.').all(|part| {
                        !part.is_empty()
                            && part
                                .chars()
                                .next()
                                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                            && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    }));
            let Some(value) = value else {
                return false;
            };
            key_ok
                && !windows_absolute(value)
                && !has_parent_part(value)
                && !value.contains('\\')
        })
        .map(|(key, value)| (key, value.unwrap()))
        .collect()
}

fn modules(root: &Path, plan: &Value) -> BTreeMap<String, BTreeSet<String>> {
    let mut result: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut alias_list: BTreeMap<String, String> = BTreeMap::new();
    alias_list.insert(String::new(), "src".to_owned());
    for (key, value) in aliases(root) {
        alias_list.insert(key, value);
    }
    let inventory: Vec<String> = match plan.get("inventory") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        Some(Value::Object(table)) => table.keys().cloned().collect(),
        _ => vec![],
    };
    for source in inventory {
        if !source.ends_with(".py") {
            continue;
        }
        let mut mappings: Vec<(String, String)> = vec![(String::new(), source.clone())];
        for (name, directory) in &alias_list {
            let prefix = format!("{}/", directory_posix(directory).trim_end_matches('/'));
            if source.starts_with(&prefix) {
                mappings.push((name.clone(), source[prefix.len()..].to_owned()));
            }
        }
        for (prefix, filename) in mappings {
            let parts_raw: Vec<&str> = filename.split('/').collect();
            let mut parts: Vec<String> = vec![];
            for (i, part) in parts_raw.iter().enumerate() {
                if i + 1 == parts_raw.len() {
                    let stem = match part.rfind('.') {
                        Some(index) if index > 0 => &part[..index],
                        _ => part,
                    };
                    if !stem.is_empty() {
                        parts.push(stem.to_owned());
                    }
                } else if !part.is_empty() {
                    parts.push((*part).to_owned());
                }
            }
            if parts.last().is_some_and(|p| p == "__init__") {
                parts.pop();
            }
            let mut pieces = vec![];
            if !prefix.is_empty() {
                pieces.push(prefix);
            }
            pieces.extend(parts);
            let module = pieces.join(".");
            if !module.is_empty() {
                result.entry(module).or_default().insert(source.clone());
            }
        }
    }
    result
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ClassEntry {
    Local(usize),
    External(String),
}

#[derive(Clone, Copy)]
enum StmtKindRef<'a> {
    Function(&'a ast::StmtFunctionDef),
    Async(&'a ast::StmtAsyncFunctionDef),
    Class(&'a ast::StmtClassDef),
}

enum Definition<'a> {
    NoBinding,
    BoundNone,
    Bound(StmtKindRef<'a>),
}

#[derive(Clone)]
struct ImportRow {
    module: String,
    lineno: u64,
    conditional: bool,
}

struct ImportScope<'a> {
    offsets: &'a [usize],
    selector: Vec<String>,
    found: bool,
    local_names: HashMap<String, Option<usize>>,
    class_defs: Vec<&'a ast::StmtClassDef>,
    linearizations: HashMap<usize, Vec<ClassEntry>>,
    imports: Vec<ImportRow>,
    suite: &'a ast::Suite,
}

fn bound_statement_names(stmt: &Stmt) -> Vec<String> {
    match stmt {
        Stmt::Assign(assign) => assign
            .targets
            .iter()
            .filter_map(|target| match target {
                Expr::Name(name) => Some(name.id.to_string()),
                _ => None,
            })
            .collect(),
        Stmt::AnnAssign(ann) => match &*ann.target {
            Expr::Name(name) => vec![name.id.to_string()],
            _ => vec![],
        },
        Stmt::Import(import) => import
            .names
            .iter()
            .map(|alias: &Alias| {
                alias
                    .asname
                    .as_ref()
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| alias.name.as_str().split('.').next().unwrap_or("").to_owned())
            })
            .collect(),
        Stmt::ImportFrom(import) => import
            .names
            .iter()
            .map(|alias: &Alias| {
                alias
                    .asname
                    .as_ref()
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| alias.name.as_str().split('.').next().unwrap_or("").to_owned())
            })
            .collect(),
        _ => vec![],
    }
}

impl<'a> ImportScope<'a> {
    fn new(suite: &'a ast::Suite, offsets: &'a [usize], node_id: &str) -> Self {
        let selector: Vec<String> = node_id
            .split("::")
            .skip(1)
            .map(|part| part.split('[').next().unwrap_or(part).to_owned())
            .collect();
        let mut local_names = HashMap::new();
        let mut class_defs: Vec<&'a ast::StmtClassDef> = vec![];
        for stmt in suite {
            match stmt {
                Stmt::ClassDef(cls) => {
                    let id = class_defs.len();
                    class_defs.push(cls);
                    if local_names.contains_key(cls.name.as_str()) {
                        local_names.insert(cls.name.to_string(), None);
                    } else {
                        local_names.insert(cls.name.to_string(), Some(id));
                    }
                }
                Stmt::Assign(_) | Stmt::AnnAssign(_) | Stmt::Import(_) | Stmt::ImportFrom(_) => {
                    for name in bound_statement_names(stmt) {
                        if local_names.contains_key(&name) {
                            local_names.insert(name, None);
                        }
                    }
                }
                _ => {}
            }
        }
        let found = selector.is_empty();
        Self {
            offsets,
            selector,
            found,
            local_names,
            class_defs,
            linearizations: HashMap::new(),
            imports: vec![],
            suite,
        }
    }

    fn class_id(&mut self, cls: &'a ast::StmtClassDef) -> usize {
        if let Some(index) = self.class_defs.iter().position(|item| std::ptr::eq(*item, cls)) {
            return index;
        }
        let id = self.class_defs.len();
        self.class_defs.push(cls);
        id
    }

    fn class_bases(&self, cls: &'a ast::StmtClassDef) -> Vec<ClassEntry> {
        let mut bases = vec![];
        for base in &cls.bases {
            let local = match base {
                Expr::Name(name) => self.local_names.get(name.id.as_str()).copied().flatten(),
                _ => None,
            };
            match local {
                Some(id) => bases.push(ClassEntry::Local(id)),
                None => bases.push(ClassEntry::External(format!(
                    "external:{}",
                    syntax::unparse_expr(base)
                ))),
            }
        }
        bases
    }

    fn lineage(&mut self, cls: usize, active: &[usize]) -> ScopeResult<Vec<ClassEntry>> {
        if active.contains(&cls) || active.len() >= 128 {
            return err("Cyclic or excessively deep local test-class inheritance");
        }
        if let Some(found) = self.linearizations.get(&cls) {
            return Ok(found.clone());
        }
        let cls_ref = self.class_defs[cls];
        let bases = self.class_bases(cls_ref);
        let mut sequences: Vec<Vec<ClassEntry>> = vec![];
        for base in &bases {
            match base {
                ClassEntry::Local(id) => {
                    let mut next = active.to_vec();
                    next.push(cls);
                    sequences.push(self.lineage(*id, &next)?);
                }
                external => sequences.push(vec![external.clone()]),
            }
        }
        sequences.push(bases);
        let mut result = vec![ClassEntry::Local(cls)];
        while sequences.iter().any(|sequence| !sequence.is_empty()) {
            sequences.retain(|sequence| !sequence.is_empty());
            let first = sequences
                .iter()
                .find(|sequence| {
                    let candidate = &sequence[0];
                    !sequences
                        .iter()
                        .any(|other| other.len() > 1 && other[1..].contains(candidate))
                })
                .map(|sequence| sequence[0].clone());
            let Some(first) = first else {
                return err("Inconsistent local test-class inheritance");
            };
            result.push(first.clone());
            for sequence in &mut sequences {
                if !sequence.is_empty() && sequence[0] == first {
                    sequence.remove(0);
                }
            }
        }
        self.linearizations.insert(cls, result.clone());
        Ok(result)
    }

    fn definition(&self, classes: &[ClassEntry], name: &str) -> Definition<'a> {
        for entry in classes {
            let ClassEntry::Local(id) = entry else {
                return Definition::NoBinding;
            };
            let cls = self.class_defs[*id];
            let mut member: Option<StmtKindRef<'a>> = None;
            let mut bound = false;
            for statement in &cls.body {
                match statement {
                    Stmt::FunctionDef(f) => {
                        if f.name.as_str() == name {
                            member = Some(StmtKindRef::Function(f));
                            bound = true;
                        }
                    }
                    Stmt::AsyncFunctionDef(f) => {
                        if f.name.as_str() == name {
                            member = Some(StmtKindRef::Async(f));
                            bound = true;
                        }
                    }
                    Stmt::ClassDef(c) => {
                        if c.name.as_str() == name {
                            member = Some(StmtKindRef::Class(c));
                            bound = true;
                        }
                    }
                    Stmt::Assign(assign) => {
                        if assign.targets.iter().any(|target| {
                            matches!(target, Expr::Name(n) if n.id.as_str() == name)
                        }) {
                            member = None;
                            bound = true;
                        }
                    }
                    Stmt::AnnAssign(ann) => {
                        if matches!(&*ann.target, Expr::Name(n) if n.id.as_str() == name) {
                            member = None;
                            bound = true;
                        }
                    }
                    _ => {}
                }
            }
            if bound {
                return match member {
                    Some(found) => Definition::Bound(found),
                    None => Definition::BoundNone,
                };
            }
        }
        Definition::NoBinding
    }

    fn visit_nodes(
        &mut self,
        nodes: &'a [Stmt],
        remaining: &[String],
        conditional: bool,
        active: bool,
    ) -> ScopeResult<()> {
        for node in nodes {
            match node {
                Stmt::Import(import) => {
                    let lineno = line_of(self.offsets, node.start().into());
                    for alias in &import.names {
                        self.imports.push(ImportRow {
                            module: alias.name.to_string(),
                            lineno,
                            conditional,
                        });
                    }
                }
                Stmt::ImportFrom(import) => {
                    let lineno = line_of(self.offsets, node.start().into());
                    let level = import.level.map_or(0, |v| v.to_usize());
                    let module_name = import.module.as_ref().map(|m| m.as_str()).unwrap_or("");
                    let modules: Vec<String> = if level > 0 {
                        vec![format!("{}{}", ".".repeat(level), module_name)]
                    } else {
                        let mut found = vec![module_name.to_owned()];
                        for alias in &import.names {
                            if alias.name.as_str() != "*" {
                                let prefix = if module_name.is_empty() {
                                    String::new()
                                } else {
                                    format!("{module_name}.")
                                };
                                found.push(format!("{prefix}{}", alias.name.as_str()));
                            }
                        }
                        found
                    };
                    for module in modules {
                        self.imports.push(ImportRow {
                            module,
                            lineno,
                            conditional,
                        });
                    }
                }
                Stmt::ClassDef(cls) => {
                    if !remaining.is_empty() {
                        if cls.name.as_str() == remaining[0] {
                            if remaining.len() == 2 {
                                let id = self.class_id(cls);
                                self.visit_method(id, &remaining[1], conditional)?;
                                continue;
                            }
                            if remaining.len() == 1 {
                                self.found = true;
                                let id = self.class_id(cls);
                                self.visit_class(id, conditional)?;
                                continue;
                            }
                            self.visit_nodes(&cls.body, &remaining[1..], conditional, false)?;
                        }
                    } else if self.selector.is_empty() || active {
                        self.visit_nodes(&cls.body, &[], conditional, active)?;
                    }
                }
                Stmt::FunctionDef(func) => {
                    if !remaining.is_empty() {
                        if func.name.as_str() == remaining[0] {
                            if remaining.len() == 1 {
                                self.found = true;
                            }
                            self.visit_nodes(
                                &func.body,
                                &remaining[1..],
                                conditional,
                                remaining.len() == 1,
                            )?;
                        }
                    } else if self.selector.is_empty() || active {
                        self.visit_nodes(&func.body, &[], conditional, active)?;
                    }
                }
                Stmt::AsyncFunctionDef(func) => {
                    if !remaining.is_empty() {
                        if func.name.as_str() == remaining[0] {
                            if remaining.len() == 1 {
                                self.found = true;
                            }
                            self.visit_nodes(
                                &func.body,
                                &remaining[1..],
                                conditional,
                                remaining.len() == 1,
                            )?;
                        }
                    } else if self.selector.is_empty() || active {
                        self.visit_nodes(&func.body, &[], conditional, active)?;
                    }
                }
                Stmt::If(node) => {
                    self.visit_nodes(&node.body, remaining, true, active)?;
                    self.visit_nodes(&node.orelse, remaining, true, active)?;
                }
                Stmt::For(node) => {
                    self.visit_nodes(&node.body, remaining, true, active)?;
                    self.visit_nodes(&node.orelse, remaining, true, active)?;
                }
                Stmt::AsyncFor(node) => {
                    self.visit_nodes(&node.body, remaining, true, active)?;
                    self.visit_nodes(&node.orelse, remaining, true, active)?;
                }
                Stmt::While(node) => {
                    self.visit_nodes(&node.body, remaining, true, active)?;
                    self.visit_nodes(&node.orelse, remaining, true, active)?;
                }
                Stmt::With(node) => {
                    self.visit_nodes(&node.body, remaining, true, active)?;
                }
                Stmt::AsyncWith(node) => {
                    self.visit_nodes(&node.body, remaining, true, active)?;
                }
                Stmt::Try(node) => {
                    self.visit_nodes(&node.body, remaining, true, active)?;
                    for handler in &node.handlers {
                        let ast::ExceptHandler::ExceptHandler(h) = handler;
                        self.visit_nodes(&h.body, remaining, true, active)?;
                    }
                    self.visit_nodes(&node.orelse, remaining, true, active)?;
                    self.visit_nodes(&node.finalbody, remaining, true, active)?;
                }
                Stmt::TryStar(node) => {
                    self.visit_nodes(&node.body, remaining, true, active)?;
                    for handler in &node.handlers {
                        let ast::ExceptHandler::ExceptHandler(h) = handler;
                        self.visit_nodes(&h.body, remaining, true, active)?;
                    }
                    self.visit_nodes(&node.orelse, remaining, true, active)?;
                    self.visit_nodes(&node.finalbody, remaining, true, active)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn visit_method(
        &mut self,
        cls: usize,
        method_name: &str,
        conditional: bool,
    ) -> ScopeResult<()> {
        let classes = self.lineage(cls, &[])?;
        let method = self.definition(&classes, method_name);
        let body: Option<&'a [Stmt]> = match method {
            Definition::Bound(StmtKindRef::Function(f)) => Some(&f.body),
            Definition::Bound(StmtKindRef::Async(f)) => Some(&f.body),
            _ => None,
        };
        if body.is_none() {
            return Ok(());
        }
        self.found = true;
        for entry in &classes {
            if let ClassEntry::Local(id) = entry {
                let ancestor = self.class_defs[*id];
                let ancestor_body = &ancestor.body;
                self.visit_nodes(ancestor_body, &[], conditional, false)?;
            }
        }
        for name in ["__new__", "__init__", method_name] {
            let selected = self.definition(&classes, name);
            let selected_body: Option<&'a [Stmt]> = match selected {
                Definition::Bound(StmtKindRef::Function(f)) => Some(&f.body),
                Definition::Bound(StmtKindRef::Async(f)) => Some(&f.body),
                _ => None,
            };
            if let Some(selected_body) = selected_body {
                self.visit_nodes(selected_body, &[], conditional, true)?;
            }
        }
        Ok(())
    }

    fn visit_class(&mut self, cls: usize, conditional: bool) -> ScopeResult<()> {
        let classes = self.lineage(cls, &[])?;
        let mut names: BTreeSet<String> = BTreeSet::new();
        for entry in &classes {
            if let ClassEntry::Local(id) = entry {
                let ancestor = self.class_defs[*id];
                let ancestor_body = &ancestor.body;
                self.visit_nodes(ancestor_body, &[], conditional, false)?;
                for node in ancestor_body {
                    match node {
                        Stmt::FunctionDef(f) => {
                            names.insert(f.name.to_string());
                        }
                        Stmt::AsyncFunctionDef(f) => {
                            names.insert(f.name.to_string());
                        }
                        _ => {}
                    }
                }
            }
        }
        for name in names {
            let selected = self.definition(&classes, &name);
            let body: Option<&'a [Stmt]> = match selected {
                Definition::Bound(StmtKindRef::Function(f)) => Some(&f.body),
                Definition::Bound(StmtKindRef::Async(f)) => Some(&f.body),
                _ => None,
            };
            if let Some(body) = body {
                self.visit_nodes(body, &[], conditional, true)?;
            }
        }
        Ok(())
    }

    fn run(mut self) -> ScopeResult<Vec<ImportRow>> {
        let suite = self.suite;
        let selector = self.selector.clone();
        self.visit_nodes(suite, &selector, false, false)?;
        if !self.found {
            return err("Declared test node is not statically defined in its source");
        }
        Ok(self.imports)
    }
}

fn extract_imports(parsed: &ParsedSource, node_id: &str) -> ScopeResult<Vec<ImportRow>> {
    match parsed {
        ParsedSource::Py(module) => {
            let scope = ImportScope::new(&module.suite, &module.offsets, node_id);
            scope.run().map_err(|message| {
                if message == "Declared test node is not statically defined in its source" {
                    format!("{message}: {node_id}")
                } else {
                    message
                }
            })
        }
        ParsedSource::Es(module) => {
            if !module.complete {
                let source = node_id.split("::").next().unwrap_or("");
                return err(format!(
                    "Test source does not close what it opens: {source}"
                ));
            }
            if let Some(selector) = node_id.split_once("::").map(|(_, selector)| selector) {
                let tests = module.tests.as_deref().unwrap_or(&[]);
                let prefix = format!("{selector} > ");
                let suffix = format!(" > {selector}");
                let matched = tests
                    .iter()
                    .any(|name| name == selector || name.starts_with(&prefix) || name.ends_with(&suffix));
                if !matched {
                    return err(format!(
                        "Declared test node is not statically defined in its source: {node_id}"
                    ));
                }
            }
            Ok(module.imports.clone())
        }
        ParsedSource::Compiled { cases, imports } => {
            if let Some(selector) = node_id.split_once("::").map(|(_, selector)| selector)
                && let Some(cases) = cases
                && !cases.iter().any(|name| name == selector)
            {
                return err(format!(
                    "Declared test node is not statically defined in its source: {node_id}"
                ));
            }
            Ok(imports.clone())
        }
    }
}

fn pytest_program(argv: &[String]) -> Option<usize> {
    let first = argv.first()?;
    let runner = matches!(base_name(first), "uv" | "poetry" | "pdm" | "hatch")
        && argv.get(1).map(String::as_str) == Some("run");
    for (index, arg) in argv.iter().enumerate() {
        if matches!(base_name(arg), "pytest" | "py.test") {
            let previous = index.checked_sub(1).map(|i| argv[i].as_str());
            let prev_flag = previous.is_some_and(|prev| prev == "-m" || prev == "--");
            let runner_flag = runner && previous.is_some_and(|prev| prev != "--with");
            let python_flag = base_name(first).starts_with("python")
                && argv[1..index].iter().all(|item| item.starts_with('-'));
            if index == 0 || prev_flag || runner_flag || python_flag {
                return Some(index);
            }
        }
    }
    None
}

fn collect_py_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_py_files(root, &path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("py")
            && let Ok(rel) = path.strip_prefix(root)
        {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

fn nodes_for_check(check: &Value, root: &Path) -> ScopeResult<Vec<String>> {
    let mut nodes: Vec<String> = vec![];
    if let Some(value) = check.get("test_nodes") {
        let Some(items) = value.as_array() else {
            return err("test_nodes must be a list of node IDs");
        };
        for item in items {
            let Some(node) = item.as_str() else {
                return err("test_nodes must be a list of node IDs");
            };
            nodes.push(node.to_owned());
        }
    } else {
        let argv: Vec<String> = check
            .get("argv")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .map(|item| item.as_str().unwrap_or("").to_owned())
                    .collect()
            })
            .unwrap_or_default();
        if argv.is_empty() {
            return err("check argv is missing");
        }
        let program = pytest_program(&argv);
        if program.is_none() {
            for arg in &argv {
                if is_node_test_name(arg)
                    && !windows_absolute(arg)
                    && !has_parent_part(arg)
                    && root.join(arg).is_file()
                {
                    nodes.push(arg.clone());
                }
            }
        }
        if argv[0] == "nanolize-compiled" {
            nodes.clear();
            if let Some(files) = compiled_command_files(&argv) {
                for file in files {
                    if designed(&file).is_some() {
                        nodes.push(file);
                    }
                }
            }
        }
        if let Some(program) = program {
            for arg in &argv[program + 1..] {
                if arg.starts_with('-') {
                    continue;
                }
                let source = arg.split("::").next().unwrap_or("");
                if source.ends_with(".py") {
                    nodes.push(arg.clone());
                } else if root.join(source).is_dir()
                    && !windows_absolute(source)
                    && !has_parent_part(source)
                {
                    input_path(root, source)?;
                    let mut found = vec![];
                    collect_py_files(root, &root.join(source), &mut found);
                    for path in found {
                        nodes.push(path);
                        if nodes.len() > MAX_NODES {
                            return err("Test scope inspection exceeds the 1000-node limit");
                        }
                    }
                }
            }
        }
    }
    if nodes.len() > MAX_NODES {
        return err("Test scope inspection exceeds the 1000-node limit");
    }
    for node in &nodes {
        node_source(&Value::String(node.clone()))?;
    }
    nodes.sort();
    nodes.dedup();
    Ok(nodes)
}

fn manifest_checks(plan: &Value) -> Vec<(String, Value)> {
    let mut order: Vec<String> = vec![];
    let mut latest: HashMap<String, Value> = HashMap::new();
    if let Some(checks) = plan
        .get("manifest")
        .and_then(|m| m.get("checks"))
        .and_then(Value::as_array)
    {
        for check in checks {
            let name = check
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if !latest.contains_key(&name) {
                order.push(name.clone());
            }
            latest.insert(name, check.clone());
        }
    }
    order
        .into_iter()
        .filter_map(|name| latest.remove(&name).map(|value| (name, value)))
        .collect()
}

pub fn inspect_check_scope(path: &str, plan: &Value) -> ScopeResult<Value> {
    let raw_root = fs::canonicalize(path).map_err(|e| format!("Path not found: {e}"))?;
    let raw_text = raw_root.to_string_lossy().into_owned();
    let root = PathBuf::from(raw_text.strip_prefix(r"\\?\").unwrap_or(&raw_text));

    let mut kept: BTreeSet<String> = BTreeSet::new();
    if let Some(items) = plan
        .get("selection")
        .and_then(|s| s.get("kept"))
        .and_then(Value::as_array)
    {
        for item in items {
            if let Some(text) = item.as_str() {
                kept.insert(text.to_owned());
            }
        }
    }
    let mut owners: HashMap<String, BTreeSet<String>> = HashMap::new();
    if let Some(caps) = plan.get("capabilities").and_then(Value::as_array) {
        for cap in caps {
            let id = cap.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            if let Some(files) = cap.get("files").and_then(Value::as_array) {
                for file in files {
                    if let Some(file) = file.as_str() {
                        owners.entry(file.to_owned()).or_default().insert(id.clone());
                    }
                }
            }
        }
    }
    let module_map = modules(&root, plan);
    let inventory = plan_inventory(plan);
    let by_name = manifest_checks(plan);
    let by_name_map: HashMap<String, Value> = by_name.iter().cloned().collect();

    let mut results: Vec<Value> = vec![];
    let mut issues: Vec<Value> = vec![];
    let mut sources: HashMap<String, ParsedSource> = HashMap::new();
    let mut source_bytes: usize = 0;

    for (_manifest_name, check) in &by_name {
        let mut evidence = json!({
            "name": check.get("name").cloned().unwrap_or(Value::Null),
            "test_nodes": [],
            "imports": [],
            "adapts": check.get("adapts").cloned().unwrap_or(Value::Null),
        });

        let outcome: ScopeResult<()> = (|| {
            let nodes = nodes_for_check(check, &root)?;
            evidence["test_nodes"] = json!(nodes);
            let adapts = check.get("adapts");
            let original = adapts
                .and_then(Value::as_str)
                .and_then(|name| by_name_map.get(name));
            if check.get("role").and_then(Value::as_str) == Some("adapted")
                && (nodes.is_empty()
                    || original.is_none()
                    || original.unwrap().get("name") == check.get("name")
                    || match original.unwrap().get("role") {
                        None => false,
                        Some(role) => role.as_str() != Some("original"),
                    })
            {
                return err("Adapted checks need test_nodes and an adapts link to an original check frozen before edits");
            }
            let adapts_truthy = match adapts {
                None | Some(Value::Null) => false,
                Some(Value::String(text)) => !text.is_empty(),
                Some(Value::Bool(flag)) => *flag,
                Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0) != 0.0,
                Some(Value::Array(items)) => !items.is_empty(),
                Some(Value::Object(table)) => !table.is_empty(),
            };
            if adapts_truthy && check.get("role").and_then(Value::as_str) != Some("adapted") {
                return err("Only adapted checks can declare adapts");
            }
            let check_capabilities: BTreeSet<String> = check
                .get("capabilities")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let mut missing: BTreeSet<String> = BTreeSet::new();
            for node in &nodes {
                let node_value = Value::String(node.clone());
                let source = node_source(&node_value)?;
                if !sources.contains_key(&source) {
                    let text = read_source(&root, &source)?;
                    source_bytes += text.len();
                    if source_bytes > 128 * 1024 * 1024 {
                        return err("Test scope inspection exceeds the 128 MiB source limit");
                    }
                    let parsed = parse_source(&text, &source)?;
                    sources.insert(source.clone(), parsed);
                }
                let parsed = sources.get(&source).unwrap();
                let es_source = matches!(parsed, ParsedSource::Es(_));
                let items = extract_imports(parsed, node)?;
                let mut import_values: Vec<Value> = vec![];
                for item in items {
                    let paths: Vec<String> = if es_source {
                        es_resolve(&item.module, &source, &inventory)
                            .into_iter()
                            .collect()
                    } else {
                        module_map
                            .get(&item.module)
                            .map(|set| set.iter().cloned().collect())
                            .unwrap_or_default()
                    };
                    let mut related: BTreeSet<String> = BTreeSet::new();
                    for path in &paths {
                        if let Some(found) = owners.get(path) {
                            related.extend(found.iter().cloned());
                        }
                    }
                    let retired: BTreeSet<String> = if !related.is_empty()
                        && related.is_disjoint(&kept)
                    {
                        related.difference(&kept).cloned().collect()
                    } else {
                        BTreeSet::new()
                    };
                    let retired_vec: Vec<String> = retired.iter().cloned().collect();
                    let related_vec: Vec<String> = related.iter().cloned().collect();
                    import_values.push(json!({
                        "module": item.module,
                        "lineno": item.lineno,
                        "conditional": item.conditional,
                        "test_node": node,
                        "source": source,
                        "paths": paths,
                        "capabilities": related_vec,
                        "retired_capabilities": retired_vec,
                    }));
                    if !item.conditional {
                        for capability in retired.difference(&check_capabilities) {
                            missing.insert(capability.clone());
                        }
                    }
                }
                if let Some(imports) = evidence["imports"].as_array_mut() {
                    imports.extend(import_values);
                }
            }
            if !missing.is_empty() {
                let node_sources: BTreeSet<String> = nodes
                    .iter()
                    .filter_map(|node| node_source(&Value::String(node.clone())).ok())
                    .collect();
                issues.push(json!({
                    "code": "check_scope_mapping_incomplete",
                    "check": check.get("name").cloned().unwrap_or(Value::Null),
                    "detail": "Test imports exclusively retired source omitted from this check's capability mapping.",
                    "capabilities": missing.into_iter().collect::<Vec<_>>(),
                    "paths": node_sources.into_iter().collect::<Vec<_>>(),
                }));
            }
            evidence["status"] = json!(if nodes.is_empty() { "not_inspected" } else { "inspected" });
            Ok(())
        })();

        if let Err(message) = outcome {
            evidence["status"] = json!("invalid");
            issues.push(json!({
                "code": "check_scope_invalid",
                "check": check.get("name").cloned().unwrap_or(Value::Null),
                "detail": message,
            }));
        }
        results.push(evidence);
    }

    let _ = &by_name_map;
    let mut result = Map::new();
    result.insert("schema_version".into(), json!(1));
    result.insert("operation".into(), json!("check_scope_inspection"));
    result.insert(
        "status".into(),
        json!(if issues.is_empty() { "ready" } else { "needs_review" }),
    );
    result.insert("checks".into(), Value::Array(results));
    result.insert("issues".into(), Value::Array(issues));
    result.insert("limitations".into(), json!(LIMITATIONS));
    Ok(Value::Object(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempProject {
        path: PathBuf,
    }

    impl TempProject {
        fn new(label: &str) -> Self {
            let counter = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "subnano-check-scope-{label}-{}-{nanos}-{counter}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp project");
            Self { path }
        }

        fn write(&self, relative: &str, text: &str) {
            let path = self.path.join(relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create parent");
            }
            fs::write(path, text).expect("write fixture");
        }
    }

    impl Drop for TempProject {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn check_named<'a>(result: &'a Value, name: &str) -> &'a Value {
        result["checks"]
            .as_array()
            .expect("checks array")
            .iter()
            .find(|check| check["name"] == name)
            .unwrap_or_else(|| panic!("missing check {name}"))
    }

    fn issue_for<'a>(result: &'a Value, name: &str) -> &'a Value {
        result["issues"]
            .as_array()
            .expect("issues array")
            .iter()
            .find(|issue| issue["check"] == name)
            .unwrap_or_else(|| panic!("missing issue for {name}"))
    }

    #[test]
    fn designed_names_and_node_source_validation() {
        assert_eq!(designed("tests/test_x.cpp"), Some(("cpp", "test")));
        assert_eq!(designed("tests/bench_x.cpp"), Some(("cpp", "benchmark")));
        assert_eq!(designed("tests/scenario_x.cpp"), Some(("cpp", "scenario")));
        assert_eq!(designed("tests/test_x.rs"), Some(("rust", "test")));
        assert_eq!(designed("tests/bench_x.rs"), Some(("rust", "benchmark")));
        assert_eq!(designed("tests/foo_test.go"), Some(("go", "test")));
        assert_eq!(designed("tests/bench_x.go"), Some(("go", "benchmark")));
        assert_eq!(designed("tests/scenario_x.go"), Some(("go", "scenario")));
        assert_eq!(designed("tests/test_x.go"), None);
        assert_eq!(designed("tests/test_X.cpp"), None);
        assert_eq!(designed("src/app.ts"), None);

        assert_eq!(
            node_source(&json!("tests/a.test.ts::suite > case")).expect("es node"),
            "tests/a.test.ts"
        );
        assert_eq!(
            node_source(&json!("tests/test_x.cpp::test_basic")).expect("cpp node"),
            "tests/test_x.cpp"
        );
        assert_eq!(
            node_source(&json!("tests/foo_test.go::TestAlpha")).expect("go node"),
            "tests/foo_test.go"
        );
        assert_eq!(
            node_source(&json!("tests/test_x.rs::test_one")).expect("rust node"),
            "tests/test_x.rs"
        );
        assert_eq!(
            node_source(&json!(".\\tests\\.\\a.test.ts")).expect_err("backslash"),
            "test_nodes must contain repository-local Python node IDs"
        );
        assert!(node_source(&json!("tests/a.test.ts::")).is_err());
        assert!(node_source(&json!("../escape.test.ts")).is_err());
        assert!(node_source(&json!("tests/a.d.ts")).is_err());
        assert!(node_source(&json!("tests/test_X.cpp")).is_err());
        assert!(node_source(&json!("tests/test_x.go")).is_err());
        assert!(node_source(&json!("C:/tests/a.test.ts")).is_err());
    }

    #[test]
    fn es_resolve_matches_extension_rules() {
        let inventory: BTreeSet<String> = [
            "src/retired.ts",
            "src/kept.ts",
            "src/util.ts",
            "src/widget.tsx",
            "src/data.json",
            "src/dir/index.ts",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(
            es_resolve("../src/retired", "tests/a.test.ts", &inventory).as_deref(),
            Some("src/retired.ts")
        );
        assert_eq!(es_resolve("./retired", "tests/a.test.ts", &inventory), None);
        assert_eq!(
            es_resolve("../src/util.js", "tests/a.test.ts", &inventory).as_deref(),
            Some("src/util.ts")
        );
        assert_eq!(
            es_resolve("./widget.jsx", "src/kept.ts", &inventory).as_deref(),
            Some("src/widget.tsx")
        );
        assert_eq!(
            es_resolve("./dir", "src/kept.ts", &inventory).as_deref(),
            Some("src/dir/index.ts")
        );
        assert_eq!(es_resolve("some-package", "tests/a.test.ts", &inventory), None);
        assert_eq!(es_resolve("./missing", "tests/a.test.ts", &inventory), None);
    }

    #[test]
    fn scope_audit_es_imports_selectors_and_retired_mapping() {
        let project = TempProject::new("es");
        project.write("src/retired.ts", "export function a() { return 1; }\n");
        project.write("src/retired2.ts", "export const c = 2;\n");
        project.write("src/kept.ts", "export type T = number;\nexport function b() { return 2; }\n");
        project.write("src/util.ts", "export const u = 3;\n");
        project.write(
            "tests/alpha.test.ts",
            r#"import { a } from "../src/retired";
import type { T } from "../src/kept";
import { b } from "../src/util.js";
export { c } from "../src/retired2";
import "./side";
const d = await import("../src/retired");
const e = require("../src/kept");

describe("math", () => {
  test("adds", () => {
    expect(a()).toBe(1);
  });
  it.skip("skipped", () => {});
  test.todo("later", () => {});
});

test.each([1])("case %i", () => {});
"#,
        );
        project.write(
            "tests/beta.test.ts",
            r#"import { type T } from "../src/kept";
import { b } from "../src/util";
describe("outer", () => {
  describe.skip("hidden", () => {
    test("not run", () => {});
  });
  test("ok", () => { b(); });
});
"#,
        );
        project.write(
            "tests/incomplete.test.ts",
            "import { x } from \"../src/kept\";\ntest(\"unclosed\", () => {\n  const s = \"oops;\n});\n",
        );
        let plan = json!({
            "inventory": [
                "src/retired.ts", "src/retired2.ts", "src/kept.ts", "src/util.ts",
                "tests/alpha.test.ts", "tests/beta.test.ts", "tests/incomplete.test.ts"
            ],
            "selection": {"kept": ["capB", "capC"]},
            "capabilities": [
                {"id": "capA", "files": ["src/retired.ts", "src/retired2.ts"]},
                {"id": "capB", "files": ["src/kept.ts"]},
                {"id": "capC", "files": ["src/util.ts"]}
            ],
            "manifest": {"checks": [
                {
                    "name": "node-alpha",
                    "test_nodes": ["tests/alpha.test.ts::math > adds", "tests/alpha.test.ts::case %i"],
                    "capabilities": ["capB"]
                },
                {
                    "name": "node-beta",
                    "test_nodes": ["tests/beta.test.ts::outer > ok"],
                    "capabilities": ["capB", "capC"]
                },
                {
                    "name": "node-bad-selector",
                    "test_nodes": ["tests/alpha.test.ts::math > missing"],
                    "capabilities": []
                },
                {
                    "name": "es-incomplete",
                    "test_nodes": ["tests/incomplete.test.ts"],
                    "capabilities": []
                }
            ]}
        });
        let result = inspect_check_scope(project.path.to_str().expect("root"), &plan)
            .expect("inspect es scope");

        assert_eq!(result["status"], "needs_review");
        let alpha = check_named(&result, "node-alpha");
        assert_eq!(alpha["status"], "inspected");
        assert_eq!(
            alpha["test_nodes"],
            json!(["tests/alpha.test.ts::case %i", "tests/alpha.test.ts::math > adds"])
        );
        let imports = alpha["imports"].as_array().expect("alpha imports");
        assert_eq!(imports.len(), 14);
        let first = &imports[0];
        assert_eq!(first["module"], "../src/retired");
        assert_eq!(first["lineno"], 1);
        assert_eq!(first["conditional"], false);
        assert_eq!(first["test_node"], "tests/alpha.test.ts::case %i");
        assert_eq!(first["paths"], json!(["src/retired.ts"]));
        assert_eq!(first["capabilities"], json!(["capA"]));
        assert_eq!(first["retired_capabilities"], json!(["capA"]));
        assert_eq!(imports[1]["module"], "../src/kept");
        assert_eq!(imports[1]["conditional"], true);
        assert_eq!(imports[2]["paths"], json!(["src/util.ts"]));
        assert_eq!(imports[3]["paths"], json!(["src/retired2.ts"]));
        assert_eq!(imports[4]["module"], "./side");
        assert_eq!(imports[4]["paths"], json!([]));
        assert_eq!(imports[5]["conditional"], true); // dynamic import()
        assert_eq!(imports[6]["conditional"], true); // require()
        // The second node repeats the same imports in the same order.
        assert_eq!(imports[7]["module"], "../src/retired");
        assert_eq!(imports[7]["test_node"], "tests/alpha.test.ts::math > adds");
        let issue = issue_for(&result, "node-alpha");
        assert_eq!(issue["code"], "check_scope_mapping_incomplete");
        assert_eq!(issue["capabilities"], json!(["capA"]));
        assert_eq!(issue["paths"], json!(["tests/alpha.test.ts"]));

        let beta = check_named(&result, "node-beta");
        assert_eq!(beta["status"], "inspected");
        assert_eq!(
            beta["test_nodes"],
            json!(["tests/beta.test.ts::outer > ok"])
        );
        let beta_imports = beta["imports"].as_array().expect("beta imports");
        assert_eq!(beta_imports.len(), 2);
        assert_eq!(beta_imports[0]["module"], "../src/kept");
        assert_eq!(beta_imports[0]["conditional"], true);
        assert_eq!(beta_imports[1]["module"], "../src/util");
        assert_eq!(beta_imports[1]["conditional"], false);
        assert_eq!(beta_imports[1]["paths"], json!(["src/util.ts"]));

        let bad_selector = check_named(&result, "node-bad-selector");
        assert_eq!(bad_selector["status"], "invalid");
        assert_eq!(
            issue_for(&result, "node-bad-selector")["detail"],
            "Declared test node is not statically defined in its source: tests/alpha.test.ts::math > missing"
        );
        // skip/todo tests and tests inside describe.skip are not statically defined either.
        assert!(extract_imports(
            &parse_source(
                "describe(\"outer\", () => { describe.skip(\"hidden\", () => { test(\"no\", () => {}); }); });",
                "tests/x.test.ts"
            )
            .expect("parse"),
            "tests/x.test.ts::outer > hidden > no"
        )
        .is_err());

        let incomplete = check_named(&result, "es-incomplete");
        assert_eq!(incomplete["status"], "invalid");
        assert_eq!(
            issue_for(&result, "es-incomplete")["detail"],
            "Test source does not close what it opens: tests/incomplete.test.ts"
        );
    }

    #[test]
    fn scope_audit_compiled_designed_files_and_command() {
        let project = TempProject::new("compiled");
        project.write(
            "tests/test_old.cpp",
            r#"#include "nanolize.h"
// first case
NANOLIZE_TEST(basic) {
  expect(1);
}
NANOLIZE_SETUP(basic) { }
void unrelated() {}
#if 0
NANOLIZE_TEST(dead) {}
#endif
"#,
        );
        project.write(
            "tests/foo_test.go",
            r#"package tests
import "testing"
func TestAlpha(t *testing.T) {}
func Testbeta(t *testing.T) {}
func TestGamma(t *testing.T) {}
"#,
        );
        project.write(
            "tests/test_unit.rs",
            r#"pub fn tests() -> Vec<(&'static str, fn())> {
    vec![
        // one case
        ("one", one),
        ("two", two),
    ]
}
fn one() {}
fn two() {}
"#,
        );
        let plan = json!({
            "inventory": [
                "tests/test_old.cpp", "tests/foo_test.go", "tests/test_unit.rs"
            ],
            "selection": {"kept": []},
            "capabilities": [],
            "manifest": {"checks": [
                {"name": "cpp-old", "test_nodes": ["tests/test_old.cpp::test_basic"], "capabilities": []},
                {"name": "cpp-bad", "test_nodes": ["tests/test_old.cpp::test_dead"], "capabilities": []},
                {"name": "go-old", "test_nodes": ["tests/foo_test.go::TestAlpha", "tests/foo_test.go::TestGamma"], "capabilities": []},
                {"name": "go-bad", "test_nodes": ["tests/foo_test.go::Testbeta"], "capabilities": []},
                {"name": "rust-old", "test_nodes": ["tests/test_unit.rs::test_one", "tests/test_unit.rs::test_two"], "capabilities": []},
                {"name": "rust-bad", "test_nodes": ["tests/test_unit.rs::test_three"], "capabilities": []},
                {"name": "compiled-argv", "argv": [
                    "nanolize-compiled", "run", "--language", "cpp", "--kind", "test",
                    "--shell", "{\"kind\":\"sources\",\"sources\":[\"src/*.cpp\"]}",
                    "--report", "{junit_path}", "--", "tests/test_old.cpp", "tests/foo_test.go"
                ], "capabilities": []}
            ]}
        });
        let result = inspect_check_scope(project.path.to_str().expect("root"), &plan)
            .expect("inspect compiled scope");
        for name in ["cpp-old", "go-old", "rust-old", "compiled-argv"] {
            let check = check_named(&result, name);
            assert_eq!(check["status"], "inspected", "{name}");
        }
        let cpp_imports = check_named(&result, "cpp-old")["imports"]
            .as_array()
            .expect("cpp imports");
        assert_eq!(cpp_imports.len(), 1);
        assert_eq!(cpp_imports[0]["module"], "nanolize.h");
        assert_eq!(cpp_imports[0]["lineno"], 1);
        let go_imports = check_named(&result, "go-old")["imports"]
            .as_array()
            .expect("go imports");
        assert_eq!(go_imports.len(), 2);
        assert_eq!(go_imports[0]["module"], "testing");
        assert_eq!(go_imports[0]["lineno"], 2);
        assert_eq!(check_named(&result, "rust-old")["imports"], json!([]));
        let argv_imports: Vec<&str> = check_named(&result, "compiled-argv")["imports"]
            .as_array()
            .expect("compiled argv imports")
            .iter()
            .filter_map(|v| v["module"].as_str())
            .collect();
        assert_eq!(argv_imports, vec!["testing", "nanolize.h"]);
        assert_eq!(
            check_named(&result, "compiled-argv")["test_nodes"],
            json!(["tests/foo_test.go", "tests/test_old.cpp"])
        );
        for name in ["cpp-bad", "go-bad", "rust-bad"] {
            assert_eq!(check_named(&result, name)["status"], "invalid", "{name}");
            assert!(
                issue_for(&result, name)["detail"]
                    .as_str()
                    .unwrap()
                    .starts_with("Declared test node is not statically defined in its source:")
            );
        }
        assert_eq!(
            check_named(&result, "cpp-bad")["test_nodes"],
            json!(["tests/test_old.cpp::test_dead"])
        );

        let files = compiled_command_files(&[
            "nanolize-compiled".into(),
            "run".into(),
            "--language=cpp".into(),
            "--kind".into(),
            "test".into(),
            "--shell".into(),
            "{}".into(),
            "--report".into(),
            "{junit_path}".into(),
            "--".into(),
            "./tests/test_old.cpp".into(),
        ])
        .expect("parsed compiled command");
        assert_eq!(files, vec!["tests/test_old.cpp"]);
        assert!(compiled_command_files(&[
            "nanolize-compiled".into(),
            "build".into(),
            "--language".into(),
            "cpp".into(),
        ])
        .is_none());
        assert!(compiled_command_files(&[
            "nanolize-compiled".into(),
            "run".into(),
            "--unknown".into(),
            "x".into(),
        ])
        .is_none());
        assert!(compiled_command_files(&[
            "nanolize-compiled".into(),
            "run".into(),
            "--language".into(),
            "cpp".into(),
            "--kind".into(),
            "test".into(),
            "--shell".into(),
            "{}".into(),
            "--report".into(),
            "{junit_path}".into(),
            "--".into(),
            "../outside.cpp".into(),
        ])
        .is_none());
    }

    #[test]
    fn compiled_imports_extract_rust_cpp_go_and_ignore_comments() {
        let rust_src = r##"// use fake::line_comment;
/* nested /* block */ use fake::block_comment; */
#![allow(unused)]
use std::collections::{HashMap, BTreeSet as Set, self, *};
pub(crate) use crate::engine::Runner;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
pub mod helper;
mod inline_mod {
    use super::inner;
}
extern crate alloc;
extern crate serde as sd;
extern "C" fn c_abi() {}
fn sample() {
    let _s = "use fake::in_string; mod fake; extern crate fake;";
    let _r = r#"use fake::in_raw;"#;
}
"##;
        let rust_imports: Vec<(String, u64, bool)> = extract_compiled_imports("rust", rust_src)
            .into_iter()
            .map(|r| (r.module, r.lineno, r.conditional))
            .collect();
        assert_eq!(
            rust_imports,
            vec![
                ("std::collections::HashMap".to_owned(), 4, false),
                ("std::collections::BTreeSet".to_owned(), 4, false),
                ("std::collections".to_owned(), 4, false),
                ("crate::engine::Runner".to_owned(), 5, false),
                ("std::os::unix::fs::MetadataExt".to_owned(), 7, true),
                ("helper".to_owned(), 8, false),
                ("super::inner".to_owned(), 10, false),
                ("alloc".to_owned(), 12, false),
                ("serde".to_owned(), 13, false),
            ]
        );

        let cpp_src = r#"// #include "ignored_line.h"
/* #include "ignored_block.h" */
#include "local/header.hpp"
#include <vector>
#  include   "spaced.h" // trailing comment
/* lead */ #include "after_comment.h"
#if 0
#include "dead_branch.h"
#endif
const char* raw = R"(
#include "inside_raw_string.h"
)";
"#;
        let cpp_imports: Vec<(String, u64)> = extract_compiled_imports("cpp", cpp_src)
            .into_iter()
            .map(|r| (r.module, r.lineno))
            .collect();
        assert_eq!(
            cpp_imports,
            vec![
                ("local/header.hpp".to_owned(), 3),
                ("vector".to_owned(), 4),
                ("spaced.h".to_owned(), 5),
                ("after_comment.h".to_owned(), 6),
            ]
        );
        assert_eq!(
            extract_compiled_imports("c", "#include \"c_mod.h\"\n")
                .into_iter()
                .map(|r| r.module)
                .collect::<Vec<_>>(),
            vec!["c_mod.h"]
        );
        assert_eq!(
            extract_compiled_imports("hpp", "#include <memory>\n")
                .into_iter()
                .map(|r| r.module)
                .collect::<Vec<_>>(),
            vec!["memory"]
        );

        let go_src = r#"package example
// import "ignored/line"
/* import "ignored/block" */
import "fmt"
import alias "example.com/single"
import (
    "os"
    // "ignored/grouped"
    /* "ignored/grouped_block" */
    _ "net/http/pprof"
    . "math"
    raw `example.com/raw`
)
const text = "import \"ignored/string\""
var imported = 1
"#;
        let go_imports: Vec<(String, u64)> = extract_compiled_imports("go", go_src)
            .into_iter()
            .map(|r| (r.module, r.lineno))
            .collect();
        assert_eq!(
            go_imports,
            vec![
                ("fmt".to_owned(), 4),
                ("example.com/single".to_owned(), 5),
                ("os".to_owned(), 7),
                ("net/http/pprof".to_owned(), 10),
                ("math".to_owned(), 11),
                ("example.com/raw".to_owned(), 12),
            ]
        );
    }
}
