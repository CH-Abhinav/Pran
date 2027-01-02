use std::collections::{HashMap, HashSet};

use crate::ast::*;

/// Monomorphizes generic structs, enums, and functions, and unrolls `const for` loops.
pub fn monomorphize(mut prog: Program) -> Result<Program, String> {
    // 1. Collect integer constants for const-for evaluation
    let mut consts: HashMap<String, i64> = HashMap::new();
    for item in &prog.items {
        if let TopItem::Const(c) = item {
            if let Ok(v) = eval_const_int(&c.expr, &consts) {
                consts.insert(c.name.clone(), v);
            }
        }
    }

    // 2. Collect generic templates
    let mut gen_structs: HashMap<String, StructDecl> = HashMap::new();
    let mut gen_enums: HashMap<String, EnumDecl> = HashMap::new();
    let mut gen_fns: HashMap<String, FnDecl> = HashMap::new();

    for item in &prog.items {
        match item {
            TopItem::Struct(s) if !s.type_params.is_empty() => {
                gen_structs.insert(s.name.clone(), s.clone());
            }
            TopItem::Enum(e) if !e.type_params.is_empty() => {
                gen_enums.insert(e.name.clone(), e.clone());
            }
            TopItem::Fn(f) if !f.type_params.is_empty() => {
                gen_fns.insert(f.name.clone(), f.clone());
            }
            _ => {}
        }
    }

    // 3. Unroll `const for` everywhere and gather instantiations
    let mut new_items: Vec<TopItem> = Vec::new();
    let mut spawned_structs: HashSet<String> = HashSet::new();
    let mut spawned_enums: HashSet<String> = HashSet::new();
    let mut spawned_fns: HashSet<String> = HashSet::new();
    let mut pending_items: Vec<TopItem> = Vec::new();

    for item in &mut prog.items {
        match item {
            TopItem::Fn(f) if f.type_params.is_empty() => {
                f.body = unroll_block(&f.body, &consts)?;
                collect_instantiations_in_block(
                    &mut f.body,
                    &gen_structs,
                    &gen_enums,
                    &gen_fns,
                    &mut spawned_structs,
                    &mut spawned_enums,
                    &mut spawned_fns,
                    &mut pending_items,
                )?;
                rewrite_types_in_fn(
                    f,
                    &gen_structs,
                    &gen_enums,
                    &mut spawned_structs,
                    &mut spawned_enums,
                    &mut pending_items,
                );
            }
            TopItem::Impl(imp) => {
                for m in &mut imp.methods {
                    if m.type_params.is_empty() {
                        m.body = unroll_block(&m.body, &consts)?;
                        collect_instantiations_in_block(
                            &mut m.body,
                            &gen_structs,
                            &gen_enums,
                            &gen_fns,
                            &mut spawned_structs,
                            &mut spawned_enums,
                            &mut spawned_fns,
                            &mut pending_items,
                        )?;
                    }
                }
            }
            _ => {}
        }
    }

    // Process transitively spawned generic functions
    let mut idx = 0;
    while idx < pending_items.len() {
        let mut item = pending_items[idx].clone();
        idx += 1;
        if let TopItem::Fn(ref mut f) = item {
            f.body = unroll_block(&f.body, &consts)?;
            collect_instantiations_in_block(
                &mut f.body,
                &gen_structs,
                &gen_enums,
                &gen_fns,
                &mut spawned_structs,
                &mut spawned_enums,
                &mut spawned_fns,
                &mut pending_items,
            )?;
        }
        new_items.push(item);
    }

    prog.items.extend(new_items);
    Ok(prog)
}

fn eval_const_int(expr: &Expr, env: &HashMap<String, i64>) -> Result<i64, String> {
    match expr {
        Expr::Int(n, _, _) => Ok(*n),
        Expr::Ident(name, _) => env
            .get(name)
            .copied()
            .ok_or_else(|| format!("non-constant identifier '{}' in const for", name)),
        Expr::Unary { op: UnOp::Neg, expr, .. } => Ok(-eval_const_int(expr, env)?),
        Expr::Binary { op, lhs, rhs, .. } => {
            let a = eval_const_int(lhs, env)?;
            let b = eval_const_int(rhs, env)?;
            Ok(match op {
                BinOp::Add => a + b,
                BinOp::Sub => a - b,
                BinOp::Mul => a * b,
                BinOp::Div => a / b,
                BinOp::Rem => a % b,
                BinOp::Shl => a << b,
                BinOp::Shr => a >> b,
                BinOp::BitAnd => a & b,
                BinOp::BitOr => a | b,
                BinOp::BitXor => a ^ b,
                _ => return Err("unsupported operator in const expression".to_string()),
            })
        }
        _ => Err("expected compile-time constant integer expression".to_string()),
    }
}

fn subst_ident_expr(expr: &Expr, var: &str, val: i64) -> Expr {
    match expr {
        Expr::Ident(n, s) if n == var => Expr::Int(val, None, *s),
        Expr::Binary { op, lhs, rhs, span } => Expr::Binary {
            op: *op,
            lhs: Box::new(subst_ident_expr(lhs, var, val)),
            rhs: Box::new(subst_ident_expr(rhs, var, val)),
            span: *span,
        },
        Expr::Unary { op, expr, span } => Expr::Unary {
            op: *op,
            expr: Box::new(subst_ident_expr(expr, var, val)),
            span: *span,
        },
        Expr::Assign {
            op,
            target,
            value,
            span,
        } => Expr::Assign {
            op: *op,
            target: Box::new(subst_ident_expr(target, var, val)),
            value: Box::new(subst_ident_expr(value, var, val)),
            span: *span,
        },
        Expr::Cast { expr, ty, span } => Expr::Cast {
            expr: Box::new(subst_ident_expr(expr, var, val)),
            ty: ty.clone(),
            span: *span,
        },
        Expr::Call {
            callee,
            type_args,
            args,
            span,
        } => Expr::Call {
            callee: Box::new(subst_ident_expr(callee, var, val)),
            type_args: type_args.clone(),
            args: args
                .iter()
                .map(|a| CallArg {
                    is_mut: a.is_mut,
                    is_contract: a.is_contract,
                    expr: subst_ident_expr(&a.expr, var, val),
                })
                .collect(),
            span: *span,
        },
        Expr::Index {
            target,
            index,
            span,
        } => Expr::Index {
            target: Box::new(subst_ident_expr(target, var, val)),
            index: Box::new(subst_ident_expr(index, var, val)),
            span: *span,
        },
        Expr::Field {
            target,
            field,
            span,
        } => Expr::Field {
            target: Box::new(subst_ident_expr(target, var, val)),
            field: field.clone(),
            span: *span,
        },
        Expr::InterpStr(parts, span) => Expr::InterpStr(
            parts
                .iter()
                .map(|p| match p {
                    InterpPart::Lit(s) => InterpPart::Lit(s.clone()),
                    InterpPart::Expr(e) => InterpPart::Expr(Box::new(subst_ident_expr(e, var, val))),
                })
                .collect(),
            *span,
        ),
        Expr::Block(b) => Expr::Block(subst_ident_block(b, var, val)),
        Expr::If {
            cond,
            then_blk,
            else_expr,
            span,
        } => Expr::If {
            cond: Box::new(subst_ident_expr(cond, var, val)),
            then_blk: subst_ident_block(then_blk, var, val),
            else_expr: else_expr
                .as_ref()
                .map(|e| Box::new(subst_ident_expr(e, var, val))),
            span: *span,
        },
        Expr::While { cond, body, span } => Expr::While {
            cond: Box::new(subst_ident_expr(cond, var, val)),
            body: subst_ident_block(body, var, val),
            span: *span,
        },
        Expr::For {
            var: fv,
            start,
            end,
            inclusive,
            body,
            span,
        } => Expr::For {
            var: fv.clone(),
            start: Box::new(subst_ident_expr(start, var, val)),
            end: Box::new(subst_ident_expr(end, var, val)),
            inclusive: *inclusive,
            body: if fv == var {
                body.clone()
            } else {
                subst_ident_block(body, var, val)
            },
            span: *span,
        },
        Expr::ConstFor {
            var: fv,
            start,
            end,
            inclusive,
            body,
            span,
        } => Expr::ConstFor {
            var: fv.clone(),
            start: Box::new(subst_ident_expr(start, var, val)),
            end: Box::new(subst_ident_expr(end, var, val)),
            inclusive: *inclusive,
            body: if fv == var {
                body.clone()
            } else {
                subst_ident_block(body, var, val)
            },
            span: *span,
        },
        Expr::Try { expr, span } => Expr::Try {
            expr: Box::new(subst_ident_expr(expr, var, val)),
            span: *span,
        },
        Expr::StructLit {
            name,
            type_args,
            fields,
            span,
        } => Expr::StructLit {
            name: name.clone(),
            type_args: type_args.clone(),
            fields: fields
                .iter()
                .map(|(k, v)| (k.clone(), subst_ident_expr(v, var, val)))
                .collect(),
            span: *span,
        },
        other => other.clone(),
    }
}

fn subst_ident_block(blk: &Block, var: &str, val: i64) -> Block {
    let mut stmts = Vec::with_capacity(blk.stmts.len());
    for s in &blk.stmts {
        stmts.push(match s {
            Stmt::Let {
                name,
                ty,
                expr,
                span,
            } => Stmt::Let {
                name: name.clone(),
                ty: ty.clone(),
                expr: subst_ident_expr(expr, var, val),
                span: *span,
            },
            Stmt::Var {
                name,
                ty,
                expr,
                span,
            } => Stmt::Var {
                name: name.clone(),
                ty: ty.clone(),
                expr: subst_ident_expr(expr, var, val),
                span: *span,
            },
            Stmt::Defer { expr, span } => Stmt::Defer {
                expr: subst_ident_expr(expr, var, val),
                span: *span,
            },
            Stmt::Return { expr, span } => Stmt::Return {
                expr: expr.as_ref().map(|e| subst_ident_expr(e, var, val)),
                span: *span,
            },
            Stmt::Break { expr, span } => Stmt::Break {
                expr: expr.as_ref().map(|e| subst_ident_expr(e, var, val)),
                span: *span,
            },
            Stmt::Continue { span } => Stmt::Continue { span: *span },
            Stmt::Expr {
                expr,
                has_semi,
                span,
            } => Stmt::Expr {
                expr: subst_ident_expr(expr, var, val),
                has_semi: *has_semi,
                span: *span,
            },
        });
    }
    Block {
        stmts,
        tail: blk
            .tail
            .as_ref()
            .map(|e| Box::new(subst_ident_expr(e, var, val))),
        span: blk.span,
    }
}

fn unroll_block(blk: &Block, consts: &HashMap<String, i64>) -> Result<Block, String> {
    let mut out_stmts = Vec::new();
    for s in &blk.stmts {
        match s {
            Stmt::Expr {
                expr:
                    Expr::ConstFor {
                        var,
                        start,
                        end,
                        inclusive,
                        body,
                        ..
                    },
                ..
            } => {
                let lo = eval_const_int(start, consts)?;
                let hi = eval_const_int(end, consts)?;
                let limit = if *inclusive { hi + 1 } else { hi };
                if limit - lo > 1024 {
                    return Err("const for iteration limit (1024) exceeded".to_string());
                }
                for i in lo..limit {
                    let b_sub = subst_ident_block(body, var, i);
                    let mut c2 = consts.clone();
                    c2.insert(var.clone(), i);
                    let unrolled = unroll_block(&b_sub, &c2)?;
                    out_stmts.extend(unrolled.stmts);
                    if let Some(t) = unrolled.tail {
                        out_stmts.push(Stmt::Expr {
                            span: t.span(),
                            expr: *t,
                            has_semi: true,
                        });
                    }
                }
            }
            Stmt::Expr {
                expr,
                has_semi,
                span,
            } => {
                out_stmts.push(Stmt::Expr {
                    expr: unroll_expr(expr, consts)?,
                    has_semi: *has_semi,
                    span: *span,
                });
            }
            Stmt::Let {
                name,
                ty,
                expr,
                span,
            } => out_stmts.push(Stmt::Let {
                name: name.clone(),
                ty: ty.clone(),
                expr: unroll_expr(expr, consts)?,
                span: *span,
            }),
            Stmt::Var {
                name,
                ty,
                expr,
                span,
            } => out_stmts.push(Stmt::Var {
                name: name.clone(),
                ty: ty.clone(),
                expr: unroll_expr(expr, consts)?,
                span: *span,
            }),
            Stmt::Defer { expr, span } => out_stmts.push(Stmt::Defer {
                expr: unroll_expr(expr, consts)?,
                span: *span,
            }),
            Stmt::Return { expr, span } => out_stmts.push(Stmt::Return {
                expr: match expr {
                    Some(e) => Some(unroll_expr(e, consts)?),
                    None => None,
                },
                span: *span,
            }),
            Stmt::Break { expr, span } => out_stmts.push(Stmt::Break {
                expr: match expr {
                    Some(e) => Some(unroll_expr(e, consts)?),
                    None => None,
                },
                span: *span,
            }),
            Stmt::Continue { span } => out_stmts.push(Stmt::Continue { span: *span }),
        }
    }
    let tail = match &blk.tail {
        Some(t) => Some(Box::new(unroll_expr(t, consts)?)),
        None => None,
    };
    Ok(Block {
        stmts: out_stmts,
        tail,
        span: blk.span,
    })
}

fn unroll_expr(expr: &Expr, consts: &HashMap<String, i64>) -> Result<Expr, String> {
    Ok(match expr {
        Expr::Block(b) => Expr::Block(unroll_block(b, consts)?),
        Expr::If {
            cond,
            then_blk,
            else_expr,
            span,
        } => Expr::If {
            cond: Box::new(unroll_expr(cond, consts)?),
            then_blk: unroll_block(then_blk, consts)?,
            else_expr: match else_expr {
                Some(e) => Some(Box::new(unroll_expr(e, consts)?)),
                None => None,
            },
            span: *span,
        },
        Expr::While { cond, body, span } => Expr::While {
            cond: Box::new(unroll_expr(cond, consts)?),
            body: unroll_block(body, consts)?,
            span: *span,
        },
        Expr::Loop { body, span } => Expr::Loop {
            body: unroll_block(body, consts)?,
            span: *span,
        },
        Expr::For {
            var,
            start,
            end,
            inclusive,
            body,
            span,
        } => Expr::For {
            var: var.clone(),
            start: Box::new(unroll_expr(start, consts)?),
            end: Box::new(unroll_expr(end, consts)?),
            inclusive: *inclusive,
            body: unroll_block(body, consts)?,
            span: *span,
        },
        Expr::ConstFor {
            var,
            start,
            end,
            inclusive,
            body,
            span,
        } => {
            let lo = eval_const_int(start, consts)?;
            let hi = eval_const_int(end, consts)?;
            let limit = if *inclusive { hi + 1 } else { hi };
            let mut stmts = Vec::new();
            for i in lo..limit {
                let b_sub = subst_ident_block(body, var, i);
                let mut c2 = consts.clone();
                c2.insert(var.clone(), i);
                let unrolled = unroll_block(&b_sub, &c2)?;
                stmts.extend(unrolled.stmts);
                if let Some(t) = unrolled.tail {
                    stmts.push(Stmt::Expr {
                        span: t.span(),
                        expr: *t,
                        has_semi: true,
                    });
                }
            }
            Expr::Block(Block {
                stmts,
                tail: None,
                span: *span,
            })
        }
        other => other.clone(),
    })
}

fn subst_type(ty: &Type, map: &HashMap<String, Type>) -> Type {
    match ty {
        Type::Named(n, args) if args.is_empty() => {
            if let Some(r) = map.get(n) {
                r.clone()
            } else {
                ty.clone()
            }
        }
        Type::Named(n, args) => Type::Named(
            n.clone(),
            args.iter().map(|a| subst_type(a, map)).collect(),
        ),
        Type::Array(t, n) => Type::Array(Box::new(subst_type(t, map)), *n),
        Type::Option(t) => Type::Option(Box::new(subst_type(t, map))),
        Type::Result(ok, err) => {
            Type::Result(Box::new(subst_type(ok, map)), Box::new(subst_type(err, map)))
        }
        Type::Leftover(t) => Type::Leftover(Box::new(subst_type(t, map))),
    }
}

fn mangle_name(base: &str, args: &[Type]) -> String {
    let parts: Vec<String> = args.iter().map(|t| t.mangle()).collect();
    format!("{}__{}", base, parts.join("_"))
}

fn rewrite_type_mono(
    ty: &mut Type,
    gen_structs: &HashMap<String, StructDecl>,
    gen_enums: &HashMap<String, EnumDecl>,
    spawned_structs: &mut HashSet<String>,
    spawned_enums: &mut HashSet<String>,
    pending: &mut Vec<TopItem>,
) {
    if let Type::Named(n, args) = ty.clone() {
        if !args.is_empty() {
            if let Some(sd) = gen_structs.get(&n) {
                if sd.type_params.len() == args.len() {
                    let mangled = mangle_name(&n, &args);
                    if spawned_structs.insert(mangled.clone()) {
                        let map: HashMap<String, Type> = sd
                            .type_params
                            .iter()
                            .cloned()
                            .zip(args.iter().cloned())
                            .collect();
                        let fields = sd
                            .fields
                            .iter()
                            .map(|f| FieldDecl {
                                vis: f.vis.clone(),
                                name: f.name.clone(),
                                ty: subst_type(&f.ty, &map),
                                span: f.span,
                            })
                            .collect();
                        pending.push(TopItem::Struct(StructDecl {
                            is_pub: sd.is_pub,
                            is_soa: sd.is_soa,
                            name: mangled.clone(),
                            type_params: vec![],
                            fields,
                            span: sd.span,
                        }));
                    }
                    *ty = Type::Named(mangled, vec![]);
                    return;
                }
            }
            if let Some(ed) = gen_enums.get(&n) {
                if ed.type_params.len() == args.len() {
                    let mangled = mangle_name(&n, &args);
                    if spawned_enums.insert(mangled.clone()) {
                        let map: HashMap<String, Type> = ed
                            .type_params
                            .iter()
                            .cloned()
                            .zip(args.iter().cloned())
                            .collect();
                        let variants = ed
                            .variants
                            .iter()
                            .map(|v| VariantDecl {
                                name: v.name.clone(),
                                fields: v.fields.iter().map(|ft| subst_type(ft, &map)).collect(),
                                span: v.span,
                            })
                            .collect();
                        pending.push(TopItem::Enum(EnumDecl {
                            is_pub: ed.is_pub,
                            name: mangled.clone(),
                            type_params: vec![],
                            variants,
                            span: ed.span,
                        }));
                    }
                    *ty = Type::Named(mangled, vec![]);
                    return;
                }
            }
        }
    }
}

fn rewrite_types_in_fn(
    f: &mut FnDecl,
    gen_structs: &HashMap<String, StructDecl>,
    gen_enums: &HashMap<String, EnumDecl>,
    spawned_structs: &mut HashSet<String>,
    spawned_enums: &mut HashSet<String>,
    pending: &mut Vec<TopItem>,
) {
    for p in &mut f.params {
        rewrite_type_mono(
            &mut p.ty,
            gen_structs,
            gen_enums,
            spawned_structs,
            spawned_enums,
            pending,
        );
    }
    rewrite_type_mono(
        &mut f.ret_ty,
        gen_structs,
        gen_enums,
        spawned_structs,
        spawned_enums,
        pending,
    );
}

#[allow(clippy::too_many_arguments)]
fn collect_instantiations_in_block(
    blk: &mut Block,
    gen_structs: &HashMap<String, StructDecl>,
    gen_enums: &HashMap<String, EnumDecl>,
    gen_fns: &HashMap<String, FnDecl>,
    spawned_structs: &mut HashSet<String>,
    spawned_enums: &mut HashSet<String>,
    spawned_fns: &mut HashSet<String>,
    pending: &mut Vec<TopItem>,
) -> Result<(), String> {
    for s in &mut blk.stmts {
        match s {
            Stmt::Let { ty, expr, .. } | Stmt::Var { ty, expr, .. } => {
                if let Some(t) = ty {
                    rewrite_type_mono(t, gen_structs, gen_enums, spawned_structs, spawned_enums, pending);
                }
                collect_instantiations_in_expr(
                    expr,
                    gen_structs,
                    gen_enums,
                    gen_fns,
                    spawned_structs,
                    spawned_enums,
                    spawned_fns,
                    pending,
                )?;
            }
            Stmt::Defer { expr, .. } | Stmt::Expr { expr, .. } => {
                collect_instantiations_in_expr(
                    expr,
                    gen_structs,
                    gen_enums,
                    gen_fns,
                    spawned_structs,
                    spawned_enums,
                    spawned_fns,
                    pending,
                )?;
            }
            Stmt::Return { expr: Some(e), .. } | Stmt::Break { expr: Some(e), .. } => {
                collect_instantiations_in_expr(
                    e,
                    gen_structs,
                    gen_enums,
                    gen_fns,
                    spawned_structs,
                    spawned_enums,
                    spawned_fns,
                    pending,
                )?;
            }
            _ => {}
        }
    }
    if let Some(t) = &mut blk.tail {
        collect_instantiations_in_expr(
            t,
            gen_structs,
            gen_enums,
            gen_fns,
            spawned_structs,
            spawned_enums,
            spawned_fns,
            pending,
        )?;
    }
    Ok(())
}

fn subst_types_in_expr(expr: &mut Expr, map: &HashMap<String, Type>) {
    match expr {
        Expr::Cast { expr, ty, .. } => {
            *ty = subst_type(ty, map);
            subst_types_in_expr(expr, map);
        }
        Expr::Binary { lhs, rhs, .. } => {
            subst_types_in_expr(lhs, map);
            subst_types_in_expr(rhs, map);
        }
        Expr::Unary { expr, .. } | Expr::Try { expr, .. } => subst_types_in_expr(expr, map),
        Expr::Assign { target, value, .. } => {
            subst_types_in_expr(target, map);
            subst_types_in_expr(value, map);
        }
        Expr::Call {
            callee,
            type_args,
            args,
            ..
        } => {
            subst_types_in_expr(callee, map);
            for t in type_args {
                *t = subst_type(t, map);
            }
            for a in args {
                subst_types_in_expr(&mut a.expr, map);
            }
        }
        Expr::StructLit {
            type_args, fields, ..
        } => {
            for t in type_args {
                *t = subst_type(t, map);
            }
            for (_, v) in fields {
                subst_types_in_expr(v, map);
            }
        }
        Expr::Block(b) => subst_types_in_block(b, map),
        Expr::If {
            cond,
            then_blk,
            else_expr,
            ..
        } => {
            subst_types_in_expr(cond, map);
            subst_types_in_block(then_blk, map);
            if let Some(e) = else_expr {
                subst_types_in_expr(e, map);
            }
        }
        Expr::While { cond, body, .. } => {
            subst_types_in_expr(cond, map);
            subst_types_in_block(body, map);
        }
        Expr::For {
            start, end, body, ..
        } => {
            subst_types_in_expr(start, map);
            subst_types_in_expr(end, map);
            subst_types_in_block(body, map);
        }
        _ => {}
    }
}

fn subst_types_in_block(blk: &mut Block, map: &HashMap<String, Type>) {
    for s in &mut blk.stmts {
        match s {
            Stmt::Let { ty, expr, .. } | Stmt::Var { ty, expr, .. } => {
                if let Some(t) = ty {
                    *t = subst_type(t, map);
                }
                subst_types_in_expr(expr, map);
            }
            Stmt::Defer { expr, .. } | Stmt::Expr { expr, .. } => subst_types_in_expr(expr, map),
            Stmt::Return { expr: Some(e), .. } | Stmt::Break { expr: Some(e), .. } => {
                subst_types_in_expr(e, map)
            }
            _ => {}
        }
    }
    if let Some(t) = &mut blk.tail {
        subst_types_in_expr(t, map);
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_instantiations_in_expr(
    expr: &mut Expr,
    gen_structs: &HashMap<String, StructDecl>,
    gen_enums: &HashMap<String, EnumDecl>,
    gen_fns: &HashMap<String, FnDecl>,
    spawned_structs: &mut HashSet<String>,
    spawned_enums: &mut HashSet<String>,
    spawned_fns: &mut HashSet<String>,
    pending: &mut Vec<TopItem>,
) -> Result<(), String> {
    match expr {
        Expr::Call {
            callee,
            type_args,
            args,
            ..
        } => {
            for a in args.iter_mut() {
                collect_instantiations_in_expr(
                    &mut a.expr,
                    gen_structs,
                    gen_enums,
                    gen_fns,
                    spawned_structs,
                    spawned_enums,
                    spawned_fns,
                    pending,
                )?;
            }
            if !type_args.is_empty() {
                if let Expr::Ident(fname, span) = callee.as_ref() {
                    if let Some(fd) = gen_fns.get(fname) {
                        if fd.type_params.len() == type_args.len() {
                            let mangled = mangle_name(fname, type_args);
                            if spawned_fns.insert(mangled.clone()) {
                                let map: HashMap<String, Type> = fd
                                    .type_params
                                    .iter()
                                    .cloned()
                                    .zip(type_args.iter().cloned())
                                    .collect();
                                let mut cloned = fd.clone();
                                cloned.name = mangled.clone();
                                cloned.type_params.clear();
                                for p in &mut cloned.params {
                                    p.ty = subst_type(&p.ty, &map);
                                }
                                cloned.ret_ty = subst_type(&cloned.ret_ty, &map);
                                subst_types_in_block(&mut cloned.body, &map);
                                pending.push(TopItem::Fn(cloned));
                            }
                            *callee = Box::new(Expr::Ident(mangled, *span));
                            type_args.clear();
                        }
                    }
                }
            }
        }
        Expr::StructLit {
            name, type_args, fields, ..
        } => {
            for (_, v) in fields.iter_mut() {
                collect_instantiations_in_expr(
                    v,
                    gen_structs,
                    gen_enums,
                    gen_fns,
                    spawned_structs,
                    spawned_enums,
                    spawned_fns,
                    pending,
                )?;
            }
            if !type_args.is_empty() {
                let mut t = Type::Named(name.clone(), type_args.clone());
                rewrite_type_mono(
                    &mut t,
                    gen_structs,
                    gen_enums,
                    spawned_structs,
                    spawned_enums,
                    pending,
                );
                if let Type::Named(m, _) = t {
                    *name = m;
                    type_args.clear();
                }
            }
        }
        Expr::Block(b) => collect_instantiations_in_block(
            b,
            gen_structs,
            gen_enums,
            gen_fns,
            spawned_structs,
            spawned_enums,
            spawned_fns,
            pending,
        )?,
        Expr::If {
            cond,
            then_blk,
            else_expr,
            ..
        } => {
            collect_instantiations_in_expr(
                cond,
                gen_structs,
                gen_enums,
                gen_fns,
                spawned_structs,
                spawned_enums,
                spawned_fns,
                pending,
            )?;
            collect_instantiations_in_block(
                then_blk,
                gen_structs,
                gen_enums,
                gen_fns,
                spawned_structs,
                spawned_enums,
                spawned_fns,
                pending,
            )?;
            if let Some(e) = else_expr {
                collect_instantiations_in_expr(
                    e,
                    gen_structs,
                    gen_enums,
                    gen_fns,
                    spawned_structs,
                    spawned_enums,
                    spawned_fns,
                    pending,
                )?;
            }
        }
        Expr::While { cond, body, .. } => {
            collect_instantiations_in_expr(
                cond,
                gen_structs,
                gen_enums,
                gen_fns,
                spawned_structs,
                spawned_enums,
                spawned_fns,
                pending,
            )?;
            collect_instantiations_in_block(
                body,
                gen_structs,
                gen_enums,
                gen_fns,
                spawned_structs,
                spawned_enums,
                spawned_fns,
                pending,
            )?;
        }
        Expr::For {
            start, end, body, ..
        } => {
            collect_instantiations_in_expr(
                start,
                gen_structs,
                gen_enums,
                gen_fns,
                spawned_structs,
                spawned_enums,
                spawned_fns,
                pending,
            )?;
            collect_instantiations_in_expr(
                end,
                gen_structs,
                gen_enums,
                gen_fns,
                spawned_structs,
                spawned_enums,
                spawned_fns,
                pending,
            )?;
            collect_instantiations_in_block(
                body,
                gen_structs,
                gen_enums,
                gen_fns,
                spawned_structs,
                spawned_enums,
                spawned_fns,
                pending,
            )?;
        }
        Expr::Loop { body, .. } => collect_instantiations_in_block(
            body,
            gen_structs,
            gen_enums,
            gen_fns,
            spawned_structs,
            spawned_enums,
            spawned_fns,
            pending,
        )?,
        Expr::Match { expr, arms, .. } => {
            collect_instantiations_in_expr(
                expr,
                gen_structs,
                gen_enums,
                gen_fns,
                spawned_structs,
                spawned_enums,
                spawned_fns,
                pending,
            )?;
            for a in arms {
                collect_instantiations_in_expr(
                    &mut a.body,
                    gen_structs,
                    gen_enums,
                    gen_fns,
                    spawned_structs,
                    spawned_enums,
                    spawned_fns,
                    pending,
                )?;
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_instantiations_in_expr(
                lhs,
                gen_structs,
                gen_enums,
                gen_fns,
                spawned_structs,
                spawned_enums,
                spawned_fns,
                pending,
            )?;
            collect_instantiations_in_expr(
                rhs,
                gen_structs,
                gen_enums,
                gen_fns,
                spawned_structs,
                spawned_enums,
                spawned_fns,
                pending,
            )?;
        }
        Expr::Assign { target, value, .. } => {
            collect_instantiations_in_expr(
                target,
                gen_structs,
                gen_enums,
                gen_fns,
                spawned_structs,
                spawned_enums,
                spawned_fns,
                pending,
            )?;
            collect_instantiations_in_expr(
                value,
                gen_structs,
                gen_enums,
                gen_fns,
                spawned_structs,
                spawned_enums,
                spawned_fns,
                pending,
            )?;
        }
        Expr::Unary { expr, .. } | Expr::Cast { expr, .. } | Expr::Try { expr, .. } => {
            collect_instantiations_in_expr(
                expr,
                gen_structs,
                gen_enums,
                gen_fns,
                spawned_structs,
                spawned_enums,
                spawned_fns,
                pending,
            )?;
        }
        Expr::Index { target, index, .. } => {
            collect_instantiations_in_expr(
                target,
                gen_structs,
                gen_enums,
                gen_fns,
                spawned_structs,
                spawned_enums,
                spawned_fns,
                pending,
            )?;
            collect_instantiations_in_expr(
                index,
                gen_structs,
                gen_enums,
                gen_fns,
                spawned_structs,
                spawned_enums,
                spawned_fns,
                pending,
            )?;
        }
        Expr::Field { target, .. } => {
            collect_instantiations_in_expr(
                target,
                gen_structs,
                gen_enums,
                gen_fns,
                spawned_structs,
                spawned_enums,
                spawned_fns,
                pending,
            )?;
        }
        _ => {}
    }
    Ok(())
}
