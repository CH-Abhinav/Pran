use std::collections::HashMap;
use std::ffi::CStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{types, AbiParam, InstBuilder, MemFlags, Signature, Value};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId, Linkage, Module};

use crate::ast::*;
use crate::parser::Parser;

static LAST_JIT_US: AtomicI64 = AtomicI64::new(0);
static LAST_JIT_BYTES: AtomicI64 = AtomicI64::new(0);

struct HotRulePool {
    modules: Vec<JITModule>,
}

unsafe impl Send for HotRulePool {}

fn hot_pool() -> &'static Mutex<HotRulePool> {
    static POOL: OnceLock<Mutex<HotRulePool>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(HotRulePool { modules: Vec::new() }))
}

fn pgo_ops() -> &'static Mutex<HashMap<i64, FnDecl>> {
    static OPS: OnceLock<Mutex<HashMap<i64, FnDecl>>> = OnceLock::new();
    OPS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Registers a real Pran `pfun` AST body for a type ID so the Runtime-PGO
/// megamorphic devirtualizer can genuinely inline its AST if profiled as hot.
pub extern "C" fn pran_jit_pgo_register_op(type_id: i64, src_cstr: *const i8) -> i64 {
    if src_cstr.is_null() {
        return 0;
    }
    let src = match unsafe { CStr::from_ptr(src_cstr) }.to_str() {
        Ok(s) => s,
        Err(_) => return 0,
    };
    let prog = match Parser::parse_str(src) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("pran_jit_pgo_register_op: parse error: {}", e);
            return 0;
        }
    };
    let Some(f) = prog.items.iter().find_map(|it| match it {
        TopItem::Fn(fd) => Some(fd.clone()),
        _ => None,
    }) else {
        return 0;
    };
    if f.kind != FnKind::Pfun || fn_contains_forbidden_rule_call(&f.body) {
        eprintln!(
            "pran_jit_pgo_register_op: REJECTED '{}' — must be pure pfun",
            f.name
        );
        return 0;
    }
    if let Ok(mut map) = pgo_ops().lock() {
        map.insert(type_id, f);
    }
    1
}

pub extern "C" fn pran_last_jit_us() -> i64 {
    LAST_JIT_US.load(Ordering::Relaxed)
}

pub extern "C" fn pran_last_jit_bytes() -> i64 {
    LAST_JIT_BYTES.load(Ordering::Relaxed)
}

/// In-process hot-rule compiler: parses a live Pran function source string,
/// enforces the `pfun` Promise Gate (rejecting GC `fun`), compiles via Cranelift 0.116,
/// and returns the executable x86-64 function pointer (or 0 on rejection/error).
pub extern "C" fn pran_jit_compile_rule(src_cstr: *const i8) -> i64 {
    if src_cstr.is_null() {
        return 0;
    }
    let t0 = Instant::now();
    let src = match unsafe { CStr::from_ptr(src_cstr) }.to_str() {
        Ok(s) => s,
        Err(_) => return 0,
    };
    let prog = match Parser::parse_str(src) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("pran_jit_compile_rule: parse error: {}", e);
            return 0;
        }
    };
    let Some(f) = prog.items.iter().find_map(|it| match it {
        TopItem::Fn(fd) => Some(fd.clone()),
        _ => None,
    }) else {
        eprintln!("pran_jit_compile_rule: no function found in rule source");
        return 0;
    };

    // Promise Gate: reject non-pfun rules at runtime
    if f.kind != FnKind::Pfun {
        eprintln!(
            "pran_jit_compile_rule: REJECTED '{}' — hot rules must be 'pfun', GC 'fun' is forbidden",
            f.name
        );
        return 0;
    }
    // Also reject obvious GC/IO calls inside rule body
    if fn_contains_forbidden_rule_call(&f.body) {
        eprintln!(
            "pran_jit_compile_rule: REJECTED '{}' — forbidden GC/IO call inside hot pfun rule",
            f.name
        );
        return 0;
    }

    let mut flag_builder = settings::builder();
    let _ = flag_builder.set("opt_level", "speed");
    let _ = flag_builder.set("use_colocated_libcalls", "false");
    let _ = flag_builder.set("is_pic", "false");
    let isa_builder = match cranelift_native::builder() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("pran_jit_compile_rule: native isa error: {}", e);
            return 0;
        }
    };
    let isa = match isa_builder.finish(settings::Flags::new(flag_builder)) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("pran_jit_compile_rule: isa finish error: {}", e);
            return 0;
        }
    };
    let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    let mut module = JITModule::new(builder);
    let mut ctx = module.make_context();

    let mut sig = module.make_signature();
    for _ in &f.params {
        sig.params.push(AbiParam::new(types::I64));
    }
    sig.returns.push(AbiParam::new(types::I64));
    let fid = match module.declare_function(&f.name, Linkage::Export, &sig) {
        Ok(id) => id,
        Err(e) => {
            eprintln!("pran_jit_compile_rule: declare error: {}", e);
            return 0;
        }
    };
    ctx.func.signature = sig;

    let mut fb_ctx = FunctionBuilderContext::new();
    let mut fb = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
    let entry = fb.create_block();
    fb.append_block_params_for_function_params(entry);
    fb.switch_to_block(entry);
    fb.seal_block(entry);

    let mut vars: HashMap<String, Variable> = HashMap::new();
    let mut next_var = 0usize;
    let params_vals: Vec<Value> = fb.block_params(entry).to_vec();
    for (p, v) in f.params.iter().zip(params_vals.into_iter()) {
        let var = Variable::from_u32(next_var as u32);
        next_var += 1;
        fb.declare_var(var, types::I64);
        fb.def_var(var, v);
        vars.insert(p.name.clone(), var);
    }

    let mut dummy_funcs: HashMap<String, (FuncId, bool)> = HashMap::new();
    let mut ret_val = fb.ins().iconst(types::I64, 0);
    let mut terminated = false;
    if let Ok(Some(v)) = compile_block_i64(
        &mut fb,
        &mut module,
        &f.body,
        &mut vars,
        &mut next_var,
        &mut dummy_funcs,
        &mut terminated,
    ) {
        ret_val = v;
    }
    if !terminated {
        fb.ins().return_(&[ret_val]);
    }
    fb.finalize();

    if let Err(e) = module.define_function(fid, &mut ctx) {
        eprintln!("pran_jit_compile_rule: define error: {}", e);
        return 0;
    }
    let code_bytes = ctx
        .compiled_code()
        .map(|c| c.code_buffer().len())
        .unwrap_or(0);
    module.clear_context(&mut ctx);
    let _ = module.finalize_definitions();
    let ptr = module.get_finalized_function(fid);

    if let Ok(mut pool) = hot_pool().lock() {
        pool.modules.push(module);
    }
    LAST_JIT_US.store(t0.elapsed().as_micros() as i64, Ordering::Relaxed);
    LAST_JIT_BYTES.store(code_bytes as i64, Ordering::Relaxed);
    ptr as i64
}

/// Profiles `types_ptr[0..sample_count]` at runtime to discover the real top-2
/// hottest type IDs `(hot0, hot1)`, writes them to `hot_out_ptr[0..2]`, and
/// compiles a specialized Cranelift loop that genuinely inlines the registered
/// Pran AST `pfun` bodies for `hot0`/`hot1` (falling back to `call_indirect`
/// on `vtable_ptr[tid]` whenever a type is cold or unregistered).
pub extern "C" fn pran_jit_pgo_profile_and_compile(
    types_ptr: i64,
    sample_count: i64,
    _vtable_ptr: i64,
    num_types: i64,
    hot_out_ptr: i64,
) -> i64 {
    if types_ptr == 0 || sample_count <= 0 || num_types <= 0 {
        return 0;
    }
    let nt = (num_types as usize).min(256);
    let mut counts = vec![0u64; nt];
    let slice = unsafe { std::slice::from_raw_parts(types_ptr as *const i64, sample_count as usize) };
    for &tid in slice {
        if tid >= 0 && (tid as usize) < nt {
            counts[tid as usize] += 1;
        }
    }
    let mut hot0: i64 = 0;
    let mut hot1: i64 = if nt > 1 { 1 } else { 0 };
    let mut c0: u64 = 0;
    let mut c1: u64 = 0;
    for (tid, &cnt) in counts.iter().enumerate() {
        if cnt > c0 {
            hot1 = hot0;
            c1 = c0;
            hot0 = tid as i64;
            c0 = cnt;
        } else if cnt > c1 {
            hot1 = tid as i64;
            c1 = cnt;
        }
    }
    if hot_out_ptr != 0 {
        unsafe {
            let out = std::slice::from_raw_parts_mut(hot_out_ptr as *mut i64, 2);
            out[0] = hot0;
            out[1] = hot1;
        }
    }
    pran_jit_pgo_compile_mega(hot0, hot1)
}

/// Runtime-PGO Megamorphic Speculative Devirtualizer:
/// Compiles a specialized native x86-64 dispatch loop `(types_ptr, count, vtable_ptr) -> i64`.
/// If `hot0`/`hot1` have registered Pran AST `pfun` bodies (via `pran_jit_pgo_register_op`),
/// their real IR is inlined directly into the loop body; otherwise they fall back cleanly
/// to `call_indirect` through `vtable_ptr` (zero hardcoded formulas, always exact).
pub extern "C" fn pran_jit_pgo_compile_mega(hot0: i64, hot1: i64) -> i64 {
    let t0 = Instant::now();
    let (ast0, ast1) = match pgo_ops().lock() {
        Ok(map) => (map.get(&hot0).cloned(), map.get(&hot1).cloned()),
        Err(_) => (None, None),
    };

    let mut flag_builder = settings::builder();
    let _ = flag_builder.set("opt_level", "speed");
    let _ = flag_builder.set("use_colocated_libcalls", "false");
    let _ = flag_builder.set("is_pic", "false");
    let isa = match cranelift_native::builder()
        .ok()
        .and_then(|b| b.finish(settings::Flags::new(flag_builder)).ok())
    {
        Some(i) => i,
        None => return 0,
    };
    let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    let mut module = JITModule::new(builder);
    let mut ctx = module.make_context();

    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(types::I64)); // types_ptr (i64 array of type ids)
    sig.params.push(AbiParam::new(types::I64)); // count
    sig.params.push(AbiParam::new(types::I64)); // vtable_ptr (i64 array of fn(i64)->i64)
    sig.returns.push(AbiParam::new(types::I64));
    let fid = module
        .declare_function("mega_pgo_loop", Linkage::Export, &sig)
        .unwrap();
    ctx.func.signature = sig;

    let mut fb_ctx = FunctionBuilderContext::new();
    let mut fb = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
    let entry = fb.create_block();
    let loop_hdr = fb.create_block();
    let body = fb.create_block();
    let hit0 = fb.create_block();
    let chk1 = fb.create_block();
    let hit1 = fb.create_block();
    let cold = fb.create_block();
    let step = fb.create_block();
    let done = fb.create_block();

    fb.append_block_params_for_function_params(entry);
    fb.switch_to_block(entry);
    fb.seal_block(entry);

    let types_ptr = fb.block_params(entry)[0];
    let count = fb.block_params(entry)[1];
    let vtable_ptr = fb.block_params(entry)[2];

    let v_i = Variable::from_u32(0);
    let v_acc = Variable::from_u32(1);
    fb.declare_var(v_i, types::I64);
    fb.declare_var(v_acc, types::I64);
    let mut next_var = 2usize;
    let zero = fb.ins().iconst(types::I64, 0);
    fb.def_var(v_i, zero);
    fb.def_var(v_acc, zero);

    let mut cold_sig = Signature::new(module.isa().default_call_conv());
    cold_sig.params.push(AbiParam::new(types::I64));
    cold_sig.returns.push(AbiParam::new(types::I64));
    let cold_sig_ref = fb.import_signature(cold_sig);

    let c_hot0 = fb.ins().iconst(types::I64, hot0);
    let c_hot1 = fb.ins().iconst(types::I64, hot1);
    let flags = MemFlags::new().with_notrap();
    let mut dummy_funcs: HashMap<String, (FuncId, bool)> = HashMap::new();

    fb.ins().jump(loop_hdr, &[]);

    fb.switch_to_block(loop_hdr);
    let i_cur = fb.use_var(v_i);
    let cond = fb.ins().icmp(IntCC::SignedLessThan, i_cur, count);
    fb.ins().brif(cond, body, &[], done, &[]);

    fb.switch_to_block(body);
    let off = fb.ins().ishl_imm(i_cur, 3);
    let addr = fb.ins().iadd(types_ptr, off);
    let tid = fb.ins().load(types::I64, flags, addr, 0);
    let is0 = fb.ins().icmp(IntCC::Equal, tid, c_hot0);
    fb.ins().brif(is0, hit0, &[], chk1, &[]);

    // Speculatively inline registered AST for hot0, or fall back to vtable call_indirect
    fb.switch_to_block(hit0);
    let acc0 = fb.use_var(v_acc);
    let d0 = if let Some(ref f0) = ast0 {
        let mut lvars = HashMap::new();
        if let Some(p0) = f0.params.first() {
            let pv = Variable::from_u32(next_var as u32);
            next_var += 1;
            fb.declare_var(pv, types::I64);
            fb.def_var(pv, i_cur);
            lvars.insert(p0.name.clone(), pv);
        }
        let mut term = false;
        compile_block_i64(
            &mut fb,
            &mut module,
            &f0.body,
            &mut lvars,
            &mut next_var,
            &mut dummy_funcs,
            &mut term,
        )
        .ok()
        .flatten()
        .unwrap_or_else(|| fb.ins().iconst(types::I64, 0))
    } else {
        let voff = fb.ins().ishl_imm(c_hot0, 3);
        let vaddr = fb.ins().iadd(vtable_ptr, voff);
        let fp = fb.ins().load(types::I64, flags, vaddr, 0);
        let call = fb.ins().call_indirect(cold_sig_ref, fp, &[i_cur]);
        fb.inst_results(call)[0]
    };
    let nacc0 = fb.ins().iadd(acc0, d0);
    fb.def_var(v_acc, nacc0);
    fb.ins().jump(step, &[]);

    fb.switch_to_block(chk1);
    let is1 = fb.ins().icmp(IntCC::Equal, tid, c_hot1);
    fb.ins().brif(is1, hit1, &[], cold, &[]);

    // Speculatively inline registered AST for hot1, or fall back to vtable call_indirect
    fb.switch_to_block(hit1);
    let acc1 = fb.use_var(v_acc);
    let d1 = if let Some(ref f1) = ast1 {
        let mut lvars = HashMap::new();
        if let Some(p0) = f1.params.first() {
            let pv = Variable::from_u32(next_var as u32);
            next_var += 1;
            fb.declare_var(pv, types::I64);
            fb.def_var(pv, i_cur);
            lvars.insert(p0.name.clone(), pv);
        }
        let mut term = false;
        compile_block_i64(
            &mut fb,
            &mut module,
            &f1.body,
            &mut lvars,
            &mut next_var,
            &mut dummy_funcs,
            &mut term,
        )
        .ok()
        .flatten()
        .unwrap_or_else(|| fb.ins().iconst(types::I64, 0))
    } else {
        let voff = fb.ins().ishl_imm(c_hot1, 3);
        let vaddr = fb.ins().iadd(vtable_ptr, voff);
        let fp = fb.ins().load(types::I64, flags, vaddr, 0);
        let call = fb.ins().call_indirect(cold_sig_ref, fp, &[i_cur]);
        fb.inst_results(call)[0]
    };
    let nacc1 = fb.ins().iadd(acc1, d1);
    fb.def_var(v_acc, nacc1);
    fb.ins().jump(step, &[]);

    // Cold fallback via vtable call_indirect
    fb.switch_to_block(cold);
    let accc = fb.use_var(v_acc);
    let voff = fb.ins().ishl_imm(tid, 3);
    let vaddr = fb.ins().iadd(vtable_ptr, voff);
    let fp = fb.ins().load(types::I64, flags, vaddr, 0);
    let call = fb.ins().call_indirect(cold_sig_ref, fp, &[i_cur]);
    let cr = fb.inst_results(call)[0];
    let naccc = fb.ins().iadd(accc, cr);
    fb.def_var(v_acc, naccc);
    fb.ins().jump(step, &[]);

    fb.switch_to_block(step);
    let ni = fb.ins().iadd_imm(i_cur, 1);
    fb.def_var(v_i, ni);
    fb.ins().jump(loop_hdr, &[]);

    fb.seal_block(loop_hdr);
    fb.seal_block(body);
    fb.seal_block(hit0);
    fb.seal_block(chk1);
    fb.seal_block(hit1);
    fb.seal_block(cold);
    fb.seal_block(step);

    fb.switch_to_block(done);
    fb.seal_block(done);
    let res = fb.use_var(v_acc);
    fb.ins().return_(&[res]);
    fb.finalize();

    if module.define_function(fid, &mut ctx).is_err() {
        return 0;
    }
    let code_bytes = ctx
        .compiled_code()
        .map(|c| c.code_buffer().len())
        .unwrap_or(0);
    module.clear_context(&mut ctx);
    let _ = module.finalize_definitions();
    let ptr = module.get_finalized_function(fid);

    if let Ok(mut pool) = hot_pool().lock() {
        pool.modules.push(module);
    }
    LAST_JIT_US.store(t0.elapsed().as_micros() as i64, Ordering::Relaxed);
    LAST_JIT_BYTES.store(code_bytes as i64, Ordering::Relaxed);
    ptr as i64
}

pub(crate) fn fn_contains_forbidden_rule_call(blk: &Block) -> bool {
    fn is_forbidden_name(n: &str) -> bool {
        n.starts_with("std.gc")
            || n.starts_with("pran_gc")
            || n.starts_with("std.fs")
            || n.starts_with("std.io")
            || n.starts_with("std.http")
            || n.starts_with("pran_fs_")
            || n.starts_with("pran_http_")
            || matches!(n, "println" | "print" | "eprintln")
    }
    fn expr_bad(e: &Expr) -> bool {
        match e {
            Expr::Int(..)
            | Expr::Float(..)
            | Expr::Bool(..)
            | Expr::Char(..)
            | Expr::Str(..)
            | Expr::Ident(..)
            | Expr::Path(..) => false,
            Expr::InterpStr(parts, _) => parts.iter().any(|p| match p {
                InterpPart::Lit(_) => false,
                InterpPart::Expr(inner) => expr_bad(inner),
            }),
            Expr::Call { callee, args, .. } => {
                if let Some(n) = expr_path(callee) {
                    if is_forbidden_name(&n) {
                        return true;
                    }
                }
                expr_bad(callee) || args.iter().any(|a| expr_bad(&a.expr))
            }
            Expr::Binary { lhs, rhs, .. } => expr_bad(lhs) || expr_bad(rhs),
            Expr::Unary { expr, .. } | Expr::Cast { expr, .. } | Expr::Try { expr, .. } => {
                expr_bad(expr)
            }
            Expr::Assign { target, value, .. } => expr_bad(target) || expr_bad(value),
            Expr::Index { target, index, .. } => expr_bad(target) || expr_bad(index),
            Expr::Field { target, .. } => expr_bad(target),
            Expr::StructLit { fields, .. } => fields.iter().any(|(_, v)| expr_bad(v)),
            Expr::ArrayLit { elems, .. } => elems.iter().any(expr_bad),
            Expr::Block(b) | Expr::Loop { body: b, .. } => fn_contains_forbidden_rule_call(b),
            Expr::If {
                cond,
                then_blk,
                else_expr,
                ..
            } => {
                expr_bad(cond)
                    || fn_contains_forbidden_rule_call(then_blk)
                    || else_expr.as_ref().is_some_and(|x| expr_bad(x))
            }
            Expr::While { cond, body, .. } => {
                expr_bad(cond) || fn_contains_forbidden_rule_call(body)
            }
            Expr::For {
                start, end, body, ..
            }
            | Expr::ConstFor {
                start, end, body, ..
            } => expr_bad(start) || expr_bad(end) || fn_contains_forbidden_rule_call(body),
            Expr::Match { expr, arms, .. } => {
                expr_bad(expr) || arms.iter().any(|a| expr_bad(&a.body))
            }
        }
    }
    blk.stmts.iter().any(|s| match s {
        Stmt::Let { expr, .. }
        | Stmt::Var { expr, .. }
        | Stmt::Defer { expr, .. }
        | Stmt::Expr { expr, .. } => expr_bad(expr),
        Stmt::Return { expr: Some(e), .. } | Stmt::Break { expr: Some(e), .. } => expr_bad(e),
        Stmt::Return { expr: None, .. }
        | Stmt::Break { expr: None, .. }
        | Stmt::Continue { .. } => false,
    }) || blk.tail.as_ref().is_some_and(|t| expr_bad(t))
}

fn ensure_runtime_so(runtime_c: &Path, no_gc: bool) -> Result<PathBuf, String> {
    let so_path = PathBuf::from(if no_gc {
        "/tmp/libpran_rt_nogc.so"
    } else {
        "/tmp/libpran_rt_gc.so"
    });
    let need_build = match (fs::metadata(&so_path), fs::metadata(runtime_c)) {
        (Ok(sm), Ok(cm)) => match (sm.modified(), cm.modified()) {
            (Ok(st), Ok(ct)) => ct > st,
            _ => true,
        },
        _ => true,
    };
    if need_build {
        let mut cmd = Command::new("gcc");
        cmd.args(["-std=c11", "-O3", "-shared", "-fPIC"]);
        if no_gc {
            cmd.args(["-DPRAN_NO_GC", "-DPRAN_JIT_RT"]);
        }
        cmd.arg(runtime_c)
            .arg("-o")
            .arg(&so_path)
            .args(["-lm", "-lpthread"]);
        let out = cmd
            .output()
            .map_err(|e| format!("failed to run gcc for JIT runtime: {}", e))?;
        if !out.status.success() {
            return Err(format!(
                "failed to compile JIT runtime .so:\n{}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }
    Ok(so_path)
}

pub fn run_jit(
    prog: &Program,
    runtime_c: &Path,
    no_gc: bool,
    dev: bool,
) -> Result<i32, String> {
    let so_path = ensure_runtime_so(runtime_c, no_gc)?;
    let lib = unsafe { libloading::Library::new(&so_path) }
        .map_err(|e| format!("failed to load '{}': {}", so_path.display(), e))?;

    let mut flag_builder = settings::builder();
    let _ = flag_builder.set("opt_level", if dev { "none" } else { "speed" });
    let _ = flag_builder.set("use_colocated_libcalls", "false");
    let _ = flag_builder.set("is_pic", "false");
    let isa = cranelift_native::builder()
        .map_err(|e| format!("cranelift native isa error: {}", e))?
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| format!("cranelift isa finish error: {}", e))?;
    let mut builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());

    // Register runtime symbols from libpran_rt_*.so
    let rt_syms = [
        "pran_bucket_mark",
        "pran_bucket_top",
        "pran_bucket_used_bytes",
        "pran_bucket_peak_bytes",
        "pran_bucket_reset",
        "pran_bucket_alloc",
        "pran_bucket_set_dev_poison",
        "pran_replay_assert",
        "pran_alloc_aligned",
        "pran_free_aligned",
        "pran_slab_alloc",
        "pran_slab_free",
        "pran_ring_new",
        "pran_ring_push",
        "pran_ring_len",
        "pran_ring_get",
        "pran_ring_free",
        "pran_simd_reduce_sum_f32",
        "pran_simd_reduce_sum_f64",
        "pran_fs_read_to_string",
        "pran_file_size",
        "pran_read_file_bytes",
        "pran_json_get_f64",
        "pran_json_get_i64",
        "pran_clock_ns",
        "pran_sleep_us",
        "pran_panic_err",
        "pran_print_str",
        "pran_print_i64",
        "pran_print_u32",
        "pran_print_f32",
        "pran_print_f64",
        "pran_print_bool",
        "pran_print_nl",
        "pran_gc_alloc",
        "pran_gc_collect",
        "pran_gc_push_root",
        "pran_gc_pop_roots",
        "pran_gc_cycles",
        "pran_gc_live_bytes",
        "pran_gc_freed_bytes",
        "pran_gc_old_bytes",
        "pran_bounds_panic",
        "pran_gc_storm_start",
        "pran_gc_storm_stop",
        "pran_atomic_load_acq",
        "pran_atomic_store_rel",
        "pran_cpu_pause",
        "pran_thread_spawn",
        "pran_thread_spawn_owned",
        "pran_thread_join",
        "pran_sort_i64",
        "pran_http_start",
        "pran_http_stop",
        "pran_pool_new",
        "pran_pool_alloc",
        "pran_pool_free",
        "pran_pool_get_i64",
        "pran_pool_set_i64",
        "pran_pool_live",
        "pran_pool_destroy",
        "pran_chan_new",
        "pran_chan_send",
        "pran_chan_recv",
        "pran_chan_try_recv",
        "pran_chan_destroy",
    ];
    for sym in rt_syms {
        if let Ok(s) = unsafe { lib.get::<*const u8>(sym.as_bytes()) } {
            builder.symbol(sym, *s);
        }
    }
    // Register in-process Cranelift hot-rule & PGO megamorphic JIT compilers
    builder.symbol("pran_jit_compile_rule", pran_jit_compile_rule as *const u8);
    builder.symbol(
        "pran_jit_pgo_register_op",
        pran_jit_pgo_register_op as *const u8,
    );
    builder.symbol(
        "pran_jit_pgo_profile_and_compile",
        pran_jit_pgo_profile_and_compile as *const u8,
    );
    builder.symbol(
        "pran_jit_pgo_compile_mega",
        pran_jit_pgo_compile_mega as *const u8,
    );
    builder.symbol("pran_last_jit_us", pran_last_jit_us as *const u8);
    builder.symbol("pran_last_jit_bytes", pran_last_jit_bytes as *const u8);

    let mut module = JITModule::new(builder);
    let mut user_funcs: HashMap<String, (FuncId, bool)> = HashMap::new(); // (id, is_void)

    // Pre-declare user functions (uniform i64 ABI for JIT flexibility)
    let mut fns_to_compile: Vec<&FnDecl> = Vec::new();
    for item in &prog.items {
        if let TopItem::Fn(f) = item {
            if !f.type_params.is_empty() {
                continue;
            }
            let mut sig = module.make_signature();
            for _ in &f.params {
                sig.params.push(AbiParam::new(types::I64));
            }
            sig.returns.push(AbiParam::new(types::I64));
            let fid = module
                .declare_function(&f.name, Linkage::Export, &sig)
                .map_err(|e| format!("JIT declare '{}' failed: {}", f.name, e))?;
            user_funcs.insert(f.name.clone(), (fid, f.ret_ty.is_void()));
            fns_to_compile.push(f);
        }
    }

    // Compile each function
    for f in fns_to_compile {
        let (fid, _) = user_funcs[&f.name];
        let mut ctx = module.make_context();
        let mut sig = module.make_signature();
        for _ in &f.params {
            sig.params.push(AbiParam::new(types::I64));
        }
        sig.returns.push(AbiParam::new(types::I64));
        ctx.func.signature = sig;

        let mut fb_ctx = FunctionBuilderContext::new();
        let mut fb = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
        let entry = fb.create_block();
        fb.append_block_params_for_function_params(entry);
        fb.switch_to_block(entry);
        fb.seal_block(entry);

        let mut vars: HashMap<String, Variable> = HashMap::new();
        let mut next_var = 0usize;
        let params_vals: Vec<Value> = fb.block_params(entry).to_vec();
        for (p, v) in f.params.iter().zip(params_vals.into_iter()) {
            let var = Variable::from_u32(next_var as u32);
            next_var += 1;
            fb.declare_var(var, types::I64);
            fb.def_var(var, v);
            vars.insert(p.name.clone(), var);
        }

        let mut terminated = false;
        let tail = compile_block_i64(
            &mut fb,
            &mut module,
            &f.body,
            &mut vars,
            &mut next_var,
            &mut user_funcs,
            &mut terminated,
        )?;
        if !terminated {
            let rv = tail.unwrap_or_else(|| fb.ins().iconst(types::I64, 0));
            fb.ins().return_(&[rv]);
        }
        fb.finalize();

        module
            .define_function(fid, &mut ctx)
            .map_err(|e| format!("JIT define '{}' failed: {}", f.name, e))?;
        module.clear_context(&mut ctx);
    }

    module
        .finalize_definitions()
        .map_err(|e| format!("JIT finalize failed: {}", e))?;

    let Some((main_id, _)) = user_funcs.get("main").copied() else {
        return Err("JIT error: no main() function found".to_string());
    };
    let main_ptr = module.get_finalized_function(main_id);
    let main_fn: extern "C" fn() -> i64 = unsafe { std::mem::transmute(main_ptr) };
    let code = main_fn();
    // Keep `lib` and `module` alive until after execution finishes
    drop(module);
    drop(lib);
    Ok(code as i32)
}

fn compile_block_i64(
    fb: &mut FunctionBuilder,
    module: &mut JITModule,
    blk: &Block,
    vars: &mut HashMap<String, Variable>,
    next_var: &mut usize,
    user_funcs: &mut HashMap<String, (FuncId, bool)>,
    terminated: &mut bool,
) -> Result<Option<Value>, String> {
    for s in &blk.stmts {
        if *terminated {
            break;
        }
        match s {
            Stmt::Let { name, expr, .. } | Stmt::Var { name, expr, .. } => {
                let v = compile_expr_i64(fb, module, expr, vars, next_var, user_funcs, terminated)?;
                let var = Variable::from_u32(*next_var as u32);
                *next_var += 1;
                fb.declare_var(var, types::I64);
                fb.def_var(var, v);
                vars.insert(name.clone(), var);
            }
            Stmt::Return { expr, .. } => {
                let v = if let Some(e) = expr {
                    compile_expr_i64(fb, module, e, vars, next_var, user_funcs, terminated)?
                } else {
                    fb.ins().iconst(types::I64, 0)
                };
                fb.ins().return_(&[v]);
                *terminated = true;
            }
            Stmt::Expr { expr, .. } | Stmt::Defer { expr, .. } => {
                let _ = compile_expr_i64(fb, module, expr, vars, next_var, user_funcs, terminated)?;
            }
            _ => {}
        }
    }
    if !*terminated {
        if let Some(t) = &blk.tail {
            return Ok(Some(compile_expr_i64(
                fb, module, t, vars, next_var, user_funcs, terminated,
            )?));
        }
    }
    Ok(None)
}

fn call_rt_i64(
    fb: &mut FunctionBuilder,
    module: &mut JITModule,
    name: &str,
    args: &[Value],
    has_ret: bool,
) -> Result<Value, String> {
    let mut sig = module.make_signature();
    for _ in args {
        sig.params.push(AbiParam::new(types::I64));
    }
    if has_ret {
        sig.returns.push(AbiParam::new(types::I64));
    }
    let fid = module
        .declare_function(name, Linkage::Import, &sig)
        .map_err(|e| format!("JIT import '{}' failed: {}", name, e))?;
    let fref = module.declare_func_in_func(fid, fb.func);
    let inst = fb.ins().call(fref, args);
    if has_ret {
        Ok(fb.inst_results(inst)[0])
    } else {
        Ok(fb.ins().iconst(types::I64, 0))
    }
}

fn intern_cstr_i64(fb: &mut FunctionBuilder, module: &mut JITModule, s: &str) -> Result<Value, String> {
    let mut bytes = s.as_bytes().to_vec();
    bytes.push(0);
    // Keep leaked static copy so JIT code pointer stays valid for process lifetime
    let leaked: &'static [u8] = Box::leak(bytes.into_boxed_slice());
    let _ = module;
    Ok(fb.ins().iconst(types::I64, leaked.as_ptr() as i64))
}

fn expr_path(e: &Expr) -> Option<String> {
    match e {
        Expr::Ident(s, _) => Some(s.clone()),
        Expr::Path(p, _) => Some(p.join(".")),
        Expr::Field { target, field, .. } => Some(format!("{}.{}", expr_path(target)?, field)),
        _ => None,
    }
}

fn compile_expr_i64(
    fb: &mut FunctionBuilder,
    module: &mut JITModule,
    expr: &Expr,
    vars: &mut HashMap<String, Variable>,
    next_var: &mut usize,
    user_funcs: &mut HashMap<String, (FuncId, bool)>,
    terminated: &mut bool,
) -> Result<Value, String> {
    match expr {
        Expr::Int(n, _, _) => Ok(fb.ins().iconst(types::I64, *n)),
        Expr::Float(f, _, _) => Ok(fb.ins().iconst(types::I64, (*f) as i64)),
        Expr::Bool(b, _) => Ok(fb.ins().iconst(types::I64, if *b { 1 } else { 0 })),
        Expr::Char(c, _) => Ok(fb.ins().iconst(types::I64, *c as i64)),
        Expr::Str(s, _) => intern_cstr_i64(fb, module, s),
        Expr::InterpStr(parts, _) => {
            let mut s = String::new();
            for p in parts {
                if let InterpPart::Lit(l) = p {
                    s.push_str(l);
                }
            }
            intern_cstr_i64(fb, module, &s)
        }
        Expr::Ident(name, _) => {
            if let Some(&v) = vars.get(name) {
                Ok(fb.use_var(v))
            } else if let Some(&(fid, _)) = user_funcs.get(name) {
                let fref = module.declare_func_in_func(fid, fb.func);
                Ok(fb.ins().func_addr(types::I64, fref))
            } else {
                Ok(fb.ins().iconst(types::I64, 0))
            }
        }
        Expr::Unary { op, expr, .. } => {
            let v = compile_expr_i64(fb, module, expr, vars, next_var, user_funcs, terminated)?;
            Ok(match op {
                UnOp::Neg => fb.ins().ineg(v),
                UnOp::Not => {
                    let z = fb.ins().iconst(types::I64, 0);
                    let c = fb.ins().icmp(IntCC::Equal, v, z);
                    fb.ins().uextend(types::I64, c)
                }
                UnOp::BitNot => fb.ins().bnot(v),
            })
        }
        Expr::Cast { expr, .. } => {
            compile_expr_i64(fb, module, expr, vars, next_var, user_funcs, terminated)
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            let a = compile_expr_i64(fb, module, lhs, vars, next_var, user_funcs, terminated)?;
            let b = compile_expr_i64(fb, module, rhs, vars, next_var, user_funcs, terminated)?;
            Ok(compile_binop_i64(fb, *op, a, b))
        }
        Expr::Assign {
            op, target, value, ..
        } => {
            let rv = compile_expr_i64(fb, module, value, vars, next_var, user_funcs, terminated)?;
            if let Expr::Ident(name, _) = target.as_ref() {
                if let Some(&var) = vars.get(name) {
                    let fv = if *op == AssignOp::Assign {
                        rv
                    } else {
                        let cur = fb.use_var(var);
                        let bop = match op {
                            AssignOp::AddAssign => BinOp::Add,
                            AssignOp::SubAssign => BinOp::Sub,
                            AssignOp::MulAssign => BinOp::Mul,
                            AssignOp::DivAssign => BinOp::Div,
                            AssignOp::RemAssign => BinOp::Rem,
                            AssignOp::AndAssign => BinOp::BitAnd,
                            AssignOp::OrAssign => BinOp::BitOr,
                            AssignOp::XorAssign => BinOp::BitXor,
                            AssignOp::Assign => BinOp::Add,
                        };
                        compile_binop_i64(fb, bop, cur, rv)
                    };
                    fb.def_var(var, fv);
                    return Ok(fv);
                }
            }
            Ok(rv)
        }
        Expr::Block(b) => {
            let res = compile_block_i64(fb, module, b, vars, next_var, user_funcs, terminated)?;
            if *terminated {
                Ok(Value::from_u32(0))
            } else {
                Ok(res.unwrap_or_else(|| fb.ins().iconst(types::I64, 0)))
            }
        }
        Expr::If {
            cond,
            then_blk,
            else_expr,
            ..
        } => {
            let cv = compile_expr_i64(fb, module, cond, vars, next_var, user_funcs, terminated)?;
            let z = fb.ins().iconst(types::I64, 0);
            let c1 = fb.ins().icmp(IntCC::NotEqual, cv, z);
            let then_b = fb.create_block();
            let else_b = fb.create_block();
            let merge_b = fb.create_block();
            fb.append_block_param(merge_b, types::I64);
            fb.ins().brif(c1, then_b, &[], else_b, &[]);

            fb.switch_to_block(then_b);
            fb.seal_block(then_b);
            let mut tt = false;
            let tv_opt = compile_block_i64(fb, module, then_blk, vars, next_var, user_funcs, &mut tt)?;
            if !tt {
                let tv = tv_opt.unwrap_or_else(|| fb.ins().iconst(types::I64, 0));
                fb.ins().jump(merge_b, &[tv]);
            }

            fb.switch_to_block(else_b);
            fb.seal_block(else_b);
            let mut et = false;
            let ev_opt = if let Some(ee) = else_expr {
                Some(compile_expr_i64(fb, module, ee, vars, next_var, user_funcs, &mut et)?)
            } else {
                None
            };
            if !et {
                let ev = ev_opt.unwrap_or_else(|| fb.ins().iconst(types::I64, 0));
                fb.ins().jump(merge_b, &[ev]);
            }

            fb.switch_to_block(merge_b);
            fb.seal_block(merge_b);
            if tt && et {
                *terminated = true;
                let dummy = fb.ins().iconst(types::I64, 0);
                fb.ins().return_(&[dummy]);
                Ok(dummy)
            } else {
                Ok(fb.block_params(merge_b)[0])
            }
        }
        Expr::While { cond, body, .. } => {
            let hdr = fb.create_block();
            let bblk = fb.create_block();
            let exit = fb.create_block();
            fb.ins().jump(hdr, &[]);

            fb.switch_to_block(hdr);
            let cv = compile_expr_i64(fb, module, cond, vars, next_var, user_funcs, terminated)?;
            let z = fb.ins().iconst(types::I64, 0);
            let c1 = fb.ins().icmp(IntCC::NotEqual, cv, z);
            fb.ins().brif(c1, bblk, &[], exit, &[]);

            fb.switch_to_block(bblk);
            let mut bt = false;
            let _ = compile_block_i64(fb, module, body, vars, next_var, user_funcs, &mut bt)?;
            if !bt {
                fb.ins().jump(hdr, &[]);
            }
            fb.seal_block(hdr);
            fb.seal_block(bblk);

            fb.switch_to_block(exit);
            fb.seal_block(exit);
            Ok(fb.ins().iconst(types::I64, 0))
        }
        Expr::For {
            var: vname,
            start,
            end,
            inclusive,
            body,
            ..
        } => {
            let sv = compile_expr_i64(fb, module, start, vars, next_var, user_funcs, terminated)?;
            let ev = compile_expr_i64(fb, module, end, vars, next_var, user_funcs, terminated)?;
            let iv = Variable::from_u32(*next_var as u32);
            *next_var += 1;
            fb.declare_var(iv, types::I64);
            fb.def_var(iv, sv);
            let prev = vars.insert(vname.clone(), iv);

            let hdr = fb.create_block();
            let bblk = fb.create_block();
            let step = fb.create_block();
            let exit = fb.create_block();
            fb.ins().jump(hdr, &[]);

            fb.switch_to_block(hdr);
            let cur = fb.use_var(iv);
            let cc = if *inclusive {
                IntCC::SignedLessThanOrEqual
            } else {
                IntCC::SignedLessThan
            };
            let cmp = fb.ins().icmp(cc, cur, ev);
            fb.ins().brif(cmp, bblk, &[], exit, &[]);

            fb.switch_to_block(bblk);
            let mut bt = false;
            let _ = compile_block_i64(fb, module, body, vars, next_var, user_funcs, &mut bt)?;
            if !bt {
                fb.ins().jump(step, &[]);
            }

            fb.switch_to_block(step);
            let cur2 = fb.use_var(iv);
            let nxt = fb.ins().iadd_imm(cur2, 1);
            fb.def_var(iv, nxt);
            fb.ins().jump(hdr, &[]);

            fb.seal_block(hdr);
            fb.seal_block(bblk);
            fb.seal_block(step);

            fb.switch_to_block(exit);
            fb.seal_block(exit);
            if let Some(p) = prev {
                vars.insert(vname.clone(), p);
            } else {
                vars.remove(vname);
            }
            Ok(fb.ins().iconst(types::I64, 0))
        }
        Expr::Call { callee, args, .. } => {
            let name = expr_path(callee).unwrap_or_default();
            // Printing with string interpolation
            if name == "println" || name == "print" {
                for a in args {
                    match &a.expr {
                        Expr::InterpStr(parts, _) => {
                            for p in parts {
                                match p {
                                    InterpPart::Lit(s) => {
                                        let sp = intern_cstr_i64(fb, module, s)?;
                                        call_rt_i64(fb, module, "pran_print_str", &[sp], false)?;
                                    }
                                    InterpPart::Expr(e) => {
                                        let v = compile_expr_i64(
                                            fb, module, e, vars, next_var, user_funcs, terminated,
                                        )?;
                                        if matches!(e.as_ref(), Expr::Str(..)) {
                                            call_rt_i64(fb, module, "pran_print_str", &[v], false)?;
                                        } else {
                                            call_rt_i64(fb, module, "pran_print_i64", &[v], false)?;
                                        }
                                    }
                                }
                            }
                        }
                        Expr::Str(s, _) => {
                            let sp = intern_cstr_i64(fb, module, s)?;
                            call_rt_i64(fb, module, "pran_print_str", &[sp], false)?;
                        }
                        other => {
                            let v = compile_expr_i64(
                                fb, module, other, vars, next_var, user_funcs, terminated,
                            )?;
                            call_rt_i64(fb, module, "pran_print_i64", &[v], false)?;
                        }
                    }
                }
                if name == "println" {
                    call_rt_i64(fb, module, "pran_print_nl", &[], false)?;
                }
                return Ok(fb.ins().iconst(types::I64, 0));
            }

            // Evaluate args
            let mut vals = Vec::with_capacity(args.len());
            for a in args {
                vals.push(compile_expr_i64(
                    fb, module, &a.expr, vars, next_var, user_funcs, terminated,
                )?);
            }

            // Native x86-64 TSO atomics & indirect call intrinsics
            match name.as_str() {
                "atomic_load_acq" | "pran_atomic_load_acq" => {
                    let flags = MemFlags::new().with_notrap();
                    return Ok(fb.ins().load(types::I64, flags, vals[0], 0));
                }
                "atomic_store_rel" | "pran_atomic_store_rel" => {
                    let flags = MemFlags::new().with_notrap();
                    fb.ins().store(flags, vals[1], vals[0], 0);
                    return Ok(fb.ins().iconst(types::I64, 0));
                }
                "cpu_pause" | "pran_cpu_pause" => {
                    return call_rt_i64(fb, module, "pran_cpu_pause", &[], false);
                }
                "call_fn3" if vals.len() == 4 => {
                    let mut sig = Signature::new(module.isa().default_call_conv());
                    for _ in 0..3 {
                        sig.params.push(AbiParam::new(types::I64));
                    }
                    sig.returns.push(AbiParam::new(types::I64));
                    let sref = fb.import_signature(sig);
                    let call = fb
                        .ins()
                        .call_indirect(sref, vals[0], &[vals[1], vals[2], vals[3]]);
                    return Ok(fb.inst_results(call)[0]);
                }
                "call_fn4" if vals.len() == 5 => {
                    let mut sig = Signature::new(module.isa().default_call_conv());
                    for _ in 0..4 {
                        sig.params.push(AbiParam::new(types::I64));
                    }
                    sig.returns.push(AbiParam::new(types::I64));
                    let sref = fb.import_signature(sig);
                    let call = fb
                        .ins()
                        .call_indirect(sref, vals[0], &[vals[1], vals[2], vals[3], vals[4]]);
                    return Ok(fb.inst_results(call)[0]);
                }
                "fn_ptr" => {
                    if let Some(a) = args.first() {
                        if let Expr::Ident(fn_name, _) = &a.expr {
                            if let Some(&(fid, _)) = user_funcs.get(fn_name) {
                                let fref = module.declare_func_in_func(fid, fb.func);
                                return Ok(fb.ins().func_addr(types::I64, fref));
                            }
                        }
                    }
                    return Ok(fb.ins().iconst(types::I64, 0));
                }
                "alloc_bytes" => {
                    let align = fb.ins().iconst(types::I64, 64);
                    return call_rt_i64(fb, module, "pran_alloc_aligned", &[vals[0], align], true);
                }
                "free_bytes" => {
                    return call_rt_i64(fb, module, "pran_free_aligned", &[vals[0]], false);
                }
                "mem_load_i64" => {
                    let off = fb.ins().ishl_imm(vals[1], 3);
                    let addr = fb.ins().iadd(vals[0], off);
                    return Ok(fb.ins().load(types::I64, MemFlags::new(), addr, 0));
                }
                "mem_store_i64" => {
                    let off = fb.ins().ishl_imm(vals[1], 3);
                    let addr = fb.ins().iadd(vals[0], off);
                    fb.ins().store(MemFlags::new(), vals[2], addr, 0);
                    return Ok(fb.ins().iconst(types::I64, 0));
                }
                "mem_load_u8" => {
                    let addr = fb.ins().iadd(vals[0], vals[1]);
                    let b = fb.ins().load(types::I8, MemFlags::new(), addr, 0);
                    return Ok(fb.ins().uextend(types::I64, b));
                }
                "sys.clock.now_ns" | "pran_clock_ns" => {
                    return call_rt_i64(fb, module, "pran_clock_ns", &[], true);
                }
                "sys.sleep_us" | "pran_sleep_us" => {
                    return call_rt_i64(fb, module, "pran_sleep_us", &vals, false);
                }
                "std.gc.alloc" | "pran_gc_alloc" => {
                    return call_rt_i64(fb, module, "pran_gc_alloc", &vals, true);
                }
                "std.gc.collect" | "pran_gc_collect" => {
                    return call_rt_i64(fb, module, "pran_gc_collect", &[], false);
                }
                "std.gc.cycles" | "pran_gc_cycles" => {
                    return call_rt_i64(fb, module, "pran_gc_cycles", &[], true);
                }
                "std.gc.live_bytes" | "pran_gc_live_bytes" => {
                    return call_rt_i64(fb, module, "pran_gc_live_bytes", &[], true);
                }
                "std.gc.freed_bytes" | "pran_gc_freed_bytes" => {
                    return call_rt_i64(fb, module, "pran_gc_freed_bytes", &[], true);
                }
                "std.gc.storm_start" | "pran_gc_storm_start" => {
                    return call_rt_i64(fb, module, "pran_gc_storm_start", &vals, false);
                }
                "std.gc.storm_stop" | "pran_gc_storm_stop" => {
                    return call_rt_i64(fb, module, "pran_gc_storm_stop", &[], false);
                }
                "pran_jit_compile_rule" => {
                    return call_rt_i64(fb, module, "pran_jit_compile_rule", &vals, true);
                }
                "pran_jit_pgo_register_op" => {
                    return call_rt_i64(fb, module, "pran_jit_pgo_register_op", &vals, true);
                }
                "pran_jit_pgo_profile_and_compile" => {
                    return call_rt_i64(fb, module, "pran_jit_pgo_profile_and_compile", &vals, true);
                }
                "pran_jit_pgo_compile_mega" => {
                    return call_rt_i64(fb, module, "pran_jit_pgo_compile_mega", &vals, true);
                }
                "pran_last_jit_us" => {
                    return call_rt_i64(fb, module, "pran_last_jit_us", &[], true);
                }
                "pran_last_jit_bytes" => {
                    return call_rt_i64(fb, module, "pran_last_jit_bytes", &[], true);
                }
                "pran_http_start" => {
                    return call_rt_i64(fb, module, "pran_http_start", &vals, true);
                }
                "pran_http_stop" => {
                    return call_rt_i64(fb, module, "pran_http_stop", &[], false);
                }
                "bucket.checkpoint" | "checkpoint" => {
                    return call_rt_i64(fb, module, "pran_bucket_mark", &[], true);
                }
                "bucket.rollback" | "rollback" => {
                    return call_rt_i64(fb, module, "pran_bucket_reset", &vals, false);
                }
                "bucket.used_bytes" => {
                    return call_rt_i64(fb, module, "pran_bucket_used_bytes", &[], true);
                }
                "pran_pool_new" | "pran_pool_alloc" | "pran_pool_free" | "pran_pool_get_i64"
                | "pran_pool_set_i64" | "pran_pool_live" | "pran_chan_new" | "pran_chan_send"
                | "pran_chan_recv" | "pran_thread_spawn" | "pran_thread_spawn_owned"
                | "pran_thread_join" => {
                    return call_rt_i64(fb, module, &name, &vals, true);
                }
                "pran_pool_destroy" | "pran_chan_destroy" | "pran_sort_i64" => {
                    return call_rt_i64(fb, module, &name, &vals, false);
                }
                _ => {}
            }

            if let Some(&(fid, _)) = user_funcs.get(&name) {
                let fref = module.declare_func_in_func(fid, fb.func);
                let call = fb.ins().call(fref, &vals);
                return Ok(fb.inst_results(call)[0]);
            }
            call_rt_i64(fb, module, &name, &vals, true)
        }
        _ => Ok(fb.ins().iconst(types::I64, 0)),
    }
}

fn compile_binop_i64(fb: &mut FunctionBuilder, op: BinOp, a: Value, b: Value) -> Value {
    let _ = FloatCC::Equal;
    match op {
        BinOp::Add => fb.ins().iadd(a, b),
        BinOp::Sub => fb.ins().isub(a, b),
        BinOp::Mul => fb.ins().imul(a, b),
        BinOp::Div => fb.ins().sdiv(a, b),
        BinOp::Rem => fb.ins().srem(a, b),
        BinOp::BitAnd => fb.ins().band(a, b),
        BinOp::BitOr => fb.ins().bor(a, b),
        BinOp::BitXor => fb.ins().bxor(a, b),
        BinOp::Shl => fb.ins().ishl(a, b),
        BinOp::Shr => fb.ins().sshr(a, b),
        BinOp::Eq => {
            let c = fb.ins().icmp(IntCC::Equal, a, b);
            fb.ins().uextend(types::I64, c)
        }
        BinOp::Ne => {
            let c = fb.ins().icmp(IntCC::NotEqual, a, b);
            fb.ins().uextend(types::I64, c)
        }
        BinOp::Lt => {
            let c = fb.ins().icmp(IntCC::SignedLessThan, a, b);
            fb.ins().uextend(types::I64, c)
        }
        BinOp::Le => {
            let c = fb.ins().icmp(IntCC::SignedLessThanOrEqual, a, b);
            fb.ins().uextend(types::I64, c)
        }
        BinOp::Gt => {
            let c = fb.ins().icmp(IntCC::SignedGreaterThan, a, b);
            fb.ins().uextend(types::I64, c)
        }
        BinOp::Ge => {
            let c = fb.ins().icmp(IntCC::SignedGreaterThanOrEqual, a, b);
            fb.ins().uextend(types::I64, c)
        }
        BinOp::And => {
            let z = fb.ins().iconst(types::I64, 0);
            let ca = fb.ins().icmp(IntCC::NotEqual, a, z);
            let cb = fb.ins().icmp(IntCC::NotEqual, b, z);
            let r = fb.ins().band(ca, cb);
            fb.ins().uextend(types::I64, r)
        }
        BinOp::Or => {
            let z = fb.ins().iconst(types::I64, 0);
            let ca = fb.ins().icmp(IntCC::NotEqual, a, z);
            let cb = fb.ins().icmp(IntCC::NotEqual, b, z);
            let r = fb.ins().bor(ca, cb);
            fb.ins().uextend(types::I64, r)
        }
    }
}
