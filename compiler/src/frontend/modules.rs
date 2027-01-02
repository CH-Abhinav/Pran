use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use crate::ast::*;
use crate::parser::Parser;

/// All embedded Pran v0.2 standard library modules (`stdlib/core/` + `stdlib/std/`).
/// Bundled inside the compiler binary via `include_str!` so `use core.*` and `use std.*`
/// work anywhere with zero external files or environment setup.
pub const EMBEDDED_STDLIB: &[(&str, &str)] = &[
    // core.* — 100% pure zero-GC `pfun` modules (11 modules)
    ("core.math", include_str!("../../../stdlib/core/math.pran")),
    ("core.hash", include_str!("../../../stdlib/core/hash.pran")),
    ("core.rand", include_str!("../../../stdlib/core/rand.pran")),
    ("core.bytes", include_str!("../../../stdlib/core/bytes.pran")),
    ("core.str", include_str!("../../../stdlib/core/str.pran")),
    ("core.vec", include_str!("../../../stdlib/core/vec.pran")),
    ("core.map", include_str!("../../../stdlib/core/map.pran")),
    ("core.ring", include_str!("../../../stdlib/core/ring.pran")),
    ("core.pool", include_str!("../../../stdlib/core/pool.pran")),
    ("core.sort", include_str!("../../../stdlib/core/sort.pran")),
    ("core.json", include_str!("../../../stdlib/core/json.pran")),
    // std.* — OS/runtime wrappers (`pfun(io)` / `pfun`) (11 modules)
    ("std.env", include_str!("../../../stdlib/std/env.pran")),
    ("std.time", include_str!("../../../stdlib/std/time.pran")),
    ("std.io", include_str!("../../../stdlib/std/io.pran")),
    ("std.fs", include_str!("../../../stdlib/std/fs.pran")),
    ("std.path", include_str!("../../../stdlib/std/path.pran")),
    ("std.net", include_str!("../../../stdlib/std/net.pran")),
    ("std.thread", include_str!("../../../stdlib/std/thread.pran")),
    ("std.sync", include_str!("../../../stdlib/std/sync.pran")),
    ("std.channel", include_str!("../../../stdlib/std/channel.pran")),
    ("std.process", include_str!("../../../stdlib/std/process.pran")),
    ("std.log", include_str!("../../../stdlib/std/log.pran")),
];

pub fn embedded_stdlib_source(mod_path: &str) -> Option<&'static str> {
    EMBEDDED_STDLIB
        .iter()
        .find(|&&(name, _)| name == mod_path)
        .map(|&(_, src)| src)
}

struct Loader {
    source_dir: String,
    visiting: Vec<String>,
    loaded: HashSet<String>,
    items: Vec<TopItem>,
    /// Map of module path -> set of top-level function names defined in that module.
    mod_fns: HashMap<String, HashSet<String>>,
    /// Map of `alias` (from `use a.b as alias`) -> full module path `a.b`.
    aliases: HashMap<String, String>,
    /// Map of explicit `use a.b.{x, y}` item names (currently informational/checked).
    imported_items: HashSet<String>,
}

impl Loader {
    fn new(source_dir: &str) -> Self {
        Self {
            source_dir: source_dir.to_string(),
            visiting: Vec::new(),
            loaded: HashSet::new(),
            items: Vec::new(),
            mod_fns: HashMap::new(),
            aliases: HashMap::new(),
            imported_items: HashSet::new(),
        }
    }

    fn load_source(&self, mod_path: &str) -> Result<(String, String), String> {
        if let Some(src) = embedded_stdlib_source(mod_path) {
            return Ok((src.to_string(), self.source_dir.clone()));
        }
        // Local multi-file resolution relative to source_dir
        let rel_parts: Vec<&str> = mod_path.split('.').collect();
        let base = Path::new(&self.source_dir);
        let mut p1 = base.to_path_buf();
        for seg in &rel_parts {
            p1.push(seg);
        }
        let candidate_file = p1.with_extension("pran");
        if candidate_file.is_file() {
            let src = fs::read_to_string(&candidate_file).map_err(|e| {
                format!(
                    "failed to read module '{}' ({}): {}",
                    mod_path,
                    candidate_file.display(),
                    e
                )
            })?;
            let dir = candidate_file
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| self.source_dir.clone());
            return Ok((src, dir));
        }
        let candidate_mod = p1.join("mod.pran");
        if candidate_mod.is_file() {
            let src = fs::read_to_string(&candidate_mod).map_err(|e| {
                format!(
                    "failed to read module '{}' ({}): {}",
                    mod_path,
                    candidate_mod.display(),
                    e
                )
            })?;
            let dir = candidate_mod
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| self.source_dir.clone());
            return Ok((src, dir));
        }
        Err(format!(
            "module '{}' not found in embedded stdlib or under '{}'",
            mod_path, self.source_dir
        ))
    }

    fn load_module(&mut self, mod_path: &str) -> Result<(), String> {
        if self.visiting.iter().any(|m| m == mod_path) {
            let mut chain = self.visiting.clone();
            chain.push(mod_path.to_string());
            return Err(format!("circular module import detected: {}", chain.join(" -> ")));
        }
        if self.loaded.contains(mod_path) {
            return Ok(());
        }

        let (src, _mod_dir) = self.load_source(mod_path)?;
        let prog = Parser::parse_str(&src)
            .map_err(|e| format!("parse error in module '{}': {}", mod_path, e))?;

        self.visiting.push(mod_path.to_string());

        let mut fn_names = HashSet::new();
        let mut local_aliases: HashMap<String, String> = HashMap::new();
        let mut own_items = Vec::new();

        for item in prog.items {
            match item {
                TopItem::Use(u) => match u.kind {
                    UseKind::C(_) | UseKind::Jar(_) => own_items.push(TopItem::Use(u)),
                    UseKind::Module => {
                        let sub = u.path.join(".");
                        self.load_module(&sub)?;
                    }
                    UseKind::Alias(ref alias) => {
                        let sub = u.path.join(".");
                        self.load_module(&sub)?;
                        local_aliases.insert(alias.clone(), sub);
                    }
                    UseKind::Items(ref its) => {
                        let sub = u.path.join(".");
                        self.load_module(&sub)?;
                        for it in its {
                            self.imported_items.insert(it.clone());
                        }
                    }
                },
                other => {
                    if let TopItem::Fn(ref f) = other {
                        fn_names.insert(f.name.clone());
                    }
                    own_items.push(other);
                }
            }
        }

        // Record exported functions & alias rewrites for this module's own body
        self.mod_fns.insert(mod_path.to_string(), fn_names);
        let mut merged_aliases = self.aliases.clone();
        merged_aliases.extend(local_aliases);
        for it in &mut own_items {
            match it {
                TopItem::Fn(f) => rewrite_block_calls(&mut f.body, &merged_aliases, &self.mod_fns),
                TopItem::Impl(imp) => {
                    for m in &mut imp.methods {
                        rewrite_block_calls(&mut m.body, &merged_aliases, &self.mod_fns);
                    }
                }
                _ => {}
            }
        }

        self.items.extend(own_items);
        self.visiting.pop();
        self.loaded.insert(mod_path.to_string());
        Ok(())
    }
}

/// Resolves all `use` imports (embedded `core.*` / `std.*` stdlib + local `.pran` files)
/// and auto-loads qualified `core.<mod>.<fn>` / `std.<mod>.<fn>` references.
pub fn resolve_program(prog: Program, source_dir: &str) -> Result<Program, String> {
    let mut loader = Loader::new(source_dir);
    let mut root_items = Vec::new();
    let mut retained_uses = Vec::new();

    for item in prog.items {
        match item {
            TopItem::Use(u) => match &u.kind {
                UseKind::C(_) | UseKind::Jar(_) => retained_uses.push(TopItem::Use(u)),
                UseKind::Module => {
                    let mod_path = u.path.join(".");
                    loader.load_module(&mod_path)?;
                }
                UseKind::Alias(alias) => {
                    let mod_path = u.path.join(".");
                    loader.load_module(&mod_path)?;
                    loader.aliases.insert(alias.clone(), mod_path);
                }
                UseKind::Items(its) => {
                    let mod_path = u.path.join(".");
                    loader.load_module(&mod_path)?;
                    for it in its {
                        loader.imported_items.insert(it.clone());
                    }
                }
            },
            other => root_items.push(other),
        }
    }

    // Auto-resolve qualified `core.<mod>.<fn>(...)` / `std.<mod>.<fn>(...)` calls
    // so zero-import stdlib usage works seamlessly alongside explicit `use`.
    let mut auto_mods = Vec::new();
    for item in &root_items {
        match item {
            TopItem::Fn(f) => collect_qualified_stdlib_mods(&f.body, &mut auto_mods),
            TopItem::Impl(imp) => {
                for m in &imp.methods {
                    collect_qualified_stdlib_mods(&m.body, &mut auto_mods);
                }
            }
            _ => {}
        }
    }
    for m in auto_mods {
        if !loader.loaded.contains(&m) {
            loader.load_module(&m)?;
        }
    }

    // Rewrite qualified calls (`core.math.clamp_i64(...)`, `net.tcp_listen(...)`, etc.)
    // in the root program whenever the target function exists in the resolved module.
    for item in &mut root_items {
        match item {
            TopItem::Fn(f) => rewrite_block_calls(&mut f.body, &loader.aliases, &loader.mod_fns),
            TopItem::Impl(imp) => {
                for m in &mut imp.methods {
                    rewrite_block_calls(&mut m.body, &loader.aliases, &loader.mod_fns);
                }
            }
            _ => {}
        }
    }

    let mut out = retained_uses;
    out.extend(loader.items);
    out.extend(root_items);
    Ok(Program { items: out })
}

fn callee_path(e: &Expr) -> Option<Vec<String>> {
    match e {
        Expr::Ident(s, _) => Some(vec![s.clone()]),
        Expr::Path(p, _) => Some(p.clone()),
        Expr::Field { target, field, .. } => {
            let mut v = callee_path(target)?;
            v.push(field.clone());
            Some(v)
        }
        _ => None,
    }
}

fn callee_span(e: &Expr) -> crate::lexer::Span {
    match e {
        Expr::Ident(_, s) | Expr::Path(_, s) | Expr::Field { span: s, .. } => *s,
        _ => crate::lexer::Span { line: 1, col: 1 },
    }
}

fn collect_qualified_stdlib_mods(blk: &Block, out: &mut Vec<String>) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { expr, .. }
            | Stmt::Var { expr, .. }
            | Stmt::Expr { expr, .. }
            | Stmt::Defer { expr, .. } => collect_mods_expr(expr, out),
            Stmt::Return { expr: Some(e), .. } | Stmt::Break { expr: Some(e), .. } => {
                collect_mods_expr(e, out)
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        collect_mods_expr(t, out);
    }
}

fn collect_mods_expr(expr: &Expr, out: &mut Vec<String>) {
    match expr {
        Expr::Call { callee, args, .. } => {
            if let Some(parts) = callee_path(callee) {
                if parts.len() == 3 && (parts[0] == "core" || parts[0] == "std") {
                    let mod_path = format!("{}.{}", parts[0], parts[1]);
                    if embedded_stdlib_source(&mod_path).is_some()
                        && !out.iter().any(|x| x == &mod_path)
                    {
                        out.push(mod_path);
                    }
                }
            }
            for a in args {
                collect_mods_expr(&a.expr, out);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_mods_expr(lhs, out);
            collect_mods_expr(rhs, out);
        }
        Expr::Unary { expr: e, .. } | Expr::Cast { expr: e, .. } => collect_mods_expr(e, out),
        Expr::Assign { target, value, .. } => {
            collect_mods_expr(target, out);
            collect_mods_expr(value, out);
        }
        Expr::Index { target, index, .. } => {
            collect_mods_expr(target, out);
            collect_mods_expr(index, out);
        }
        Expr::Field { target, .. } => collect_mods_expr(target, out),
        Expr::Block(b) => collect_qualified_stdlib_mods(b, out),
        Expr::If {
            cond,
            then_blk,
            else_expr,
            ..
        } => {
            collect_mods_expr(cond, out);
            collect_qualified_stdlib_mods(then_blk, out);
            if let Some(el) = else_expr {
                collect_mods_expr(el, out);
            }
        }
        Expr::While { cond, body, .. } => {
            collect_mods_expr(cond, out);
            collect_qualified_stdlib_mods(body, out);
        }
        Expr::For {
            start, end, body, ..
        } => {
            collect_mods_expr(start, out);
            collect_mods_expr(end, out);
            collect_qualified_stdlib_mods(body, out);
        }
        Expr::ArrayLit { elems, .. } => {
            for e in elems {
                collect_mods_expr(e, out);
            }
        }
        Expr::InterpStr(parts, _) => {
            for p in parts {
                if let InterpPart::Expr(e) = p {
                    collect_mods_expr(e, out);
                }
            }
        }
        _ => {}
    }
}

fn rewrite_block_calls(
    blk: &mut Block,
    aliases: &HashMap<String, String>,
    mod_fns: &HashMap<String, HashSet<String>>,
) {
    if aliases.is_empty() && mod_fns.is_empty() {
        return;
    }
    for s in &mut blk.stmts {
        match s {
            Stmt::Let { expr, .. }
            | Stmt::Var { expr, .. }
            | Stmt::Expr { expr, .. }
            | Stmt::Defer { expr, .. } => rewrite_expr_calls(expr, aliases, mod_fns),
            Stmt::Return { expr: Some(e), .. } | Stmt::Break { expr: Some(e), .. } => {
                rewrite_expr_calls(e, aliases, mod_fns)
            }
            _ => {}
        }
    }
    if let Some(t) = blk.tail.as_deref_mut() {
        rewrite_expr_calls(t, aliases, mod_fns);
    }
}

fn rewrite_expr_calls(
    expr: &mut Expr,
    aliases: &HashMap<String, String>,
    mod_fns: &HashMap<String, HashSet<String>>,
) {
    match expr {
        Expr::Call { callee, args, .. } => {
            if let Some(parts) = callee_path(callee) {
                if parts.len() >= 2 {
                    let fn_name = &parts[parts.len() - 1];
                    let prefix = parts[..parts.len() - 1].join(".");
                    let resolved_mod = aliases
                        .get(&prefix)
                        .map(|s| s.as_str())
                        .unwrap_or(prefix.as_str());
                    if let Some(fns) = mod_fns.get(resolved_mod) {
                        if fns.contains(fn_name) {
                            let sp = callee_span(callee);
                            **callee = Expr::Ident(fn_name.clone(), sp);
                        }
                    }
                }
            }
            for a in args {
                rewrite_expr_calls(&mut a.expr, aliases, mod_fns);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            rewrite_expr_calls(lhs, aliases, mod_fns);
            rewrite_expr_calls(rhs, aliases, mod_fns);
        }
        Expr::Unary { expr: e, .. } | Expr::Cast { expr: e, .. } => {
            rewrite_expr_calls(e, aliases, mod_fns)
        }
        Expr::Assign { target, value, .. } => {
            rewrite_expr_calls(target, aliases, mod_fns);
            rewrite_expr_calls(value, aliases, mod_fns);
        }
        Expr::Index { target, index, .. } => {
            rewrite_expr_calls(target, aliases, mod_fns);
            rewrite_expr_calls(index, aliases, mod_fns);
        }
        Expr::Field { target, .. } => rewrite_expr_calls(target, aliases, mod_fns),
        Expr::Block(b) => rewrite_block_calls(b, aliases, mod_fns),
        Expr::If {
            cond,
            then_blk,
            else_expr,
            ..
        } => {
            rewrite_expr_calls(cond, aliases, mod_fns);
            rewrite_block_calls(then_blk, aliases, mod_fns);
            if let Some(el) = else_expr.as_deref_mut() {
                rewrite_expr_calls(el, aliases, mod_fns);
            }
        }
        Expr::While { cond, body, .. } => {
            rewrite_expr_calls(cond, aliases, mod_fns);
            rewrite_block_calls(body, aliases, mod_fns);
        }
        Expr::For {
            start, end, body, ..
        } => {
            rewrite_expr_calls(start, aliases, mod_fns);
            rewrite_expr_calls(end, aliases, mod_fns);
            rewrite_block_calls(body, aliases, mod_fns);
        }
        Expr::ArrayLit { elems, .. } => {
            for e in elems {
                rewrite_expr_calls(e, aliases, mod_fns);
            }
        }
        Expr::InterpStr(parts, _) => {
            for p in parts {
                if let InterpPart::Expr(e) = p {
                    rewrite_expr_calls(e, aliases, mod_fns);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_all_embedded_stdlib_modules_parse() {
        assert_eq!(EMBEDDED_STDLIB.len(), 22);
        for &(name, src) in EMBEDDED_STDLIB {
            Parser::parse_str(src)
                .unwrap_or_else(|e| panic!("failed to parse stdlib module '{}': {}", name, e));
        }
    }

    #[test]
    fn test_use_module_alias_and_items_resolve() {
        let src = r#"
            use core.math.{clamp_i64}
            use core.vec as v
            use std.net as net
            pfun(io) main() {
                let x = clamp_i64(50, 0, 10)
                let vec = v.vec_i64_new(8)
                v.vec_i64_free(vec)
                let _s = net.http_write_404
                let _ = x
            }
        "#;
        let ast = Parser::parse_str(src).unwrap();
        let resolved = resolve_program(ast, ".").unwrap();
        let fn_names: HashSet<String> = resolved
            .items
            .iter()
            .filter_map(|it| match it {
                TopItem::Fn(f) => Some(f.name.clone()),
                _ => None,
            })
            .collect();
        // Transitive import `std.net -> core.str` must be resolved too!
        assert!(fn_names.contains("clamp_i64"));
        assert!(fn_names.contains("vec_i64_new"));
        assert!(fn_names.contains("tcp_listen"));
        assert!(fn_names.contains("strbuf_new"));
    }

    #[test]
    fn test_local_multifile_and_cycle_detection() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mf_dir = root.join("tests/multi_file");
        let main_src = fs::read_to_string(mf_dir.join("main.pran")).unwrap();
        let ast = Parser::parse_str(&main_src).unwrap();
        let resolved = resolve_program(ast, &mf_dir.to_string_lossy()).unwrap();
        let mono = crate::mono::monomorphize(resolved).unwrap();
        crate::sema::check_program(
            &mono,
            &crate::sema::SemaOptions {
                no_gc: true,
                target_gpu: false,
                source_dir: mf_dir.to_string_lossy().to_string(),
            },
        )
        .unwrap();

        // Cycle detection in temp dir
        let tmp = std::env::temp_dir().join("pran_cycle_test");
        let _ = fs::create_dir_all(&tmp);
        fs::write(tmp.join("cyc_a.pran"), "use cyc_b\npfun fa() -> i64 { 1 }\n").unwrap();
        fs::write(tmp.join("cyc_b.pran"), "use cyc_a\npfun fb() -> i64 { 2 }\n").unwrap();
        let cyc_ast = Parser::parse_str("use cyc_a\nfun main() {}\n").unwrap();
        let err = resolve_program(cyc_ast, &tmp.to_string_lossy()).unwrap_err();
        assert!(err.contains("circular module import"), "unexpected error: {}", err);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_stdlib_fs_write_rejected_in_pure_pfun() {
        let src = r#"
            use std.fs
            pfun bad() -> i64 {
                std.fs.write_string("x.txt", "hi", 2)
            }
            fun main() { let _ = bad() }
        "#;
        let ast = Parser::parse_str(src).unwrap();
        let resolved = resolve_program(ast, ".").unwrap();
        let mono = crate::mono::monomorphize(resolved).unwrap();
        let err = crate::sema::check_program(
            &mono,
            &crate::sema::SemaOptions {
                no_gc: false,
                target_gpu: false,
                source_dir: ".".to_string(),
            },
        )
        .unwrap_err();
        assert!(err.contains("E0106"), "expected E0106, got: {}", err);
    }
}
