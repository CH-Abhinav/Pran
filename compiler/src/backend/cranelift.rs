use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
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

use crate::adaptive::{Algorithm1Controller, LightConeController, LindyController, ShadowTaxModel};
use crate::ast::*;
use crate::parser::Parser;

static LAST_JIT_US: AtomicI64 = AtomicI64::new(0);
static LAST_JIT_BYTES: AtomicI64 = AtomicI64::new(0);

thread_local! {
    static JIT_STR_VARS: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    static JIT_LOOP_STACK: RefCell<Vec<(cranelift_codegen::ir::Block, cranelift_codegen::ir::Block)>> = RefCell::new(Vec::new());
}

fn is_str_expr(e: &Expr) -> bool {
    match e {
        Expr::Str(..) | Expr::InterpStr(..) => true,
        Expr::Ident(n, _) => JIT_STR_VARS.with(|sv| sv.borrow().contains(n)),
        _ => false,
    }
}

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

pub(crate) fn set_gc_shadow_hooks(live: extern "C" fn() -> i64, cycles: extern "C" fn() -> i64) {
    let _ = GC_SHADOW_HOOKS.set((live, cycles));
}

pub(crate) fn ensure_runtime_so(runtime_c: &Path, no_gc: bool) -> Result<PathBuf, String> {
    // Prefer precompiled shared runtime shipped beside the `pran` executable (zero gcc needed!)
    if let Some(prebuilt) = crate::find_prebuilt_runtime_shared(no_gc) {
        return Ok(prebuilt);
    }

    #[cfg(target_os = "windows")]
    let lib_name = if no_gc {
        "pran_rt_nogc.dll"
    } else {
        "pran_rt_gc.dll"
    };
    #[cfg(target_os = "macos")]
    let lib_name = if no_gc {
        "libpran_rt_nogc.dylib"
    } else {
        "libpran_rt_gc.dylib"
    };
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let lib_name = if no_gc {
        "libpran_rt_nogc.so"
    } else {
        "libpran_rt_gc.so"
    };

    let so_path = std::env::temp_dir().join(lib_name);
    let need_build = match (fs::metadata(&so_path), fs::metadata(runtime_c)) {
        (Ok(sm), Ok(cm)) => match (sm.modified(), cm.modified()) {
            (Ok(st), Ok(ct)) => ct > st,
            _ => true,
        },
        _ => true,
    };
    if need_build {
        let mut cmd = Command::new("gcc");
        cmd.args(["-std=c11", "-O3", "-shared"]);
        #[cfg(not(target_os = "windows"))]
        cmd.arg("-fPIC");
        #[cfg(target_os = "windows")]
        cmd.args(["-DPRAN_BUILD_SHARED", "-static-libgcc"]);
        if no_gc {
            cmd.args(["-DPRAN_NO_GC", "-DPRAN_JIT_RT"]);
        }
        cmd.arg(runtime_c).arg("-o").arg(&so_path);
        #[cfg(target_os = "windows")]
        cmd.args(["-Wl,-Bstatic", "-lpthread", "-Wl,-Bdynamic", "-lm", "-lws2_32"]);
        #[cfg(not(target_os = "windows"))]
        cmd.args(["-lm", "-lpthread"]);
        let out = cmd
            .output()
            .map_err(|e| format!("failed to run gcc for JIT runtime: {}", e))?;
        if !out.status.success() {
            return Err(format!(
                "failed to compile JIT runtime shared library:\n{}",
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
        "pran_net_listen",
        "pran_net_accept",
        "pran_net_listen_blocking",
        "pran_net_accept_blocking",
        "pran_net_epoll_create",
        "pran_net_epoll_add",
        "pran_net_epoll_wait",
        "pran_net_read",
        "pran_net_write",
        "pran_net_close",
        "pran_argc",
        "pran_argv",
        "pran_fs_write_string",
        "pran_fs_append_string",
        "pran_fs_exists",
        "pran_fs_remove",
        "pran_fs_mkdir",
        "pran_env_get",
        "pran_env_has",
        "pran_env_cwd",
        "pran_process_exit",
        "pran_process_exec",
        "pran_eprint_str",
        "pran_eprint_nl",
        "pran_stdout_flush",
        "pran_stdin_read_line",
        "pran_str_len",
        "pran_str_eq",
        "pran_i64_to_str",
        "pran_mutex_new",
        "pran_mutex_lock",
        "pran_mutex_unlock",
        "pran_mutex_destroy",
        "pran_atomic_fetch_add",
        "pran_mem_copy",
        "pran_mem_zero",
        "pran_mem_eq",
        "pran_math_pow",
        "pran_math_exp",
        "pran_math_log",
        "pran_math_floor",
        "pran_math_ceil",
        "pran_rand_os_seed",
    ];
    for sym in rt_syms {
        if let Ok(s) = unsafe { lib.get::<*const u8>(sym.as_bytes()) } {
            builder.symbol(sym, *s);
        }
    }
    // Wire live GC stats into ShadowTaxModel for Algorithm 1
    let live_hook = unsafe { lib.get::<extern "C" fn() -> i64>(b"pran_gc_live_bytes") }
        .ok()
        .map(|s| *s);
    let cycles_hook = unsafe { lib.get::<extern "C" fn() -> i64>(b"pran_gc_cycles") }
        .ok()
        .map(|s| *s);
    if let (Some(l), Some(c)) = (live_hook, cycles_hook) {
        let _ = GC_SHADOW_HOOKS.set((l, c));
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
    builder.symbol("pran_adaptive_new", pran_adaptive_new as *const u8);
    builder.symbol(
        "pran_adaptive_register_rule",
        pran_adaptive_register_rule as *const u8,
    );
    builder.symbol("pran_adaptive_exec", pran_adaptive_exec as *const u8);
    builder.symbol("pran_adaptive_stats", pran_adaptive_stats as *const u8);
    builder.symbol("pran_adaptive_destroy", pran_adaptive_destroy as *const u8);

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
        JIT_STR_VARS.with(|sv| {
            let mut s = sv.borrow_mut();
            s.clear();
            for p in &f.params {
                if matches!(&p.ty, Type::Named(n, _) if n == "str" || n == "String") {
                    s.insert(p.name.clone());
                }
            }
        });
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
    let saved_vars = vars.clone();
    for s in &blk.stmts {
        if *terminated {
            break;
        }
        match s {
            Stmt::Let { name, ty, expr, .. } | Stmt::Var { name, ty, expr, .. } => {
                let is_str = matches!(ty, Some(Type::Named(n, _)) if n == "str" || n == "String")
                    || is_str_expr(expr);
                let v = compile_expr_i64(fb, module, expr, vars, next_var, user_funcs, terminated)?;
                let var = Variable::from_u32(*next_var as u32);
                *next_var += 1;
                fb.declare_var(var, types::I64);
                fb.def_var(var, v);
                vars.insert(name.clone(), var);
                JIT_STR_VARS.with(|sv| {
                    let mut s = sv.borrow_mut();
                    if is_str {
                        s.insert(name.clone());
                    } else {
                        s.remove(name);
                    }
                });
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
            Stmt::Break { .. } => {
                if let Some((_, exit_blk)) = JIT_LOOP_STACK.with(|st| st.borrow().last().copied()) {
                    fb.ins().jump(exit_blk, &[]);
                    *terminated = true;
                }
            }
            Stmt::Continue { .. } => {
                if let Some((cont_blk, _)) = JIT_LOOP_STACK.with(|st| st.borrow().last().copied()) {
                    fb.ins().jump(cont_blk, &[]);
                    *terminated = true;
                }
            }
            Stmt::Expr { expr, .. } | Stmt::Defer { expr, .. } => {
                let _ = compile_expr_i64(fb, module, expr, vars, next_var, user_funcs, terminated)?;
            }
        }
    }
    let res = if !*terminated {
        if let Some(t) = &blk.tail {
            Some(compile_expr_i64(
                fb, module, t, vars, next_var, user_funcs, terminated,
            )?)
        } else {
            None
        }
    } else {
        None
    };
    *vars = saved_vars;
    Ok(res)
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
            if matches!(op, BinOp::And | BinOp::Or) {
                let a = compile_expr_i64(fb, module, lhs, vars, next_var, user_funcs, terminated)?;
                let z = fb.ins().iconst(types::I64, 0);
                let a_nz = fb.ins().icmp(IntCC::NotEqual, a, z);
                let rhs_b = fb.create_block();
                let merge_b = fb.create_block();
                fb.append_block_param(merge_b, types::I64);
                if *op == BinOp::And {
                    let zero = fb.ins().iconst(types::I64, 0);
                    fb.ins().brif(a_nz, rhs_b, &[], merge_b, &[zero]);
                } else {
                    let one = fb.ins().iconst(types::I64, 1);
                    fb.ins().brif(a_nz, merge_b, &[one], rhs_b, &[]);
                }
                fb.switch_to_block(rhs_b);
                fb.seal_block(rhs_b);
                let b = compile_expr_i64(fb, module, rhs, vars, next_var, user_funcs, terminated)?;
                let z2 = fb.ins().iconst(types::I64, 0);
                let b_nz = fb.ins().icmp(IntCC::NotEqual, b, z2);
                let b_i64 = fb.ins().uextend(types::I64, b_nz);
                fb.ins().jump(merge_b, &[b_i64]);
                fb.switch_to_block(merge_b);
                fb.seal_block(merge_b);
                Ok(fb.block_params(merge_b)[0])
            } else {
                let a = compile_expr_i64(fb, module, lhs, vars, next_var, user_funcs, terminated)?;
                let b = compile_expr_i64(fb, module, rhs, vars, next_var, user_funcs, terminated)?;
                Ok(compile_binop_i64(fb, *op, a, b))
            }
        }
        Expr::ArrayLit { elems, .. } => {
            let n = elems.len().max(1);
            let slot = fb.create_sized_stack_slot(cranelift_codegen::ir::StackSlotData::new(
                cranelift_codegen::ir::StackSlotKind::ExplicitSlot,
                (n * 8) as u32,
                3,
            ));
            let base = fb.ins().stack_addr(types::I64, slot, 0);
            for (idx, e) in elems.iter().enumerate() {
                let v = compile_expr_i64(fb, module, e, vars, next_var, user_funcs, terminated)?;
                fb.ins().store(MemFlags::new(), v, base, (idx * 8) as i32);
            }
            Ok(base)
        }
        Expr::Index { target, index, .. } => {
            let base = compile_expr_i64(fb, module, target, vars, next_var, user_funcs, terminated)?;
            let idx = compile_expr_i64(fb, module, index, vars, next_var, user_funcs, terminated)?;
            let off = fb.ins().ishl_imm(idx, 3);
            let addr = fb.ins().iadd(base, off);
            Ok(fb.ins().load(types::I64, MemFlags::new(), addr, 0))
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
            JIT_LOOP_STACK.with(|st| st.borrow_mut().push((hdr, exit)));
            let mut bt = false;
            let _ = compile_block_i64(fb, module, body, vars, next_var, user_funcs, &mut bt)?;
            JIT_LOOP_STACK.with(|st| { st.borrow_mut().pop(); });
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
            JIT_LOOP_STACK.with(|st| st.borrow_mut().push((step, exit)));
            let mut bt = false;
            let _ = compile_block_i64(fb, module, body, vars, next_var, user_funcs, &mut bt)?;
            JIT_LOOP_STACK.with(|st| { st.borrow_mut().pop(); });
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
                                        if is_str_expr(e) {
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
                            if is_str_expr(other) {
                                call_rt_i64(fb, module, "pran_print_str", &[v], false)?;
                            } else {
                                call_rt_i64(fb, module, "pran_print_i64", &[v], false)?;
                            }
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
                "mem_store_u8" => {
                    let addr = fb.ins().iadd(vals[0], vals[1]);
                    let b = fb.ins().ireduce(types::I8, vals[2]);
                    fb.ins().store(MemFlags::new(), b, addr, 0);
                    return Ok(fb.ins().iconst(types::I64, 0));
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
                "pran_adaptive_new" => {
                    return call_rt_i64(fb, module, "pran_adaptive_new", &vals, true);
                }
                "pran_adaptive_register_rule" => {
                    return call_rt_i64(fb, module, "pran_adaptive_register_rule", &vals, true);
                }
                "pran_adaptive_exec" => {
                    return call_rt_i64(fb, module, "pran_adaptive_exec", &vals, true);
                }
                "pran_adaptive_stats" => {
                    return call_rt_i64(fb, module, "pran_adaptive_stats", &vals, true);
                }
                "pran_adaptive_destroy" => {
                    return call_rt_i64(fb, module, "pran_adaptive_destroy", &vals, false);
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
                "std.net.listen" | "pran_net_listen" => {
                    return call_rt_i64(fb, module, "pran_net_listen", &vals, true);
                }
                "std.net.accept" | "pran_net_accept" => {
                    return call_rt_i64(fb, module, "pran_net_accept", &vals, true);
                }
                "std.net.listen_blocking" | "pran_net_listen_blocking" => {
                    return call_rt_i64(fb, module, "pran_net_listen_blocking", &vals, true);
                }
                "std.net.accept_blocking" | "pran_net_accept_blocking" => {
                    return call_rt_i64(fb, module, "pran_net_accept_blocking", &vals, true);
                }
                "std.net.epoll_create" | "pran_net_epoll_create" => {
                    return call_rt_i64(fb, module, "pran_net_epoll_create", &[], true);
                }
                "std.net.epoll_add" | "pran_net_epoll_add" => {
                    return call_rt_i64(fb, module, "pran_net_epoll_add", &vals, true);
                }
                "std.net.epoll_wait" | "pran_net_epoll_wait" => {
                    return call_rt_i64(fb, module, "pran_net_epoll_wait", &vals, true);
                }
                "std.net.read" | "pran_net_read" => {
                    return call_rt_i64(fb, module, "pran_net_read", &vals, true);
                }
                "std.net.write" | "pran_net_write" => {
                    return call_rt_i64(fb, module, "pran_net_write", &vals, true);
                }
                "std.net.close" | "pran_net_close" => {
                    return call_rt_i64(fb, module, "pran_net_close", &vals, false);
                }
                "sys.args.count" | "pran_argc" => {
                    return call_rt_i64(fb, module, "pran_argc", &[], true);
                }
                "sys.args.get" | "pran_argv" => {
                    return call_rt_i64(fb, module, "pran_argv", &vals, true);
                }
                "std.fs.read_to_string" | "pran_fs_read_to_string" => {
                    return call_rt_i64(fb, module, "pran_fs_read_to_string", &vals, true);
                }
                "pran_fs_write_string"
                | "pran_fs_append_string"
                | "pran_fs_exists"
                | "pran_fs_remove"
                | "pran_fs_mkdir"
                | "pran_file_size"
                | "pran_env_get"
                | "pran_env_has"
                | "pran_env_cwd"
                | "pran_process_exec"
                | "pran_stdin_read_line"
                | "pran_str_len"
                | "pran_str_eq"
                | "pran_i64_to_str"
                | "pran_mutex_new"
                | "pran_atomic_fetch_add"
                | "pran_mem_eq"
                | "pran_rand_os_seed" => {
                    return call_rt_i64(fb, module, &name, &vals, true);
                }
                "pran_process_exit"
                | "pran_eprint_str"
                | "pran_eprint_nl"
                | "pran_print_str"
                | "pran_print_nl"
                | "pran_stdout_flush"
                | "pran_mutex_lock"
                | "pran_mutex_unlock"
                | "pran_mutex_destroy"
                | "pran_mem_copy"
                | "pran_mem_zero" => {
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

// ---------------------------------------------------------------------------
// Adaptive Runtime Law Engine — Live Cranelift JIT Integration
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdaptivePolicyKind {
    PureAot = 0,
    PureEager = 1,
    FixedGlobalT = 2,
    Algorithm1 = 3,
    LightConeOde = 4,
    LindyCurve = 5,
}

impl AdaptivePolicyKind {
    pub fn from_id(id: i64) -> Self {
        match id {
            0 => Self::PureAot,
            1 => Self::PureEager,
            2 => Self::FixedGlobalT,
            3 => Self::Algorithm1,
            4 => Self::LightConeOde,
            5 => Self::LindyCurve,
            _ => Self::Algorithm1,
        }
    }
}

#[derive(Clone, Copy)]
enum FastEval {
    Affine { mul: i64, add: i64 },
    General,
}

fn try_extract_affine(f: &FnDecl) -> FastEval {
    let Some(p0) = f.params.first() else { return FastEval::General };
    let pname = p0.name.as_str();
    let expr: &Expr = match (&f.body.stmts[..], &f.body.tail) {
        ([], Some(e)) => e.as_ref(),
        ([Stmt::Return { expr: Some(e), .. }], None) => e,
        _ => return FastEval::General,
    };
    if let Expr::Binary { op, lhs, rhs, .. } = expr {
        let sign = match op {
            BinOp::Add => 1i64,
            BinOp::Sub => -1i64,
            _ => return FastEval::General,
        };
        if let Expr::Int(add_val, _, _) = rhs.as_ref() {
            if let Expr::Binary { op: BinOp::Mul, lhs: ml, rhs: mr, .. } = lhs.as_ref() {
                if let (Expr::Ident(id, _), Expr::Int(mul_val, _, _)) = (ml.as_ref(), mr.as_ref()) {
                    if id == pname {
                        return FastEval::Affine { mul: *mul_val, add: sign * *add_val };
                    }
                }
            }
        }
    }
    FastEval::General
}

struct RegisteredRule {
    fn_decl: FnDecl,
    fast_eval: FastEval,
    work_units: u64,
    calls: u64,
    jit_ptr: Option<extern "C" fn(i64) -> i64>,
    jit_module: Option<JITModule>,
    last_aot_ns: f64,
    last_jit_ns: f64,
}

impl Drop for RegisteredRule {
    fn drop(&mut self) {
        if let Some(m) = self.jit_module.take() {
            unsafe { m.free_memory(); }
        }
    }
}

static CACHED_ADAPTIVE_ISA: OnceLock<std::sync::Arc<dyn cranelift_codegen::isa::TargetIsa>> = OnceLock::new();
fn cached_adaptive_isa() -> Option<std::sync::Arc<dyn cranelift_codegen::isa::TargetIsa>> {
    if let Some(isa) = CACHED_ADAPTIVE_ISA.get() {
        return Some(isa.clone());
    }
    let mut flag_builder = settings::builder();
    let _ = flag_builder.set("opt_level", "speed");
    let _ = flag_builder.set("use_colocated_libcalls", "false");
    let _ = flag_builder.set("is_pic", "false");
    let isa = cranelift_native::builder().ok()?.finish(settings::Flags::new(flag_builder)).ok()?;
    let _ = CACHED_ADAPTIVE_ISA.set(isa.clone());
    Some(isa)
}

enum PolicyState {
    PureAot,
    PureEager {
        cache: crate::adaptive::LfuCache,
    },
    FixedGlobalT {
        threshold: u64,
        cache: crate::adaptive::LfuCache,
    },
    Algorithm1 {
        ctl: Algorithm1Controller,
        shadow_tax: ShadowTaxModel,
    },
    LightConeOde {
        ctl: LightConeController,
        cache: crate::adaptive::LfuCache,
        total_calls: u64,
    },
    LindyCurve {
        ctl: LindyController,
        cache: crate::adaptive::LfuCache,
    },
}

#[derive(Clone, Copy)]
struct HotSlot {
    jit_ptr: Option<extern "C" fn(i64) -> i64>,
    fast_mul: i64,
    fast_add: i64,
    calls: u64,
    is_affine: bool,
    present: bool,
}

impl HotSlot {
    const EMPTY: Self = Self {
        jit_ptr: None,
        fast_mul: 0,
        fast_add: 0,
        calls: 0,
        is_affine: false,
        present: false,
    };
}

pub struct AdaptiveRuntime {
    policy_kind: AdaptivePolicyKind,
    policy: PolicyState,
    hot_table: [HotSlot; 64],
    frozen: bool,
    can_sample_miss: bool,
    rules: HashMap<i64, RegisteredRule>,
    fast_rules: Vec<Option<RegisteredRule>>,
    pub compiles: u64,
    pub evictions: u64,
    pub jit_hits: u64,
    pub aot_hits: u64,
    pub post_freeze_compiles: u64,
    gc_live_hook: Option<extern "C" fn() -> i64>,
    gc_cycles_hook: Option<extern "C" fn() -> i64>,
}

impl AdaptiveRuntime {
    pub fn new(policy_id: i64, cache_cap: usize, param_a_milli: i64, param_b_milli: i64) -> Self {
        let kind = AdaptivePolicyKind::from_id(policy_id);
        let cap = if cache_cap == 0 { 64 } else { cache_cap };
        let policy = match kind {
            AdaptivePolicyKind::PureAot => PolicyState::PureAot,
            AdaptivePolicyKind::PureEager => PolicyState::PureEager {
                cache: crate::adaptive::LfuCache::new(cap),
            },
            AdaptivePolicyKind::FixedGlobalT => PolicyState::FixedGlobalT {
                threshold: param_a_milli.max(1) as u64,
                cache: crate::adaptive::LfuCache::new(cap),
            },
            AdaptivePolicyKind::Algorithm1 => {
                let r_u = if param_a_milli > 1000 {
                    param_a_milli as f64 / 1000.0
                } else {
                    2.5
                };
                let default_omega = if param_b_milli > 0 {
                    param_b_milli as f64 / 1000.0
                } else {
                    80.0
                };
                PolicyState::Algorithm1 {
                    ctl: Algorithm1Controller::new(cap, r_u, default_omega, 1.0),
                    shadow_tax: ShadowTaxModel::new(64.0 * 1024.0 * 1024.0, 200.0, 0.25),
                }
            }
            AdaptivePolicyKind::LightConeOde => {
                let s = if param_a_milli > 0 {
                    (param_a_milli as f64 / 1000.0).clamp(0.05, 0.99)
                } else {
                    0.5
                };
                let b = if param_b_milli >= 1000 {
                    param_b_milli as f64 / 1000.0
                } else {
                    10.0
                };
                PolicyState::LightConeOde {
                    ctl: LightConeController::new(s, b),
                    cache: crate::adaptive::LfuCache::new(cap),
                    total_calls: 0,
                }
            }
            AdaptivePolicyKind::LindyCurve => {
                let theta = if param_a_milli > 0 {
                    param_a_milli as f64 / 1000.0
                } else {
                    16.0
                };
                let gamma = if param_b_milli > 1000 {
                    param_b_milli as f64 / 1000.0
                } else {
                    2.5
                };
                PolicyState::LindyCurve {
                    ctl: LindyController::new(theta, 1000.0, gamma),
                    cache: crate::adaptive::LfuCache::new(cap),
                }
            }
        };

        let can_sample_miss = matches!(
            kind,
            AdaptivePolicyKind::Algorithm1
                | AdaptivePolicyKind::LightConeOde
                | AdaptivePolicyKind::LindyCurve
        );
        Self {
            policy_kind: kind,
            policy,
            hot_table: [HotSlot::EMPTY; 64],
            frozen: false,
            can_sample_miss,
            rules: HashMap::new(),
            fast_rules: (0..64).map(|_| None).collect(),
            compiles: 0,
            evictions: 0,
            jit_hits: 0,
            aot_hits: 0,
            post_freeze_compiles: 0,
            gc_live_hook: None,
            gc_cycles_hook: None,
        }
    }

    pub fn set_gc_hooks(
        &mut self,
        live: extern "C" fn() -> i64,
        cycles: extern "C" fn() -> i64,
    ) {
        self.gc_live_hook = Some(live);
        self.gc_cycles_hook = Some(cycles);
    }

    pub fn register_rule(&mut self, rule_id: i64, src: &str, work_units: i64) -> bool {
        let prog = match Parser::parse_str(src) {
            Ok(p) => p,
            Err(_) => return false,
        };
        let Some(f) = prog.items.iter().find_map(|it| match it {
            TopItem::Fn(fd) => Some(fd.clone()),
            _ => None,
        }) else {
            return false;
        };
        // Promise Gate: reject GC `fun` or impure calls
        if f.kind != FnKind::Pfun || fn_contains_forbidden_rule_call(&f.body) {
            return false;
        }
        let fast_eval = try_extract_affine(&f);
        let entry = RegisteredRule {
            fn_decl: f,
            fast_eval,
            work_units: work_units.max(1) as u64,
            calls: 0,
            jit_ptr: None,
            jit_module: None,
            last_aot_ns: 0.0,
            last_jit_ns: 0.0,
        };
        if rule_id >= 0 && (rule_id as usize) < self.fast_rules.len() {
            let (is_affine, fast_mul, fast_add) = match fast_eval {
                FastEval::Affine { mul, add } => (true, mul, add),
                FastEval::General => (false, 0, 0),
            };
            self.hot_table[rule_id as usize] = HotSlot {
                jit_ptr: None,
                fast_mul,
                fast_add,
                calls: 0,
                is_affine,
                present: true,
            };
            self.fast_rules[rule_id as usize] = Some(entry);
        } else {
            self.rules.insert(rule_id, entry);
        }
        true
    }

    fn compile_fn_decl(f: &FnDecl) -> Option<(extern "C" fn(i64) -> i64, JITModule, u64, usize)> {
        let t0 = Instant::now();
        let isa = cached_adaptive_isa()?;
        let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
        let mut module = JITModule::new(builder);
        let mut ctx = module.make_context();

        let mut sig = module.make_signature();
        sig.params.push(AbiParam::new(types::I64));
        sig.returns.push(AbiParam::new(types::I64));
        let fid = module.declare_function(&f.name, Linkage::Export, &sig).ok()?;
        ctx.func.signature = sig;

        let mut fb_ctx = FunctionBuilderContext::new();
        let mut fb = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
        let entry = fb.create_block();
        fb.append_block_params_for_function_params(entry);
        fb.switch_to_block(entry);
        fb.seal_block(entry);

        let mut vars: HashMap<String, Variable> = HashMap::new();
        let mut next_var = 0usize;
        JIT_STR_VARS.with(|sv| {
            let mut s = sv.borrow_mut();
            s.clear();
            for p in &f.params {
                if matches!(&p.ty, Type::Named(n, _) if n == "str" || n == "String") {
                    s.insert(p.name.clone());
                }
            }
        });
        let pval = fb.block_params(entry)[0];
        if let Some(p0) = f.params.first() {
            let var = Variable::from_u32(next_var as u32);
            next_var += 1;
            fb.declare_var(var, types::I64);
            fb.def_var(var, pval);
            vars.insert(p0.name.clone(), var);
        }

        let mut dummy_funcs: HashMap<String, (FuncId, bool)> = HashMap::new();
        let mut terminated = false;
        let ret_val = compile_block_i64(
            &mut fb,
            &mut module,
            &f.body,
            &mut vars,
            &mut next_var,
            &mut dummy_funcs,
            &mut terminated,
        )
        .ok()
        .flatten()
        .unwrap_or_else(|| fb.ins().iconst(types::I64, 0));
        if !terminated {
            fb.ins().return_(&[ret_val]);
        }
        fb.finalize();

        module.define_function(fid, &mut ctx).ok()?;
        let code_bytes = ctx
            .compiled_code()
            .map(|c| c.code_buffer().len())
            .unwrap_or(0);
        module.clear_context(&mut ctx);
        let _ = module.finalize_definitions();
        let ptr = module.get_finalized_function(fid);
        let elapsed_us = t0.elapsed().as_micros() as u64;
        let func: extern "C" fn(i64) -> i64 = unsafe { std::mem::transmute(ptr) };
        Some((func, module, elapsed_us, code_bytes))
    }

    #[inline(always)]
    fn get_rule_mut(&mut self, rule_id: i64) -> Option<&mut RegisteredRule> {
        if rule_id >= 0 && (rule_id as usize) < self.fast_rules.len() {
            self.fast_rules[rule_id as usize].as_mut()
        } else {
            self.rules.get_mut(&rule_id)
        }
    }

    #[inline(always)]
    pub fn exec(&mut self, rule_id: i64, arg0: i64, now_us: i64, horizon_b_milli: i64) -> i64 {
        // Ultra-fast L1-resident hot_table path for rule_id in 0..64:
        // Zero HashMap, zero Instant::now(), zero GC-hook FFI, and 1/64 controller sampling.
        if (rule_id as u64) < 64 {
            let slot = unsafe { self.hot_table.get_unchecked_mut(rule_id as usize) };
            if !slot.present {
                return 0;
            }
            let c = slot.calls + 1;
            slot.calls = c;
            if let Some(jit_fn) = slot.jit_ptr {
                if (c & 63) != 1 {
                    self.jit_hits += 1;
                    return jit_fn(arg0);
                }
            } else if slot.is_affine {
                if self.frozen || (self.can_sample_miss && c > 64 && (c & 63) != 0) {
                    self.aot_hits += 1;
                    return arg0.wrapping_mul(slot.fast_mul).wrapping_add(slot.fast_add);
                }
            }
        }

        let hot_calls = if (rule_id as u64) < 64 {
            Some(self.hot_table[rule_id as usize].calls)
        } else {
            None
        };
        let (calls, work_units, jit_opt, fast_eval) = {
            let Some(rule_ref) = self.get_rule_mut(rule_id) else {
                return 0;
            };
            if let Some(hc) = hot_calls {
                rule_ref.calls = hc;
            } else {
                rule_ref.calls += 1;
            }
            (rule_ref.calls, rule_ref.work_units, rule_ref.jit_ptr, rule_ref.fast_eval)
        };

        // Update ShadowTaxModel live GC stats on 1/64 sampling ticks if hooks attached
        if (calls & 63) == 1 {
            if let PolicyState::Algorithm1 {
                ref mut shadow_tax, ..
            } = self.policy
            {
                if let (Some(live_fn), Some(cyc_fn)) = (self.gc_live_hook, self.gc_cycles_hook) {
                    let live = live_fn().max(0) as f64;
                    let cyc = cyc_fn().max(0) as u64;
                    let jit_bytes = LAST_JIT_BYTES.load(Ordering::Relaxed).max(0) as f64;
                    shadow_tax.update_gc_stats(live, jit_bytes, cyc);
                }
            }
        }

        // Fast path: rule already resident in JIT cache (zero Instant::now() on 63/64 calls!)
        if let Some(jit_fn) = jit_opt {
            match &mut self.policy {
                PolicyState::PureAot => {}
                PolicyState::PureEager { cache }
                | PolicyState::FixedGlobalT { cache, .. }
                | PolicyState::LightConeOde { cache, .. }
                | PolicyState::LindyCurve { cache, .. } => {
                    cache.touch(rule_id, calls);
                }
                PolicyState::Algorithm1 { ctl, .. } => {
                    let _ = ctl.observe_and_decide(rule_id, None);
                }
            }
            self.jit_hits += 1;
            if (calls & 63) != 1 {
                return jit_fn(arg0);
            }
            let t0 = Instant::now();
            let res = jit_fn(arg0);
            let jit_ns = t0.elapsed().as_nanos() as f64;
            let last_aot = if let Some(r) = self.get_rule_mut(rule_id) {
                r.last_jit_ns = jit_ns;
                r.last_aot_ns
            } else {
                0.0
            };
            if let PolicyState::Algorithm1 { ref mut ctl, .. } = self.policy {
                if last_aot > jit_ns && jit_ns >= 0.0 {
                    let q = (last_aot - jit_ns).max(1.0) / 100.0;
                    ctl.record_compile_timing(rule_id, jit_ns / 1000.0 + 1.0, Some(q));
                }
            }
            return res;
        }

        // Policy decision for compiling `rule_id`
        let mut is_past_freeze = false;
        let should_compile = match &mut self.policy {
            PolicyState::PureAot => false,
            PolicyState::PureEager { .. } => true, // Unconditional eager thrashing baseline
            PolicyState::FixedGlobalT { threshold, .. } => calls >= *threshold, // Global T baseline
            PolicyState::Algorithm1 { ctl, shadow_tax } => {
                let base_omega = ctl
                    .rules
                    .get(&rule_id)
                    .map(|r| r.omega_hat)
                    .unwrap_or(ctl.default_omega);
                let eff_omega = shadow_tax.omega_eff(base_omega, 4096.0, 0.0);
                ctl.observe_and_decide(rule_id, Some(eff_omega))
            }
            PolicyState::LightConeOde {
                ctl,
                cache,
                total_calls,
            } => {
                *total_calls += 1;
                if horizon_b_milli >= 1000 {
                    let b = horizon_b_milli as f64 / 1000.0;
                    if (ctl.b - b).abs() > 1e-6 {
                        *ctl = LightConeController::new(ctl.s, b);
                    }
                }
                let t_norm = (now_us as f64 / 1000.0).max(0.0);
                if t_norm > ctl.t_stop {
                    is_past_freeze = true;
                    self.frozen = true;
                    false
                } else if !cache.can_admit(calls) {
                    false
                } else {
                    let exact_total = (self.jit_hits + self.aot_hits + 1) as f64;
                    let est_rate = (calls as f64) / exact_total;
                    ctl.should_compile(t_norm, est_rate * (work_units as f64).max(1.0))
                }
            }
            PolicyState::LindyCurve { ctl, cache } => {
                if horizon_b_milli > 0 {
                    ctl.t0 = horizon_b_milli as f64;
                }
                if !cache.can_admit(calls) {
                    false
                } else {
                    ctl.observe_and_decide(rule_id, now_us.max(0) as f64)
                }
            }
        };

        if should_compile {
            let fn_decl = self.get_rule_mut(rule_id).unwrap().fn_decl.clone();
            if let Some((jit_fn, jit_mod, compile_us, code_bytes)) = Self::compile_fn_decl(&fn_decl) {
                LAST_JIT_US.store(compile_us as i64, Ordering::Relaxed);
                LAST_JIT_BYTES.store(code_bytes as i64, Ordering::Relaxed);
                self.compiles += 1;
                if is_past_freeze {
                    self.post_freeze_compiles += 1;
                }
                let evicted = match &mut self.policy {
                    PolicyState::PureAot => None,
                    PolicyState::PureEager { cache }
                    | PolicyState::FixedGlobalT { cache, .. }
                    | PolicyState::LightConeOde { cache, .. }
                    | PolicyState::LindyCurve { cache, .. } => cache.insert(rule_id, calls),
                    PolicyState::Algorithm1 { ctl, .. } => {
                        ctl.record_compile_timing(
                            rule_id,
                            (compile_us as f64).max(1.0) / (work_units as f64).max(1.0),
                            None,
                        );
                        ctl.mark_compiled(rule_id)
                    }
                };
                if let Some(victim_id) = evicted {
                    self.evictions += 1;
                    if (victim_id as u64) < 64 {
                        self.hot_table[victim_id as usize].jit_ptr = None;
                    }
                    if let Some(victim) = self.get_rule_mut(victim_id) {
                        victim.jit_ptr = None;
                        if let Some(old_mod) = victim.jit_module.take() {
                            unsafe { old_mod.free_memory(); }
                        }
                    }
                }
                if (rule_id as u64) < 64 {
                    self.hot_table[rule_id as usize].jit_ptr = Some(jit_fn);
                }
                if let Some(r) = self.get_rule_mut(rule_id) {
                    if let Some(old_mod) = r.jit_module.take() {
                        unsafe { old_mod.free_memory(); }
                    }
                    r.jit_ptr = Some(jit_fn);
                    r.jit_module = Some(jit_mod);
                }
                self.jit_hits += 1;
                return jit_fn(arg0);
            }
        }

        // Baseline / AOT evaluator (FastEval affine path + 1/64 timing sampling!)
        self.aot_hits += 1;
        if (calls & 63) != 1 {
            return match fast_eval {
                FastEval::Affine { mul, add } => arg0.wrapping_mul(mul).wrapping_add(add),
                FastEval::General => eval_fn_i64(&self.get_rule_mut(rule_id).unwrap().fn_decl, arg0),
            };
        }
        let t0 = Instant::now();
        let res = match fast_eval {
            FastEval::Affine { mul, add } => arg0.wrapping_mul(mul).wrapping_add(add),
            FastEval::General => eval_fn_i64(&self.get_rule_mut(rule_id).unwrap().fn_decl, arg0),
        };
        let aot_ns = t0.elapsed().as_nanos() as f64;
        if let Some(r) = self.get_rule_mut(rule_id) {
            r.last_aot_ns = aot_ns;
        }
        res
    }

    pub fn stat(&self, stat_kind: i64) -> i64 {
        match stat_kind {
            0 => self.compiles as i64,
            1 => self.evictions as i64,
            2 => self.jit_hits as i64,
            3 => self.aot_hits as i64,
            4 => self.post_freeze_compiles as i64,
            5 => match &self.policy {
                PolicyState::Algorithm1 { ctl, .. } => (ctl.estimated_skew() * 1000.0).round() as i64,
                PolicyState::LightConeOde { ctl, .. } => (ctl.s * 1000.0).round() as i64,
                _ => 1000,
            },
            _ => 0,
        }
    }

    pub fn policy_kind(&self) -> AdaptivePolicyKind {
        self.policy_kind
    }

    pub fn light_cone_t_stop(&self) -> Option<f64> {
        match &self.policy {
            PolicyState::LightConeOde { ctl, .. } => Some(ctl.t_stop),
            _ => None,
        }
    }
}

fn eval_fn_i64(f: &FnDecl, arg0: i64) -> i64 {
    let mut env: HashMap<String, i64> = HashMap::new();
    if let Some(p0) = f.params.first() {
        env.insert(p0.name.clone(), arg0);
    }
    let mut ret_val = None;
    let v = eval_block_i64(&f.body, &mut env, &mut ret_val);
    ret_val.unwrap_or(v)
}

fn eval_block_i64(blk: &Block, env: &mut HashMap<String, i64>, ret_out: &mut Option<i64>) -> i64 {
    let mut last = 0i64;
    for s in &blk.stmts {
        if ret_out.is_some() {
            return ret_out.unwrap();
        }
        match s {
            Stmt::Let { name, expr, .. } | Stmt::Var { name, expr, .. } => {
                let v = eval_expr_i64(expr, env, ret_out);
                env.insert(name.clone(), v);
                last = v;
            }
            Stmt::Return { expr, .. } => {
                let v = expr
                    .as_ref()
                    .map(|e| eval_expr_i64(e, env, ret_out))
                    .unwrap_or(0);
                *ret_out = Some(v);
                return v;
            }
            Stmt::Expr { expr, .. } => {
                last = eval_expr_i64(expr, env, ret_out);
            }
            _ => {}
        }
    }
    if ret_out.is_some() {
        return ret_out.unwrap();
    }
    if let Some(tail) = &blk.tail {
        eval_expr_i64(tail, env, ret_out)
    } else {
        last
    }
}

fn eval_expr_i64(expr: &Expr, env: &mut HashMap<String, i64>, ret_out: &mut Option<i64>) -> i64 {
    match expr {
        Expr::Int(n, _, _) => *n,
        Expr::Bool(b, _) => if *b { 1 } else { 0 },
        Expr::Ident(n, _) => env.get(n).copied().unwrap_or(0),
        Expr::Unary { op, expr, .. } => {
            let v = eval_expr_i64(expr, env, ret_out);
            match op {
                UnOp::Neg => v.wrapping_neg(),
                UnOp::Not => if v == 0 { 1 } else { 0 },
                UnOp::BitNot => !v,
            }
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            let a = eval_expr_i64(lhs, env, ret_out);
            let b = eval_expr_i64(rhs, env, ret_out);
            match op {
                BinOp::Add => a.wrapping_add(b),
                BinOp::Sub => a.wrapping_sub(b),
                BinOp::Mul => a.wrapping_mul(b),
                BinOp::Div => if b == 0 { 0 } else { a.wrapping_div(b) },
                BinOp::Rem => if b == 0 { 0 } else { a.wrapping_rem(b) },
                BinOp::BitAnd => a & b,
                BinOp::BitOr => a | b,
                BinOp::BitXor => a ^ b,
                BinOp::Shl => a.wrapping_shl((b & 63) as u32),
                BinOp::Shr => a.wrapping_shr((b & 63) as u32),
                BinOp::Eq => if a == b { 1 } else { 0 },
                BinOp::Ne => if a != b { 1 } else { 0 },
                BinOp::Lt => if a < b { 1 } else { 0 },
                BinOp::Le => if a <= b { 1 } else { 0 },
                BinOp::Gt => if a > b { 1 } else { 0 },
                BinOp::Ge => if a >= b { 1 } else { 0 },
                BinOp::And => if a != 0 && b != 0 { 1 } else { 0 },
                BinOp::Or => if a != 0 || b != 0 { 1 } else { 0 },
            }
        }
        Expr::Assign {
            op, target, value, ..
        } => {
            let rhs = eval_expr_i64(value, env, ret_out);
            if let Expr::Ident(name, _) = target.as_ref() {
                let cur = env.get(name).copied().unwrap_or(0);
                let next = match op {
                    AssignOp::Assign => rhs,
                    AssignOp::AddAssign => cur.wrapping_add(rhs),
                    AssignOp::SubAssign => cur.wrapping_sub(rhs),
                    AssignOp::MulAssign => cur.wrapping_mul(rhs),
                    AssignOp::DivAssign => if rhs == 0 { 0 } else { cur.wrapping_div(rhs) },
                    AssignOp::RemAssign => if rhs == 0 { 0 } else { cur.wrapping_rem(rhs) },
                    AssignOp::AndAssign => cur & rhs,
                    AssignOp::OrAssign => cur | rhs,
                    AssignOp::XorAssign => cur ^ rhs,
                };
                env.insert(name.clone(), next);
                next
            } else {
                rhs
            }
        }
        Expr::Block(b) => eval_block_i64(b, env, ret_out),
        Expr::If {
            cond,
            then_blk,
            else_expr,
            ..
        } => {
            if eval_expr_i64(cond, env, ret_out) != 0 {
                eval_block_i64(then_blk, env, ret_out)
            } else if let Some(ee) = else_expr {
                eval_expr_i64(ee, env, ret_out)
            } else {
                0
            }
        }
        Expr::While { cond, body, .. } => {
            let mut guard = 0usize;
            while eval_expr_i64(cond, env, ret_out) != 0 && guard < 10_000_000 {
                let _ = eval_block_i64(body, env, ret_out);
                if ret_out.is_some() {
                    return ret_out.unwrap();
                }
                guard += 1;
            }
            0
        }
        Expr::For {
            var,
            start,
            end,
            inclusive,
            body,
            ..
        } => {
            let lo = eval_expr_i64(start, env, ret_out);
            let hi = eval_expr_i64(end, env, ret_out);
            let mut i = lo;
            while if *inclusive { i <= hi } else { i < hi } {
                env.insert(var.clone(), i);
                let _ = eval_block_i64(body, env, ret_out);
                if ret_out.is_some() {
                    return ret_out.unwrap();
                }
                i += 1;
            }
            0
        }
        Expr::Cast { expr, .. } => eval_expr_i64(expr, env, ret_out),
        _ => 0,
    }
}

fn adaptive_handles() -> &'static Mutex<HashMap<i64, AdaptiveRuntime>> {
    static HANDLES: OnceLock<Mutex<HashMap<i64, AdaptiveRuntime>>> = OnceLock::new();
    HANDLES.get_or_init(|| Mutex::new(HashMap::new()))
}

static NEXT_ADAPTIVE_HANDLE: AtomicI64 = AtomicI64::new(1);

static GC_SHADOW_HOOKS: OnceLock<(extern "C" fn() -> i64, extern "C" fn() -> i64)> = OnceLock::new();

pub extern "C" fn pran_adaptive_new(
    policy_id: i64,
    cache_cap: i64,
    param_a_milli: i64,
    param_b_milli: i64,
) -> i64 {
    let mut rt = Box::new(AdaptiveRuntime::new(
        policy_id,
        cache_cap.max(0) as usize,
        param_a_milli,
        param_b_milli,
    ));
    if let Some(&(live, cycles)) = GC_SHADOW_HOOKS.get() {
        rt.set_gc_hooks(live, cycles);
    }
    Box::into_raw(rt) as usize as i64
}

pub extern "C" fn pran_adaptive_register_rule(
    handle: i64,
    rule_id: i64,
    src_cstr: *const i8,
    work_units: i64,
) -> i64 {
    if handle == 0 || src_cstr.is_null() {
        return 0;
    }
    let src = match unsafe { CStr::from_ptr(src_cstr) }.to_str() {
        Ok(s) => s,
        Err(_) => return 0,
    };
    let rt = unsafe { &mut *(handle as usize as *mut AdaptiveRuntime) };
    if rt.register_rule(rule_id, src, work_units) { 1 } else { 0 }
}

pub extern "C" fn pran_adaptive_exec(
    handle: i64,
    rule_id: i64,
    arg0: i64,
    now_us: i64,
    horizon_b_milli: i64,
) -> i64 {
    if handle == 0 {
        return 0;
    }
    let rt = unsafe { &mut *(handle as usize as *mut AdaptiveRuntime) };
    rt.exec(rule_id, arg0, now_us, horizon_b_milli)
}

pub extern "C" fn pran_adaptive_stats(handle: i64, stat_kind: i64) -> i64 {
    if handle == 0 {
        return 0;
    }
    let rt = unsafe { &*(handle as usize as *const AdaptiveRuntime) };
    rt.stat(stat_kind)
}

pub extern "C" fn pran_adaptive_destroy(handle: i64) {
    if handle != 0 {
        unsafe { drop(Box::from_raw(handle as usize as *mut AdaptiveRuntime)); }
    }
}
