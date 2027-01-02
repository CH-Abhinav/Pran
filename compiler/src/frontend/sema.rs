use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::ast::*;
use crate::jvm_lift;

pub struct SemaOptions {
    pub no_gc: bool,
    pub target_gpu: bool,
    pub source_dir: String,
}

#[derive(Debug, Clone)]
struct FnSig {
    kind: FnKind,
    allow_io: bool,
    is_extern: bool,
    guarantees: Vec<String>,
    params: Vec<ParamMode>,
    ret_ty: Type,
}

pub fn check_program(prog: &Program, opts: &SemaOptions) -> Result<Vec<jvm_lift::LiftedJvmMethod>, String> {
    let mut structs: HashMap<String, StructDecl> = HashMap::new();
    let mut enums: HashMap<String, EnumDecl> = HashMap::new();
    let mut fns: HashMap<String, FnSig> = HashMap::new();
    let mut lifted_jvm: Vec<jvm_lift::LiftedJvmMethod> = Vec::new();

    for item in &prog.items {
        match item {
            TopItem::Struct(s) => {
                structs.insert(s.name.clone(), s.clone());
            }
            TopItem::Enum(e) => {
                enums.insert(e.name.clone(), e.clone());
            }
            TopItem::Fn(f) => {
                fns.insert(
                    f.name.clone(),
                    FnSig {
                        kind: f.kind,
                        allow_io: f.pfun_mod.allow_io,
                        is_extern: false,
                        guarantees: vec![],
                        params: f.params.iter().map(|p| p.mode).collect(),
                        ret_ty: f.ret_ty.clone(),
                    },
                );
            }
            TopItem::Impl(imp) => {
                for m in &imp.methods {
                    fns.insert(
                        m.name.clone(),
                        FnSig {
                            kind: m.kind,
                            allow_io: m.pfun_mod.allow_io,
                            is_extern: false,
                            guarantees: vec![],
                            params: m.params.iter().map(|p| p.mode).collect(),
                            ret_ty: m.ret_ty.clone(),
                        },
                    );
                }
            }
            TopItem::Extern(ext) => {
                if ext.abi.eq_ignore_ascii_case("JVM") {
                    let lib_path = ext
                        .lib_path
                        .as_deref()
                        .ok_or_else(|| "extern \"JVM\" requires a path to a .jar or .class file".to_string())?;
                    let p = Path::new(lib_path);
                    let resolved = if p.is_absolute() || p.exists() {
                        p.to_path_buf()
                    } else {
                        Path::new(&opts.source_dir).join(p)
                    };
                    for ef in &ext.fns {
                        let cls = ef.jvm_class.as_deref().unwrap_or("Unknown");
                        let mth = ef.jvm_method.as_deref().unwrap_or(&ef.name);
                        let lifted = jvm_lift::verify_and_lift_method(&resolved, cls, mth, &ef.name)?;
                        lifted_jvm.push(lifted);
                        fns.insert(
                            ef.name.clone(),
                            FnSig {
                                kind: FnKind::Pfun,
                                allow_io: false,
                                is_extern: true,
                                guarantees: vec!["no_gc".to_string(), "no_io".to_string()],
                                params: ef.params.iter().map(|p| p.mode).collect(),
                                ret_ty: ef.ret_ty.clone(),
                            },
                        );
                    }
                } else {
                    for ef in &ext.fns {
                        fns.insert(
                            ef.name.clone(),
                            FnSig {
                                kind: ef.kind,
                                allow_io: !ef.guarantees.iter().any(|g| g == "no_io"),
                                is_extern: true,
                                guarantees: ef.guarantees.clone(),
                                params: ef.params.iter().map(|p| p.mode).collect(),
                                ret_ty: ef.ret_ty.clone(),
                            },
                        );
                    }
                }
            }
            _ => {}
        }
    }

    // Rule: under --bundle=nogc, main() must be pfun or pfun(io)
    if opts.no_gc && !opts.target_gpu {
        if let Some(main_sig) = fns.get("main") {
            if main_sig.kind != FnKind::Pfun {
                return Err(
                    "[E0107] soundness error: under --bundle=nogc, main() must be declared as 'pfun' or 'pfun(io)'"
                        .to_string(),
                );
            }
        }
    }

    for item in &prog.items {
        match item {
            TopItem::Fn(f) if f.type_params.is_empty() => {
                check_fn(f, &structs, &enums, &fns)?;
            }
            TopItem::Impl(imp) => {
                for m in &imp.methods {
                    if m.type_params.is_empty() {
                        check_fn(m, &structs, &enums, &fns)?;
                    }
                }
            }
            _ => {}
        }
    }

    Ok(lifted_jvm)
}

struct FnCtx<'a> {
    f: &'a FnDecl,
    structs: &'a HashMap<String, StructDecl>,
    enums: &'a HashMap<String, EnumDecl>,
    fns: &'a HashMap<String, FnSig>,
    var_types: HashMap<String, String>,
    bucket_vars: HashSet<String>,
    bucket_bytes_used: u64,
    bounded_vars: HashMap<String, HashSet<String>>, // var -> set of arrays it is < len of
    len_equiv: HashMap<String, HashSet<String>>,    // array -> arrays known to have same .len
    moved_to_thread: HashSet<String>,
}

fn check_fn(
    f: &FnDecl,
    structs: &HashMap<String, StructDecl>,
    enums: &HashMap<String, EnumDecl>,
    fns: &HashMap<String, FnSig>,
) -> Result<(), String> {
    let mut var_types = HashMap::new();
    let mut bucket_vars = HashSet::new();
    for p in &f.params {
        if let Some(b) = p.ty.base_name() {
            let tname = if b == "Self" {
                f.owner_type.clone().unwrap_or_default()
            } else {
                b.to_string()
            };
            var_types.insert(p.name.clone(), tname);
        }
        if matches!(&p.ty, Type::Named(n, _) if n == "Bucket") {
            bucket_vars.insert(p.name.clone());
        }
    }

    // @gpu contract: reject fun, pfun(io), dynamic Bucket, recursion
    if f.attrs.is_gpu {
        if f.kind != FnKind::Pfun {
            return Err(format!(
                "[E0109] @gpu contract violation in '{}': GPU kernels must be 'pfun', not 'fun'",
                f.name
            ));
        }
        if f.pfun_mod.allow_io {
            return Err(format!(
                "[E0109] @gpu contract violation in '{}': 'pfun(io)' is illegal inside @gpu",
                f.name
            ));
        }
    }

    let mut ctx = FnCtx {
        f,
        structs,
        enums,
        fns,
        var_types,
        bucket_vars,
        bucket_bytes_used: 0,
        bounded_vars: HashMap::new(),
        len_equiv: HashMap::new(),
        moved_to_thread: HashSet::new(),
    };
    check_block(&mut ctx, &f.body)?;
    Ok(())
}

fn is_pod_type(ty: &Type, structs: &HashMap<String, StructDecl>, visited: &mut HashSet<String>) -> bool {
    match ty {
        Type::Named(n, args) => match n.as_str() {
            "i8" | "i16" | "i32" | "i64" | "i128"
            | "u8" | "u16" | "u32" | "u64" | "u128"
            | "isize" | "usize" | "f32" | "f64" | "bool" | "char" | "byte" | "ptr" => true,
            "String" | "Vec" | "Map" | "HashMap" | "Box" | "GcRef" | "str" => false,
            "Slice" | "Slab" | "Bucket" => args.iter().all(|a| is_pod_type(a, structs, visited)),
            other => {
                if !visited.insert(other.to_string()) {
                    return true;
                }
                let ok = if let Some(sd) = structs.get(other) {
                    sd.fields.iter().all(|f| is_pod_type(&f.ty, structs, visited))
                } else {
                    true
                };
                visited.remove(other);
                ok
            }
        },
        Type::Array(inner, _) => is_pod_type(inner, structs, visited),
        Type::Option(inner) | Type::Leftover(inner) => is_pod_type(inner, structs, visited),
        Type::Result(ok, err) => is_pod_type(ok, structs, visited) && is_pod_type(err, structs, visited),
    }
}

fn elem_size_bytes(ty: &Type, structs: &HashMap<String, StructDecl>, visited: &mut HashSet<String>) -> u64 {
    match ty {
        Type::Named(n, _) => match n.as_str() {
            "i8" | "u8" | "bool" | "byte" => 1,
            "i16" | "u16" => 2,
            "i32" | "u32" | "f32" | "char" => 4,
            "i64" | "u64" | "f64" | "isize" | "usize" | "ptr" => 8,
            "i128" | "u128" => 16,
            other => {
                if !visited.insert(other.to_string()) {
                    return 8;
                }
                let sz = if let Some(sd) = structs.get(other) {
                    sd.fields
                        .iter()
                        .map(|f| elem_size_bytes(&f.ty, structs, visited))
                        .sum::<u64>()
                        .max(8)
                } else {
                    8
                };
                visited.remove(other);
                sz
            }
        },
        Type::Array(inner, len) => elem_size_bytes(inner, structs, visited) * (*len as u64),
        Type::Option(inner) | Type::Leftover(inner) => elem_size_bytes(inner, structs, visited) + 8,
        Type::Result(ok, err) => {
            elem_size_bytes(ok, structs, visited).max(elem_size_bytes(err, structs, visited)) + 8
        }
    }
}

fn type_size_from_name(name: &str, structs: &HashMap<String, StructDecl>) -> u64 {
    let ty = Type::Named(name.to_string(), vec![]);
    let mut visited = HashSet::new();
    elem_size_bytes(&ty, structs, &mut visited)
}

fn is_io_call(name: &str) -> bool {
    matches!(name, "println" | "print" | "eprintln")
        || name.starts_with("std.fs.")
        || name.starts_with("std.io.")
        || name.starts_with("std.http.")
        || name.starts_with("std.net.")
        || name.starts_with("std.env.")
        || name.starts_with("std.process.")
        || name.starts_with("std.log.")
        || name.starts_with("pran_net_")
        || name.starts_with("pran_fs_")
        || name.starts_with("pran_http_")
        || name.starts_with("pran_env_")
        || name.starts_with("pran_process_")
        || name.starts_with("pran_eprint_")
        || name.starts_with("pran_stdin_")
        || name.starts_with("pran_stdout_")
}

fn is_gc_call(name: &str) -> bool {
    name.starts_with("std.gc.") || name.starts_with("pran_gc_")
}

fn check_block(ctx: &mut FnCtx, blk: &Block) -> Result<(), String> {
    for s in &blk.stmts {
        match s {
            Stmt::Let {
                name, ty, expr, ..
            }
            | Stmt::Var {
                name, ty, expr, ..
            } => {
                check_expr(ctx, expr)?;
                if is_bucket_expr(expr, &ctx.bucket_vars) {
                    if ctx.f.attrs.is_gpu {
                        return Err(format!(
                            "[E0109] @gpu contract violation in '{}': dynamic Bucket[T] allocation is forbidden on GPU",
                            ctx.f.name
                        ));
                    }
                    ctx.bucket_vars.insert(name.clone());
                }
                if let Some(t) = ty.as_ref().and_then(|t| t.base_name()) {
                    ctx.var_types.insert(name.clone(), t.to_string());
                } else if let Some(inferred) = infer_struct_name(expr) {
                    ctx.var_types.insert(name.clone(), inferred);
                }
            }
            Stmt::Defer { expr, .. } => check_expr(ctx, expr)?,
            Stmt::Return { expr: Some(e), .. } => {
                check_expr(ctx, e)?;
                check_bucket_escape(ctx, e)?;
            }
            Stmt::Return { expr: None, .. } => {}
            Stmt::Break { expr: Some(e), .. } => check_expr(ctx, e)?,
            Stmt::Break { expr: None, .. } | Stmt::Continue { .. } => {}
            Stmt::Expr { expr, .. } => check_expr(ctx, expr)?,
        }
    }
    if let Some(t) = &blk.tail {
        check_expr(ctx, t)?;
        check_bucket_escape(ctx, t)?;
    }
    Ok(())
}

fn is_bucket_expr(expr: &Expr, bucket_vars: &HashSet<String>) -> bool {
    match expr {
        Expr::Ident(n, _) => bucket_vars.contains(n),
        Expr::Call {
            callee, type_args: _, ..
        } => {
            if let Expr::Ident(n, _) = callee.as_ref() {
                return n == "Bucket" || n.starts_with("Bucket__") || n == "pran_bucket_alloc";
            }
            false
        }
        Expr::Field { target, .. } => is_bucket_expr(target, bucket_vars),
        _ => false,
    }
}

fn infer_struct_name(expr: &Expr) -> Option<String> {
    match expr {
        Expr::StructLit { name, .. } => Some(name.clone()),
        Expr::Call { callee, .. } => match callee.as_ref() {
            Expr::Ident(n, _) if n.chars().next().is_some_and(|c| c.is_ascii_uppercase()) => {
                Some(n.clone())
            }
            _ => None,
        },
        _ => None,
    }
}

fn check_bucket_escape(ctx: &FnCtx, expr: &Expr) -> Result<(), String> {
    if ctx.f.kind == FnKind::Pfun && is_bucket_expr(expr, &ctx.bucket_vars) {
        return Err(format!(
            "[E0103] bucket escape error in pfun '{}': Bucket[T] or bucket-backed reference cannot escape defining pfun scope",
            ctx.f.name
        ));
    }
    Ok(())
}

fn expr_path_name(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Ident(s, _) => Some(s.clone()),
        Expr::Path(p, _) => Some(p.join(".")),
        Expr::Field { target, field, .. } => {
            let base = expr_path_name(target)?;
            Some(format!("{}.{}", base, field))
        }
        _ => None,
    }
}

fn check_expr(ctx: &mut FnCtx, expr: &Expr) -> Result<(), String> {
    match expr {
        Expr::Ident(name, span) => {
            if ctx.moved_to_thread.contains(name) {
                return Err(format!(
                    "[E0111] cross-thread ownership violation in '{}' at {}:{}: '{}' was moved to a spawned thread via pran_thread_spawn_owned and cannot be used in parent scope",
                    ctx.f.name, span.line, span.col, name
                ));
            }
        }
        Expr::InterpStr(parts, _) => {
            for p in parts {
                if let InterpPart::Expr(e) = p {
                    check_expr(ctx, e)?;
                }
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            check_expr(ctx, lhs)?;
            check_expr(ctx, rhs)?;
        }
        Expr::Unary { expr, .. } | Expr::Cast { expr, .. } => check_expr(ctx, expr)?,
        Expr::Assign {
            target,
            value,
            span,
            ..
        } => {
            check_expr(ctx, target)?;
            check_expr(ctx, value)?;
            // Check pub(read) mutation outside impl
            if let Expr::Field {
                target: obj, field, ..
            } = target.as_ref()
            {
                if let Expr::Ident(vname, _) = obj.as_ref() {
                    if let Some(sname) = ctx.var_types.get(vname) {
                        if let Some(sd) = ctx.structs.get(sname) {
                            if let Some(fd) = sd.fields.iter().find(|fi| &fi.name == field) {
                                if fd.vis == FieldVis::PubRead
                                    && ctx.f.owner_type.as_deref() != Some(sname.as_str())
                                {
                                    return Err(format!(
                                        "[E0112] visibility error at {}:{}: cannot mutate pub(read) field '{}.{}' outside impl {}",
                                        span.line, span.col, sname, field, sname
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            // Bucket escape into external parameter
            if ctx.f.kind == FnKind::Pfun && is_bucket_expr(value, &ctx.bucket_vars) {
                if let Expr::Index { target: arr, .. } = target.as_ref() {
                    if let Expr::Ident(aname, _) = arr.as_ref() {
                        if ctx.f.params.iter().any(|p| &p.name == aname) {
                            return Err(format!(
                                "[E0103] bucket escape error in pfun '{}': cannot store bucket-backed reference into external parameter '{}'",
                                ctx.f.name, aname
                            ));
                        }
                    }
                }
            }
        }
        Expr::Call {
            callee,
            type_args,
            args,
            span,
            ..
        } => {
            if let Some(cname) = expr_path_name(callee) {
                // E0102: non-POD type stored in Bucket[T] / Slab[T]
                if (cname == "Bucket" || cname == "Slab" || cname.starts_with("Bucket__") || cname.starts_with("Slab__"))
                    && !type_args.is_empty()
                {
                    for ta in type_args {
                        let mut visited = HashSet::new();
                        if !is_pod_type(ta, ctx.structs, &mut visited) {
                            return Err(format!(
                                "[E0102] non-POD type error in '{}' at {}:{}: '{}' cannot hold non-POD element type {:?}",
                                ctx.f.name, span.line, span.col, cname, ta
                            ));
                        }
                    }
                }
                // E0105: static pfun(budget: ...) overrun on Bucket[T](CONST_LEN)
                if ctx.f.kind == FnKind::Pfun && (cname == "Bucket" || cname.starts_with("Bucket__")) {
                    if let Some(budget) = ctx.f.pfun_mod.budget_bytes {
                        if let Some(first_arg) = args.first() {
                            if let Expr::Int(n, _, _) = first_arg.expr {
                                if n > 0 {
                                    let elem_bytes = if let Some(ta) = type_args.first() {
                                        let mut visited = HashSet::new();
                                        elem_size_bytes(ta, ctx.structs, &mut visited)
                                    } else if let Some(suffix) = cname.strip_prefix("Bucket__") {
                                        type_size_from_name(suffix, ctx.structs)
                                    } else {
                                        8
                                    };
                                    let alloc_bytes = (n as u64).saturating_mul(elem_bytes);
                                    ctx.bucket_bytes_used = ctx.bucket_bytes_used.saturating_add(alloc_bytes);
                                    if ctx.bucket_bytes_used > budget {
                                        return Err(format!(
                                            "[E0105] static budget overrun in pfun '{}' at {}:{}: Bucket allocation requires {} bytes, exceeding declared budget of {} bytes",
                                            ctx.f.name, span.line, span.col, ctx.bucket_bytes_used, budget
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }

                // Check cross-thread linear move: pran_thread_spawn_owned(worker, handle)
                if cname == "pran_thread_spawn_owned" && args.len() >= 2 {
                    check_expr(ctx, &args[0].expr)?;
                    check_expr(ctx, &args[1].expr)?;
                    if let Expr::Ident(handle_name, _) = &args[1].expr {
                        ctx.moved_to_thread.insert(handle_name.clone());
                    }
                    for a in args.iter().skip(2) {
                        check_expr(ctx, &a.expr)?;
                    }
                    return Ok(());
                }

                // @gpu recursion & forbidden calls
                if ctx.f.attrs.is_gpu {
                    if cname == ctx.f.name {
                        return Err(format!(
                            "[E0109] @gpu contract violation in '{}': recursion is forbidden inside @gpu kernels",
                            ctx.f.name
                        ));
                    }
                    if is_io_call(&cname) || is_gc_call(&cname) || cname == "Bucket" {
                        return Err(format!(
                            "[E0109] @gpu contract violation in '{}': call to '{}' is forbidden inside @gpu",
                            ctx.f.name, cname
                        ));
                    }
                }

                // pfun soundness rules
                if ctx.f.kind == FnKind::Pfun {
                    if is_gc_call(&cname) {
                        return Err(format!(
                            "[E0101] pfun soundness violation in '{}' at {}:{}: GC call '{}' is forbidden inside pfun",
                            ctx.f.name, span.line, span.col, cname
                        ));
                    }
                    if is_io_call(&cname) && !ctx.f.pfun_mod.allow_io {
                        return Err(format!(
                            "[E0106] pfun soundness violation in '{}' at {}:{}: I/O call '{}' requires pfun(io)",
                            ctx.f.name, span.line, span.col, cname
                        ));
                    }
                    if let Some(sig) = ctx.fns.get(&cname) {
                        if sig.kind == FnKind::Fun && !sig.is_extern {
                            return Err(format!(
                                "[E0101] pfun soundness violation in '{}' at {}:{}: cannot call GC fun '{}' from pfun",
                                ctx.f.name, span.line, span.col, cname
                            ));
                        }
                        if sig.kind == FnKind::Pfun && sig.allow_io && !sig.is_extern && !ctx.f.pfun_mod.allow_io {
                            return Err(format!(
                                "[E0106] pfun soundness violation in '{}' at {}:{}: I/O call '{}' requires pfun(io)",
                                ctx.f.name, span.line, span.col, cname
                            ));
                        }
                        if sig.is_extern {
                            let has_nogc = sig.guarantees.iter().any(|g| g == "no_gc" || g == "readonly" || g == "no_alias");
                            let has_noio = sig.guarantees.iter().any(|g| g == "no_io");
                            if !has_nogc {
                                return Err(format!(
                                    "[E0101] pfun soundness violation in '{}' at {}:{}: extern '{}' missing guarantee(no_gc)",
                                    ctx.f.name, span.line, span.col, cname
                                ));
                            }
                            if !has_noio && !ctx.f.pfun_mod.allow_io {
                                return Err(format!(
                                    "[E0106] pfun soundness violation in '{}' at {}:{}: extern '{}' missing guarantee(no_io) (or use pfun(io))",
                                    ctx.f.name, span.line, span.col, cname
                                ));
                            }
                        }
                        if ctx.f.attrs.is_gpu && sig.kind == FnKind::Fun {
                            return Err(format!(
                                "[E0109] @gpu contract violation in '{}': cannot call fun '{}' from @gpu",
                                ctx.f.name, cname
                            ));
                        }
                    }
                }

                // Rule 4: disjoint mut aliasing at call sites targeting pfun
                if let Some(sig) = ctx.fns.get(&cname) {
                    if sig.kind == FnKind::Pfun {
                        let mut seen: Vec<(String, bool)> = Vec::new();
                        for (i, a) in args.iter().enumerate() {
                            let p_mut = a.is_mut || sig.params.get(i).copied() == Some(ParamMode::Mut);
                            if let Some(arg_name) = expr_path_name(&a.expr) {
                                for (prev_name, prev_mut) in &seen {
                                    if prev_name == &arg_name && (*prev_mut || p_mut) {
                                        return Err(format!(
                                            "[E0104] Rule 4 aliasing error in '{}' at {}:{}: variable '{}' passed multiple times to pfun '{}' with overlapping mut access",
                                            ctx.f.name, span.line, span.col, arg_name, cname
                                        ));
                                    }
                                }
                                seen.push((arg_name, p_mut));
                            }
                        }
                    }
                }
            } else {
                check_expr(ctx, callee)?;
            }

            for a in args {
                check_expr(ctx, &a.expr)?;
            }
        }
        Expr::Index {
            target,
            index,
            span,
        } => {
            check_expr(ctx, target)?;
            check_expr(ctx, index)?;
            if ctx.f.attrs.is_checkfree {
                if let Some(arr_name) = expr_path_name(target) {
                    let proved = match index.as_ref() {
                        Expr::Ident(ivar, _) => ctx.bounded_vars.get(ivar).is_some_and(|s| {
                            if s.contains(&arr_name) {
                                return true;
                            }
                            if let Some(eqs) = ctx.len_equiv.get(&arr_name) {
                                return eqs.iter().any(|eq| s.contains(eq));
                            }
                            false
                        }),
                        _ => false,
                    };
                    if !proved {
                        return Err(format!(
                            "[E0108] @checkfree bounds proof error in '{}' at {}:{}: index into '{}' is not statically proved in-bounds",
                            ctx.f.name, span.line, span.col, arr_name
                        ));
                    }
                }
            }
        }
        Expr::Field { target, .. } => check_expr(ctx, target)?,
        Expr::StructLit { fields, .. } => {
            for (_, v) in fields {
                check_expr(ctx, v)?;
            }
        }
        Expr::ArrayLit { elems, .. } => {
            for e in elems {
                check_expr(ctx, e)?;
            }
        }
        Expr::Block(b) => check_block(ctx, b)?,
        Expr::If {
            cond,
            then_blk,
            else_expr,
            ..
        } => {
            check_expr(ctx, cond)?;
            let mut added_eq: Option<(String, String)> = None;
            if let Expr::Binary {
                op: BinOp::Eq,
                lhs,
                rhs,
                ..
            } = cond.as_ref()
            {
                if let (
                    Expr::Field {
                        target: la,
                        field: lf,
                        ..
                    },
                    Expr::Field {
                        target: ra,
                        field: rf,
                        ..
                    },
                ) = (lhs.as_ref(), rhs.as_ref())
                {
                    if lf == "len" && rf == "len" {
                        if let (Some(an), Some(bn)) = (expr_path_name(la), expr_path_name(ra)) {
                            ctx.len_equiv.entry(an.clone()).or_default().insert(bn.clone());
                            ctx.len_equiv.entry(bn.clone()).or_default().insert(an.clone());
                            added_eq = Some((an, bn));
                        }
                    }
                }
            }
            check_block(ctx, then_blk)?;
            if let Some((an, bn)) = added_eq {
                if let Some(s) = ctx.len_equiv.get_mut(&an) {
                    s.remove(&bn);
                }
                if let Some(s) = ctx.len_equiv.get_mut(&bn) {
                    s.remove(&an);
                }
            }
            if let Some(e) = else_expr {
                check_expr(ctx, e)?;
            }
        }
        Expr::While { cond, body, .. } => {
            check_expr(ctx, cond)?;
            check_block(ctx, body)?;
        }
        Expr::Loop { body, .. } => check_block(ctx, body)?,
        Expr::For {
            var,
            start,
            end,
            inclusive,
            body,
            ..
        } => {
            check_expr(ctx, start)?;
            check_expr(ctx, end)?;
            let mut added_bound = None;
            if !*inclusive {
                if let Expr::Field {
                    target, field, ..
                } = end.as_ref()
                {
                    if field == "len" {
                        if let Some(arr_name) = expr_path_name(target) {
                            ctx.bounded_vars
                                .entry(var.clone())
                                .or_default()
                                .insert(arr_name.clone());
                            added_bound = Some(arr_name);
                        }
                    }
                }
            }
            check_block(ctx, body)?;
            if let Some(arr_name) = added_bound {
                if let Some(set) = ctx.bounded_vars.get_mut(var) {
                    set.remove(&arr_name);
                }
            }
        }
        Expr::Match { expr, arms, span } => {
            check_expr(ctx, expr)?;
            let mut has_wildcard = false;
            let mut covered_variants: HashSet<String> = HashSet::new();
            let mut target_enum: Option<&EnumDecl> = None;

            for arm in arms {
                match &arm.pattern {
                    Pattern::Wildcard | Pattern::Ident(_) => has_wildcard = true,
                    Pattern::Variant {
                        enum_name,
                        variant,
                        bindings,
                    } => {
                        covered_variants.insert(variant.clone());
                        if let Some(en) = enum_name {
                            if let Some(ed) = ctx.enums.get(en) {
                                target_enum = Some(ed);
                                if let Some(vd) = ed.variants.iter().find(|v| &v.name == variant) {
                                    if bindings.len() != vd.fields.len() {
                                        return Err(format!(
                                            "[E0112] match arity mismatch at {}:{}: variant '{}::{}' expects {} binding(s), found {}",
                                            arm.span.line,
                                            arm.span.col,
                                            en,
                                            variant,
                                            vd.fields.len(),
                                            bindings.len()
                                        ));
                                    }
                                }
                            }
                        } else {
                            // Unqualified variant lookup across enums
                            for ed in ctx.enums.values() {
                                if let Some(vd) = ed.variants.iter().find(|v| &v.name == variant) {
                                    target_enum = Some(ed);
                                    if bindings.len() != vd.fields.len() {
                                        return Err(format!(
                                            "[E0112] match arity mismatch at {}:{}: variant '{}' expects {} binding(s), found {}",
                                            arm.span.line,
                                            arm.span.col,
                                            variant,
                                            vd.fields.len(),
                                            bindings.len()
                                        ));
                                    }
                                    break;
                                }
                            }
                        }
                    }
                    _ => {}
                }
                check_expr(ctx, &arm.body)?;
            }

            if !has_wildcard {
                if let Some(ed) = target_enum {
                    let missing: Vec<&str> = ed
                        .variants
                        .iter()
                        .filter(|v| !covered_variants.contains(&v.name))
                        .map(|v| v.name.as_str())
                        .collect();
                    if !missing.is_empty() {
                        return Err(format!(
                            "[E0112] non-exhaustive match on enum '{}' at {}:{}: missing variant(s): {}",
                            ed.name,
                            span.line,
                            span.col,
                            missing.join(", ")
                        ));
                    }
                } else if covered_variants.contains("Some") && !covered_variants.contains("None") {
                    return Err(format!(
                        "[E0112] non-exhaustive match on Option at {}:{}: missing 'None'",
                        span.line, span.col
                    ));
                } else if covered_variants.contains("Ok") && !covered_variants.contains("Err") {
                    return Err(format!(
                        "[E0112] non-exhaustive match on Result at {}:{}: missing 'Err'",
                        span.line, span.col
                    ));
                }
            }
        }
        Expr::Try { expr, span } => {
            check_expr(ctx, expr)?;
            let ok_ret = matches!(
                ctx.f.ret_ty,
                Type::Option(_) | Type::Result(_, _)
            );
            if !ok_ret {
                return Err(format!(
                    "[E0112] try operator '?' return-type mismatch in '{}' at {}:{}: enclosing function returns {:?}, expected Option[T] or Result[T, E]",
                    ctx.f.name, span.line, span.col, ctx.f.ret_ty
                ));
            }
        }
        _ => {}
    }
    Ok(())
}
