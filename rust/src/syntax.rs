// RustPython supplies syntax only. No interpreter, imports or project execution.
use rustpython_ast::{self as ast, Constant, Expr, Fold, Ranged, Stmt, fold, text_size::TextRange};
use rustpython_parser::Parse;
use serde_json::{Value, json};
use std::convert::Infallible;

#[derive(Default)]
struct Complexity {
    branches: usize,
    depth: usize,
    max: usize,
    skip: usize,
    nodes: usize,
}
impl Fold<TextRange> for Complexity {
    type TargetU = ();
    type Error = Infallible;
    type UserContext = ();
    fn will_map_user(&mut self, _: &TextRange) {
        self.nodes += 1;
    }
    fn map_user(&mut self, _: TextRange, _: ()) -> Result<(), Infallible> {
        Ok(())
    }
    fn fold_stmt(&mut self, node: Stmt) -> Result<Stmt<()>, Infallible> {
        let hidden = matches!(
            node,
            Stmt::FunctionDef(_) | Stmt::AsyncFunctionDef(_) | Stmt::ClassDef(_)
        );
        let nested = matches!(
            node,
            Stmt::If(_)
                | Stmt::For(_)
                | Stmt::AsyncFor(_)
                | Stmt::While(_)
                | Stmt::Try(_)
                | Stmt::With(_)
                | Stmt::AsyncWith(_)
                | Stmt::Match(_)
        );
        if self.skip == 0 {
            self.branches += match &node {
                Stmt::If(_) | Stmt::For(_) | Stmt::AsyncFor(_) | Stmt::While(_) => 1,
                Stmt::Match(m) => m.cases.len(),
                _ => 0,
            };
            self.max = self.max.max(self.depth + usize::from(nested));
        }
        self.depth += usize::from(nested);
        self.skip += usize::from(hidden);
        let result = fold::fold_stmt(self, node);
        self.depth -= usize::from(nested);
        self.skip -= usize::from(hidden);
        result
    }
    fn fold_expr(&mut self, node: Expr) -> Result<Expr<()>, Infallible> {
        if self.skip == 0 {
            self.branches += match &node {
                Expr::BoolOp(b) => b.values.len() - 1,
                Expr::IfExp(_) => 1,
                _ => 0,
            };
        }
        self.nodes += match &node {
            Expr::Compare(c) => c.ops.len(),
            Expr::Name(_)
            | Expr::Attribute(_)
            | Expr::Subscript(_)
            | Expr::List(_)
            | Expr::Tuple(_)
            | Expr::Starred(_)
            | Expr::BinOp(_)
            | Expr::UnaryOp(_)
            | Expr::BoolOp(_) => 1,
            _ => 0,
        };
        let hidden = usize::from(matches!(node, Expr::Lambda(_)));
        self.skip += hidden;
        let result = fold::fold_expr(self, node);
        self.skip -= hidden;
        result
    }
    fn fold_comprehension(
        &mut self,
        n: ast::Comprehension,
    ) -> Result<ast::Comprehension<()>, Infallible> {
        if self.skip == 0 {
            self.branches += 1 + n.ifs.len()
        }
        self.nodes += 1;
        fold::fold_comprehension(self, n)
    }
    fn fold_excepthandler(
        &mut self,
        n: ast::ExceptHandler,
    ) -> Result<ast::ExceptHandler<()>, Infallible> {
        if self.skip == 0 {
            self.branches += 1
        }
        fold::fold_excepthandler(self, n)
    }
}
#[derive(Default)]
pub struct Facts {
    pub functions: Vec<Value>,
    pub symbols: Vec<Value>,
    pub imports: Vec<Value>,
    pub registrations: Vec<Value>,
    pub main: bool,
}
struct Parser {
    offsets: Vec<usize>,
    prefix: String,
    depth: usize,
    imports: Vec<(usize, Value)>,
    facts: Facts,
}
fn doc(body: &[Stmt]) -> Option<&str> {
    if let Some(Stmt::Expr(e)) = body.first()
        && let Expr::Constant(c) = &*e.value
        && let Constant::Str(s) = &c.value
    {
        return Some(s);
    }
    None
}
fn clean(s: &str) -> String {
    let text = s.replace('\t', "        ");
    let mut lines: Vec<_> = text.split('\n').collect();
    let n = lines
        .iter()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0);
    lines[0] = lines[0].trim_start();
    for l in &mut lines[1..] {
        *l = l.get(n..).unwrap_or("")
    }
    let start = lines.iter().position(|l| !l.is_empty()).unwrap_or(0);
    lines[start..]
        .join("\n")
        .trim_end_matches('\n')
        .chars()
        .take(2000)
        .collect()
}
impl Parser {
    fn line(&self, offset: usize) -> usize {
        self.offsets.partition_point(|&start| start <= offset)
    }
    fn definition(&mut self, name: &str, body: &[Stmt], range: TextRange, is_class: bool) {
        let full = format!("{}{name}", self.prefix);
        let line = self.line(range.start().into());
        let end = self.line(usize::from(range.end()).saturating_sub(1));
        let text = doc(body);
        self.facts.symbols.push(json!({"name":full,"line":line,"end_line":end,"kind":if is_class{"class"}else{"function"},"description":clean(text.unwrap_or(""))}));
        if !is_class {
            let mut counts = Complexity::default();
            let normalized = counts
                .fold(body[usize::from(text.is_some())..].to_vec())
                .unwrap();
            let hash = if counts.nodes >= 12 {
                crate::snapshot::sha(format!("{normalized:?}").as_bytes())
            } else {
                String::new()
            };
            self.facts.functions.push(json!({"name":full,"line":line,"end_line":end,"lines":end-line+1,"branches":counts.branches,"nesting":counts.max,"body_nodes":counts.nodes,"body_hash":hash}));
        }
        self.prefix = full + if is_class { "." } else { ".<locals>." };
    }
}
impl Fold<TextRange> for Parser {
    type TargetU = ();
    type Error = Infallible;
    type UserContext = ();
    fn will_map_user(&mut self, _: &TextRange) {}
    fn map_user(&mut self, _: TextRange, _: ()) -> Result<(), Infallible> {
        Ok(())
    }
    fn fold_stmt(&mut self, node: Stmt) -> Result<Stmt<()>, Infallible> {
        let plen = self.prefix.len();
        let line = self.line(node.start().into());
        match &node {
            Stmt::FunctionDef(f)=>self.definition(&f.name,&f.body,f.range,false),
            Stmt::AsyncFunctionDef(f)=>self.definition(&f.name,&f.body,f.range,false),
            Stmt::ClassDef(f)=>self.definition(&f.name,&f.body,f.range,true),
            Stmt::Import(n)=>for a in &n.names{self.imports.push((self.depth,json!({"module":a.name.as_str(),"level":0,"line":line})))},
            Stmt::ImportFrom(n)=>self.imports.push((self.depth,json!({"module":n.module.as_ref().map_or("",|v|v.as_str()),"level":n.level.map_or(0,|v|v.to_usize()),"line":line,"names":n.names.iter().map(|a|a.name.as_str()).collect::<Vec<_>>()}))),
            Stmt::If(n) if self.depth==0=>{
                if let Expr::Compare(c)=&*n.test && matches!(&*c.left,Expr::Name(x) if x.id.as_str()=="__name__") && c.ops.contains(&ast::CmpOp::Eq) && c.comparators.iter().any(|v|matches!(v,Expr::Constant(x) if matches!(&x.value,Constant::Str(s) if s=="__main__"))){self.facts.main=true}
            }
            _=>{}
        }
        self.depth += 1;
        let result = fold::fold_stmt(self, node);
        self.depth -= 1;
        self.prefix.truncate(plen);
        result
    }
    fn fold_excepthandler(
        &mut self,
        n: ast::ExceptHandler,
    ) -> Result<ast::ExceptHandler<()>, Infallible> {
        self.depth += 1;
        let r = fold::fold_excepthandler(self, n);
        self.depth -= 1;
        r
    }
    fn fold_expr(&mut self, node: Expr) -> Result<Expr<()>, Infallible> {
        if let Expr::Call(c) = &node
            && let Expr::Attribute(a) = &*c.func
            && matches!(a.attr.as_str(), "register" | "register_module")
        {
            self.facts.registrations.push(json!({
                "line": self.line(c.range.start().into()),
                "registry": unparse_expr(&a.value),
                "expression": unparse_expr(&node).chars().take(1000).collect::<String>(),
            }));
        }
        fold::fold_expr(self, node)
    }
}

// Port of the expression part of CPython 3.11 ast._Unparser (ast.unparse),
// which python_analysis uses for registration evidence.
const P_TUPLE: u8 = 2;
const P_YIELD: u8 = 3;
const P_TEST: u8 = 4;
const P_OR: u8 = 5;
const P_AND: u8 = 6;
const P_NOT: u8 = 7;
const P_CMP: u8 = 8;
const P_EXPR: u8 = 9;
const P_BXOR: u8 = 10;
const P_BAND: u8 = 11;
const P_SHIFT: u8 = 12;
const P_ARITH: u8 = 13;
const P_TERM: u8 = 14;
const P_FACTOR: u8 = 15;
const P_POWER: u8 = 16;
const P_AWAIT: u8 = 17;
const P_ATOM: u8 = 18;

fn py_printable(c: char) -> bool {
    !c.is_control()
}

fn py_repr_str(s: &str) -> String {
    let singles = s.contains('\'');
    let doubles = s.contains('"');
    let quote = if singles && !doubles { '"' } else { '\'' };
    let mut out = String::new();
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || (c as u32) == 0x7f => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c if c.is_ascii() => out.push(c),
            c if py_printable(c) => out.push(c),
            c if (c as u32) <= 0xff => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c if (c as u32) <= 0xffff => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\U{:08x}", c as u32);
            }
        }
    }
    out.push(quote);
    out
}

fn py_repr_bytes(b: &[u8]) -> String {
    let singles = b.contains(&b'\'');
    let doubles = b.contains(&b'"');
    let quote = if singles && !doubles { '"' } else { '\'' };
    let mut out = String::from("b");
    out.push(quote);
    for &v in b {
        match v {
            b'\\' => out.push_str("\\\\"),
            b'\t' => out.push_str("\\t"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            v if v == quote as u8 => {
                out.push('\\');
                out.push(v as char);
            }
            0x20..=0x7e => out.push(v as char),
            v => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\x{v:02x}");
            }
        }
    }
    out.push(quote);
    out
}

fn py_repr_float(v: f64) -> String {
    let text = if v.is_nan() {
        "nan".to_owned()
    } else if v.is_infinite() {
        if v.is_sign_negative() {
            "-inf".to_owned()
        } else {
            "inf".to_owned()
        }
    } else {
        let mut s = format!("{v:?}");
        if !s.contains(['.', 'e', 'E']) {
            s.push_str(".0");
        }
        s
    };
    text.replace("inf", "1e309")
        .replace("nan", "(1e309-1e309)")
}

pub fn unparse_expr(expr: &Expr) -> String {
    let mut out = String::new();
    emit_expr(&mut out, expr, P_TEST);
    out
}

fn emit_comma_list(out: &mut String, items: &[Expr], prec: u8) {
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        emit_expr(out, item, prec);
    }
}

fn emit_items_view(out: &mut String, items: &[Expr], prec: u8) {
    if items.len() == 1 {
        emit_expr(out, &items[0], prec);
        out.push(',');
    } else {
        emit_comma_list(out, items, prec);
    }
}

fn emit_arguments(out: &mut String, args: &ast::Arguments) {
    let mut first = true;
    let all: Vec<&ast::ArgWithDefault> = args.posonlyargs.iter().chain(&args.args).collect();
    for (i, item) in all.iter().enumerate() {
        if first {
            first = false;
        } else {
            out.push_str(", ");
        }
        out.push_str(item.def.arg.as_str());
        if let Some(annotation) = &item.def.annotation {
            out.push_str(": ");
            emit_expr(out, annotation, P_TEST);
        }
        if let Some(default) = &item.default {
            out.push('=');
            emit_expr(out, default, P_TEST);
        }
        if i + 1 == args.posonlyargs.len() {
            out.push_str(", /");
        }
    }
    if args.vararg.is_some() || !args.kwonlyargs.is_empty() {
        if first {
            first = false;
        } else {
            out.push_str(", ");
        }
        out.push('*');
        if let Some(vararg) = &args.vararg {
            out.push_str(vararg.arg.as_str());
            if let Some(annotation) = &vararg.annotation {
                out.push_str(": ");
                emit_expr(out, annotation, P_TEST);
            }
        }
    }
    for item in &args.kwonlyargs {
        out.push_str(", ");
        out.push_str(item.def.arg.as_str());
        if let Some(annotation) = &item.def.annotation {
            out.push_str(": ");
            emit_expr(out, annotation, P_TEST);
        }
        if let Some(default) = &item.default {
            out.push('=');
            emit_expr(out, default, P_TEST);
        }
    }
    if let Some(kwarg) = &args.kwarg {
        if first {
            first = false;
        } else {
            out.push_str(", ");
        }
        out.push_str("**");
        out.push_str(kwarg.arg.as_str());
        if let Some(annotation) = &kwarg.annotation {
            out.push_str(": ");
            emit_expr(out, annotation, P_TEST);
        }
    }
    let _ = first;
}

fn emit_comp(out: &mut String, generators: &[ast::Comprehension]) {
    for comp in generators {
        if comp.is_async {
            out.push_str(" async for ");
        } else {
            out.push_str(" for ");
        }
        emit_expr(out, &comp.target, P_TUPLE);
        out.push_str(" in ");
        emit_expr(out, &comp.iter, P_OR);
        for cond in &comp.ifs {
            out.push_str(" if ");
            emit_expr(out, cond, P_OR);
        }
    }
}

fn emit_constant(out: &mut String, value: &Constant, kind: &Option<String>) {
    if let Some(k) = kind && k == "u" {
        out.push('u');
    }
    match value {
        Constant::Tuple(items) => {
            out.push('(');
            if items.len() == 1 {
                emit_constant_value(out, &items[0]);
                out.push(',');
            } else {
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    emit_constant_value(out, item);
                }
            }
            out.push(')');
        }
        Constant::Ellipsis => out.push_str("..."),
        _ => emit_constant_value(out, value),
    }
}

fn emit_constant_value(out: &mut String, value: &Constant) {
    match value {
        Constant::None => out.push_str("None"),
        Constant::Bool(true) => out.push_str("True"),
        Constant::Bool(false) => out.push_str("False"),
        Constant::Str(s) => out.push_str(&py_repr_str(s)),
        Constant::Bytes(b) => out.push_str(&py_repr_bytes(b)),
        Constant::Int(i) => out.push_str(&i.to_string()),
        Constant::Float(f) => out.push_str(&py_repr_float(*f)),
        Constant::Complex { real, imag } => {
            let r = py_repr_float(*real);
            let i = py_repr_float(*imag);
            if *real == 0.0 && !real.is_sign_negative() {
                out.push_str(&i);
                out.push('j');
            } else {
                out.push('(');
                out.push_str(&r);
                if !i.starts_with('-') && !i.starts_with('+') {
                    out.push('+');
                }
                out.push_str(&i);
                out.push_str("j)");
            }
        }
        Constant::Tuple(items) => {
            out.push('(');
            if items.len() == 1 {
                emit_constant_value(out, &items[0]);
                out.push(',');
            } else {
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    emit_constant_value(out, item);
                }
            }
            out.push(')');
        }
        Constant::Ellipsis => out.push_str("..."),
    }
}

fn emit_fstring_inner(out: &mut String, values: &[Expr], is_spec: bool) {
    for value in values {
        match value {
            Expr::Constant(c) => {
                if let Constant::Str(s) = &c.value {
                    if is_spec {
                        out.push_str(s);
                    } else {
                        out.push_str(&s.replace('{', "{{").replace('}', "}}"));
                    }
                }
            }
            Expr::JoinedStr(j) => emit_fstring_inner(out, &j.values, is_spec),
            Expr::FormattedValue(f) => {
                out.push('{');
                let mut inner = String::new();
                emit_expr(&mut inner, &f.value, P_OR);
                if inner.starts_with('{') {
                    out.push(' ');
                }
                out.push_str(&inner);
                match f.conversion {
                    rustpython_ast::ConversionFlag::Str => out.push_str("!s"),
                    rustpython_ast::ConversionFlag::Ascii => out.push_str("!a"),
                    rustpython_ast::ConversionFlag::Repr => out.push_str("!r"),
                    rustpython_ast::ConversionFlag::None => {}
                }
                if let Some(spec) = &f.format_spec {
                    out.push(':');
                    match &**spec {
                        Expr::JoinedStr(j) => emit_fstring_inner(out, &j.values, true),
                        other => {
                            let mut s = String::new();
                            emit_fstring_inner(&mut s, &[other.clone()], true);
                            out.push_str(&s);
                        }
                    }
                }
                out.push('}');
            }
            _ => {}
        }
    }
}

fn emit_expr(out: &mut String, expr: &Expr, prec: u8) {
    match expr {
        Expr::BoolOp(node) => {
            let (op, op_prec) = match node.op {
                ast::BoolOp::And => (" and ", P_AND),
                ast::BoolOp::Or => (" or ", P_OR),
            };
            let wrap = prec > op_prec;
            if wrap {
                out.push('(');
            }
            for (i, value) in node.values.iter().enumerate() {
                if i > 0 {
                    out.push_str(op);
                }
                let child_prec = (op_prec + 1 + i as u8).min(P_ATOM);
                emit_expr(out, value, child_prec);
            }
            if wrap {
                out.push(')');
            }
        }
        Expr::NamedExpr(node) => {
            let wrap = prec > 1;
            if wrap {
                out.push('(');
            }
            emit_expr(out, &node.target, P_ATOM);
            out.push_str(" := ");
            emit_expr(out, &node.value, P_ATOM);
            if wrap {
                out.push(')');
            }
        }
        Expr::BinOp(node) => {
            let (op, op_prec) = match node.op {
                ast::Operator::Add => ("+", P_ARITH),
                ast::Operator::Sub => ("-", P_ARITH),
                ast::Operator::Mult => ("*", P_TERM),
                ast::Operator::MatMult => ("@", P_TERM),
                ast::Operator::Div => ("/", P_TERM),
                ast::Operator::Mod => ("%", P_TERM),
                ast::Operator::Pow => ("**", P_POWER),
                ast::Operator::LShift => ("<<", P_SHIFT),
                ast::Operator::RShift => (">>", P_SHIFT),
                ast::Operator::BitOr => ("|", P_EXPR),
                ast::Operator::BitXor => ("^", P_BXOR),
                ast::Operator::BitAnd => ("&", P_BAND),
                ast::Operator::FloorDiv => ("//", P_TERM),
            };
            let wrap = prec > op_prec;
            if wrap {
                out.push('(');
            }
            let right_assoc = op == "**";
            let left_prec = if right_assoc { (op_prec + 1).min(P_ATOM) } else { op_prec };
            let right_prec = if right_assoc { op_prec } else { (op_prec + 1).min(P_ATOM) };
            emit_expr(out, &node.left, left_prec);
            out.push(' ');
            out.push_str(op);
            out.push(' ');
            emit_expr(out, &node.right, right_prec);
            if wrap {
                out.push(')');
            }
        }
        Expr::UnaryOp(node) => {
            let (op, op_prec, space) = match node.op {
                ast::UnaryOp::Invert => ("~", P_FACTOR, false),
                ast::UnaryOp::Not => ("not", P_NOT, true),
                ast::UnaryOp::UAdd => ("+", P_FACTOR, false),
                ast::UnaryOp::USub => ("-", P_FACTOR, false),
            };
            let wrap = prec > op_prec;
            if wrap {
                out.push('(');
            }
            out.push_str(op);
            if space {
                out.push(' ');
            }
            emit_expr(out, &node.operand, op_prec);
            if wrap {
                out.push(')');
            }
        }
        Expr::Lambda(node) => {
            let wrap = prec > P_TEST;
            if wrap {
                out.push('(');
            }
            out.push_str("lambda");
            let mut args = String::new();
            emit_arguments(&mut args, &node.args);
            if !args.is_empty() {
                out.push(' ');
                out.push_str(&args);
            }
            out.push_str(": ");
            emit_expr(out, &node.body, P_TEST);
            if wrap {
                out.push(')');
            }
        }
        Expr::IfExp(node) => {
            let wrap = prec > P_TEST;
            if wrap {
                out.push('(');
            }
            emit_expr(out, &node.body, P_OR);
            out.push_str(" if ");
            emit_expr(out, &node.test, P_OR);
            out.push_str(" else ");
            emit_expr(out, &node.orelse, P_TEST);
            if wrap {
                out.push(')');
            }
        }
        Expr::Dict(node) => {
            out.push('{');
            let mut first = true;
            for (i, value) in node.values.iter().enumerate() {
                if !first {
                    out.push_str(", ");
                }
                first = false;
                if let Some(Some(key)) = node.keys.get(i) {
                    emit_expr(out, key, P_TEST);
                    out.push_str(": ");
                    emit_expr(out, value, P_TEST);
                } else {
                    out.push_str("**");
                    emit_expr(out, value, P_EXPR);
                }
            }
            out.push('}');
        }
        Expr::Set(node) => {
            if node.elts.is_empty() {
                out.push_str("{*()}");
            } else {
                out.push('{');
                emit_comma_list(out, &node.elts, P_TEST);
                out.push('}');
            }
        }
        Expr::ListComp(node) => {
            out.push('[');
            emit_expr(out, &node.elt, P_TEST);
            emit_comp(out, &node.generators);
            out.push(']');
        }
        Expr::SetComp(node) => {
            out.push('{');
            emit_expr(out, &node.elt, P_TEST);
            emit_comp(out, &node.generators);
            out.push('}');
        }
        Expr::DictComp(node) => {
            out.push('{');
            emit_expr(out, &node.key, P_TEST);
            out.push_str(": ");
            emit_expr(out, &node.value, P_TEST);
            emit_comp(out, &node.generators);
            out.push('}');
        }
        Expr::GeneratorExp(node) => {
            out.push('(');
            emit_expr(out, &node.elt, P_TEST);
            emit_comp(out, &node.generators);
            out.push(')');
        }
        Expr::Await(node) => {
            let wrap = prec > P_AWAIT;
            if wrap {
                out.push('(');
            }
            out.push_str("await ");
            emit_expr(out, &node.value, P_ATOM);
            if wrap {
                out.push(')');
            }
        }
        Expr::Yield(node) => {
            let wrap = prec > P_YIELD;
            if wrap {
                out.push('(');
            }
            out.push_str("yield");
            if let Some(value) = &node.value {
                out.push(' ');
                emit_expr(out, value, P_ATOM);
            }
            if wrap {
                out.push(')');
            }
        }
        Expr::YieldFrom(node) => {
            let wrap = prec > P_YIELD;
            if wrap {
                out.push('(');
            }
            out.push_str("yield from ");
            emit_expr(out, &node.value, P_ATOM);
            if wrap {
                out.push(')');
            }
        }
        Expr::Compare(node) => {
            let wrap = prec > P_CMP;
            if wrap {
                out.push('(');
            }
            let child = (P_CMP + 1).min(P_ATOM);
            emit_expr(out, &node.left, child);
            for (op, comparator) in node.ops.iter().zip(&node.comparators) {
                out.push(' ');
                out.push_str(match op {
                    ast::CmpOp::Eq => "==",
                    ast::CmpOp::NotEq => "!=",
                    ast::CmpOp::Lt => "<",
                    ast::CmpOp::LtE => "<=",
                    ast::CmpOp::Gt => ">",
                    ast::CmpOp::GtE => ">=",
                    ast::CmpOp::Is => "is",
                    ast::CmpOp::IsNot => "is not",
                    ast::CmpOp::In => "in",
                    ast::CmpOp::NotIn => "not in",
                });
                out.push(' ');
                emit_expr(out, comparator, child);
            }
            if wrap {
                out.push(')');
            }
        }
        Expr::Call(node) => {
            emit_expr(out, &node.func, P_ATOM);
            out.push('(');
            let mut first = true;
            for arg in &node.args {
                if first {
                    first = false;
                } else {
                    out.push_str(", ");
                }
                emit_expr(out, arg, P_TEST);
            }
            for kw in &node.keywords {
                if first {
                    first = false;
                } else {
                    out.push_str(", ");
                }
                if let Some(name) = &kw.arg {
                    out.push_str(name.as_str());
                    out.push('=');
                } else {
                    out.push_str("**");
                }
                emit_expr(out, &kw.value, P_TEST);
            }
            out.push(')');
        }
        Expr::FormattedValue(_) | Expr::JoinedStr(_) => {
            out.push('f');
            if let Expr::JoinedStr(node) = expr {
                let mut body = String::new();
                emit_fstring_inner(&mut body, &node.values, false);
                out.push_str(&py_repr_str(&body));
            } else if let Expr::FormattedValue(_) = expr {
                let mut body = String::new();
                emit_fstring_inner(&mut body, std::slice::from_ref(expr), false);
                out.push_str(&py_repr_str(&body));
            }
        }
        Expr::Constant(node) => emit_constant(out, &node.value, &node.kind),
        Expr::Attribute(node) => {
            emit_expr(out, &node.value, P_ATOM);
            if matches!(&*node.value, Expr::Constant(c) if matches!(c.value, Constant::Int(_))) {
                out.push(' ');
            }
            out.push('.');
            out.push_str(node.attr.as_str());
        }
        Expr::Subscript(node) => {
            emit_expr(out, &node.value, P_ATOM);
            out.push('[');
            if let Expr::Tuple(tuple) = &*node.slice && !tuple.elts.is_empty() {
                emit_items_view(out, &tuple.elts, P_TEST);
            } else {
                emit_expr(out, &node.slice, P_TEST);
            }
            out.push(']');
        }
        Expr::Starred(node) => {
            out.push('*');
            emit_expr(out, &node.value, P_EXPR);
        }
        Expr::Name(node) => out.push_str(node.id.as_str()),
        Expr::List(node) => {
            out.push('[');
            emit_comma_list(out, &node.elts, P_TEST);
            out.push(']');
        }
        Expr::Tuple(node) => {
            let wrap = node.elts.is_empty() || prec > P_TUPLE;
            if wrap {
                out.push('(');
            }
            emit_items_view(out, &node.elts, P_TEST);
            if wrap {
                out.push(')');
            }
        }
        Expr::Slice(node) => {
            if let Some(lower) = &node.lower {
                emit_expr(out, lower, P_TEST);
            }
            out.push(':');
            if let Some(upper) = &node.upper {
                emit_expr(out, upper, P_TEST);
            }
            if let Some(step) = &node.step {
                out.push(':');
                emit_expr(out, step, P_TEST);
            }
        }
    }
}
pub fn parse(text: &str, path: &str) -> Result<Facts, String> {
    let tree = ast::Suite::parse(text, path).map_err(|_| "SyntaxError".to_owned())?;
    let offsets = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(pos, _)| pos + 1))
        .collect();
    let mut parser = Parser {
        offsets,
        prefix: String::new(),
        depth: 0,
        imports: vec![],
        facts: Facts::default(),
    };
    for stmt in tree {
        parser.fold_stmt(stmt).unwrap();
    }
    parser.imports.sort_by_key(|r| r.0);
    parser.facts.imports = parser.imports.into_iter().map(|r| r.1).collect();
    Ok(parser.facts)
}
