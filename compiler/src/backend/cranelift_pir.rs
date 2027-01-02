use std::collections::HashMap;
use std::path::Path;

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    types, AbiParam, Block, InstBuilder, MemFlags, Signature, StackSlotData, StackSlotKind, Value,
};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId, Linkage, Module};

use crate::backend::cranelift::{
    ensure_runtime_so, pran_adaptive_destroy, pran_adaptive_exec, pran_adaptive_new,
    pran_adaptive_register_rule, pran_adaptive_stats, pran_jit_compile_rule,
    pran_jit_pgo_compile_mega, pran_jit_pgo_profile_and_compile, pran_jit_pgo_register_op,
    pran_last_jit_bytes, pran_last_jit_us, set_gc_shadow_hooks,
};
use crate::pir::ir::*;

fn cl_type(ty: &PirType) -> types::Type {
    match ty {
        PirType::Void => types::I64,
        PirType::I1 => types::I8,
        PirType::I32 => types::I32,
        PirType::I64 | PirType::Ptr => types::I64,
        PirType::F32 => types::F32,
        PirType::F64 => types::F64,
        _ => types::I64, // Aggregate pointer
    }
}

fn agg_size(module: &PirModule, ty: &PirType) -> u32 {
    ty.byte_size(&module.structs, &module.enums).max(8) as u32
}

fn alloc_slot(fb: &mut FunctionBuilder, bytes: u32) -> Value {
    let slot = fb.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        bytes.max(8),
        3,
    ));
    fb.ins().stack_addr(types::I64, slot, 0)
}

fn emit_memcpy_inline(fb: &mut FunctionBuilder, dst: Value, src: Value, bytes: u32) {
    let mut off = 0u32;
    let flags = MemFlags::new();
    while off + 8 <= bytes {
        let v = fb.ins().load(types::I64, flags, src, off as i32);
        fb.ins().store(flags, v, dst, off as i32);
        off += 8;
    }
    while off + 4 <= bytes {
        let v = fb.ins().load(types::I32, flags, src, off as i32);
        fb.ins().store(flags, v, dst, off as i32);
        off += 4;
    }
    while off < bytes {
        let v = fb.ins().load(types::I8, flags, src, off as i32);
        fb.ins().store(flags, v, dst, off as i32);
        off += 1;
    }
}

fn emit_zero_inline(fb: &mut FunctionBuilder, dst: Value, bytes: u32) {
    let z64 = fb.ins().iconst(types::I64, 0);
    let mut off = 0u32;
    let flags = MemFlags::new();
    while off + 8 <= bytes {
        fb.ins().store(flags, z64, dst, off as i32);
        off += 8;
    }
    if off < bytes {
        let z8 = fb.ins().iconst(types::I8, 0);
        while off < bytes {
            fb.ins().store(flags, z8, dst, off as i32);
            off += 1;
        }
    }
}

fn cast_val(
    fb: &mut FunctionBuilder,
    v: Value,
    from: &PirType,
    to: &PirType,
) -> Value {
    if from == to || matches!(to, PirType::Void) || from.is_agg() || to.is_agg() {
        return v;
    }
    let ft = fb.func.dfg.value_type(v);
    let tt = cl_type(to);
    if ft == tt {
        return v;
    }
    match (ft, tt) {
        // Int -> Int
        (types::I8, types::I32) | (types::I8, types::I64) => {
            fb.ins().uextend(tt, v)
        }
        (types::I32, types::I64) => {
            fb.ins().sextend(tt, v)
        }
        (types::I64, types::I32) | (types::I64, types::I8) | (types::I32, types::I8) => {
            if matches!(to, PirType::I1) {
                let z = fb.ins().iconst(ft, 0);
                fb.ins().icmp(IntCC::NotEqual, v, z)
            } else {
                fb.ins().ireduce(tt, v)
            }
        }
        // Float -> Float
        (types::F32, types::F64) => fb.ins().fpromote(types::F64, v),
        (types::F64, types::F32) => fb.ins().fdemote(types::F32, v),
        // Int -> Float
        (types::I8, types::F32) | (types::I8, types::F64) => {
            let w = fb.ins().uextend(types::I64, v);
            fb.ins().fcvt_from_sint(tt, w)
        }
        (types::I32, types::F32)
        | (types::I32, types::F64)
        | (types::I64, types::F32)
        | (types::I64, types::F64) => fb.ins().fcvt_from_sint(tt, v),
        // Float -> Int
        (types::F32, types::I32)
        | (types::F32, types::I64)
        | (types::F64, types::I32)
        | (types::F64, types::I64) => fb.ins().fcvt_to_sint_sat(tt, v),
        (types::F32, types::I8) | (types::F64, types::I8) => {
            let z = if ft == types::F32 {
                fb.ins().f32const(0.0)
            } else {
                fb.ins().f64const(0.0)
            };
            fb.ins().fcmp(FloatCC::NotEqual, v, z)
        }
        _ => v,
    }
}

fn elem_stride(module: &PirModule, ty: &PirType) -> u64 {
    match ty {
        PirType::I1 => 1,
        PirType::I32 | PirType::F32 => 4,
        PirType::I64 | PirType::F64 | PirType::Ptr => 8,
        other => other.byte_size(&module.structs, &module.enums).max(8),
    }
}

fn rt_signature(module: &mut JITModule, name: &str, args: &[Value], ret_ty: &PirType, fb: &FunctionBuilder) -> (Signature, bool) {
    let mut sig = module.make_signature();
    match name {
        "pran_math_pow" => {
            sig.params.push(AbiParam::new(types::F64));
            sig.params.push(AbiParam::new(types::F64));
            sig.returns.push(AbiParam::new(types::F64));
            return (sig, true);
        }
        "pran_math_exp" | "pran_math_log" | "pran_math_floor" | "pran_math_ceil" => {
            sig.params.push(AbiParam::new(types::F64));
            sig.returns.push(AbiParam::new(types::F64));
            return (sig, true);
        }
        "pran_print_f32" => {
            sig.params.push(AbiParam::new(types::F32));
            return (sig, false);
        }
        "pran_print_f64" => {
            sig.params.push(AbiParam::new(types::F64));
            return (sig, false);
        }
        "pran_print_i32" | "pran_print_u32" | "pran_print_bool" => {
            sig.params.push(AbiParam::new(types::I32));
            return (sig, false);
        }
        "pran_print_str" | "pran_eprint_str" | "pran_print_i64" => {
            sig.params.push(AbiParam::new(types::I64));
            return (sig, false);
        }
        "pran_print_nl" | "pran_eprint_nl" | "pran_stdout_flush" | "pran_cpu_pause"
        | "pran_gc_collect" | "pran_gc_storm_stop" | "pran_http_stop" => {
            return (sig, false);
        }
        "pran_free_aligned" | "pran_slab_free" | "pran_bucket_reset" | "pran_pool_destroy"
        | "pran_chan_destroy" | "pran_ring_free" | "pran_adaptive_destroy"
        | "pran_net_close" | "pran_process_exit" | "pran_mutex_lock"
        | "pran_mutex_unlock" | "pran_mutex_destroy" | "pran_sleep_us"
        | "pran_gc_storm_start" | "pran_gc_push_root" | "pran_gc_pop_roots"
        | "pran_bucket_set_dev_poison" => {
            for a in args {
                sig.params.push(AbiParam::new(fb.func.dfg.value_type(*a)));
            }
            return (sig, false);
        }
        "pran_sort_i64" | "pran_atomic_store_rel" | "pran_mem_copy" | "pran_mem_zero"
        | "pran_bounds_panic" | "pran_dev_check_readonly" | "pran_dev_check_no_alias"
        | "pran_replay_assert" => {
            for a in args {
                sig.params.push(AbiParam::new(fb.func.dfg.value_type(*a)));
            }
            return (sig, false);
        }
        _ => {}
    }
    for a in args {
        sig.params.push(AbiParam::new(fb.func.dfg.value_type(*a)));
    }
    let has_ret = !ret_ty.is_void();
    if has_ret {
        sig.returns.push(AbiParam::new(cl_type(ret_ty)));
    }
    (sig, has_ret)
}

fn call_rt(
    fb: &mut FunctionBuilder,
    module: &mut JITModule,
    name: &str,
    args: &[Value],
    ret_ty: &PirType,
) -> Result<Option<Value>, String> {
    let (sig, has_ret) = rt_signature(module, name, args, ret_ty, fb);
    let mut fixed_args = Vec::with_capacity(args.len());
    for (i, &a) in args.iter().enumerate() {
        let want = sig.params.get(i).map(|p| p.value_type).unwrap_or(types::I64);
        let got = fb.func.dfg.value_type(a);
        if got == want {
            fixed_args.push(a);
        } else if got == types::I8 && (want == types::I32 || want == types::I64) {
            fixed_args.push(fb.ins().uextend(want, a));
        } else if got == types::I32 && want == types::I64 {
            fixed_args.push(fb.ins().sextend(types::I64, a));
        } else if got == types::I64 && want == types::I32 {
            fixed_args.push(fb.ins().ireduce(types::I32, a));
        } else if got == types::F32 && want == types::F64 {
            fixed_args.push(fb.ins().fpromote(types::F64, a));
        } else if got == types::F64 && want == types::F32 {
            fixed_args.push(fb.ins().fdemote(types::F32, a));
        } else if (got == types::I64 || got == types::I32) && want == types::F64 {
            fixed_args.push(fb.ins().fcvt_from_sint(types::F64, a));
        } else if (got == types::I64 || got == types::I32) && want == types::F32 {
            fixed_args.push(fb.ins().fcvt_from_sint(types::F32, a));
        } else {
            fixed_args.push(a);
        }
    }
    let fid = module
        .declare_function(name, Linkage::Import, &sig)
        .map_err(|e| format!("JIT import '{}' failed: {}", name, e))?;
    let fref = module.declare_func_in_func(fid, fb.func);
    let call = fb.ins().call(fref, &fixed_args);
    if has_ret {
        Ok(Some(fb.inst_results(call)[0]))
    } else {
        Ok(None)
    }
}

fn intern_cstr(s: &str) -> i64 {
    let mut bytes = s.as_bytes().to_vec();
    bytes.push(0);
    let leaked: &'static [u8] = Box::leak(bytes.into_boxed_slice());
    leaked.as_ptr() as i64
}

fn make_fn_sig(module: &JITModule, f: &PirFunc) -> Signature {
    let mut sig = module.make_signature();
    if f.ret_ty.is_agg() {
        sig.params.push(AbiParam::new(types::I64)); // hidden sret pointer
    }
    for p in &f.params {
        sig.params.push(AbiParam::new(cl_type(&p.ty)));
    }
    if !f.ret_ty.is_void() && !f.ret_ty.is_agg() {
        sig.returns.push(AbiParam::new(cl_type(&f.ret_ty)));
    }
    sig
}

fn compile_pir_func(
    module: &mut JITModule,
    pir: &PirModule,
    f: &PirFunc,
    fid: FuncId,
    user_funcs: &HashMap<String, (FuncId, PirType, Vec<PirType>, bool)>,
    str_ptrs: &[i64],
) -> Result<(), String> {
    let mut ctx = module.make_context();
    ctx.func.signature = make_fn_sig(module, f);

    let mut fb_ctx = FunctionBuilderContext::new();
    let mut fb = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);

    let blocks: Vec<Block> = f.blocks.iter().map(|_| fb.create_block()).collect();
    fb.append_block_params_for_function_params(blocks[0]);
    fb.switch_to_block(blocks[0]);

    let entry_params: Vec<Value> = fb.block_params(blocks[0]).to_vec();
    let (sret_ptr, arg_offset) = if f.ret_ty.is_agg() {
        (Some(entry_params[0]), 1usize)
    } else {
        (None, 0usize)
    };

    // Declare slots: scalars use Cranelift Variables (register-promoted via SSA!),
    // aggregates use StackSlots (or direct caller pointer for `mut` aggregate params).
    enum SlotStoreKind {
        Var(Variable, PirType),
        AggSlot(Value, u32),
        AggRef(Variable), // stores caller pointer directly (`mut self`)
    }
    let mut slot_map: Vec<SlotStoreKind> = Vec::with_capacity(f.slots.len());
    let mut next_var = 0u32;

    for (si, slot) in f.slots.iter().enumerate() {
        let is_mut_param = f
            .params
            .get(si)
            .is_some_and(|p| p.is_mut && p.name == slot.name);
        if slot.ty.is_agg() {
            if is_mut_param {
                let var = Variable::from_u32(next_var);
                next_var += 1;
                fb.declare_var(var, types::I64);
                slot_map.push(SlotStoreKind::AggRef(var));
            } else {
                let sz = agg_size(pir, &slot.ty);
                let ptr = alloc_slot(&mut fb, sz);
                emit_zero_inline(&mut fb, ptr, sz);
                slot_map.push(SlotStoreKind::AggSlot(ptr, sz));
            }
        } else {
            let var = Variable::from_u32(next_var);
            next_var += 1;
            let ct = cl_type(&slot.ty);
            fb.declare_var(var, ct);
            let z = match ct {
                types::F32 => fb.ins().f32const(0.0),
                types::F64 => fb.ins().f64const(0.0),
                _ => fb.ins().iconst(ct, 0),
            };
            fb.def_var(var, z);
            slot_map.push(SlotStoreKind::Var(var, slot.ty.clone()));
        }
    }

    // Bind incoming parameters into their corresponding slots
    for (pi, _p) in f.params.iter().enumerate() {
        let pv = entry_params[arg_offset + pi];
        if let Some(sk) = slot_map.get(pi) {
            match sk {
                SlotStoreKind::Var(var, _) => fb.def_var(*var, pv),
                SlotStoreKind::AggRef(var) => fb.def_var(*var, pv),
                SlotStoreKind::AggSlot(dst, sz) => emit_memcpy_inline(&mut fb, *dst, pv, *sz),
            }
        }
    }

    let mut vals: HashMap<u32, Value> = HashMap::new();
    let get_v = |vals: &HashMap<u32, Value>, vid: ValueId, fb: &mut FunctionBuilder| -> Value {
        if let Some(&v) = vals.get(&vid.0) {
            v
        } else {
            fb.ins().iconst(types::I64, 0)
        }
    };

    for (bi, pblk) in f.blocks.iter().enumerate() {
        if bi > 0 {
            fb.switch_to_block(blocks[bi]);
        }
        for inst in &pblk.insts {
            match inst {
                PirInst::ConstInt { dst, val, ty } => {
                    let ct = cl_type(ty);
                    let v = fb.ins().iconst(ct, *val);
                    vals.insert(dst.0, v);
                }
                PirInst::ConstFloat { dst, val, ty } => {
                    let v = match ty {
                        PirType::F32 => fb.ins().f32const(*val as f32),
                        _ => fb.ins().f64const(*val),
                    };
                    vals.insert(dst.0, v);
                }
                PirInst::ConstBool { dst, val } => {
                    let v = fb.ins().iconst(types::I8, if *val { 1 } else { 0 });
                    vals.insert(dst.0, v);
                }
                PirInst::ConstStr { dst, str_id } => {
                    let p = str_ptrs.get(*str_id as usize).copied().unwrap_or(0);
                    let v = fb.ins().iconst(types::I64, p);
                    vals.insert(dst.0, v);
                }
                PirInst::SlotLoad { dst, slot, .. } => {
                    let v = match &slot_map[slot.0 as usize] {
                        SlotStoreKind::Var(var, _) => fb.use_var(*var),
                        SlotStoreKind::AggRef(var) => fb.use_var(*var),
                        SlotStoreKind::AggSlot(ptr, _) => *ptr,
                    };
                    vals.insert(dst.0, v);
                }
                PirInst::SlotStore { slot, val } => {
                    let v = get_v(&vals, *val, &mut fb);
                    match &slot_map[slot.0 as usize] {
                        SlotStoreKind::Var(var, sty) => {
                            let ft = f.value_types.get(val.0 as usize).unwrap_or(&PirType::I64);
                            let cv = cast_val(&mut fb, v, ft, sty);
                            fb.def_var(*var, cv);
                        }
                        SlotStoreKind::AggRef(var) => {
                            fb.def_var(*var, v);
                        }
                        SlotStoreKind::AggSlot(dst, sz) => {
                            emit_memcpy_inline(&mut fb, *dst, v, *sz);
                        }
                    }
                }
                PirInst::SlotAddr { dst, slot } => {
                    let v = match &slot_map[slot.0 as usize] {
                        SlotStoreKind::AggSlot(ptr, _) => *ptr,
                        SlotStoreKind::AggRef(var) => fb.use_var(*var),
                        SlotStoreKind::Var(var, sty) => {
                            let sz = agg_size(pir, sty);
                            let ptr = alloc_slot(&mut fb, sz);
                            let cur = fb.use_var(*var);
                            fb.ins().store(MemFlags::new(), cur, ptr, 0);
                            ptr
                        }
                    };
                    vals.insert(dst.0, v);
                }
                PirInst::BinOp { dst, op, lhs, rhs, ty } => {
                    let mut a = get_v(&vals, *lhs, &mut fb);
                    let mut b = get_v(&vals, *rhs, &mut fb);
                    let at = fb.func.dfg.value_type(a);
                    let bt = fb.func.dfg.value_type(b);
                    let is_flt = at.is_float() || bt.is_float();
                    let out = if is_flt {
                        let ft = if at == types::F64 || bt == types::F64 {
                            types::F64
                        } else {
                            types::F32
                        };
                        if at != ft {
                            a = if at.is_float() { fb.ins().fpromote(ft, a) } else { fb.ins().fcvt_from_sint(ft, a) };
                        }
                        if bt != ft {
                            b = if bt.is_float() { fb.ins().fpromote(ft, b) } else { fb.ins().fcvt_from_sint(ft, b) };
                        }
                        match op {
                            PirBinOp::Add => fb.ins().fadd(a, b),
                            PirBinOp::Sub => fb.ins().fsub(a, b),
                            PirBinOp::Mul => fb.ins().fmul(a, b),
                            PirBinOp::Div => fb.ins().fdiv(a, b),
                            PirBinOp::Eq => fb.ins().fcmp(FloatCC::Equal, a, b),
                            PirBinOp::Ne => fb.ins().fcmp(FloatCC::NotEqual, a, b),
                            PirBinOp::Lt => fb.ins().fcmp(FloatCC::LessThan, a, b),
                            PirBinOp::Le => fb.ins().fcmp(FloatCC::LessThanOrEqual, a, b),
                            PirBinOp::Gt => fb.ins().fcmp(FloatCC::GreaterThan, a, b),
                            PirBinOp::Ge => fb.ins().fcmp(FloatCC::GreaterThanOrEqual, a, b),
                            _ => fb.ins().iconst(cl_type(ty), 0),
                        }
                    } else {
                        let it = if at == types::I64 || bt == types::I64 {
                            types::I64
                        } else if at == types::I32 || bt == types::I32 {
                            types::I32
                        } else {
                            types::I8
                        };
                        if at != it {
                            a = if at.bytes() < it.bytes() {
                                if at == types::I8 { fb.ins().uextend(it, a) } else { fb.ins().sextend(it, a) }
                            } else {
                                fb.ins().ireduce(it, a)
                            };
                        }
                        if bt != it {
                            b = if bt.bytes() < it.bytes() {
                                if bt == types::I8 { fb.ins().uextend(it, b) } else { fb.ins().sextend(it, b) }
                            } else {
                                fb.ins().ireduce(it, b)
                            };
                        }
                        match op {
                            PirBinOp::Add => fb.ins().iadd(a, b),
                            PirBinOp::Sub => fb.ins().isub(a, b),
                            PirBinOp::Mul => fb.ins().imul(a, b),
                            PirBinOp::Div => fb.ins().sdiv(a, b),
                            PirBinOp::Rem => fb.ins().srem(a, b),
                            PirBinOp::BitAnd => fb.ins().band(a, b),
                            PirBinOp::BitOr => fb.ins().bor(a, b),
                            PirBinOp::BitXor => fb.ins().bxor(a, b),
                            PirBinOp::Shl => fb.ins().ishl(a, b),
                            PirBinOp::Shr => fb.ins().sshr(a, b),
                            PirBinOp::Eq => fb.ins().icmp(IntCC::Equal, a, b),
                            PirBinOp::Ne => fb.ins().icmp(IntCC::NotEqual, a, b),
                            PirBinOp::Lt => fb.ins().icmp(IntCC::SignedLessThan, a, b),
                            PirBinOp::Le => fb.ins().icmp(IntCC::SignedLessThanOrEqual, a, b),
                            PirBinOp::Gt => fb.ins().icmp(IntCC::SignedGreaterThan, a, b),
                            PirBinOp::Ge => fb.ins().icmp(IntCC::SignedGreaterThanOrEqual, a, b),
                        }
                    };
                    vals.insert(dst.0, out);
                }
                PirInst::UnOp { dst, op, val, .. } => {
                    let v = get_v(&vals, *val, &mut fb);
                    let vt = fb.func.dfg.value_type(v);
                    let out = match op {
                        PirUnOp::Neg if vt.is_float() => fb.ins().fneg(v),
                        PirUnOp::Neg => fb.ins().ineg(v),
                        PirUnOp::Not => {
                            let z = fb.ins().iconst(vt, 0);
                            fb.ins().icmp(IntCC::Equal, v, z)
                        }
                        PirUnOp::BitNot => fb.ins().bnot(v),
                    };
                    vals.insert(dst.0, out);
                }
                PirInst::Cast { dst, val, from, to } => {
                    let v = get_v(&vals, *val, &mut fb);
                    let cv = cast_val(&mut fb, v, from, to);
                    vals.insert(dst.0, cv);
                }
                PirInst::StructInit { dst, name, fields } => {
                    let sd = pir.structs.get(name);
                    let sz = PirType::Struct(name.clone()).byte_size(&pir.structs, &pir.enums).max(8) as u32;
                    let ptr = alloc_slot(&mut fb, sz);
                    emit_zero_inline(&mut fb, ptr, sz);
                    if let Some(sd) = sd {
                        for (fi, &fv_id) in fields.iter().enumerate() {
                            let off = PirType::field_offset(sd, fi, &pir.structs, &pir.enums) as i32;
                            let fv = get_v(&vals, fv_id, &mut fb);
                            let fty = &sd.fields[fi].1;
                            if fty.is_agg() {
                                let fsz = agg_size(pir, fty);
                                let daddr = fb.ins().iadd_imm(ptr, off as i64);
                                emit_memcpy_inline(&mut fb, daddr, fv, fsz);
                            } else {
                                fb.ins().store(MemFlags::new(), fv, ptr, off);
                            }
                        }
                    }
                    vals.insert(dst.0, ptr);
                }
                PirInst::FieldGet { dst, base, struct_name, field_idx, ty } => {
                    let bp = get_v(&vals, *base, &mut fb);
                    let off = pir
                        .structs
                        .get(struct_name)
                        .map(|sd| PirType::field_offset(sd, *field_idx as usize, &pir.structs, &pir.enums))
                        .unwrap_or((*field_idx as u64) * 8) as i32;
                    if ty.is_agg() {
                        let faddr = fb.ins().iadd_imm(bp, off as i64);
                        vals.insert(dst.0, faddr);
                    } else {
                        let v = fb.ins().load(cl_type(ty), MemFlags::new(), bp, off);
                        vals.insert(dst.0, v);
                    }
                }
                PirInst::FieldSet { base_slot, struct_name, field_idx, val } => {
                    let bp = match &slot_map[base_slot.0 as usize] {
                        SlotStoreKind::AggSlot(p, _) => *p,
                        SlotStoreKind::AggRef(var) => fb.use_var(*var),
                        SlotStoreKind::Var(var, _) => fb.use_var(*var),
                    };
                    let off = pir
                        .structs
                        .get(struct_name)
                        .map(|sd| PirType::field_offset(sd, *field_idx as usize, &pir.structs, &pir.enums))
                        .unwrap_or((*field_idx as u64) * 8) as i32;
                    let v = get_v(&vals, *val, &mut fb);
                    let fty = pir
                        .structs
                        .get(struct_name)
                        .and_then(|sd| sd.fields.get(*field_idx as usize))
                        .map(|(_, t)| t.clone())
                        .unwrap_or(PirType::I64);
                    if fty.is_agg() {
                        let daddr = fb.ins().iadd_imm(bp, off as i64);
                        emit_memcpy_inline(&mut fb, daddr, v, agg_size(pir, &fty));
                    } else {
                        let want = cl_type(&fty);
                        let ft = f.value_types.get(val.0 as usize).unwrap_or(&PirType::I64);
                        let cv = if fb.func.dfg.value_type(v) == want { v } else { cast_val(&mut fb, v, ft, &fty) };
                        fb.ins().store(MemFlags::new(), cv, bp, off);
                    }
                }
                PirInst::EnumInit { dst, enum_name, tag, payloads } => {
                    let sz = PirType::Enum(enum_name.clone()).byte_size(&pir.structs, &pir.enums).max(16) as u32;
                    let ptr = alloc_slot(&mut fb, sz);
                    emit_zero_inline(&mut fb, ptr, sz);
                    let tv = fb.ins().iconst(types::I32, *tag as i64);
                    fb.ins().store(MemFlags::new(), tv, ptr, 0);
                    let mut off = 8i32;
                    for &pid in payloads {
                        let pv = get_v(&vals, pid, &mut fb);
                        fb.ins().store(MemFlags::new(), pv, ptr, off);
                        off += 8;
                    }
                    vals.insert(dst.0, ptr);
                }
                PirInst::EnumTag { dst, val } => {
                    let ptr = get_v(&vals, *val, &mut fb);
                    let tv = fb.ins().load(types::I32, MemFlags::new(), ptr, 0);
                    vals.insert(dst.0, tv);
                }
                PirInst::EnumPayload { dst, val, field_idx, ty, .. } => {
                    let ptr = get_v(&vals, *val, &mut fb);
                    let off = 8 + (*field_idx as i32) * 8;
                    let v = if ty.is_agg() {
                        fb.ins().iadd_imm(ptr, off as i64)
                    } else {
                        fb.ins().load(cl_type(ty), MemFlags::new(), ptr, off)
                    };
                    vals.insert(dst.0, v);
                }
                PirInst::OptSome { dst, inner, inner_ty } | PirInst::ResOk { dst, inner, inner_ty } => {
                    let sz = (8 + agg_size(pir, inner_ty).max(8)) as u32;
                    let ptr = alloc_slot(&mut fb, sz);
                    emit_zero_inline(&mut fb, ptr, sz);
                    let one = fb.ins().iconst(types::I32, 1);
                    fb.ins().store(MemFlags::new(), one, ptr, 0);
                    let iv = get_v(&vals, *inner, &mut fb);
                    if inner_ty.is_agg() {
                        let daddr = fb.ins().iadd_imm(ptr, 8);
                        emit_memcpy_inline(&mut fb, daddr, iv, agg_size(pir, inner_ty));
                    } else {
                        fb.ins().store(MemFlags::new(), iv, ptr, 8);
                    }
                    vals.insert(dst.0, ptr);
                }
                PirInst::OptNone { dst, inner_ty } => {
                    let sz = (8 + agg_size(pir, inner_ty).max(8)) as u32;
                    let ptr = alloc_slot(&mut fb, sz);
                    emit_zero_inline(&mut fb, ptr, sz);
                    vals.insert(dst.0, ptr);
                }
                PirInst::ResErr { dst, err, inner_ty } => {
                    let sz = (8 + agg_size(pir, inner_ty).max(8)) as u32;
                    let ptr = alloc_slot(&mut fb, sz);
                    emit_zero_inline(&mut fb, ptr, sz);
                    let ev = get_v(&vals, *err, &mut fb);
                    fb.ins().store(MemFlags::new(), ev, ptr, 8);
                    vals.insert(dst.0, ptr);
                }
                PirInst::TagIsOk { dst, val } => {
                    let ptr = get_v(&vals, *val, &mut fb);
                    let tv = fb.ins().load(types::I32, MemFlags::new(), ptr, 0);
                    let one = fb.ins().iconst(types::I32, 1);
                    let eq = fb.ins().icmp(IntCC::Equal, tv, one);
                    vals.insert(dst.0, eq);
                }
                PirInst::TagPayload { dst, val, inner_ty } => {
                    let ptr = get_v(&vals, *val, &mut fb);
                    let v = if inner_ty.is_agg() {
                        fb.ins().iadd_imm(ptr, 8)
                    } else {
                        fb.ins().load(cl_type(inner_ty), MemFlags::new(), ptr, 8)
                    };
                    vals.insert(dst.0, v);
                }
                PirInst::ArrayAlloc { dst, elem_ty, elems } => {
                    let stride = elem_stride(pir, elem_ty) as u32;
                    let total = (elems.len().max(1) as u32) * stride;
                    let ptr = alloc_slot(&mut fb, total);
                    for (i, &eid) in elems.iter().enumerate() {
                        let ev = get_v(&vals, eid, &mut fb);
                        fb.ins().store(MemFlags::new(), ev, ptr, (i as u32 * stride) as i32);
                    }
                    vals.insert(dst.0, ptr);
                }
                PirInst::PtrLoad { dst, base, index, elem_ty } => {
                    let bp = get_v(&vals, *base, &mut fb);
                    let idx = get_v(&vals, *index, &mut fb);
                    let st = elem_stride(pir, elem_ty) as i64;
                    let off = if st == 1 { idx } else { fb.ins().imul_imm(idx, st) };
                    let addr = fb.ins().iadd(bp, off);
                    let v = match elem_ty {
                        PirType::I1 => {
                            let b = fb.ins().load(types::I8, MemFlags::new(), addr, 0);
                            fb.ins().uextend(types::I64, b)
                        }
                        other => fb.ins().load(cl_type(other), MemFlags::new(), addr, 0),
                    };
                    vals.insert(dst.0, v);
                }
                PirInst::PtrStore { base, index, val, elem_ty } => {
                    let bp = get_v(&vals, *base, &mut fb);
                    let idx = get_v(&vals, *index, &mut fb);
                    let v = get_v(&vals, *val, &mut fb);
                    let st = elem_stride(pir, elem_ty) as i64;
                    let off = if st == 1 { idx } else { fb.ins().imul_imm(idx, st) };
                    let addr = fb.ins().iadd(bp, off);
                    let sv = match elem_ty {
                        PirType::I1 => {
                            let vt = fb.func.dfg.value_type(v);
                            if vt == types::I8 { v } else { fb.ins().ireduce(types::I8, v) }
                        }
                        other => {
                            let want = cl_type(other);
                            if fb.func.dfg.value_type(v) == want { v } else {
                                let ft = f.value_types.get(val.0 as usize).unwrap_or(&PirType::I64);
                                cast_val(&mut fb, v, ft, other)
                            }
                        }
                    };
                    fb.ins().store(MemFlags::new(), sv, addr, 0);
                }
                PirInst::SliceNew { dst, ptr, len, .. } => {
                    let sp = alloc_slot(&mut fb, 16);
                    let p = get_v(&vals, *ptr, &mut fb);
                    let l = get_v(&vals, *len, &mut fb);
                    fb.ins().store(MemFlags::new(), p, sp, 0);
                    fb.ins().store(MemFlags::new(), l, sp, 8);
                    vals.insert(dst.0, sp);
                }
                PirInst::SlicePtr { dst, slice } => {
                    let sp = get_v(&vals, *slice, &mut fb);
                    let p = fb.ins().load(types::I64, MemFlags::new(), sp, 0);
                    vals.insert(dst.0, p);
                }
                PirInst::SliceLen { dst, slice } => {
                    let sp = get_v(&vals, *slice, &mut fb);
                    let l = fb.ins().load(types::I64, MemFlags::new(), sp, 8);
                    vals.insert(dst.0, l);
                }
                PirInst::SliceLoad { dst, slice, index, elem_ty } => {
                    let sp = get_v(&vals, *slice, &mut fb);
                    let bp = fb.ins().load(types::I64, MemFlags::new(), sp, 0);
                    let idx = get_v(&vals, *index, &mut fb);
                    let st = elem_stride(pir, elem_ty) as i64;
                    let off = if st == 1 { idx } else { fb.ins().imul_imm(idx, st) };
                    let addr = fb.ins().iadd(bp, off);
                    let v = fb.ins().load(cl_type(elem_ty), MemFlags::new(), addr, 0);
                    vals.insert(dst.0, v);
                }
                PirInst::SliceStore { slice, index, val, elem_ty } => {
                    let sp = get_v(&vals, *slice, &mut fb);
                    let bp = fb.ins().load(types::I64, MemFlags::new(), sp, 0);
                    let idx = get_v(&vals, *index, &mut fb);
                    let v = get_v(&vals, *val, &mut fb);
                    let st = elem_stride(pir, elem_ty) as i64;
                    let off = if st == 1 { idx } else { fb.ins().imul_imm(idx, st) };
                    let addr = fb.ins().iadd(bp, off);
                    fb.ins().store(MemFlags::new(), v, addr, 0);
                }
                PirInst::BoundsCheck { idx, len } => {
                    let iv = get_v(&vals, *idx, &mut fb);
                    let lv = get_v(&vals, *len, &mut fb);
                    let bad = fb.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, iv, lv);
                    let panic_b = fb.create_block();
                    let ok_b = fb.create_block();
                    fb.ins().brif(bad, panic_b, &[], ok_b, &[]);
                    fb.switch_to_block(panic_b);
                    let _ = call_rt(&mut fb, module, "pran_bounds_panic", &[iv, lv], &PirType::Void)?;
                    fb.ins().trap(cranelift_codegen::ir::TrapCode::user(1).unwrap());
                    fb.seal_block(panic_b);
                    fb.switch_to_block(ok_b);
                    fb.seal_block(ok_b);
                }
                PirInst::SoaAlloc { dst, struct_name, len, is_bucket } => {
                    let lv = get_v(&vals, *len, &mut fb);
                    let nfields = pir.structs.get(struct_name).map(|s| s.fields.len()).unwrap_or(1);
                    let hdr = alloc_slot(&mut fb, (nfields as u32) * 8 + 8);
                    for fi in 0..nfields {
                        let fbytes = pir.structs.get(struct_name)
                            .and_then(|s| s.fields.get(fi))
                            .map(|(_, t)| t.byte_size(&pir.structs, &pir.enums).max(4))
                            .unwrap_or(8);
                        let col = if *is_bucket {
                            let tot = fb.ins().imul_imm(lv, fbytes as i64);
                            call_rt(&mut fb, module, "pran_bucket_alloc", &[tot], &PirType::Ptr)?.unwrap()
                        } else {
                            let eb = fb.ins().iconst(types::I64, fbytes as i64);
                            call_rt(&mut fb, module, "pran_slab_alloc", &[eb, lv], &PirType::Ptr)?.unwrap()
                        };
                        fb.ins().store(MemFlags::new(), col, hdr, (fi * 8) as i32);
                    }
                    fb.ins().store(MemFlags::new(), lv, hdr, (nfields * 8) as i32);
                    vals.insert(dst.0, hdr);
                }
                PirInst::SoaColPtr { dst, slab, field_idx, .. } => {
                    let sp = get_v(&vals, *slab, &mut fb);
                    let cp = fb.ins().load(types::I64, MemFlags::new(), sp, (*field_idx as i32) * 8);
                    vals.insert(dst.0, cp);
                }
                PirInst::SoaLen { dst, slab, struct_name } => {
                    let sp = get_v(&vals, *slab, &mut fb);
                    let nfields = pir.structs.get(struct_name).map(|s| s.fields.len()).unwrap_or(1);
                    let lv = fb.ins().load(types::I64, MemFlags::new(), sp, (nfields as i32) * 8);
                    vals.insert(dst.0, lv);
                }
                PirInst::BucketMark { dst } => {
                    let v = call_rt(&mut fb, module, "pran_bucket_mark", &[], &PirType::I64)?.unwrap();
                    vals.insert(dst.0, v);
                }
                PirInst::BucketReset { mark } => {
                    let mv = get_v(&vals, *mark, &mut fb);
                    let _ = call_rt(&mut fb, module, "pran_bucket_reset", &[mv], &PirType::Void)?;
                }
                PirInst::BucketAlloc { dst, bytes, .. } => {
                    let bv = get_v(&vals, *bytes, &mut fb);
                    let v = call_rt(&mut fb, module, "pran_bucket_alloc", &[bv], &PirType::Ptr)?.unwrap();
                    vals.insert(dst.0, v);
                }
                PirInst::SlabAlloc { dst, elem_bytes, count } => {
                    let eb = fb.ins().iconst(types::I64, *elem_bytes as i64);
                    let cv = get_v(&vals, *count, &mut fb);
                    let v = call_rt(&mut fb, module, "pran_slab_alloc", &[eb, cv], &PirType::Ptr)?.unwrap();
                    vals.insert(dst.0, v);
                }
                PirInst::GcPushRoot { slot } => {
                    if let SlotStoreKind::Var(var, _) = &slot_map[slot.0 as usize] {
                        let ptr = alloc_slot(&mut fb, 8);
                        let cur = fb.use_var(*var);
                        fb.ins().store(MemFlags::new(), cur, ptr, 0);
                        let _ = call_rt(&mut fb, module, "pran_gc_push_root", &[ptr], &PirType::Void)?;
                    }
                }
                PirInst::GcPopRoots { count } => {
                    let cv = fb.ins().iconst(types::I64, *count as i64);
                    let _ = call_rt(&mut fb, module, "pran_gc_pop_roots", &[cv], &PirType::Void)?;
                }
                PirInst::Call { dst, callee, args, ret_ty } => {
                    let mut cargs: Vec<Value> = args.iter().map(|&a| get_v(&vals, a, &mut fb)).collect();
                    if callee == "alloc_bytes" {
                        let align = fb.ins().iconst(types::I64, 64);
                        cargs.push(align);
                        if let Some(rv) = call_rt(&mut fb, module, "pran_alloc_aligned", &cargs, &PirType::Ptr)? {
                            if let Some(d) = dst { vals.insert(d.0, rv); }
                        }
                        continue;
                    }
                    if callee == "fma_f32" && cargs.len() == 3 {
                        let p = fb.ins().fmul(cargs[0], cargs[1]);
                        let r = fb.ins().fadd(p, cargs[2]);
                        if let Some(d) = dst { vals.insert(d.0, r); }
                        continue;
                    }
                    if let Some(&(ufid, ref urty, ref uptys, uses_sret)) = user_funcs.get(callee) {
                        let mut fixed = Vec::with_capacity(cargs.len() + 1);
                        let sret_val = if uses_sret {
                            let sp = alloc_slot(&mut fb, agg_size(pir, urty));
                            fixed.push(sp);
                            Some(sp)
                        } else {
                            None
                        };
                        for (i, a) in cargs.into_iter().enumerate() {
                            let want_pt = uptys.get(i).unwrap_or(&PirType::I64);
                            let src_pt = f.value_types.get(args[i].0 as usize).unwrap_or(&PirType::I64);
                            fixed.push(cast_val(&mut fb, a, src_pt, want_pt));
                        }
                        let fref = module.declare_func_in_func(ufid, fb.func);
                        let call = fb.ins().call(fref, &fixed);
                        if let Some(sp) = sret_val {
                            if let Some(d) = dst { vals.insert(d.0, sp); }
                        } else if !urty.is_void() {
                            if let Some(d) = dst { vals.insert(d.0, fb.inst_results(call)[0]); }
                        }
                    } else if let Some(rv) = call_rt(&mut fb, module, callee, &cargs, ret_ty)? {
                        if let Some(d) = dst { vals.insert(d.0, rv); }
                    }
                }
                PirInst::CallIndirect { dst, fn_ptr, args, ret_ty } => {
                    let fp = get_v(&vals, *fn_ptr, &mut fb);
                    let mut sig = module.make_signature();
                    let mut cargs = Vec::with_capacity(args.len());
                    for &a in args {
                        let v = get_v(&vals, a, &mut fb);
                        sig.params.push(AbiParam::new(fb.func.dfg.value_type(v)));
                        cargs.push(v);
                    }
                    if !ret_ty.is_void() {
                        sig.returns.push(AbiParam::new(cl_type(ret_ty)));
                    }
                    let sref = fb.import_signature(sig);
                    let call = fb.ins().call_indirect(sref, fp, &cargs);
                    if !ret_ty.is_void() {
                        if let Some(d) = dst { vals.insert(d.0, fb.inst_results(call)[0]); }
                    }
                }
                PirInst::FnAddr { dst, fn_name } => {
                    let v = if let Some(&(ufid, _, _, _)) = user_funcs.get(fn_name) {
                        let fref = module.declare_func_in_func(ufid, fb.func);
                        fb.ins().func_addr(types::I64, fref)
                    } else {
                        fb.ins().iconst(types::I64, 0)
                    };
                    vals.insert(dst.0, v);
                }
                PirInst::PrintVal { val, ty } => {
                    let v = get_v(&vals, *val, &mut fb);
                    match ty {
                        PirType::Ptr => { let _ = call_rt(&mut fb, module, "pran_print_str", &[v], &PirType::Void)?; }
                        PirType::F32 => { let _ = call_rt(&mut fb, module, "pran_print_f32", &[v], &PirType::Void)?; }
                        PirType::F64 => { let _ = call_rt(&mut fb, module, "pran_print_f64", &[v], &PirType::Void)?; }
                        PirType::I1 => {
                            let w = fb.ins().uextend(types::I32, v);
                            let _ = call_rt(&mut fb, module, "pran_print_bool", &[w], &PirType::Void)?;
                        }
                        PirType::I32 => {
                            let w = fb.ins().sextend(types::I64, v);
                            let _ = call_rt(&mut fb, module, "pran_print_i64", &[w], &PirType::Void)?;
                        }
                        _ => { let _ = call_rt(&mut fb, module, "pran_print_i64", &[v], &PirType::Void)?; }
                    }
                }
                PirInst::PrintStr { str_id } => {
                    let p = str_ptrs.get(*str_id as usize).copied().unwrap_or(0);
                    let pv = fb.ins().iconst(types::I64, p);
                    let _ = call_rt(&mut fb, module, "pran_print_str", &[pv], &PirType::Void)?;
                }
                PirInst::PrintNl => {
                    let _ = call_rt(&mut fb, module, "pran_print_nl", &[], &PirType::Void)?;
                }
                PirInst::AtomicLoadAcq { dst, addr } => {
                    let a = get_v(&vals, *addr, &mut fb);
                    let v = fb.ins().load(types::I64, MemFlags::new().with_notrap(), a, 0);
                    vals.insert(dst.0, v);
                }
                PirInst::AtomicStoreRel { addr, val } => {
                    let a = get_v(&vals, *addr, &mut fb);
                    let v = get_v(&vals, *val, &mut fb);
                    fb.ins().store(MemFlags::new().with_notrap(), v, a, 0);
                }
                PirInst::GpuIntrinsic { dst, .. } => {
                    let z = fb.ins().iconst(types::I32, 0);
                    vals.insert(dst.0, z);
                }
                PirInst::ReplayAssert { cond, fn_name, code, arg0 } => {
                    let cv = get_v(&vals, *cond, &mut fb);
                    let c32 = if fb.func.dfg.value_type(cv) == types::I32 { cv } else { fb.ins().uextend(types::I32, cv) };
                    let np = fb.ins().iconst(types::I64, intern_cstr(fn_name));
                    let code_v = fb.ins().iconst(types::I64, *code);
                    let a0 = get_v(&vals, *arg0, &mut fb);
                    let _ = call_rt(&mut fb, module, "pran_replay_assert", &[c32, np, code_v, a0], &PirType::Void)?;
                }
                PirInst::DevHashBytes { dst, ptr, len } => {
                    let p = get_v(&vals, *ptr, &mut fb);
                    let l = get_v(&vals, *len, &mut fb);
                    let v = call_rt(&mut fb, module, "pran_dev_hash_bytes", &[p, l], &PirType::I64)?.unwrap();
                    vals.insert(dst.0, v);
                }
                PirInst::DevCheckReadonly { fn_name, ptr, len, hash } => {
                    let np = fb.ins().iconst(types::I64, intern_cstr(fn_name));
                    let p = get_v(&vals, *ptr, &mut fb);
                    let l = get_v(&vals, *len, &mut fb);
                    let h = get_v(&vals, *hash, &mut fb);
                    let _ = call_rt(&mut fb, module, "pran_dev_check_readonly", &[np, p, l, h], &PirType::Void)?;
                }
                PirInst::DevCheckNoAlias { fn_name, a, a_bytes, b, b_bytes } => {
                    let np = fb.ins().iconst(types::I64, intern_cstr(fn_name));
                    let av = get_v(&vals, *a, &mut fb);
                    let ab = get_v(&vals, *a_bytes, &mut fb);
                    let bv = get_v(&vals, *b, &mut fb);
                    let bb = get_v(&vals, *b_bytes, &mut fb);
                    let _ = call_rt(&mut fb, module, "pran_dev_check_no_alias", &[np, av, ab, bv, bb], &PirType::Void)?;
                }
            }
        }

        match pblk.term {
            PirTerm::Br { target } => {
                fb.ins().jump(blocks[target.0 as usize], &[]);
            }
            PirTerm::CondBr { cond, then_blk, else_blk } => {
                let cv = get_v(&vals, cond, &mut fb);
                fb.ins().brif(cv, blocks[then_blk.0 as usize], &[], blocks[else_blk.0 as usize], &[]);
            }
            PirTerm::Ret { val } => {
                if let Some(sp) = sret_ptr {
                    if let Some(vid) = val {
                        let rv = get_v(&vals, vid, &mut fb);
                        emit_memcpy_inline(&mut fb, sp, rv, agg_size(pir, &f.ret_ty));
                    }
                    fb.ins().return_(&[]);
                } else if f.ret_ty.is_void() {
                    fb.ins().return_(&[]);
                } else if let Some(vid) = val {
                    let rv = get_v(&vals, vid, &mut fb);
                    let ft = f.value_types.get(vid.0 as usize).unwrap_or(&PirType::I64);
                    let cv = cast_val(&mut fb, rv, ft, &f.ret_ty);
                    fb.ins().return_(&[cv]);
                } else {
                    let ct = cl_type(&f.ret_ty);
                    let z = if ct == types::F32 {
                        fb.ins().f32const(0.0)
                    } else if ct == types::F64 {
                        fb.ins().f64const(0.0)
                    } else {
                        fb.ins().iconst(ct, 0)
                    };
                    fb.ins().return_(&[z]);
                }
            }
            PirTerm::Unreachable => {
                fb.ins().trap(cranelift_codegen::ir::TrapCode::user(2).unwrap());
            }
        }
    }

    fb.seal_all_blocks();
    fb.finalize();
    module
        .define_function(fid, &mut ctx)
        .map_err(|e| format!("PIR Cranelift define '{}' failed: {}", f.name, e))?;
    module.clear_context(&mut ctx);
    Ok(())
}

/// Executes a verified `PirModule` directly via Cranelift 0.116 JIT using the
/// prebuilt shared runtime library (`.so` / `.dll` / `.dylib`, zero `gcc` needed!).
pub fn run_jit_pir(
    pir: &PirModule,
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

    let rt_syms = [
        "pran_bucket_mark", "pran_bucket_top", "pran_bucket_used_bytes", "pran_bucket_peak_bytes",
        "pran_bucket_reset", "pran_bucket_alloc", "pran_bucket_set_dev_poison", "pran_replay_assert",
        "pran_alloc_aligned", "pran_free_aligned", "pran_slab_alloc", "pran_slab_free",
        "pran_ring_new", "pran_ring_push", "pran_ring_len", "pran_ring_get", "pran_ring_free",
        "pran_simd_reduce_sum_f32", "pran_simd_reduce_sum_f64", "pran_fs_read_to_string",
        "pran_file_size", "pran_read_file_bytes", "pran_json_get_f64", "pran_json_get_i64",
        "pran_clock_ns", "pran_sleep_us", "pran_panic_err", "pran_print_str", "pran_print_i64",
        "pran_print_u32", "pran_print_f32", "pran_print_f64", "pran_print_bool", "pran_print_nl",
        "pran_gc_alloc", "pran_gc_collect", "pran_gc_push_root", "pran_gc_pop_roots",
        "pran_gc_cycles", "pran_gc_live_bytes", "pran_gc_freed_bytes", "pran_gc_old_bytes",
        "pran_bounds_panic", "pran_gc_storm_start", "pran_gc_storm_stop",
        "pran_atomic_load_acq", "pran_atomic_store_rel", "pran_cpu_pause",
        "pran_thread_spawn", "pran_thread_spawn_owned", "pran_thread_join", "pran_sort_i64",
        "pran_http_start", "pran_http_stop", "pran_pool_new", "pran_pool_alloc",
        "pran_pool_free", "pran_pool_get_i64", "pran_pool_set_i64", "pran_pool_live",
        "pran_pool_destroy", "pran_chan_new", "pran_chan_send", "pran_chan_recv",
        "pran_chan_try_recv", "pran_chan_destroy", "pran_net_listen", "pran_net_accept",
        "pran_net_listen_blocking", "pran_net_accept_blocking", "pran_net_epoll_create",
        "pran_net_epoll_add", "pran_net_epoll_wait", "pran_net_read", "pran_net_write",
        "pran_net_close", "pran_argc", "pran_argv", "pran_fs_write_string",
        "pran_fs_append_string", "pran_fs_exists", "pran_fs_remove", "pran_fs_mkdir",
        "pran_env_get", "pran_env_has", "pran_env_cwd", "pran_process_exit",
        "pran_process_exec", "pran_eprint_str", "pran_eprint_nl", "pran_stdout_flush",
        "pran_stdin_read_line", "pran_str_len", "pran_str_eq", "pran_i64_to_str",
        "pran_mutex_new", "pran_mutex_lock", "pran_mutex_unlock", "pran_mutex_destroy",
        "pran_atomic_fetch_add", "pran_mem_copy", "pran_mem_zero", "pran_mem_eq",
        "pran_math_pow", "pran_math_exp", "pran_math_log", "pran_math_floor",
        "pran_math_ceil", "pran_rand_os_seed", "pran_dev_hash_bytes",
        "pran_dev_check_readonly", "pran_dev_check_no_alias",
    ];
    for sym in rt_syms {
        if let Ok(s) = unsafe { lib.get::<*const u8>(sym.as_bytes()) } {
            builder.symbol(sym, *s);
        }
    }
    let live_hook = unsafe { lib.get::<extern "C" fn() -> i64>(b"pran_gc_live_bytes") }.ok().map(|s| *s);
    let cycles_hook = unsafe { lib.get::<extern "C" fn() -> i64>(b"pran_gc_cycles") }.ok().map(|s| *s);
    if let (Some(l), Some(c)) = (live_hook, cycles_hook) {
        set_gc_shadow_hooks(l, c);
    }

    builder.symbol("pran_jit_compile_rule", pran_jit_compile_rule as *const u8);
    builder.symbol("pran_jit_pgo_register_op", pran_jit_pgo_register_op as *const u8);
    builder.symbol("pran_jit_pgo_profile_and_compile", pran_jit_pgo_profile_and_compile as *const u8);
    builder.symbol("pran_jit_pgo_compile_mega", pran_jit_pgo_compile_mega as *const u8);
    builder.symbol("pran_last_jit_us", pran_last_jit_us as *const u8);
    builder.symbol("pran_last_jit_bytes", pran_last_jit_bytes as *const u8);
    builder.symbol("pran_adaptive_new", pran_adaptive_new as *const u8);
    builder.symbol("pran_adaptive_register_rule", pran_adaptive_register_rule as *const u8);
    builder.symbol("pran_adaptive_exec", pran_adaptive_exec as *const u8);
    builder.symbol("pran_adaptive_stats", pran_adaptive_stats as *const u8);
    builder.symbol("pran_adaptive_destroy", pran_adaptive_destroy as *const u8);

    let mut module = JITModule::new(builder);
    let str_ptrs: Vec<i64> = pir.strings.iter().map(|s| intern_cstr(s)).collect();

    // Declare all PIR functions first (enables mutual recursion & forward calls)
    let mut user_funcs: HashMap<String, (FuncId, PirType, Vec<PirType>, bool)> = HashMap::new();
    for f in &pir.functions {
        let sig = make_fn_sig(&module, f);
        let fid = module
            .declare_function(&f.name, Linkage::Export, &sig)
            .map_err(|e| format!("PIR JIT declare '{}' failed: {}", f.name, e))?;
        let ptys = f.params.iter().map(|p| p.ty.clone()).collect();
        user_funcs.insert(f.name.clone(), (fid, f.ret_ty.clone(), ptys, f.ret_ty.is_agg()));
    }

    for f in &pir.functions {
        let fid = user_funcs[&f.name].0;
        compile_pir_func(&mut module, pir, f, fid, &user_funcs, &str_ptrs)?;
    }

    module
        .finalize_definitions()
        .map_err(|e| format!("PIR JIT finalize failed: {}", e))?;

    let Some(&(main_id, ref main_ret, _, _)) = user_funcs.get("main") else {
        return Err("no 'main' function found in PIR module".to_string());
    };
    let main_ptr = module.get_finalized_function(main_id);
    if main_ret.is_void() {
        let main_fn: extern "C" fn() = unsafe { std::mem::transmute(main_ptr) };
        main_fn();
        Ok(0)
    } else if matches!(main_ret, PirType::I32) {
        let main_fn: extern "C" fn() -> i32 = unsafe { std::mem::transmute(main_ptr) };
        Ok(main_fn())
    } else {
        let main_fn: extern "C" fn() -> i64 = unsafe { std::mem::transmute(main_ptr) };
        Ok(main_fn() as i32)
    }
}
