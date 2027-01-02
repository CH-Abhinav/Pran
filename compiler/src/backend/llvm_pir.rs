use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use crate::backend::jvm_lift::LiftedJvmMethod;
use crate::backend::llvm::{CodegenOpts, TargetKind};
use crate::pir::ir::*;

fn ll_ty(ty: &PirType) -> &'static str {
    match ty {
        PirType::Void => "void",
        PirType::I1 => "i1",
        PirType::I32 => "i32",
        PirType::I64 => "i64",
        PirType::F32 => "float",
        PirType::F64 => "double",
        _ => "ptr", // pointers & aggregates use pointer/sret ABI matching Cranelift!
    }
}

fn agg_bytes(pir: &PirModule, ty: &PirType) -> u64 {
    ty.byte_size(&pir.structs, &pir.enums).max(8)
}

fn elem_ll_ty(ty: &PirType) -> &'static str {
    match ty {
        PirType::I1 => "i8",
        PirType::I32 => "i32",
        PirType::F32 => "float",
        PirType::F64 => "double",
        _ => "i64",
    }
}

fn esc_llvm_str(s: &str) -> (String, usize) {
    let bytes = s.as_bytes();
    let mut out = String::new();
    for &b in bytes {
        if (0x20..=0x7e).contains(&b) && b != b'"' && b != b'\\' {
            out.push(b as char);
        } else {
            let _ = write!(out, "\\{:02X}", b);
        }
    }
    out.push_str("\\00");
    (out, bytes.len() + 1)
}

/// Strictly coerces an LLVM SSA value (or constant) from `from_ll` to `to_ll`.
/// Guarantees LLVM `opt` never sees `ptr` vs `i64` mismatches, and uses `zext`
/// (NEVER `sext`) when widening booleans (`i1`) so `true as i64 == 1`.
fn coerce_ll(
    body_ir: &mut String,
    next_t: &mut dyn FnMut() -> String,
    val: &str,
    from_ll: &str,
    to_ll: &str,
) -> String {
    if from_ll == to_ll || to_ll == "void" {
        return val.to_string();
    }
    if from_ll == "void" {
        return match to_ll {
            "ptr" => "null".to_string(),
            "float" | "double" => "0.0".to_string(),
            _ => "0".to_string(),
        };
    }
    let t = next_t();
    match (from_ll, to_ll) {
        ("ptr", "i64") => {
            let _ = writeln!(body_ir, "  {} = ptrtoint ptr {} to i64", t, val);
        }
        ("ptr", "i32") => {
            let w = next_t();
            let _ = writeln!(body_ir, "  {} = ptrtoint ptr {} to i64", w, val);
            let _ = writeln!(body_ir, "  {} = trunc i64 {} to i32", t, w);
        }
        ("ptr", "i1") => {
            let _ = writeln!(body_ir, "  {} = icmp ne ptr {}, null", t, val);
        }
        ("i64", "ptr") => {
            let _ = writeln!(body_ir, "  {} = inttoptr i64 {} to ptr", t, val);
        }
        ("i32", "ptr") => {
            let w = next_t();
            let _ = writeln!(body_ir, "  {} = sext i32 {} to i64", w, val);
            let _ = writeln!(body_ir, "  {} = inttoptr i64 {} to ptr", t, w);
        }
        ("i1", "ptr") => {
            let w = next_t();
            let _ = writeln!(body_ir, "  {} = zext i1 {} to i64", w, val);
            let _ = writeln!(body_ir, "  {} = inttoptr i64 {} to ptr", t, w);
        }
        ("i1", "i8") | ("i1", "i32") | ("i1", "i64") => {
            let _ = writeln!(body_ir, "  {} = zext i1 {} to {}", t, val, to_ll);
        }
        ("i8", "i64") | ("i8", "i32") => {
            let _ = writeln!(body_ir, "  {} = zext i8 {} to {}", t, val, to_ll);
        }
        ("i32", "i64") => {
            let _ = writeln!(body_ir, "  {} = sext i32 {} to i64", t, val);
        }
        ("i64", "i32") | ("i64", "i8") | ("i32", "i8") => {
            let _ = writeln!(body_ir, "  {} = trunc {} {} to {}", t, from_ll, val, to_ll);
        }
        ("i64", "i1") | ("i32", "i1") | ("i8", "i1") => {
            let _ = writeln!(body_ir, "  {} = icmp ne {} {}, 0", t, from_ll, val);
        }
        ("float", "double") => {
            let _ = writeln!(body_ir, "  {} = fpext float {} to double", t, val);
        }
        ("double", "float") => {
            let _ = writeln!(body_ir, "  {} = fptrunc double {} to float", t, val);
        }
        ("i1", "float") | ("i1", "double") => {
            let w = next_t();
            let _ = writeln!(body_ir, "  {} = zext i1 {} to i64", w, val);
            let _ = writeln!(body_ir, "  {} = sitofp i64 {} to {}", t, w, to_ll);
        }
        ("i32", "float") | ("i32", "double") | ("i64", "float") | ("i64", "double") => {
            let _ = writeln!(body_ir, "  {} = sitofp {} {} to {}", t, from_ll, val, to_ll);
        }
        ("float", "i32") | ("float", "i64") | ("double", "i32") | ("double", "i64") => {
            let _ = writeln!(body_ir, "  {} = fptosi {} {} to {}", t, from_ll, val, to_ll);
        }
        _ => {
            return val.to_string();
        }
    }
    t
}

/// Parses a `declare <ret> @<name>(<params>)` line into `(name, (param_types, ret_type))`
/// so runtime call coercion stays locked to the exact declared signature (single source of truth).
fn parse_decl_sig(line: &str) -> Option<(String, (Vec<String>, String))> {
    let rest = line.strip_prefix("declare ")?;
    let at_pos = rest.find(" @")?;
    let ret = rest[..at_pos].trim().to_string();
    let after_at = &rest[at_pos + 2..];
    let lp = after_at.find('(')?;
    let rp = after_at.rfind(')')?;
    let name = after_at[..lp].trim().to_string();
    let inner = after_at[lp + 1..rp].trim();
    let params = if inner.is_empty() {
        Vec::new()
    } else {
        inner
            .split(',')
            .map(|p| {
                // Keep first token (e.g. "ptr noalias" -> "ptr")
                p.split_whitespace().next().unwrap_or("i64").to_string()
            })
            .collect()
    };
    Some((name, (params, ret)))
}

fn base_native_decls() -> Vec<&'static str> {
    vec![
        "declare ptr @pran_alloc_aligned(i64, i64)",
        "declare void @pran_free_aligned(ptr)",
        "declare ptr @pran_slab_alloc(i64, i64)",
        "declare void @pran_slab_free(ptr)",
        "declare i64 @pran_bucket_mark()",
        "declare void @pran_bucket_reset(i64)",
        "declare ptr @pran_bucket_alloc(i64)",
        "declare void @pran_bucket_set_dev_poison(i32)",
        "declare i64 @pran_bucket_used_bytes()",
        "declare i64 @pran_bucket_peak_bytes()",
        "declare void @pran_bounds_panic(i64, i64)",
        "declare void @pran_replay_assert(i32, ptr, i64, i64)",
        "declare i64 @pran_dev_hash_bytes(ptr, i64)",
        "declare void @pran_dev_check_readonly(ptr, ptr, i64, i64)",
        "declare void @pran_dev_check_no_alias(ptr, ptr, i64, ptr, i64)",
        "declare void @pran_print_str(ptr)",
        "declare void @pran_print_i64(i64)",
        "declare void @pran_print_i32(i32)",
        "declare void @pran_print_u32(i32)",
        "declare void @pran_print_f32(float)",
        "declare void @pran_print_f64(double)",
        "declare void @pran_print_bool(i32)",
        "declare void @pran_print_nl()",
        "declare void @pran_eprint_str(ptr)",
        "declare void @pran_eprint_nl()",
        "declare void @pran_stdout_flush()",
        "declare i64 @pran_stdin_read_line(ptr, i64)",
        "declare i64 @pran_clock_ns()",
        "declare void @pran_sleep_us(i64)",
        "declare void @pran_init_args(i32, ptr)",
        "declare i64 @pran_argc()",
        "declare ptr @pran_argv(i64)",
        "declare ptr @pran_fs_read_to_string(ptr)",
        "declare i64 @pran_fs_write_string(ptr, ptr, i64)",
        "declare i64 @pran_fs_append_string(ptr, ptr, i64)",
        "declare i64 @pran_fs_exists(ptr)",
        "declare i64 @pran_fs_remove(ptr)",
        "declare i64 @pran_fs_mkdir(ptr)",
        "declare i64 @pran_file_size(ptr)",
        "declare i64 @pran_read_file_bytes(ptr, ptr, i64)",
        "declare double @pran_json_get_f64(ptr, ptr)",
        "declare i64 @pran_json_get_i64(ptr, ptr)",
        "declare double @pran_simd_reduce_sum_f32(ptr, i64)",
        "declare double @pran_simd_reduce_sum_f64(ptr, i64)",
        "declare ptr @pran_env_get(ptr)",
        "declare i64 @pran_env_has(ptr)",
        "declare i64 @pran_env_cwd(ptr, i64)",
        "declare void @pran_process_exit(i64)",
        "declare i64 @pran_process_exec(ptr)",
        "declare i64 @pran_str_len(ptr)",
        "declare i64 @pran_str_eq(ptr, ptr)",
        "declare i64 @pran_i64_to_str(i64, ptr, i64)",
        "declare ptr @pran_mutex_new()",
        "declare void @pran_mutex_lock(ptr)",
        "declare void @pran_mutex_unlock(ptr)",
        "declare void @pran_mutex_destroy(ptr)",
        "declare i64 @pran_atomic_load_acq(ptr)",
        "declare void @pran_atomic_store_rel(ptr, i64)",
        "declare i64 @pran_atomic_fetch_add(ptr, i64)",
        "declare void @pran_cpu_pause()",
        "declare i64 @pran_thread_spawn(ptr, ptr)",
        "declare i64 @pran_thread_spawn_owned(ptr, ptr)",
        "declare i64 @pran_thread_join(i64)",
        "declare void @pran_sort_i64(ptr, i64)",
        "declare void @pran_mem_copy(ptr, ptr, i64)",
        "declare void @pran_mem_zero(ptr, i64)",
        "declare i64 @pran_mem_eq(ptr, ptr, i64)",
        "declare double @pran_math_pow(double, double)",
        "declare double @pran_math_exp(double)",
        "declare double @pran_math_log(double)",
        "declare double @pran_math_floor(double)",
        "declare double @pran_math_ceil(double)",
        "declare i64 @pran_rand_os_seed()",
        "declare ptr @pran_pool_new(i64, i64)",
        "declare i64 @pran_pool_alloc(ptr)",
        "declare i64 @pran_pool_free(ptr, i64)",
        "declare i64 @pran_pool_get_i64(ptr, i64, i64)",
        "declare i64 @pran_pool_set_i64(ptr, i64, i64, i64)",
        "declare i64 @pran_pool_live(ptr)",
        "declare void @pran_pool_destroy(ptr)",
        "declare ptr @pran_chan_new(i64)",
        "declare i64 @pran_chan_send(ptr, i64)",
        "declare i64 @pran_chan_recv(ptr)",
        "declare i64 @pran_chan_try_recv(ptr, ptr)",
        "declare void @pran_chan_destroy(ptr)",
        "declare ptr @pran_ring_new(i64, i64)",
        "declare i32 @pran_ring_push(ptr, ptr)",
        "declare i64 @pran_ring_len(ptr)",
        "declare ptr @pran_ring_get(ptr, i64)",
        "declare void @pran_ring_free(ptr)",
        "declare i64 @pran_net_listen(i64)",
        "declare i64 @pran_net_accept(i64)",
        "declare i64 @pran_net_listen_blocking(i64)",
        "declare i64 @pran_net_accept_blocking(i64)",
        "declare i64 @pran_net_epoll_create()",
        "declare i64 @pran_net_epoll_add(i64, i64)",
        "declare i64 @pran_net_epoll_wait(i64, ptr, i64)",
        "declare i64 @pran_net_read(i64, ptr, i64)",
        "declare i64 @pran_net_write(i64, ptr, i64)",
        "declare void @pran_net_close(i64)",
        "declare i32 @pran_http_start(i32, ptr)",
        "declare void @pran_http_stop()",
    ]
}

fn gc_native_decls() -> Vec<&'static str> {
    vec![
        "declare ptr @pran_gc_alloc(i64)",
        "declare void @pran_gc_collect()",
        "declare void @pran_gc_push_root(ptr)",
        "declare void @pran_gc_pop_roots(i64)",
        "declare i64 @pran_gc_cycles()",
        "declare i64 @pran_gc_live_bytes()",
        "declare i64 @pran_gc_freed_bytes()",
        "declare i64 @pran_gc_old_bytes()",
        "declare void @pran_gc_storm_start(i32)",
        "declare void @pran_gc_storm_stop()",
    ]
}

fn emit_alloca(entry_ir: &mut String, is_amdgpu: bool, name: &str, ty_spec: &str) {
    if is_amdgpu {
        let _ = writeln!(entry_ir, "  {}_a = alloca {}, align 8, addrspace(5)", name, ty_spec);
        let _ = writeln!(entry_ir, "  {} = addrspacecast ptr addrspace(5) {}_a to ptr", name, name);
    } else {
        let _ = writeln!(entry_ir, "  {} = alloca {}, align 8", name, ty_spec);
    }
}

/// Emits complete LLVM IR (and optional C header for `--lib`) directly from a
/// verified `PirModule`. Shares the exact same `PirType`, `sret`, and `mut self`
/// aggregate ABI as the Cranelift JIT backend.
pub fn emit_llvm_from_pir(
    pir: &PirModule,
    lifted_jvm: &[LiftedJvmMethod],
    opts: &CodegenOpts,
) -> Result<(String, String), String> {
    let mut preamble = String::new();
    let mut defs_ir = String::new();
    let mut header = String::from(
        "#ifndef PRAN_LIB_H\n#define PRAN_LIB_H\n#include <stdint.h>\n#ifdef __cplusplus\nextern \"C\" {\n#endif\n",
    );

    match opts.target {
        TargetKind::Wasm => {
            preamble.push_str(
                "target datalayout = \"e-m:e-p:32:32-p10:8:8-p20:8:8-i64:64-f128:64-n32:64-S128-ni:1:10:20\"\n",
            );
            preamble.push_str("target triple = \"wasm32-unknown-unknown\"\n\n");
        }
        TargetKind::Nvptx => {
            preamble.push_str(
                "target datalayout = \"e-p:64:64:64-i1:8:8-i8:8:8-i16:16:16-i32:32:32-i64:64:64-f32:32:32-f64:64:64-v16:16:16-v32:32:32-v64:64:64-v128:128:128-n16:32:64\"\n",
            );
            preamble.push_str("target triple = \"nvptx64-nvidia-cuda\"\n\n");
        }
        TargetKind::Amdgpu => {
            preamble.push_str(
                "target datalayout = \"e-p:64:64-p1:64:64-p2:32:32-p3:32:32-p4:64:64-p5:32:32-p6:32:32-p7:160:256:256:32-p8:128:128-p9:192:256:256:32-i64:64-v16:16-v24:32-v32:32-v48:64-v96:128-v192:256-v256:256-v512:512-v1024:1024-v2048:2048-n32:64-S32-A5-G1-ni:7:8:9\"\n",
            );
            preamble.push_str("target triple = \"amdgcn-amd-amdhsa\"\n\n");
        }
        TargetKind::Native => {}
    }

    // String globals
    for (i, s) in pir.strings.iter().enumerate() {
        let (esc, len) = esc_llvm_str(s);
        let _ = writeln!(
            preamble,
            "@.pstr.{} = private unnamed_addr constant [{} x i8] c\"{}\"",
            i, len, esc
        );
    }
    if !pir.strings.is_empty() {
        preamble.push('\n');
    }

    // Runtime declarations & exact signature map
    let mut rt_sigs: HashMap<String, (Vec<String>, String)> = HashMap::new();
    let mut need_memcpy = false;
    let mut need_memset = false;
    let mut need_fma_f32 = false;
    let mut replay_strs: Vec<String> = Vec::new();
    let mut replay_str_map: HashMap<String, usize> = HashMap::new();
    let mut wasm_attr_groups: Vec<String> = Vec::new();

    if opts.target == TargetKind::Native {
        for d in base_native_decls() {
            let _ = writeln!(preamble, "{}", d);
            if let Some((nm, sig)) = parse_decl_sig(d) {
                rt_sigs.insert(nm, sig);
            }
        }
        if !opts.no_gc {
            for d in gc_native_decls() {
                let _ = writeln!(preamble, "{}", d);
                if let Some((nm, sig)) = parse_decl_sig(d) {
                    rt_sigs.insert(nm, sig);
                }
            }
        }
        preamble.push('\n');
        need_memcpy = true;
        need_memset = true;
    } else if opts.target == TargetKind::Amdgpu {
        preamble.push_str("declare ptr addrspace(4) @llvm.amdgcn.dispatch.ptr()\n");
        preamble.push_str("declare i32 @llvm.amdgcn.workitem.id.x()\n");
        preamble.push_str("declare i32 @llvm.amdgcn.workgroup.id.x()\n\n");
    } else if opts.target == TargetKind::Nvptx {
        preamble.push_str("declare i32 @llvm.nvvm.read.ptx.sreg.tid.x()\n");
        preamble.push_str("declare i32 @llvm.nvvm.read.ptx.sreg.ctaid.x()\n");
        preamble.push_str("declare i32 @llvm.nvvm.read.ptx.sreg.ntid.x()\n\n");
    }

    // User function & extern signatures
    let lifted_names: HashSet<&str> = lifted_jvm.iter().map(|m| m.pran_name.as_str()).collect();
    let mut user_sigs: HashMap<&str, (&PirType, &[PirParam])> = HashMap::new();
    for f in &pir.functions {
        user_sigs.insert(f.name.as_str(), (&f.ret_ty, &f.params));
    }

    // Declare non-JVM extern "C" / header functions (expanding Slice[T] -> (ptr, i64) for C ABI)
    let mut ext_names_sorted: Vec<&String> = pir.externs.keys().collect();
    ext_names_sorted.sort();
    let mut emitted_any_ext = false;
    for ename in ext_names_sorted {
        let ext = &pir.externs[ename];
        if ext.is_jvm || lifted_names.contains(ename.as_str()) {
            continue;
        }
        if opts.target != TargetKind::Native {
            continue;
        }
        let mut c_params = Vec::new();
        for p in &ext.params {
            if matches!(p, PirType::Slice(_)) {
                c_params.push("ptr".to_string());
                c_params.push("i64".to_string());
            } else {
                c_params.push(ll_ty(p).to_string());
            }
        }
        let rty = ll_ty(&ext.ret_ty).to_string();
        let _ = writeln!(preamble, "declare {} @{}({})", rty, ext.name, c_params.join(", "));
        rt_sigs.insert(ext.name.clone(), (c_params, rty));
        emitted_any_ext = true;
    }
    if emitted_any_ext {
        preamble.push('\n');
    }

    // Emit lifted JVM pure-leaf functions directly into LLVM IR (0 JVM / 0 JNI symbols!)
    for m in lifted_jvm {
        let _ = writeln!(defs_ir, "; Lifted JVM pure-leaf: {}.{}", m.class_name, m.method_name);
        defs_ir.push_str(&m.llvm_ir);
        defs_ir.push('\n');
    }

    // Lower every PIR function into LLVM IR
    for f in &pir.functions {
        let is_main = f.name == "main" && opts.target == TargetKind::Native && !opts.is_lib;
        let uses_sret = f.ret_ty.is_agg();
        let ret_s = if is_main {
            "i32"
        } else if uses_sret {
            "void"
        } else {
            ll_ty(&f.ret_ty)
        };

        let mut param_parts = Vec::new();
        if is_main {
            param_parts.push("i32 %argc".to_string());
            param_parts.push("ptr %argv".to_string());
        } else {
            if uses_sret {
                param_parts.push("ptr %sret".to_string());
            }
            for (i, p) in f.params.iter().enumerate() {
                let na = if f.meta.is_pfun && matches!(p.ty, PirType::Ptr | PirType::Slice(_)) {
                    " noalias"
                } else {
                    ""
                };
                param_parts.push(format!("{}{} %p{}", ll_ty(&p.ty), na, i));
            }
        }

        if opts.is_lib && f.meta.is_export_c {
            let c_ret = match f.ret_ty {
                PirType::Void => "void",
                PirType::I32 => "int32_t",
                PirType::I64 => "int64_t",
                PirType::F32 => "float",
                PirType::F64 => "double",
                _ => "void*",
            };
            let c_ps: Vec<&str> = f
                .params
                .iter()
                .map(|p| match p.ty {
                    PirType::I32 => "int32_t",
                    PirType::I64 => "int64_t",
                    PirType::F32 => "float",
                    PirType::F64 => "double",
                    _ => "void*",
                })
                .collect();
            let _ = writeln!(header, "{} {}({});", c_ret, f.name, c_ps.join(", "));
        }

        let fn_attr = if f.meta.is_gpu && opts.target == TargetKind::Amdgpu {
            "amdgpu_kernel "
        } else if f.meta.is_gpu && opts.target == TargetKind::Nvptx {
            "ptx_kernel "
        } else {
            ""
        };
        let wasm_attr_ref = if opts.target == TargetKind::Wasm
            && (f.meta.is_wasm || f.meta.is_export_c || f.meta.is_pub)
        {
            let idx = wasm_attr_groups.len();
            wasm_attr_groups.push(format!(
                "attributes #{} = {{ \"wasm-export-name\"=\"{}\" }}",
                idx, f.name
            ));
            format!(" #{}", idx)
        } else {
            String::new()
        };
        let _ = writeln!(
            defs_ir,
            "define {}{} @{}({}){} {{",
            fn_attr,
            ret_s,
            f.name,
            param_parts.join(", "),
            wasm_attr_ref
        );

        let mut tmp = 0u32;
        let mut next_t = || {
            let n = tmp;
            tmp += 1;
            format!("%t{}", n)
        };

        // Map slot ID -> LLVM pointer name (for `mut self` aggregate params, points straight to `%p{pi}`!)
        let is_amdgpu = opts.target == TargetKind::Amdgpu;
        let mut slot_ptr: HashMap<u32, String> = HashMap::new();
        let mut entry_ir = String::new();
        if is_main {
            let _ = writeln!(entry_ir, "  call void @pran_init_args(i32 %argc, ptr %argv)");
            if opts.dev {
                let _ = writeln!(entry_ir, "  call void @pran_bucket_set_dev_poison(i32 1)");
            }
        }
        for s in &f.slots {
            // `mut` aggregate parameter: mutate caller's struct slot IN PLACE (do NOT memcpy to a dead local!)
            if !is_main && (s.id.0 as usize) < f.params.len() {
                let p = &f.params[s.id.0 as usize];
                if p.ty.is_agg() && p.is_mut {
                    slot_ptr.insert(s.id.0, format!("%p{}", s.id.0));
                    continue;
                }
            }
            slot_ptr.insert(s.id.0, format!("%s{}", s.id.0));
            if s.ty.is_agg() {
                let b = agg_bytes(pir, &s.ty);
                emit_alloca(&mut entry_ir, is_amdgpu, &format!("%s{}", s.id.0), &format!("[{} x i8]", b));
                let _ = writeln!(
                    entry_ir,
                    "  call void @llvm.memset.p0.i64(ptr %s{}, i8 0, i64 {}, i1 false)",
                    s.id.0, b
                );
                need_memset = true;
            } else {
                emit_alloca(&mut entry_ir, is_amdgpu, &format!("%s{}", s.id.0), ll_ty(&s.ty));
            }
        }
        for (pi, p) in f.params.iter().enumerate() {
            if !is_main && pi < f.slots.len() {
                if p.ty.is_agg() {
                    if !p.is_mut {
                        let b = agg_bytes(pir, &p.ty);
                        let _ = writeln!(
                            entry_ir,
                            "  call void @llvm.memcpy.p0.p0.i64(ptr %s{}, ptr %p{}, i64 {}, i1 false)",
                            pi, pi, b
                        );
                        need_memcpy = true;
                    }
                } else {
                    let _ = writeln!(entry_ir, "  store {} %p{}, ptr %s{}", ll_ty(&p.ty), pi, pi);
                }
            }
        }

        // Track BOTH SSA register name AND exact LLVM IR type of every lowered ValueId!
        let mut vnames: HashMap<u32, String> = HashMap::new();
        let mut vlltys: HashMap<u32, String> = HashMap::new();
        let get_v = |id: u32, vnames: &HashMap<u32, String>, vlltys: &HashMap<u32, String>| -> (String, String) {
            let nm = vnames.get(&id).cloned().unwrap_or_else(|| "0".to_string());
            let ty = vlltys
                .get(&id)
                .cloned()
                .unwrap_or_else(|| ll_ty(f.value_types.get(id as usize).unwrap_or(&PirType::I64)).to_string());
            (nm, ty)
        };

        let mut bb0_body = String::new();
        let mut rest_ir = String::new();
        let fmf = if f.meta.is_fastmath || opts.fast_math { "fast " } else { "" };

        for (bi, blk) in f.blocks.iter().enumerate() {
            let body_ir = if bi == 0 { &mut bb0_body } else { &mut rest_ir };
            if bi > 0 {
                let _ = writeln!(body_ir, "bb{}:", blk.id.0);
            }
            for inst in &blk.insts {
                match inst {
                    PirInst::ConstInt { dst, val, ty } => {
                        let t = next_t();
                        let lt = ll_ty(ty);
                        let _ = writeln!(body_ir, "  {} = add {} {}, 0", t, lt, val);
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, lt.to_string());
                    }
                    PirInst::ConstFloat { dst, val, ty } => {
                        let t = next_t();
                        let lt = ll_ty(ty);
                        let lit = if matches!(ty, PirType::F32) {
                            format!("0x{:016X}", (*val as f32 as f64).to_bits())
                        } else {
                            format!("0x{:016X}", val.to_bits())
                        };
                        let _ = writeln!(body_ir, "  {} = fadd {} {}, 0.0", t, lt, lit);
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, lt.to_string());
                    }
                    PirInst::ConstBool { dst, val } => {
                        vnames.insert(dst.0, if *val { "1".to_string() } else { "0".to_string() });
                        vlltys.insert(dst.0, "i1".to_string());
                    }
                    PirInst::ConstStr { dst, str_id } => {
                        vnames.insert(dst.0, format!("@.pstr.{}", str_id));
                        vlltys.insert(dst.0, "ptr".to_string());
                    }
                    PirInst::SlotLoad { dst, slot, ty } => {
                        let sp = slot_ptr.get(&slot.0).cloned().unwrap_or_else(|| format!("%s{}", slot.0));
                        if ty.is_agg() {
                            vnames.insert(dst.0, sp);
                            vlltys.insert(dst.0, "ptr".to_string());
                        } else {
                            let t = next_t();
                            let lt = ll_ty(ty);
                            let _ = writeln!(body_ir, "  {} = load {}, ptr {}", t, lt, sp);
                            vnames.insert(dst.0, t);
                            vlltys.insert(dst.0, lt.to_string());
                        }
                    }
                    PirInst::SlotStore { slot, val } => {
                        let sp = slot_ptr.get(&slot.0).cloned().unwrap_or_else(|| format!("%s{}", slot.0));
                        let (vn, vt_ll) = get_v(val.0, &vnames, &vlltys);
                        let st_pir = f.slots.iter().find(|s| s.id == *slot).map(|s| &s.ty).unwrap_or(&PirType::I64);
                        if st_pir.is_agg() {
                            let b = agg_bytes(pir, st_pir);
                            let vp = coerce_ll(body_ir, &mut next_t, &vn, &vt_ll, "ptr");
                            let _ = writeln!(
                                body_ir,
                                "  call void @llvm.memcpy.p0.p0.i64(ptr {}, ptr {}, i64 {}, i1 false)",
                                sp, vp, b
                            );
                            need_memcpy = true;
                        } else {
                            let want = ll_ty(st_pir);
                            let cv = coerce_ll(body_ir, &mut next_t, &vn, &vt_ll, want);
                            let _ = writeln!(body_ir, "  store {} {}, ptr {}", want, cv, sp);
                        }
                    }
                    PirInst::SlotAddr { dst, slot } => {
                        let sp = slot_ptr.get(&slot.0).cloned().unwrap_or_else(|| format!("%s{}", slot.0));
                        vnames.insert(dst.0, sp);
                        vlltys.insert(dst.0, "ptr".to_string());
                    }
                    PirInst::BinOp { dst, op, lhs, rhs, ty } => {
                        let lt_pir = f.value_types.get(lhs.0 as usize).unwrap_or(&PirType::I64);
                        let rt_pir = f.value_types.get(rhs.0 as usize).unwrap_or(&PirType::I64);
                        let (lvn, lll) = get_v(lhs.0, &vnames, &vlltys);
                        let (rvn, rll) = get_v(rhs.0, &vnames, &vlltys);
                        let is_fp = lt_pir.is_float() || rt_pir.is_float() || lll == "float" || lll == "double" || rll == "float" || rll == "double";
                        if is_fp {
                            let fty = if lll == "double" || rll == "double" || matches!(lt_pir, PirType::F64) || matches!(rt_pir, PirType::F64) {
                                "double"
                            } else {
                                "float"
                            };
                            let lc = coerce_ll(body_ir, &mut next_t, &lvn, &lll, fty);
                            let rc = coerce_ll(body_ir, &mut next_t, &rvn, &rll, fty);
                            let t = next_t();
                            let op_s = match op {
                                PirBinOp::Add => "fadd",
                                PirBinOp::Sub => "fsub",
                                PirBinOp::Mul => "fmul",
                                PirBinOp::Div => "fdiv",
                                PirBinOp::Rem => "frem",
                                PirBinOp::Eq => "fcmp oeq",
                                PirBinOp::Ne => "fcmp one",
                                PirBinOp::Lt => "fcmp olt",
                                PirBinOp::Le => "fcmp ole",
                                PirBinOp::Gt => "fcmp ogt",
                                PirBinOp::Ge => "fcmp oge",
                                _ => "fadd",
                            };
                            let _ = writeln!(body_ir, "  {} = {} {}{} {}, {}", t, op_s, fmf, fty, lc, rc);
                            vnames.insert(dst.0, t);
                            vlltys.insert(dst.0, if op.is_cmp() { "i1" } else { fty }.to_string());
                        } else {
                            let ity = if op.is_cmp() {
                                if lll == "ptr" || rll == "ptr" || lll == "i64" || rll == "i64" {
                                    "i64"
                                } else if lll == "i32" || rll == "i32" {
                                    "i32"
                                } else {
                                    "i1"
                                }
                            } else {
                                let wt = ll_ty(ty);
                                if wt == "ptr" { "i64" } else { wt }
                            };
                            let lc = coerce_ll(body_ir, &mut next_t, &lvn, &lll, ity);
                            let rc = coerce_ll(body_ir, &mut next_t, &rvn, &rll, ity);
                            let t = next_t();
                            let op_s = match op {
                                PirBinOp::Add => "add",
                                PirBinOp::Sub => "sub",
                                PirBinOp::Mul => "mul",
                                PirBinOp::Div => "sdiv",
                                PirBinOp::Rem => "srem",
                                PirBinOp::BitAnd => "and",
                                PirBinOp::BitOr => "or",
                                PirBinOp::BitXor => "xor",
                                PirBinOp::Shl => "shl",
                                PirBinOp::Shr => "ashr",
                                PirBinOp::Eq => "icmp eq",
                                PirBinOp::Ne => "icmp ne",
                                PirBinOp::Lt => "icmp slt",
                                PirBinOp::Le => "icmp sle",
                                PirBinOp::Gt => "icmp sgt",
                                PirBinOp::Ge => "icmp sge",
                            };
                            let _ = writeln!(body_ir, "  {} = {} {} {}, {}", t, op_s, ity, lc, rc);
                            vnames.insert(dst.0, t);
                            vlltys.insert(dst.0, if op.is_cmp() { "i1" } else { ity }.to_string());
                        }
                    }
                    PirInst::UnOp { dst, op, val, ty } => {
                        let (vn, vll) = get_v(val.0, &vnames, &vlltys);
                        let t = next_t();
                        let res_ty = match op {
                            PirUnOp::Neg if ty.is_float() => {
                                let fty = ll_ty(ty);
                                let cv = coerce_ll(body_ir, &mut next_t, &vn, &vll, fty);
                                let _ = writeln!(body_ir, "  {} = fneg {} {}", t, fty, cv);
                                fty
                            }
                            PirUnOp::Neg => {
                                let ity = if ll_ty(ty) == "ptr" { "i64" } else { ll_ty(ty) };
                                let cv = coerce_ll(body_ir, &mut next_t, &vn, &vll, ity);
                                let _ = writeln!(body_ir, "  {} = sub {} 0, {}", t, ity, cv);
                                ity
                            }
                            PirUnOp::Not => {
                                let cv = coerce_ll(body_ir, &mut next_t, &vn, &vll, "i1");
                                let _ = writeln!(body_ir, "  {} = xor i1 {}, true", t, cv);
                                "i1"
                            }
                            PirUnOp::BitNot => {
                                let ity = if ll_ty(ty) == "ptr" { "i64" } else { ll_ty(ty) };
                                let cv = coerce_ll(body_ir, &mut next_t, &vn, &vll, ity);
                                let _ = writeln!(body_ir, "  {} = xor {} {}, -1", t, ity, cv);
                                ity
                            }
                        };
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, res_ty.to_string());
                    }
                    PirInst::Cast { dst, val, to, .. } => {
                        let (vn, vll) = get_v(val.0, &vnames, &vlltys);
                        let tt = ll_ty(to);
                        let cv = coerce_ll(body_ir, &mut next_t, &vn, &vll, tt);
                        vnames.insert(dst.0, cv);
                        vlltys.insert(dst.0, tt.to_string());
                    }
                    PirInst::StructInit { dst, name, fields } => {
                        let b = agg_bytes(pir, &PirType::Struct(name.clone()));
                        let t = next_t();
                        emit_alloca(&mut entry_ir, is_amdgpu, &t, &format!("[{} x i8]", b));
                        let _ = writeln!(
                            body_ir,
                            "  call void @llvm.memset.p0.i64(ptr {}, i8 0, i64 {}, i1 false)",
                            t, b
                        );
                        need_memset = true;
                        if let Some(sd) = pir.structs.get(name) {
                            for (fi, fv) in fields.iter().enumerate() {
                                let off = PirType::field_offset(sd, fi, &pir.structs, &pir.enums);
                                let gp = next_t();
                                let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 {}", gp, t, off);
                                let (fvn, fll) = get_v(fv.0, &vnames, &vlltys);
                                let fty = &sd.fields[fi].1;
                                if fty.is_agg() {
                                    let fp = coerce_ll(body_ir, &mut next_t, &fvn, &fll, "ptr");
                                    let _ = writeln!(
                                        body_ir,
                                        "  call void @llvm.memcpy.p0.p0.i64(ptr {}, ptr {}, i64 {}, i1 false)",
                                        gp,
                                        fp,
                                        agg_bytes(pir, fty)
                                    );
                                    need_memcpy = true;
                                } else {
                                    let want = ll_ty(fty);
                                    let fc = coerce_ll(body_ir, &mut next_t, &fvn, &fll, want);
                                    let _ = writeln!(body_ir, "  store {} {}, ptr {}", want, fc, gp);
                                }
                            }
                        }
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, "ptr".to_string());
                    }
                    PirInst::FieldGet { dst, base, struct_name, field_idx, ty } => {
                        let (bv, bll) = get_v(base.0, &vnames, &vlltys);
                        let bp = coerce_ll(body_ir, &mut next_t, &bv, &bll, "ptr");
                        let off = pir
                            .structs
                            .get(struct_name)
                            .map(|sd| PirType::field_offset(sd, *field_idx as usize, &pir.structs, &pir.enums))
                            .unwrap_or((*field_idx as u64) * 8);
                        let gp = next_t();
                        let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 {}", gp, bp, off);
                        if ty.is_agg() {
                            vnames.insert(dst.0, gp);
                            vlltys.insert(dst.0, "ptr".to_string());
                        } else {
                            let t = next_t();
                            let lt = ll_ty(ty);
                            let _ = writeln!(body_ir, "  {} = load {}, ptr {}", t, lt, gp);
                            vnames.insert(dst.0, t);
                            vlltys.insert(dst.0, lt.to_string());
                        }
                    }
                    PirInst::FieldSet { base_slot, struct_name, field_idx, val } => {
                        let sp = slot_ptr.get(&base_slot.0).cloned().unwrap_or_else(|| format!("%s{}", base_slot.0));
                        let off = pir
                            .structs
                            .get(struct_name)
                            .map(|sd| PirType::field_offset(sd, *field_idx as usize, &pir.structs, &pir.enums))
                            .unwrap_or((*field_idx as u64) * 8);
                        let gp = next_t();
                        let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 {}", gp, sp, off);
                        let (vn, vll) = get_v(val.0, &vnames, &vlltys);
                        let fty = pir
                            .structs
                            .get(struct_name)
                            .and_then(|sd| sd.fields.get(*field_idx as usize))
                            .map(|(_, t)| t.clone())
                            .unwrap_or_else(|| f.value_types.get(val.0 as usize).cloned().unwrap_or(PirType::I64));
                        if fty.is_agg() {
                            let vp = coerce_ll(body_ir, &mut next_t, &vn, &vll, "ptr");
                            let _ = writeln!(
                                body_ir,
                                "  call void @llvm.memcpy.p0.p0.i64(ptr {}, ptr {}, i64 {}, i1 false)",
                                gp,
                                vp,
                                agg_bytes(pir, &fty)
                            );
                            need_memcpy = true;
                        } else {
                            let want = ll_ty(&fty);
                            let vc = coerce_ll(body_ir, &mut next_t, &vn, &vll, want);
                            let _ = writeln!(body_ir, "  store {} {}, ptr {}", want, vc, gp);
                        }
                    }
                    PirInst::PrintStr { str_id } => {
                        let _ = writeln!(body_ir, "  call void @pran_print_str(ptr @.pstr.{})", str_id);
                    }
                    PirInst::PrintVal { val, ty } => {
                        let (vn, vll) = get_v(val.0, &vnames, &vlltys);
                        match ty {
                            PirType::Ptr => {
                                let pv = coerce_ll(body_ir, &mut next_t, &vn, &vll, "ptr");
                                let _ = writeln!(body_ir, "  call void @pran_print_str(ptr {})", pv);
                            }
                            PirType::F32 => {
                                let fv = coerce_ll(body_ir, &mut next_t, &vn, &vll, "float");
                                let _ = writeln!(body_ir, "  call void @pran_print_f32(float {})", fv);
                            }
                            PirType::F64 => {
                                let fv = coerce_ll(body_ir, &mut next_t, &vn, &vll, "double");
                                let _ = writeln!(body_ir, "  call void @pran_print_f64(double {})", fv);
                            }
                            PirType::I1 => {
                                let w = coerce_ll(body_ir, &mut next_t, &vn, &vll, "i32");
                                let _ = writeln!(body_ir, "  call void @pran_print_bool(i32 {})", w);
                            }
                            _ => {
                                let iv = coerce_ll(body_ir, &mut next_t, &vn, &vll, "i64");
                                let _ = writeln!(body_ir, "  call void @pran_print_i64(i64 {})", iv);
                            }
                        }
                    }
                    PirInst::PrintNl => {
                        body_ir.push_str("  call void @pran_print_nl()\n");
                    }
                    PirInst::BoundsCheck { idx, len } => {
                        let (iv, ill) = get_v(idx.0, &vnames, &vlltys);
                        let (lv, lll) = get_v(len.0, &vnames, &vlltys);
                        let ic = coerce_ll(body_ir, &mut next_t, &iv, &ill, "i64");
                        let lc = coerce_ll(body_ir, &mut next_t, &lv, &lll, "i64");
                        let c = next_t();
                        let pb = format!("oob_p_{}", c.trim_start_matches("%t"));
                        let ob = format!("oob_ok_{}", c.trim_start_matches("%t"));
                        let _ = writeln!(body_ir, "  {} = icmp uge i64 {}, {}", c, ic, lc);
                        let _ = writeln!(body_ir, "  br i1 {}, label %{}, label %{}", c, pb, ob);
                        let _ = writeln!(body_ir, "{}:", pb);
                        let _ = writeln!(body_ir, "  call void @pran_bounds_panic(i64 {}, i64 {})", ic, lc);
                        body_ir.push_str("  unreachable\n");
                        let _ = writeln!(body_ir, "{}:", ob);
                    }
                    PirInst::SoaAlloc { dst, struct_name, len, is_bucket } => {
                        let (lv, lll) = get_v(len.0, &vnames, &vlltys);
                        let lc = coerce_ll(body_ir, &mut next_t, &lv, &lll, "i64");
                        let nfields = pir.structs.get(struct_name).map(|s| s.fields.len()).unwrap_or(1);
                        let hdr_bytes = (nfields as u64) * 8 + 8;
                        let hdr = next_t();
                        emit_alloca(&mut entry_ir, is_amdgpu, &hdr, &format!("[{} x i8]", hdr_bytes));
                        for fi in 0..nfields {
                            let fbytes = pir
                                .structs
                                .get(struct_name)
                                .and_then(|s| s.fields.get(fi))
                                .map(|(_, t)| t.byte_size(&pir.structs, &pir.enums).max(4))
                                .unwrap_or(8);
                            let col = next_t();
                            if *is_bucket {
                                let tot = next_t();
                                let _ = writeln!(body_ir, "  {} = mul i64 {}, {}", tot, lc, fbytes);
                                let _ = writeln!(body_ir, "  {} = call ptr @pran_bucket_alloc(i64 {})", col, tot);
                            } else {
                                let _ = writeln!(
                                    body_ir,
                                    "  {} = call ptr @pran_slab_alloc(i64 {}, i64 {})",
                                    col, fbytes, lc
                                );
                            }
                            let gp = next_t();
                            let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 {}", gp, hdr, fi * 8);
                            let _ = writeln!(body_ir, "  store ptr {}, ptr {}", col, gp);
                        }
                        let lgp = next_t();
                        let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 {}", lgp, hdr, nfields * 8);
                        let _ = writeln!(body_ir, "  store i64 {}, ptr {}", lc, lgp);
                        vnames.insert(dst.0, hdr);
                        vlltys.insert(dst.0, "ptr".to_string());
                    }
                    PirInst::SoaColPtr { dst, slab, field_idx, .. } => {
                        let (sv, sll) = get_v(slab.0, &vnames, &vlltys);
                        let sp = coerce_ll(body_ir, &mut next_t, &sv, &sll, "ptr");
                        let gp = next_t();
                        let t = next_t();
                        let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 {}", gp, sp, (*field_idx as u64) * 8);
                        let _ = writeln!(body_ir, "  {} = load ptr, ptr {}", t, gp);
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, "ptr".to_string());
                    }
                    PirInst::SoaLen { dst, slab, struct_name } => {
                        let (sv, sll) = get_v(slab.0, &vnames, &vlltys);
                        let sp = coerce_ll(body_ir, &mut next_t, &sv, &sll, "ptr");
                        let nfields = pir.structs.get(struct_name).map(|s| s.fields.len()).unwrap_or(1);
                        let gp = next_t();
                        let t = next_t();
                        let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 {}", gp, sp, (nfields as u64) * 8);
                        let _ = writeln!(body_ir, "  {} = load i64, ptr {}", t, gp);
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, "i64".to_string());
                    }
                    PirInst::BucketMark { dst } => {
                        let t = next_t();
                        let _ = writeln!(body_ir, "  {} = call i64 @pran_bucket_mark()", t);
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, "i64".to_string());
                    }
                    PirInst::BucketReset { mark } => {
                        let (mv, mll) = get_v(mark.0, &vnames, &vlltys);
                        let mc = coerce_ll(body_ir, &mut next_t, &mv, &mll, "i64");
                        let _ = writeln!(body_ir, "  call void @pran_bucket_reset(i64 {})", mc);
                    }
                    PirInst::BucketAlloc { dst, bytes, .. } => {
                        let (bv, bll) = get_v(bytes.0, &vnames, &vlltys);
                        let bc = coerce_ll(body_ir, &mut next_t, &bv, &bll, "i64");
                        let t = next_t();
                        let _ = writeln!(body_ir, "  {} = call ptr @pran_bucket_alloc(i64 {})", t, bc);
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, "ptr".to_string());
                    }
                    PirInst::SlabAlloc { dst, elem_bytes, count } => {
                        let (cv, cll) = get_v(count.0, &vnames, &vlltys);
                        let cc = coerce_ll(body_ir, &mut next_t, &cv, &cll, "i64");
                        let t = next_t();
                        let _ = writeln!(
                            body_ir,
                            "  {} = call ptr @pran_slab_alloc(i64 {}, i64 {})",
                            t, elem_bytes, cc
                        );
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, "ptr".to_string());
                    }
                    PirInst::SliceNew { dst, ptr, len, .. } => {
                        let (pv, pll) = get_v(ptr.0, &vnames, &vlltys);
                        let (lv, lll) = get_v(len.0, &vnames, &vlltys);
                        let pc = coerce_ll(body_ir, &mut next_t, &pv, &pll, "ptr");
                        let lc = coerce_ll(body_ir, &mut next_t, &lv, &lll, "i64");
                        let t = next_t();
                        emit_alloca(&mut entry_ir, is_amdgpu, &t, "[16 x i8]");
                        let _ = writeln!(body_ir, "  store ptr {}, ptr {}", pc, t);
                        let gp = next_t();
                        let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 8", gp, t);
                        let _ = writeln!(body_ir, "  store i64 {}, ptr {}", lc, gp);
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, "ptr".to_string());
                    }
                    PirInst::SlicePtr { dst, slice } => {
                        let (sv, sll) = get_v(slice.0, &vnames, &vlltys);
                        let sp = coerce_ll(body_ir, &mut next_t, &sv, &sll, "ptr");
                        let t = next_t();
                        let _ = writeln!(body_ir, "  {} = load ptr, ptr {}", t, sp);
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, "ptr".to_string());
                    }
                    PirInst::SliceLen { dst, slice } => {
                        let (sv, sll) = get_v(slice.0, &vnames, &vlltys);
                        let sp = coerce_ll(body_ir, &mut next_t, &sv, &sll, "ptr");
                        let gp = next_t();
                        let t = next_t();
                        let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 8", gp, sp);
                        let _ = writeln!(body_ir, "  {} = load i64, ptr {}", t, gp);
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, "i64".to_string());
                    }
                    PirInst::SliceLoad { dst, slice, index, elem_ty } => {
                        let (sv, sll) = get_v(slice.0, &vnames, &vlltys);
                        let (iv, ill) = get_v(index.0, &vnames, &vlltys);
                        let sp = coerce_ll(body_ir, &mut next_t, &sv, &sll, "ptr");
                        let ic = coerce_ll(body_ir, &mut next_t, &iv, &ill, "i64");
                        let bp = next_t();
                        let gp = next_t();
                        let t = next_t();
                        let et = elem_ll_ty(elem_ty);
                        let _ = writeln!(body_ir, "  {} = load ptr, ptr {}", bp, sp);
                        let _ = writeln!(body_ir, "  {} = getelementptr {}, ptr {}, i64 {}", gp, et, bp, ic);
                        let _ = writeln!(body_ir, "  {} = load {}, ptr {}", t, et, gp);
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, et.to_string());
                    }
                    PirInst::SliceStore { slice, index, val, elem_ty } => {
                        let (sv, sll) = get_v(slice.0, &vnames, &vlltys);
                        let (iv, ill) = get_v(index.0, &vnames, &vlltys);
                        let (vv, vll) = get_v(val.0, &vnames, &vlltys);
                        let sp = coerce_ll(body_ir, &mut next_t, &sv, &sll, "ptr");
                        let ic = coerce_ll(body_ir, &mut next_t, &iv, &ill, "i64");
                        let et = elem_ll_ty(elem_ty);
                        let vc = coerce_ll(body_ir, &mut next_t, &vv, &vll, et);
                        let bp = next_t();
                        let gp = next_t();
                        let _ = writeln!(body_ir, "  {} = load ptr, ptr {}", bp, sp);
                        let _ = writeln!(body_ir, "  {} = getelementptr {}, ptr {}, i64 {}", gp, et, bp, ic);
                        let _ = writeln!(body_ir, "  store {} {}, ptr {}", et, vc, gp);
                    }
                    PirInst::PtrLoad { dst, base, index, elem_ty } => {
                        let (bv, bll) = get_v(base.0, &vnames, &vlltys);
                        let (iv, ill) = get_v(index.0, &vnames, &vlltys);
                        let bp = coerce_ll(body_ir, &mut next_t, &bv, &bll, "ptr");
                        let ic = coerce_ll(body_ir, &mut next_t, &iv, &ill, "i64");
                        let gp = next_t();
                        let t = next_t();
                        let et = elem_ll_ty(elem_ty);
                        let _ = writeln!(body_ir, "  {} = getelementptr {}, ptr {}, i64 {}", gp, et, bp, ic);
                        let _ = writeln!(body_ir, "  {} = load {}, ptr {}", t, et, gp);
                        if matches!(elem_ty, PirType::I1) {
                            let w = next_t();
                            let _ = writeln!(body_ir, "  {} = zext i8 {} to i64", w, t);
                            vnames.insert(dst.0, w);
                            vlltys.insert(dst.0, "i64".to_string());
                        } else {
                            vnames.insert(dst.0, t);
                            vlltys.insert(dst.0, et.to_string());
                        }
                    }
                    PirInst::PtrStore { base, index, val, elem_ty } => {
                        let (bv, bll) = get_v(base.0, &vnames, &vlltys);
                        let (iv, ill) = get_v(index.0, &vnames, &vlltys);
                        let (vv, vll) = get_v(val.0, &vnames, &vlltys);
                        let bp = coerce_ll(body_ir, &mut next_t, &bv, &bll, "ptr");
                        let ic = coerce_ll(body_ir, &mut next_t, &iv, &ill, "i64");
                        let gp = next_t();
                        let et = elem_ll_ty(elem_ty);
                        let _ = writeln!(body_ir, "  {} = getelementptr {}, ptr {}, i64 {}", gp, et, bp, ic);
                        let vc = coerce_ll(body_ir, &mut next_t, &vv, &vll, et);
                        let _ = writeln!(body_ir, "  store {} {}, ptr {}", et, vc, gp);
                    }
                    PirInst::ArrayAlloc { dst, elem_ty, elems } => {
                        let n = elems.len().max(1);
                        let et = elem_ll_ty(elem_ty);
                        let t = next_t();
                        emit_alloca(&mut entry_ir, is_amdgpu, &t, &format!("[{} x {}]", n, et));
                        for (i, ev) in elems.iter().enumerate() {
                            let gp = next_t();
                            let (evn, ell) = get_v(ev.0, &vnames, &vlltys);
                            let ec = coerce_ll(body_ir, &mut next_t, &evn, &ell, et);
                            let _ = writeln!(body_ir, "  {} = getelementptr {}, ptr {}, i64 {}", gp, et, t, i);
                            let _ = writeln!(body_ir, "  store {} {}, ptr {}", et, ec, gp);
                        }
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, "ptr".to_string());
                    }
                    PirInst::GcPushRoot { slot } => {
                        if !opts.no_gc {
                            let sp = slot_ptr.get(&slot.0).cloned().unwrap_or_else(|| format!("%s{}", slot.0));
                            let _ = writeln!(body_ir, "  call void @pran_gc_push_root(ptr {})", sp);
                        }
                    }
                    PirInst::GcPopRoots { count } => {
                        if !opts.no_gc {
                            let _ = writeln!(body_ir, "  call void @pran_gc_pop_roots(i64 {})", count);
                        }
                    }
                    PirInst::Call { dst, callee, args, ret_ty } => {
                        // GPU / native fused multiply-add intrinsic
                        if callee == "fma_f32" && args.len() == 3 {
                            need_fma_f32 = true;
                            let mut fargs = Vec::new();
                            for a in args {
                                let (av, all) = get_v(a.0, &vnames, &vlltys);
                                fargs.push(format!("float {}", coerce_ll(body_ir, &mut next_t, &av, &all, "float")));
                            }
                            let t = next_t();
                            let _ = writeln!(body_ir, "  {} = call float @llvm.fma.f32({})", t, fargs.join(", "));
                            if let Some(d) = dst {
                                vnames.insert(d.0, t);
                                vlltys.insert(d.0, "float".to_string());
                            }
                            continue;
                        }

                        let cname = if callee == "alloc_bytes" {
                            "pran_alloc_aligned"
                        } else if callee == "free_bytes" {
                            "pran_free_aligned"
                        } else {
                            callee.as_str()
                        };

                        // Non-JVM extern with Slice[T] param -> unpack { ptr, i64 } into (ptr, i64) for C ABI
                        if let Some(ext) = pir.externs.get(cname) {
                            if !ext.is_jvm {
                                let mut cargs = Vec::new();
                                for (i, a) in args.iter().enumerate() {
                                    let (av, all) = get_v(a.0, &vnames, &vlltys);
                                    if matches!(ext.params.get(i), Some(PirType::Slice(_))) {
                                        let sp = coerce_ll(body_ir, &mut next_t, &av, &all, "ptr");
                                        let pval = next_t();
                                        let lgp = next_t();
                                        let lval = next_t();
                                        let _ = writeln!(body_ir, "  {} = load ptr, ptr {}", pval, sp);
                                        let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 8", lgp, sp);
                                        let _ = writeln!(body_ir, "  {} = load i64, ptr {}", lval, lgp);
                                        cargs.push(format!("ptr {}", pval));
                                        cargs.push(format!("i64 {}", lval));
                                    } else {
                                        let want = ext.params.get(i).map(ll_ty).unwrap_or("i64");
                                        let ac = coerce_ll(body_ir, &mut next_t, &av, &all, want);
                                        cargs.push(format!("{} {}", want, ac));
                                    }
                                }
                                let rll = ll_ty(&ext.ret_ty);
                                if let Some(d) = dst {
                                    if rll == "void" {
                                        let _ = writeln!(body_ir, "  call void @{}({})", cname, cargs.join(", "));
                                    } else {
                                        let t = next_t();
                                        let _ = writeln!(body_ir, "  {} = call {} @{}({})", t, rll, cname, cargs.join(", "));
                                        vnames.insert(d.0, t);
                                        vlltys.insert(d.0, rll.to_string());
                                    }
                                } else {
                                    let _ = writeln!(body_ir, "  call {} @{}({})", rll, cname, cargs.join(", "));
                                }
                                continue;
                            }
                        }

                        // Determine expected LLVM parameter & return types
                        let mut cargs: Vec<String> = Vec::new();
                        let expected_params: Option<Vec<String>> = if let Some((_, u_ps)) = user_sigs.get(cname) {
                            Some(u_ps.iter().map(|p| ll_ty(&p.ty).to_string()).collect())
                        } else {
                            rt_sigs.get(cname).map(|(ps, _)| ps.clone())
                        };
                        let expected_ret: String = if let Some((u_r, _)) = user_sigs.get(cname) {
                            ll_ty(u_r).to_string()
                        } else if let Some((_, r)) = rt_sigs.get(cname) {
                            r.clone()
                        } else {
                            ll_ty(ret_ty).to_string()
                        };

                        for (i, a) in args.iter().enumerate() {
                            let (av, all) = get_v(a.0, &vnames, &vlltys);
                            let want = expected_params
                                .as_ref()
                                .and_then(|ps| ps.get(i).map(|s| s.as_str()))
                                .unwrap_or(all.as_str());
                            let ac = coerce_ll(body_ir, &mut next_t, &av, &all, want);
                            cargs.push(format!("{} {}", want, ac));
                        }
                        if callee == "alloc_bytes" {
                            cargs.push("i64 64".to_string());
                        }
                        if let Some((urty, _)) = user_sigs.get(cname) {
                            if urty.is_agg() {
                                let sp = next_t();
                                let b = agg_bytes(pir, urty);
                                emit_alloca(&mut entry_ir, is_amdgpu, &sp, &format!("[{} x i8]", b));
                                cargs.insert(0, format!("ptr {}", sp));
                                let _ = writeln!(body_ir, "  call void @{}({})", cname, cargs.join(", "));
                                if let Some(d) = dst {
                                    vnames.insert(d.0, sp);
                                    vlltys.insert(d.0, "ptr".to_string());
                                }
                                continue;
                            }
                        }
                        if let Some(d) = dst {
                            if expected_ret == "void" {
                                let _ = writeln!(body_ir, "  call void @{}({})", cname, cargs.join(", "));
                            } else {
                                let t = next_t();
                                let _ = writeln!(body_ir, "  {} = call {} @{}({})", t, expected_ret, cname, cargs.join(", "));
                                vnames.insert(d.0, t);
                                vlltys.insert(d.0, expected_ret);
                            }
                        } else {
                            let _ = writeln!(body_ir, "  call void @{}({})", cname, cargs.join(", "));
                        }
                    }
                    PirInst::CallIndirect { dst, fn_ptr, args, ret_ty } => {
                        let (fp, fll) = get_v(fn_ptr.0, &vnames, &vlltys);
                        let fpc = coerce_ll(body_ir, &mut next_t, &fp, &fll, "ptr");
                        let mut cargs = Vec::new();
                        for a in args {
                            let (av, all) = get_v(a.0, &vnames, &vlltys);
                            cargs.push(format!("{} {}", all, av));
                        }
                        let rll = ll_ty(ret_ty);
                        if let Some(d) = dst {
                            if rll == "void" {
                                let _ = writeln!(body_ir, "  call void {}({})", fpc, cargs.join(", "));
                            } else {
                                let t = next_t();
                                let _ = writeln!(body_ir, "  {} = call {} {}({})", t, rll, fpc, cargs.join(", "));
                                vnames.insert(d.0, t);
                                vlltys.insert(d.0, rll.to_string());
                            }
                        } else {
                            let _ = writeln!(body_ir, "  call {} {}({})", rll, fpc, cargs.join(", "));
                        }
                    }
                    PirInst::FnAddr { dst, fn_name } => {
                        vnames.insert(dst.0, format!("@{}", fn_name));
                        vlltys.insert(dst.0, "ptr".to_string());
                    }
                    PirInst::AtomicLoadAcq { dst, addr } => {
                        let (av, all) = get_v(addr.0, &vnames, &vlltys);
                        let ap = coerce_ll(body_ir, &mut next_t, &av, &all, "ptr");
                        let t = next_t();
                        let _ = writeln!(body_ir, "  {} = load atomic i64, ptr {} acquire, align 8", t, ap);
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, "i64".to_string());
                    }
                    PirInst::AtomicStoreRel { addr, val } => {
                        let (av, all) = get_v(addr.0, &vnames, &vlltys);
                        let (vv, vll) = get_v(val.0, &vnames, &vlltys);
                        let ap = coerce_ll(body_ir, &mut next_t, &av, &all, "ptr");
                        let vc = coerce_ll(body_ir, &mut next_t, &vv, &vll, "i64");
                        let _ = writeln!(body_ir, "  store atomic i64 {}, ptr {} release, align 8", vc, ap);
                    }
                    PirInst::GpuIntrinsic { dst, name } => {
                        let t = next_t();
                        match (opts.target, name.as_str()) {
                            (TargetKind::Amdgpu, "gpu_tid_x") => {
                                let _ = writeln!(body_ir, "  {} = call i32 @llvm.amdgcn.workitem.id.x()", t);
                            }
                            (TargetKind::Amdgpu, "gpu_bid_x") => {
                                let _ = writeln!(body_ir, "  {} = call i32 @llvm.amdgcn.workgroup.id.x()", t);
                            }
                            (TargetKind::Amdgpu, "gpu_bdim_x") => {
                                let dp = next_t();
                                let gp = next_t();
                                let w = next_t();
                                let _ = writeln!(body_ir, "  {} = call ptr addrspace(4) @llvm.amdgcn.dispatch.ptr()", dp);
                                let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr addrspace(4) {}, i64 4", gp, dp);
                                let _ = writeln!(body_ir, "  {} = load i16, ptr addrspace(4) {}", w, gp);
                                let _ = writeln!(body_ir, "  {} = zext i16 {} to i32", t, w);
                            }
                            (TargetKind::Nvptx, "gpu_tid_x") => {
                                let _ = writeln!(body_ir, "  {} = call i32 @llvm.nvvm.read.ptx.sreg.tid.x()", t);
                            }
                            (TargetKind::Nvptx, "gpu_bid_x") => {
                                let _ = writeln!(body_ir, "  {} = call i32 @llvm.nvvm.read.ptx.sreg.ctaid.x()", t);
                            }
                            (TargetKind::Nvptx, "gpu_bdim_x") => {
                                let _ = writeln!(body_ir, "  {} = call i32 @llvm.nvvm.read.ptx.sreg.ntid.x()", t);
                            }
                            _ => {
                                let _ = writeln!(body_ir, "  {} = add i32 0, 0", t);
                            }
                        }
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, "i32".to_string());
                    }
                    PirInst::EnumInit { dst, enum_name, tag, payloads } => {
                        let b = agg_bytes(pir, &PirType::Enum(enum_name.clone()));
                        let t = next_t();
                        emit_alloca(&mut entry_ir, is_amdgpu, &t, &format!("[{} x i8]", b));
                        let _ = writeln!(
                            body_ir,
                            "  call void @llvm.memset.p0.i64(ptr {}, i8 0, i64 {}, i1 false)",
                            t, b
                        );
                        need_memset = true;
                        let _ = writeln!(body_ir, "  store i32 {}, ptr {}", tag, t);
                        for (i, pid) in payloads.iter().enumerate() {
                            let gp = next_t();
                            let (pvn, pll) = get_v(pid.0, &vnames, &vlltys);
                            let pt = f.value_types.get(pid.0 as usize).unwrap_or(&PirType::I64);
                            let want = ll_ty(pt);
                            let pc = coerce_ll(body_ir, &mut next_t, &pvn, &pll, want);
                            let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 {}", gp, t, 8 + i * 8);
                            let _ = writeln!(body_ir, "  store {} {}, ptr {}", want, pc, gp);
                        }
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, "ptr".to_string());
                    }
                    PirInst::EnumTag { dst, val } => {
                        let (vn, vll) = get_v(val.0, &vnames, &vlltys);
                        let vp = coerce_ll(body_ir, &mut next_t, &vn, &vll, "ptr");
                        let t = next_t();
                        let _ = writeln!(body_ir, "  {} = load i32, ptr {}", t, vp);
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, "i32".to_string());
                    }
                    PirInst::EnumPayload { dst, val, field_idx, ty, .. } => {
                        let (vn, vll) = get_v(val.0, &vnames, &vlltys);
                        let vp = coerce_ll(body_ir, &mut next_t, &vn, &vll, "ptr");
                        let gp = next_t();
                        let t = next_t();
                        let lt = ll_ty(ty);
                        let _ = writeln!(
                            body_ir,
                            "  {} = getelementptr i8, ptr {}, i64 {}",
                            gp,
                            vp,
                            8 + (*field_idx as usize) * 8
                        );
                        let _ = writeln!(body_ir, "  {} = load {}, ptr {}", t, lt, gp);
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, lt.to_string());
                    }
                    PirInst::OptSome { dst, inner, inner_ty } | PirInst::ResOk { dst, inner, inner_ty } => {
                        let b = 8 + agg_bytes(pir, inner_ty);
                        let t = next_t();
                        emit_alloca(&mut entry_ir, is_amdgpu, &t, &format!("[{} x i8]", b));
                        let _ = writeln!(
                            body_ir,
                            "  call void @llvm.memset.p0.i64(ptr {}, i8 0, i64 {}, i1 false)",
                            t, b
                        );
                        need_memset = true;
                        let _ = writeln!(body_ir, "  store i32 1, ptr {}", t);
                        let gp = next_t();
                        let (iv, ill) = get_v(inner.0, &vnames, &vlltys);
                        let want = ll_ty(inner_ty);
                        let ic = coerce_ll(body_ir, &mut next_t, &iv, &ill, want);
                        let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 8", gp, t);
                        let _ = writeln!(body_ir, "  store {} {}, ptr {}", want, ic, gp);
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, "ptr".to_string());
                    }
                    PirInst::OptNone { dst, inner_ty } => {
                        let b = 8 + agg_bytes(pir, inner_ty);
                        let t = next_t();
                        emit_alloca(&mut entry_ir, is_amdgpu, &t, &format!("[{} x i8]", b));
                        let _ = writeln!(
                            body_ir,
                            "  call void @llvm.memset.p0.i64(ptr {}, i8 0, i64 {}, i1 false)",
                            t, b
                        );
                        need_memset = true;
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, "ptr".to_string());
                    }
                    PirInst::ResErr { dst, err, inner_ty } => {
                        let b = 8 + agg_bytes(pir, inner_ty);
                        let t = next_t();
                        emit_alloca(&mut entry_ir, is_amdgpu, &t, &format!("[{} x i8]", b));
                        let _ = writeln!(
                            body_ir,
                            "  call void @llvm.memset.p0.i64(ptr {}, i8 0, i64 {}, i1 false)",
                            t, b
                        );
                        need_memset = true;
                        let gp = next_t();
                        let (ev, ell) = get_v(err.0, &vnames, &vlltys);
                        let ec = coerce_ll(body_ir, &mut next_t, &ev, &ell, "i64");
                        let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 8", gp, t);
                        let _ = writeln!(body_ir, "  store i64 {}, ptr {}", ec, gp);
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, "ptr".to_string());
                    }
                    PirInst::TagIsOk { dst, val } => {
                        let (vn, vll) = get_v(val.0, &vnames, &vlltys);
                        let vp = coerce_ll(body_ir, &mut next_t, &vn, &vll, "ptr");
                        let tv = next_t();
                        let t = next_t();
                        let _ = writeln!(body_ir, "  {} = load i32, ptr {}", tv, vp);
                        let _ = writeln!(body_ir, "  {} = icmp eq i32 {}, 1", t, tv);
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, "i1".to_string());
                    }
                    PirInst::TagPayload { dst, val, inner_ty } => {
                        let (vn, vll) = get_v(val.0, &vnames, &vlltys);
                        let vp = coerce_ll(body_ir, &mut next_t, &vn, &vll, "ptr");
                        let gp = next_t();
                        let t = next_t();
                        let lt = ll_ty(inner_ty);
                        let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 8", gp, vp);
                        let _ = writeln!(body_ir, "  {} = load {}, ptr {}", t, lt, gp);
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, lt.to_string());
                    }
                    PirInst::ReplayAssert { cond, fn_name, code, arg0 } => {
                        let ridx = if let Some(&i) = replay_str_map.get(fn_name) {
                            i
                        } else {
                            let i = replay_strs.len();
                            replay_strs.push(fn_name.clone());
                            replay_str_map.insert(fn_name.clone(), i);
                            i
                        };
                        let (cv, cll) = get_v(cond.0, &vnames, &vlltys);
                        let c32 = coerce_ll(body_ir, &mut next_t, &cv, &cll, "i32");
                        let (av, all) = get_v(arg0.0, &vnames, &vlltys);
                        let a64 = coerce_ll(body_ir, &mut next_t, &av, &all, "i64");
                        let _ = writeln!(
                            body_ir,
                            "  call void @pran_replay_assert(i32 {}, ptr @.rstr.{}, i64 {}, i64 {})",
                            c32, ridx, code, a64
                        );
                    }
                    PirInst::DevHashBytes { dst, ptr, len } => {
                        let (pv, pll) = get_v(ptr.0, &vnames, &vlltys);
                        let (lv, lll) = get_v(len.0, &vnames, &vlltys);
                        let pc = coerce_ll(body_ir, &mut next_t, &pv, &pll, "ptr");
                        let lc = coerce_ll(body_ir, &mut next_t, &lv, &lll, "i64");
                        let t = next_t();
                        let _ = writeln!(
                            body_ir,
                            "  {} = call i64 @pran_dev_hash_bytes(ptr {}, i64 {})",
                            t, pc, lc
                        );
                        vnames.insert(dst.0, t);
                        vlltys.insert(dst.0, "i64".to_string());
                    }
                    PirInst::DevCheckReadonly { fn_name, ptr, len, hash } => {
                        let ridx = if let Some(&i) = replay_str_map.get(fn_name) {
                            i
                        } else {
                            let i = replay_strs.len();
                            replay_strs.push(fn_name.clone());
                            replay_str_map.insert(fn_name.clone(), i);
                            i
                        };
                        let (pv, pll) = get_v(ptr.0, &vnames, &vlltys);
                        let (lv, lll) = get_v(len.0, &vnames, &vlltys);
                        let (hv, hll) = get_v(hash.0, &vnames, &vlltys);
                        let pc = coerce_ll(body_ir, &mut next_t, &pv, &pll, "ptr");
                        let lc = coerce_ll(body_ir, &mut next_t, &lv, &lll, "i64");
                        let hc = coerce_ll(body_ir, &mut next_t, &hv, &hll, "i64");
                        let _ = writeln!(
                            body_ir,
                            "  call void @pran_dev_check_readonly(ptr @.rstr.{}, ptr {}, i64 {}, i64 {})",
                            ridx, pc, lc, hc
                        );
                    }
                    PirInst::DevCheckNoAlias { fn_name, a, a_bytes, b, b_bytes } => {
                        let ridx = if let Some(&i) = replay_str_map.get(fn_name) {
                            i
                        } else {
                            let i = replay_strs.len();
                            replay_strs.push(fn_name.clone());
                            replay_str_map.insert(fn_name.clone(), i);
                            i
                        };
                        let (av, all) = get_v(a.0, &vnames, &vlltys);
                        let (abv, abll) = get_v(a_bytes.0, &vnames, &vlltys);
                        let (bv, bll) = get_v(b.0, &vnames, &vlltys);
                        let (bbv, bbll) = get_v(b_bytes.0, &vnames, &vlltys);
                        let ac = coerce_ll(body_ir, &mut next_t, &av, &all, "ptr");
                        let abc = coerce_ll(body_ir, &mut next_t, &abv, &abll, "i64");
                        let bc = coerce_ll(body_ir, &mut next_t, &bv, &bll, "ptr");
                        let bbc = coerce_ll(body_ir, &mut next_t, &bbv, &bbll, "i64");
                        let _ = writeln!(
                            body_ir,
                            "  call void @pran_dev_check_no_alias(ptr @.rstr.{}, ptr {}, i64 {}, ptr {}, i64 {})",
                            ridx, ac, abc, bc, bbc
                        );
                    }
                }
            }
            match blk.term {
                PirTerm::Br { target } => {
                    let _ = writeln!(body_ir, "  br label %bb{}", target.0);
                }
                PirTerm::CondBr { cond, then_blk, else_blk } => {
                    let (cv, cll) = get_v(cond.0, &vnames, &vlltys);
                    let cc = coerce_ll(body_ir, &mut next_t, &cv, &cll, "i1");
                    let _ = writeln!(body_ir, "  br i1 {}, label %bb{}, label %bb{}", cc, then_blk.0, else_blk.0);
                }
                PirTerm::Ret { val } => {
                    if is_main {
                        if let Some(v) = val {
                            if !f.ret_ty.is_void() {
                                let (vn, vll) = get_v(v.0, &vnames, &vlltys);
                                let rv = coerce_ll(body_ir, &mut next_t, &vn, &vll, "i32");
                                let _ = writeln!(body_ir, "  ret i32 {}", rv);
                            } else {
                                body_ir.push_str("  ret i32 0\n");
                            }
                        } else {
                            body_ir.push_str("  ret i32 0\n");
                        }
                    } else if uses_sret {
                        if let Some(v) = val {
                            let (vn, vll) = get_v(v.0, &vnames, &vlltys);
                            let vp = coerce_ll(body_ir, &mut next_t, &vn, &vll, "ptr");
                            let _ = writeln!(
                                body_ir,
                                "  call void @llvm.memcpy.p0.p0.i64(ptr %sret, ptr {}, i64 {}, i1 false)",
                                vp,
                                agg_bytes(pir, &f.ret_ty)
                            );
                            need_memcpy = true;
                        }
                        body_ir.push_str("  ret void\n");
                    } else if f.ret_ty.is_void() {
                        body_ir.push_str("  ret void\n");
                    } else if let Some(v) = val {
                        let (vn, vll) = get_v(v.0, &vnames, &vlltys);
                        let want = ll_ty(&f.ret_ty);
                        let rv = coerce_ll(body_ir, &mut next_t, &vn, &vll, want);
                        let _ = writeln!(body_ir, "  ret {} {}", want, rv);
                    } else {
                        let _ = writeln!(body_ir, "  ret {} zeroinitializer", ll_ty(&f.ret_ty));
                    }
                }
                PirTerm::Unreachable => {
                    body_ir.push_str("  unreachable\n");
                }
            }
        }

        // CRITICAL FIX #1: Assemble bb0 with ALL allocas collected across ALL blocks!
        defs_ir.push_str("bb0:\n");
        defs_ir.push_str(&entry_ir);
        defs_ir.push_str(&bb0_body);
        defs_ir.push_str(&rest_ir);
        defs_ir.push_str("}\n\n");
    }

    // Emit replay / dev-check string globals & on-demand LLVM intrinsics into preamble
    let mut extras = String::new();
    for (i, s) in replay_strs.iter().enumerate() {
        let (esc, len) = esc_llvm_str(s);
        let _ = writeln!(
            extras,
            "@.rstr.{} = private unnamed_addr constant [{} x i8] c\"{}\"",
            i, len, esc
        );
    }
    if need_memcpy {
        extras.push_str("declare void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1)\n");
    }
    if need_memset {
        extras.push_str("declare void @llvm.memset.p0.i64(ptr, i8, i64, i1)\n");
    }
    if need_fma_f32 {
        extras.push_str("declare float @llvm.fma.f32(float, float, float)\n");
    }
    if !extras.is_empty() {
        extras.push('\n');
    }

    let mut out = String::with_capacity(preamble.len() + extras.len() + defs_ir.len() + 256);
    out.push_str(&preamble);
    out.push_str(&extras);
    out.push_str(&defs_ir);

    if !wasm_attr_groups.is_empty() {
        for g in wasm_attr_groups {
            let _ = writeln!(out, "{}", g);
        }
        out.push('\n');
    }

    header.push_str("#ifdef __cplusplus\n}\n#endif\n#endif\n");
    Ok((out, header))
}
