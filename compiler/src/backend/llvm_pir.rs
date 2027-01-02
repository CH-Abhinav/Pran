use std::collections::HashMap;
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

/// Emits complete LLVM IR (and optional C header for `--lib`) directly from a
/// verified `PirModule`. Shares the exact same `PirType` & `sret` aggregate ABI
/// as the Cranelift JIT backend.
pub fn emit_llvm_from_pir(
    pir: &PirModule,
    _lifted_jvm: &[LiftedJvmMethod],
    opts: &CodegenOpts,
) -> Result<(String, String), String> {
    let mut out = String::new();
    let mut header = String::from("#ifndef PRAN_LIB_H\n#define PRAN_LIB_H\n#include <stdint.h>\n#ifdef __cplusplus\nextern \"C\" {\n#endif\n");

    match opts.target {
        TargetKind::Wasm => {
            out.push_str("target datalayout = \"e-m:e-p:32:32-p10:8:8-p20:8:8-i64:64-f128:64-n32:64-S128-ni:1:10:20\"\n");
            out.push_str("target triple = \"wasm32-unknown-unknown\"\n\n");
        }
        TargetKind::Nvptx => {
            out.push_str("target datalayout = \"e-p:64:64:64-i1:8:8-i8:8:8-i16:16:16-i32:32:32-i64:64:64-f32:32:32-f64:64:64-v16:16:16-v32:32:32-v64:64:64-v128:128:128-n16:32:64\"\n");
            out.push_str("target triple = \"nvptx64-nvidia-cuda\"\n\n");
        }
        TargetKind::Amdgpu => {
            out.push_str("target datalayout = \"e-p:64:64-p1:64:64-p2:32:32-p3:32:32-p4:64:64-p5:32:32-p6:32:32-p7:160:256:256:32-p8:128:128-p9:192:256:256:32-i64:64-v16:16-v24:32-v32:32-v48:64-v96:128-v192:256-v256:256-v512:512-v1024:1024-v2048:2048-n32:64-S32-A5-G1-ni:7:8:9\"\n");
            out.push_str("target triple = \"amdgcn-amd-amdhsa\"\n\n");
        }
        TargetKind::Native => {}
    }
    let mut wasm_attr_groups: Vec<String> = Vec::new();

    // String globals
    for (i, s) in pir.strings.iter().enumerate() {
        let (esc, len) = esc_llvm_str(s);
        let _ = writeln!(out, "@.pstr.{} = private unnamed_addr constant [{} x i8] c\"{}\"", i, len, esc);
    }
    if !pir.strings.is_empty() {
        out.push('\n');
    }

    // Runtime declarations (skip on bare GPU/WASM targets unless referenced)
    if opts.target == TargetKind::Native {
        let decls = [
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
            "declare void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1)",
            "declare void @llvm.memset.p0.i64(ptr, i8, i64, i1)",
        ];
        for d in decls {
            out.push_str(d);
            out.push('\n');
        }
        if !opts.no_gc {
            for d in [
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
            ] {
                out.push_str(d);
                out.push('\n');
            }
        }
        out.push('\n');
    } else if opts.target == TargetKind::Amdgpu {
        out.push_str("declare ptr addrspace(4) @llvm.amdgcn.dispatch.ptr()\n");
        out.push_str("declare i32 @llvm.amdgcn.workitem.id.x()\n");
        out.push_str("declare i32 @llvm.amdgcn.workgroup.id.x()\n\n");
    } else if opts.target == TargetKind::Nvptx {
        out.push_str("declare i32 @llvm.nvvm.read.ptx.sreg.tid.x()\n");
        out.push_str("declare i32 @llvm.nvvm.read.ptx.sreg.ctaid.x()\n");
        out.push_str("declare i32 @llvm.nvvm.read.ptx.sreg.ntid.x()\n\n");
    }

    let mut user_sigs: HashMap<&str, (&PirType, &[PirParam])> = HashMap::new();
    for f in &pir.functions {
        user_sigs.insert(f.name.as_str(), (&f.ret_ty, &f.params));
    }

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
            let c_ps: Vec<&str> = f.params.iter().map(|p| match p.ty {
                PirType::I32 => "int32_t",
                PirType::I64 => "int64_t",
                PirType::F32 => "float",
                PirType::F64 => "double",
                _ => "void*",
            }).collect();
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
            wasm_attr_groups.push(format!("attributes #{} = {{ \"wasm-export-name\"=\"{}\" }}", idx, f.name));
            format!(" #{}", idx)
        } else {
            String::new()
        };
        let _ = writeln!(out, "define {}{} @{}({}){} {{", fn_attr, ret_s, f.name, param_parts.join(", "), wasm_attr_ref);

        let mut tmp = 0u32;
        let mut next_t = || {
            let n = tmp;
            tmp += 1;
            format!("%t{}", n)
        };

        let mut entry_ir = String::new();
        if is_main {
            let _ = writeln!(entry_ir, "  call void @pran_init_args(i32 %argc, ptr %argv)");
        }
        for s in &f.slots {
            if s.ty.is_agg() {
                let b = agg_bytes(pir, &s.ty);
                let _ = writeln!(entry_ir, "  %s{} = alloca [{} x i8], align 8", s.id.0, b);
                let _ = writeln!(entry_ir, "  call void @llvm.memset.p0.i64(ptr %s{}, i8 0, i64 {}, i1 false)", s.id.0, b);
            } else {
                let _ = writeln!(entry_ir, "  %s{} = alloca {}, align 8", s.id.0, ll_ty(&s.ty));
            }
        }
        for (pi, p) in f.params.iter().enumerate() {
            if !is_main && pi < f.slots.len() {
                if p.ty.is_agg() {
                    let b = agg_bytes(pir, &p.ty);
                    let _ = writeln!(entry_ir, "  call void @llvm.memcpy.p0.p0.i64(ptr %s{}, ptr %p{}, i64 {}, i1 false)", pi, pi, b);
                } else {
                    let _ = writeln!(entry_ir, "  store {} %p{}, ptr %s{}", ll_ty(&p.ty), pi, pi);
                }
            }
        }

        let mut vnames: HashMap<u32, String> = HashMap::new();
        let mut body_ir = String::new();
        let fmf = if f.meta.is_fastmath || opts.fast_math { "fast " } else { "" };

        for (bi, blk) in f.blocks.iter().enumerate() {
            let _ = writeln!(body_ir, "bb{}:", blk.id.0);
            if bi == 0 {
                body_ir.push_str(&entry_ir);
            }
            for inst in &blk.insts {
                match inst {
                    PirInst::ConstInt { dst, val, ty } => {
                        let t = next_t();
                        let lt = ll_ty(ty);
                        let _ = writeln!(body_ir, "  {} = add {} {}, 0", t, lt, val);
                        vnames.insert(dst.0, t);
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
                    }
                    PirInst::ConstBool { dst, val } => {
                        vnames.insert(dst.0, if *val { "1".to_string() } else { "0".to_string() });
                    }
                    PirInst::ConstStr { dst, str_id } => {
                        vnames.insert(dst.0, format!("@.pstr.{}", str_id));
                    }
                    PirInst::SlotLoad { dst, slot, ty } => {
                        if ty.is_agg() {
                            vnames.insert(dst.0, format!("%s{}", slot.0));
                        } else {
                            let t = next_t();
                            let _ = writeln!(body_ir, "  {} = load {}, ptr %s{}", t, ll_ty(ty), slot.0);
                            vnames.insert(dst.0, t);
                        }
                    }
                    PirInst::SlotStore { slot, val } => {
                        let vn = vnames.get(&val.0).map(|s| s.as_str()).unwrap_or("0");
                        let vt = f.value_types.get(val.0 as usize).unwrap_or(&PirType::I64);
                        if vt.is_agg() {
                            let b = agg_bytes(pir, vt);
                            let _ = writeln!(body_ir, "  call void @llvm.memcpy.p0.p0.i64(ptr %s{}, ptr {}, i64 {}, i1 false)", slot.0, vn, b);
                        } else {
                            let _ = writeln!(body_ir, "  store {} {}, ptr %s{}", ll_ty(vt), vn, slot.0);
                        }
                    }
                    PirInst::SlotAddr { dst, slot } => {
                        vnames.insert(dst.0, format!("%s{}", slot.0));
                    }
                    PirInst::BinOp { dst, op, lhs, rhs, ty } => {
                        let lt = f.value_types.get(lhs.0 as usize).unwrap_or(&PirType::I64);
                        let lvn = vnames.get(&lhs.0).map(|s| s.as_str()).unwrap_or("0");
                        let rvn = vnames.get(&rhs.0).map(|s| s.as_str()).unwrap_or("0");
                        let t = next_t();
                        if lt.is_float() {
                            let fty = ll_ty(lt);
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
                            let _ = writeln!(body_ir, "  {} = {} {}{} {}, {}", t, op_s, fmf, fty, lvn, rvn);
                        } else {
                            let ity = if op.is_cmp() { ll_ty(lt) } else { ll_ty(ty) };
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
                            let _ = writeln!(body_ir, "  {} = {} {} {}, {}", t, op_s, ity, lvn, rvn);
                        }
                        vnames.insert(dst.0, t);
                    }
                    PirInst::UnOp { dst, op, val, ty } => {
                        let vn = vnames.get(&val.0).map(|s| s.as_str()).unwrap_or("0");
                        let t = next_t();
                        match op {
                            PirUnOp::Neg if ty.is_float() => { let _ = writeln!(body_ir, "  {} = fneg {} {}", t, ll_ty(ty), vn); }
                            PirUnOp::Neg => { let _ = writeln!(body_ir, "  {} = sub {} 0, {}", t, ll_ty(ty), vn); }
                            PirUnOp::Not => { let _ = writeln!(body_ir, "  {} = xor i1 {}, true", t, vn); }
                            PirUnOp::BitNot => { let _ = writeln!(body_ir, "  {} = xor {} {}, -1", t, ll_ty(ty), vn); }
                        }
                        vnames.insert(dst.0, t);
                    }
                    PirInst::Cast { dst, val, from, to } => {
                        let vn = vnames.get(&val.0).map(|s| s.as_str()).unwrap_or("0");
                        let ft = ll_ty(from);
                        let tt = ll_ty(to);
                        if ft == tt {
                            vnames.insert(dst.0, vn.to_string());
                        } else {
                            let t = next_t();
                            let op = match (from, to) {
                                (PirType::I1, PirType::I32) | (PirType::I1, PirType::I64) | (PirType::I32, PirType::I64) => "sext",
                                (PirType::I64, PirType::I32) | (PirType::I64, PirType::I1) | (PirType::I32, PirType::I1) => "trunc",
                                (PirType::F32, PirType::F64) => "fpext",
                                (PirType::F64, PirType::F32) => "fptrunc",
                                (f0, t0) if f0.is_int() && t0.is_float() => "sitofp",
                                (f0, t0) if f0.is_float() && t0.is_int() => "fptosi",
                                (PirType::Ptr, PirType::I64) => "ptrtoint",
                                (PirType::I64, PirType::Ptr) => "inttoptr",
                                _ => "bitcast",
                            };
                            let _ = writeln!(body_ir, "  {} = {} {} {} to {}", t, op, ft, vn, tt);
                            vnames.insert(dst.0, t);
                        }
                    }
                    PirInst::StructInit { dst, name, fields } => {
                        let b = agg_bytes(pir, &PirType::Struct(name.clone()));
                        let t = next_t();
                        let _ = writeln!(entry_ir, "  {} = alloca [{} x i8], align 8", t, b);
                        let _ = writeln!(body_ir, "  call void @llvm.memset.p0.i64(ptr {}, i8 0, i64 {}, i1 false)", t, b);
                        if let Some(sd) = pir.structs.get(name) {
                            for (fi, fv) in fields.iter().enumerate() {
                                let off = PirType::field_offset(sd, fi, &pir.structs, &pir.enums);
                                let gp = next_t();
                                let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 {}", gp, t, off);
                                let fvn = vnames.get(&fv.0).map(|s| s.as_str()).unwrap_or("0");
                                let fty = &sd.fields[fi].1;
                                if fty.is_agg() {
                                    let _ = writeln!(body_ir, "  call void @llvm.memcpy.p0.p0.i64(ptr {}, ptr {}, i64 {}, i1 false)", gp, fvn, agg_bytes(pir, fty));
                                } else {
                                    let _ = writeln!(body_ir, "  store {} {}, ptr {}", ll_ty(fty), fvn, gp);
                                }
                            }
                        }
                        vnames.insert(dst.0, t);
                    }
                    PirInst::FieldGet { dst, base, struct_name, field_idx, ty } => {
                        let bv = vnames.get(&base.0).map(|s| s.as_str()).unwrap_or("null");
                        let off = pir.structs.get(struct_name).map(|sd| PirType::field_offset(sd, *field_idx as usize, &pir.structs, &pir.enums)).unwrap_or((*field_idx as u64) * 8);
                        let gp = next_t();
                        let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 {}", gp, bv, off);
                        if ty.is_agg() {
                            vnames.insert(dst.0, gp);
                        } else {
                            let t = next_t();
                            let _ = writeln!(body_ir, "  {} = load {}, ptr {}", t, ll_ty(ty), gp);
                            vnames.insert(dst.0, t);
                        }
                    }
                    PirInst::FieldSet { base_slot, struct_name, field_idx, val } => {
                        let off = pir.structs.get(struct_name).map(|sd| PirType::field_offset(sd, *field_idx as usize, &pir.structs, &pir.enums)).unwrap_or((*field_idx as u64) * 8);
                        let gp = next_t();
                        let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr %s{}, i64 {}", gp, base_slot.0, off);
                        let vn = vnames.get(&val.0).map(|s| s.as_str()).unwrap_or("0");
                        let vt = f.value_types.get(val.0 as usize).unwrap_or(&PirType::I64);
                        if vt.is_agg() {
                            let _ = writeln!(body_ir, "  call void @llvm.memcpy.p0.p0.i64(ptr {}, ptr {}, i64 {}, i1 false)", gp, vn, agg_bytes(pir, vt));
                        } else {
                            let _ = writeln!(body_ir, "  store {} {}, ptr {}", ll_ty(vt), vn, gp);
                        }
                    }
                    PirInst::PrintStr { str_id } => {
                        let _ = writeln!(body_ir, "  call void @pran_print_str(ptr @.pstr.{})", str_id);
                    }
                    PirInst::PrintVal { val, ty } => {
                        let vn = vnames.get(&val.0).map(|s| s.as_str()).unwrap_or("0");
                        match ty {
                            PirType::Ptr => { let _ = writeln!(body_ir, "  call void @pran_print_str(ptr {})", vn); }
                            PirType::F32 => { let _ = writeln!(body_ir, "  call void @pran_print_f32(float {})", vn); }
                            PirType::F64 => { let _ = writeln!(body_ir, "  call void @pran_print_f64(double {})", vn); }
                            PirType::I1 => {
                                let w = next_t();
                                let _ = writeln!(body_ir, "  {} = zext i1 {} to i32", w, vn);
                                let _ = writeln!(body_ir, "  call void @pran_print_bool(i32 {})", w);
                            }
                            PirType::I32 => {
                                let w = next_t();
                                let _ = writeln!(body_ir, "  {} = sext i32 {} to i64", w, vn);
                                let _ = writeln!(body_ir, "  call void @pran_print_i64(i64 {})", w);
                            }
                            _ => { let _ = writeln!(body_ir, "  call void @pran_print_i64(i64 {})", vn); }
                        }
                    }
                    PirInst::PrintNl => {
                        body_ir.push_str("  call void @pran_print_nl()\n");
                    }
                    PirInst::BoundsCheck { idx, len } => {
                        let iv = vnames.get(&idx.0).map(|s| s.as_str()).unwrap_or("0");
                        let lv = vnames.get(&len.0).map(|s| s.as_str()).unwrap_or("0");
                        let c = next_t();
                        let pb = format!("oob_p_{}", c.trim_start_matches("%t"));
                        let ob = format!("oob_ok_{}", c.trim_start_matches("%t"));
                        let _ = writeln!(body_ir, "  {} = icmp uge i64 {}, {}", c, iv, lv);
                        let _ = writeln!(body_ir, "  br i1 {}, label %{}, label %{}", c, pb, ob);
                        let _ = writeln!(body_ir, "{}:", pb);
                        let _ = writeln!(body_ir, "  call void @pran_bounds_panic(i64 {}, i64 {})", iv, lv);
                        body_ir.push_str("  unreachable\n");
                        let _ = writeln!(body_ir, "{}:", ob);
                    }
                    PirInst::BucketMark { dst } => {
                        let t = next_t();
                        let _ = writeln!(body_ir, "  {} = call i64 @pran_bucket_mark()", t);
                        vnames.insert(dst.0, t);
                    }
                    PirInst::BucketReset { mark } => {
                        let mv = vnames.get(&mark.0).map(|s| s.as_str()).unwrap_or("0");
                        let _ = writeln!(body_ir, "  call void @pran_bucket_reset(i64 {})", mv);
                    }
                    PirInst::BucketAlloc { dst, bytes, .. } => {
                        let bv = vnames.get(&bytes.0).map(|s| s.as_str()).unwrap_or("0");
                        let t = next_t();
                        let _ = writeln!(body_ir, "  {} = call ptr @pran_bucket_alloc(i64 {})", t, bv);
                        vnames.insert(dst.0, t);
                    }
                    PirInst::SlabAlloc { dst, elem_bytes, count } => {
                        let cv = vnames.get(&count.0).map(|s| s.as_str()).unwrap_or("0");
                        let t = next_t();
                        let _ = writeln!(body_ir, "  {} = call ptr @pran_slab_alloc(i64 {}, i64 {})", t, elem_bytes, cv);
                        vnames.insert(dst.0, t);
                    }
                    PirInst::SliceNew { dst, ptr, len, .. } => {
                        let pv = vnames.get(&ptr.0).map(|s| s.as_str()).unwrap_or("null");
                        let lv = vnames.get(&len.0).map(|s| s.as_str()).unwrap_or("0");
                        let t = next_t();
                        let _ = writeln!(entry_ir, "  {} = alloca [16 x i8], align 8", t);
                        let _ = writeln!(body_ir, "  store ptr {}, ptr {}", pv, t);
                        let gp = next_t();
                        let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 8", gp, t);
                        let _ = writeln!(body_ir, "  store i64 {}, ptr {}", lv, gp);
                        vnames.insert(dst.0, t);
                    }
                    PirInst::SlicePtr { dst, slice } => {
                        let sv = vnames.get(&slice.0).map(|s| s.as_str()).unwrap_or("null");
                        let t = next_t();
                        let _ = writeln!(body_ir, "  {} = load ptr, ptr {}", t, sv);
                        vnames.insert(dst.0, t);
                    }
                    PirInst::SliceLen { dst, slice } => {
                        let sv = vnames.get(&slice.0).map(|s| s.as_str()).unwrap_or("null");
                        let gp = next_t();
                        let t = next_t();
                        let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 8", gp, sv);
                        let _ = writeln!(body_ir, "  {} = load i64, ptr {}", t, gp);
                        vnames.insert(dst.0, t);
                    }
                    PirInst::SliceLoad { dst, slice, index, elem_ty } => {
                        let sv = vnames.get(&slice.0).map(|s| s.as_str()).unwrap_or("null");
                        let iv = vnames.get(&index.0).map(|s| s.as_str()).unwrap_or("0");
                        let bp = next_t();
                        let gp = next_t();
                        let t = next_t();
                        let et = elem_ll_ty(elem_ty);
                        let _ = writeln!(body_ir, "  {} = load ptr, ptr {}", bp, sv);
                        let _ = writeln!(body_ir, "  {} = getelementptr {}, ptr {}, i64 {}", gp, et, bp, iv);
                        let _ = writeln!(body_ir, "  {} = load {}, ptr {}", t, et, gp);
                        vnames.insert(dst.0, t);
                    }
                    PirInst::SliceStore { slice, index, val, elem_ty } => {
                        let sv = vnames.get(&slice.0).map(|s| s.as_str()).unwrap_or("null");
                        let iv = vnames.get(&index.0).map(|s| s.as_str()).unwrap_or("0");
                        let vv = vnames.get(&val.0).map(|s| s.as_str()).unwrap_or("0");
                        let bp = next_t();
                        let gp = next_t();
                        let et = elem_ll_ty(elem_ty);
                        let _ = writeln!(body_ir, "  {} = load ptr, ptr {}", bp, sv);
                        let _ = writeln!(body_ir, "  {} = getelementptr {}, ptr {}, i64 {}", gp, et, bp, iv);
                        let _ = writeln!(body_ir, "  store {} {}, ptr {}", et, vv, gp);
                    }
                    PirInst::PtrLoad { dst, base, index, elem_ty } => {
                        let bp = vnames.get(&base.0).map(|s| s.as_str()).unwrap_or("null");
                        let iv = vnames.get(&index.0).map(|s| s.as_str()).unwrap_or("0");
                        let gp = next_t();
                        let t = next_t();
                        let et = elem_ll_ty(elem_ty);
                        let _ = writeln!(body_ir, "  {} = getelementptr {}, ptr {}, i64 {}", gp, et, bp, iv);
                        let _ = writeln!(body_ir, "  {} = load {}, ptr {}", t, et, gp);
                        if matches!(elem_ty, PirType::I1) {
                            let w = next_t();
                            let _ = writeln!(body_ir, "  {} = zext i8 {} to i64", w, t);
                            vnames.insert(dst.0, w);
                        } else {
                            vnames.insert(dst.0, t);
                        }
                    }
                    PirInst::PtrStore { base, index, val, elem_ty } => {
                        let bp = vnames.get(&base.0).map(|s| s.as_str()).unwrap_or("null");
                        let iv = vnames.get(&index.0).map(|s| s.as_str()).unwrap_or("0");
                        let vv = vnames.get(&val.0).map(|s| s.as_str()).unwrap_or("0");
                        let gp = next_t();
                        let et = elem_ll_ty(elem_ty);
                        let _ = writeln!(body_ir, "  {} = getelementptr {}, ptr {}, i64 {}", gp, et, bp, iv);
                        if matches!(elem_ty, PirType::I1) {
                            let b = next_t();
                            let _ = writeln!(body_ir, "  {} = trunc i64 {} to i8", b, vv);
                            let _ = writeln!(body_ir, "  store i8 {}, ptr {}", b, gp);
                        } else {
                            let _ = writeln!(body_ir, "  store {} {}, ptr {}", et, vv, gp);
                        }
                    }
                    PirInst::ArrayAlloc { dst, elem_ty, elems } => {
                        let n = elems.len().max(1);
                        let et = elem_ll_ty(elem_ty);
                        let t = next_t();
                        let _ = writeln!(entry_ir, "  {} = alloca [{} x {}], align 8", t, n, et);
                        for (i, ev) in elems.iter().enumerate() {
                            let gp = next_t();
                            let evn = vnames.get(&ev.0).map(|s| s.as_str()).unwrap_or("0");
                            let _ = writeln!(body_ir, "  {} = getelementptr {}, ptr {}, i64 {}", gp, et, t, i);
                            let _ = writeln!(body_ir, "  store {} {}, ptr {}", et, evn, gp);
                        }
                        vnames.insert(dst.0, t);
                    }
                    PirInst::GcPushRoot { slot } => {
                        if !opts.no_gc {
                            let _ = writeln!(body_ir, "  call void @pran_gc_push_root(ptr %s{})", slot.0);
                        }
                    }
                    PirInst::GcPopRoots { count } => {
                        if !opts.no_gc {
                            let _ = writeln!(body_ir, "  call void @pran_gc_pop_roots(i64 {})", count);
                        }
                    }
                    PirInst::Call { dst, callee, args, ret_ty } => {
                        let cname = if callee == "alloc_bytes" { "pran_alloc_aligned" } else { callee.as_str() };
                        let mut cargs: Vec<String> = args.iter().map(|a| {
                            let at = f.value_types.get(a.0 as usize).unwrap_or(&PirType::I64);
                            let av = vnames.get(&a.0).map(|s| s.as_str()).unwrap_or("0");
                            format!("{} {}", ll_ty(at), av)
                        }).collect();
                        if callee == "alloc_bytes" {
                            cargs.push("i64 64".to_string());
                        }
                        if let Some((urty, _)) = user_sigs.get(cname) {
                            if urty.is_agg() {
                                let sp = next_t();
                                let b = agg_bytes(pir, urty);
                                let _ = writeln!(entry_ir, "  {} = alloca [{} x i8], align 8", sp, b);
                                cargs.insert(0, format!("ptr {}", sp));
                                let _ = writeln!(body_ir, "  call void @{}({})", cname, cargs.join(", "));
                                if let Some(d) = dst { vnames.insert(d.0, sp); }
                                continue;
                            }
                        }
                        if let Some(d) = dst {
                            let t = next_t();
                            let _ = writeln!(body_ir, "  {} = call {} @{}({})", t, ll_ty(ret_ty), cname, cargs.join(", "));
                            vnames.insert(d.0, t);
                        } else {
                            let _ = writeln!(body_ir, "  call void @{}({})", cname, cargs.join(", "));
                        }
                    }
                    PirInst::FnAddr { dst, fn_name } => {
                        vnames.insert(dst.0, format!("@{}", fn_name));
                    }
                    PirInst::AtomicLoadAcq { dst, addr } => {
                        let av = vnames.get(&addr.0).map(|s| s.as_str()).unwrap_or("null");
                        let t = next_t();
                        let _ = writeln!(body_ir, "  {} = load atomic i64, ptr {} acquire, align 8", t, av);
                        vnames.insert(dst.0, t);
                    }
                    PirInst::AtomicStoreRel { addr, val } => {
                        let av = vnames.get(&addr.0).map(|s| s.as_str()).unwrap_or("null");
                        let vv = vnames.get(&val.0).map(|s| s.as_str()).unwrap_or("0");
                        let _ = writeln!(body_ir, "  store atomic i64 {}, ptr {} release, align 8", vv, av);
                    }
                    PirInst::GpuIntrinsic { dst, name } => {
                        let t = next_t();
                        match (opts.target, name.as_str()) {
                            (TargetKind::Amdgpu, "gpu_tid_x") => { let _ = writeln!(body_ir, "  {} = call i32 @llvm.amdgcn.workitem.id.x()", t); }
                            (TargetKind::Amdgpu, "gpu_bid_x") => { let _ = writeln!(body_ir, "  {} = call i32 @llvm.amdgcn.workgroup.id.x()", t); }
                            (TargetKind::Amdgpu, "gpu_bdim_x") => {
                                let dp = next_t();
                                let gp = next_t();
                                let w = next_t();
                                let _ = writeln!(body_ir, "  {} = call ptr addrspace(4) @llvm.amdgcn.dispatch.ptr()", dp);
                                let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr addrspace(4) {}, i64 4", gp, dp);
                                let _ = writeln!(body_ir, "  {} = load i16, ptr addrspace(4) {}", w, gp);
                                let _ = writeln!(body_ir, "  {} = zext i16 {} to i32", t, w);
                            }
                            (TargetKind::Nvptx, "gpu_tid_x") => { let _ = writeln!(body_ir, "  {} = call i32 @llvm.nvvm.read.ptx.sreg.tid.x()", t); }
                            (TargetKind::Nvptx, "gpu_bid_x") => { let _ = writeln!(body_ir, "  {} = call i32 @llvm.nvvm.read.ptx.sreg.ctaid.x()", t); }
                            (TargetKind::Nvptx, "gpu_bdim_x") => { let _ = writeln!(body_ir, "  {} = call i32 @llvm.nvvm.read.ptx.sreg.ntid.x()", t); }
                            _ => { let _ = writeln!(body_ir, "  {} = add i32 0, 0", t); }
                        }
                        vnames.insert(dst.0, t);
                    }
                    PirInst::EnumInit { dst, enum_name, tag, payloads } => {
                        let b = agg_bytes(pir, &PirType::Enum(enum_name.clone()));
                        let t = next_t();
                        let _ = writeln!(entry_ir, "  {} = alloca [{} x i8], align 8", t, b);
                        let _ = writeln!(body_ir, "  call void @llvm.memset.p0.i64(ptr {}, i8 0, i64 {}, i1 false)", t, b);
                        let _ = writeln!(body_ir, "  store i32 {}, ptr {}", tag, t);
                        for (i, pid) in payloads.iter().enumerate() {
                            let gp = next_t();
                            let pvn = vnames.get(&pid.0).map(|s| s.as_str()).unwrap_or("0");
                            let pt = f.value_types.get(pid.0 as usize).unwrap_or(&PirType::I64);
                            let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 {}", gp, t, 8 + i * 8);
                            let _ = writeln!(body_ir, "  store {} {}, ptr {}", ll_ty(pt), pvn, gp);
                        }
                        vnames.insert(dst.0, t);
                    }
                    PirInst::EnumTag { dst, val } => {
                        let vn = vnames.get(&val.0).map(|s| s.as_str()).unwrap_or("null");
                        let t = next_t();
                        let _ = writeln!(body_ir, "  {} = load i32, ptr {}", t, vn);
                        vnames.insert(dst.0, t);
                    }
                    PirInst::EnumPayload { dst, val, field_idx, ty, .. } => {
                        let vn = vnames.get(&val.0).map(|s| s.as_str()).unwrap_or("null");
                        let gp = next_t();
                        let t = next_t();
                        let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 {}", gp, vn, 8 + (*field_idx as usize) * 8);
                        let _ = writeln!(body_ir, "  {} = load {}, ptr {}", t, ll_ty(ty), gp);
                        vnames.insert(dst.0, t);
                    }
                    PirInst::OptSome { dst, inner, inner_ty } | PirInst::ResOk { dst, inner, inner_ty } => {
                        let b = 8 + agg_bytes(pir, inner_ty);
                        let t = next_t();
                        let _ = writeln!(entry_ir, "  {} = alloca [{} x i8], align 8", t, b);
                        let _ = writeln!(body_ir, "  call void @llvm.memset.p0.i64(ptr {}, i8 0, i64 {}, i1 false)", t, b);
                        let _ = writeln!(body_ir, "  store i32 1, ptr {}", t);
                        let gp = next_t();
                        let iv = vnames.get(&inner.0).map(|s| s.as_str()).unwrap_or("0");
                        let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 8", gp, t);
                        let _ = writeln!(body_ir, "  store {} {}, ptr {}", ll_ty(inner_ty), iv, gp);
                        vnames.insert(dst.0, t);
                    }
                    PirInst::OptNone { dst, inner_ty } => {
                        let b = 8 + agg_bytes(pir, inner_ty);
                        let t = next_t();
                        let _ = writeln!(entry_ir, "  {} = alloca [{} x i8], align 8", t, b);
                        let _ = writeln!(body_ir, "  call void @llvm.memset.p0.i64(ptr {}, i8 0, i64 {}, i1 false)", t, b);
                        vnames.insert(dst.0, t);
                    }
                    PirInst::ResErr { dst, err, inner_ty } => {
                        let b = 8 + agg_bytes(pir, inner_ty);
                        let t = next_t();
                        let _ = writeln!(entry_ir, "  {} = alloca [{} x i8], align 8", t, b);
                        let _ = writeln!(body_ir, "  call void @llvm.memset.p0.i64(ptr {}, i8 0, i64 {}, i1 false)", t, b);
                        let gp = next_t();
                        let ev = vnames.get(&err.0).map(|s| s.as_str()).unwrap_or("0");
                        let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 8", gp, t);
                        let _ = writeln!(body_ir, "  store i64 {}, ptr {}", ev, gp);
                        vnames.insert(dst.0, t);
                    }
                    PirInst::TagIsOk { dst, val } => {
                        let vn = vnames.get(&val.0).map(|s| s.as_str()).unwrap_or("null");
                        let tv = next_t();
                        let t = next_t();
                        let _ = writeln!(body_ir, "  {} = load i32, ptr {}", tv, vn);
                        let _ = writeln!(body_ir, "  {} = icmp eq i32 {}, 1", t, tv);
                        vnames.insert(dst.0, t);
                    }
                    PirInst::TagPayload { dst, val, inner_ty } => {
                        let vn = vnames.get(&val.0).map(|s| s.as_str()).unwrap_or("null");
                        let gp = next_t();
                        let t = next_t();
                        let _ = writeln!(body_ir, "  {} = getelementptr i8, ptr {}, i64 8", gp, vn);
                        let _ = writeln!(body_ir, "  {} = load {}, ptr {}", t, ll_ty(inner_ty), gp);
                        vnames.insert(dst.0, t);
                    }
                    PirInst::SoaAlloc { .. } | PirInst::SoaColPtr { .. }
                    | PirInst::CallIndirect { .. } | PirInst::ReplayAssert { .. }
                    | PirInst::DevHashBytes { .. } | PirInst::DevCheckReadonly { .. }
                    | PirInst::DevCheckNoAlias { .. } => {}
                }
            }
            match blk.term {
                PirTerm::Br { target } => {
                    let _ = writeln!(body_ir, "  br label %bb{}", target.0);
                }
                PirTerm::CondBr { cond, then_blk, else_blk } => {
                    let cv = vnames.get(&cond.0).map(|s| s.as_str()).unwrap_or("0");
                    let _ = writeln!(body_ir, "  br i1 {}, label %bb{}, label %bb{}", cv, then_blk.0, else_blk.0);
                }
                PirTerm::Ret { val } => {
                    if is_main {
                        body_ir.push_str("  ret i32 0\n");
                    } else if uses_sret {
                        if let Some(v) = val {
                            let vn = vnames.get(&v.0).map(|s| s.as_str()).unwrap_or("null");
                            let _ = writeln!(body_ir, "  call void @llvm.memcpy.p0.p0.i64(ptr %sret, ptr {}, i64 {}, i1 false)", vn, agg_bytes(pir, &f.ret_ty));
                        }
                        body_ir.push_str("  ret void\n");
                    } else if f.ret_ty.is_void() {
                        body_ir.push_str("  ret void\n");
                    } else if let Some(v) = val {
                        let vn = vnames.get(&v.0).map(|s| s.as_str()).unwrap_or("0");
                        let _ = writeln!(body_ir, "  ret {} {}", ll_ty(&f.ret_ty), vn);
                    } else {
                        let _ = writeln!(body_ir, "  ret {} zeroinitializer", ll_ty(&f.ret_ty));
                    }
                }
                PirTerm::Unreachable => {
                    body_ir.push_str("  unreachable\n");
                }
            }
        }
        out.push_str(&body_ir);
        out.push_str("}\n\n");
    }

    if !wasm_attr_groups.is_empty() {
        for g in wasm_attr_groups {
            let _ = writeln!(out, "{}", g);
        }
        out.push('\n');
    }

    header.push_str("#ifdef __cplusplus\n}\n#endif\n#endif\n");
    Ok((out, header))
}
