use std::collections::HashMap;

use super::ir::*;

fn is_gc_symbol(name: &str) -> bool {
    name.starts_with("pran_gc_") || name.starts_with("std.gc.")
}

fn is_io_symbol(name: &str) -> bool {
    matches!(name, "println" | "print" | "eprintln")
        || name.starts_with("pran_fs_")
        || name.starts_with("pran_net_")
        || name.starts_with("pran_print_")
        || name.starts_with("pran_eprint_")
        || name.starts_with("pran_env_")
        || name.starts_with("pran_process_")
        || name.starts_with("pran_stdin_")
        || name.starts_with("pran_stdout_")
        || name.starts_with("pran_http_")
        || name.starts_with("std.fs.")
        || name.starts_with("std.net.")
        || name.starts_with("std.io.")
        || name.starts_with("std.env.")
        || name.starts_with("std.process.")
        || name.starts_with("std.log.")
        || name.starts_with("std.http.")
}

/// Independent IR-level soundness & structural verifier for Pran IR (`PirModule`).
/// Rejects malformed blocks, out-of-bounds ValueId/SlotId references, and any
/// `pfun` proof violation (GC calls, unauthorized I/O calls, or budget overruns).
pub fn verify_module(module: &PirModule) -> Result<(), String> {
    let mut fn_meta: HashMap<&str, &PirFnMeta> = HashMap::new();
    for f in &module.functions {
        fn_meta.insert(f.name.as_str(), &f.meta);
    }

    for f in &module.functions {
        if f.blocks.is_empty() {
            return Err(format!("PIR verify error in '{}': function has no basic blocks", f.name));
        }
        let n_blocks = f.blocks.len() as u32;
        let n_slots = f.slots.len() as u32;
        let n_vals = f.value_types.len() as u32;

        let check_val = |v: ValueId| -> Result<(), String> {
            if v.0 >= n_vals {
                return Err(format!(
                    "PIR verify error in '{}': invalid ValueId v{} (max {})",
                    f.name, v.0, n_vals
                ));
            }
            Ok(())
        };
        let check_slot = |s: SlotId| -> Result<(), String> {
            if s.0 >= n_slots {
                return Err(format!(
                    "PIR verify error in '{}': invalid SlotId s{} (max {})",
                    f.name, s.0, n_slots
                ));
            }
            Ok(())
        };
        let check_blk = |b: BlockId| -> Result<(), String> {
            if b.0 >= n_blocks {
                return Err(format!(
                    "PIR verify error in '{}': invalid BlockId bb{} (max {})",
                    f.name, b.0, n_blocks
                ));
            }
            Ok(())
        };

        let mut static_bucket_sum = 0u64;

        for blk in &f.blocks {
            for inst in &blk.insts {
                match inst {
                    PirInst::ConstInt { dst, .. }
                    | PirInst::ConstFloat { dst, .. }
                    | PirInst::ConstBool { dst, .. }
                    | PirInst::ConstStr { dst, .. }
                    | PirInst::BucketMark { dst }
                    | PirInst::FnAddr { dst, .. }
                    | PirInst::GpuIntrinsic { dst, .. } => check_val(*dst)?,

                    PirInst::SlotLoad { dst, slot, .. } => {
                        check_val(*dst)?;
                        check_slot(*slot)?;
                    }
                    PirInst::SlotStore { slot, val } => {
                        check_slot(*slot)?;
                        check_val(*val)?;
                    }
                    PirInst::SlotAddr { dst, slot } => {
                        check_val(*dst)?;
                        check_slot(*slot)?;
                    }
                    PirInst::BinOp { dst, lhs, rhs, .. } => {
                        check_val(*dst)?;
                        check_val(*lhs)?;
                        check_val(*rhs)?;
                    }
                    PirInst::UnOp { dst, val, .. } | PirInst::Cast { dst, val, .. } => {
                        check_val(*dst)?;
                        check_val(*val)?;
                    }
                    PirInst::StructInit { dst, fields, .. } => {
                        check_val(*dst)?;
                        for fv in fields {
                            check_val(*fv)?;
                        }
                    }
                    PirInst::FieldGet { dst, base, .. } => {
                        check_val(*dst)?;
                        check_val(*base)?;
                    }
                    PirInst::FieldSet { base_slot, val, .. } => {
                        check_slot(*base_slot)?;
                        check_val(*val)?;
                    }
                    PirInst::EnumInit { dst, payloads, .. } => {
                        check_val(*dst)?;
                        for pv in payloads {
                            check_val(*pv)?;
                        }
                    }
                    PirInst::EnumTag { dst, val }
                    | PirInst::EnumPayload { dst, val, .. }
                    | PirInst::TagIsOk { dst, val }
                    | PirInst::TagPayload { dst, val, .. } => {
                        check_val(*dst)?;
                        check_val(*val)?;
                    }
                    PirInst::OptSome { dst, inner, .. }
                    | PirInst::ResOk { dst, inner, .. } => {
                        check_val(*dst)?;
                        check_val(*inner)?;
                    }
                    PirInst::OptNone { dst, .. } => check_val(*dst)?,
                    PirInst::ResErr { dst, err, .. } => {
                        check_val(*dst)?;
                        check_val(*err)?;
                    }
                    PirInst::ArrayAlloc { dst, elems, .. } => {
                        check_val(*dst)?;
                        for ev in elems {
                            check_val(*ev)?;
                        }
                    }
                    PirInst::PtrLoad { dst, base, index, .. }
                    | PirInst::SliceLoad { dst, slice: base, index, .. } => {
                        check_val(*dst)?;
                        check_val(*base)?;
                        check_val(*index)?;
                    }
                    PirInst::PtrStore { base, index, val, .. }
                    | PirInst::SliceStore { slice: base, index, val, .. } => {
                        check_val(*base)?;
                        check_val(*index)?;
                        check_val(*val)?;
                    }
                    PirInst::SliceNew { dst, ptr, len, .. } => {
                        check_val(*dst)?;
                        check_val(*ptr)?;
                        check_val(*len)?;
                    }
                    PirInst::SlicePtr { dst, slice } | PirInst::SliceLen { dst, slice } => {
                        check_val(*dst)?;
                        check_val(*slice)?;
                    }
                    PirInst::BoundsCheck { idx, len } => {
                        check_val(*idx)?;
                        check_val(*len)?;
                    }
                    PirInst::SoaAlloc { dst, len, .. } => {
                        check_val(*dst)?;
                        check_val(*len)?;
                    }
                    PirInst::SoaColPtr { dst, slab, .. } => {
                        check_val(*dst)?;
                        check_val(*slab)?;
                    }
                    PirInst::SoaLen { dst, slab, .. } => {
                        check_val(*dst)?;
                        check_val(*slab)?;
                    }
                    PirInst::BucketReset { mark } => check_val(*mark)?,
                    PirInst::BucketAlloc { dst, bytes, static_bytes } => {
                        check_val(*dst)?;
                        check_val(*bytes)?;
                        if let Some(sb) = static_bytes {
                            static_bucket_sum = static_bucket_sum.saturating_add(*sb);
                        }
                    }
                    PirInst::SlabAlloc { dst, count, .. } => {
                        check_val(*dst)?;
                        check_val(*count)?;
                    }
                    PirInst::GcPushRoot { slot } => {
                        check_slot(*slot)?;
                        if f.meta.is_pfun {
                            return Err(format!(
                                "[E0101] PIR verify error in pfun '{}': GcPushRoot is forbidden inside pfun",
                                f.name
                            ));
                        }
                    }
                    PirInst::GcPopRoots { .. } => {
                        if f.meta.is_pfun {
                            return Err(format!(
                                "[E0101] PIR verify error in pfun '{}': GcPopRoots is forbidden inside pfun",
                                f.name
                            ));
                        }
                    }
                    PirInst::Call { dst, callee, args, .. } => {
                        if let Some(d) = dst {
                            check_val(*d)?;
                        }
                        for a in args {
                            check_val(*a)?;
                        }
                        if f.meta.is_pfun {
                            if is_gc_symbol(callee) {
                                return Err(format!(
                                    "[E0101] PIR verify error in pfun '{}': GC call '{}' is forbidden in pfun",
                                    f.name, callee
                                ));
                            }
                            if let Some(cm) = fn_meta.get(callee.as_str()) {
                                if !cm.is_pfun {
                                    return Err(format!(
                                        "[E0101] PIR verify error in pfun '{}': cannot call GC fun '{}'",
                                        f.name, callee
                                    ));
                                }
                                if cm.allow_io && !f.meta.allow_io {
                                    return Err(format!(
                                        "[E0106] PIR verify error in pfun '{}': I/O call '{}' requires pfun(io)",
                                        f.name, callee
                                    ));
                                }
                            } else if is_io_symbol(callee) && !f.meta.allow_io {
                                return Err(format!(
                                    "[E0106] PIR verify error in pfun '{}': I/O call '{}' requires pfun(io)",
                                    f.name, callee
                                ));
                            }
                        }
                    }
                    PirInst::CallIndirect { dst, fn_ptr, args, .. } => {
                        if let Some(d) = dst {
                            check_val(*d)?;
                        }
                        check_val(*fn_ptr)?;
                        for a in args {
                            check_val(*a)?;
                        }
                    }
                    PirInst::PrintVal { val, .. } => {
                        check_val(*val)?;
                        if f.meta.is_pfun && !f.meta.allow_io {
                            return Err(format!(
                                "[E0106] PIR verify error in pfun '{}': PrintVal requires pfun(io)",
                                f.name
                            ));
                        }
                    }
                    PirInst::PrintStr { str_id } => {
                        if (*str_id as usize) >= module.strings.len() {
                            return Err(format!(
                                "PIR verify error in '{}': invalid str_id {}",
                                f.name, str_id
                            ));
                        }
                        if f.meta.is_pfun && !f.meta.allow_io {
                            return Err(format!(
                                "[E0106] PIR verify error in pfun '{}': PrintStr requires pfun(io)",
                                f.name
                            ));
                        }
                    }
                    PirInst::PrintNl => {
                        if f.meta.is_pfun && !f.meta.allow_io {
                            return Err(format!(
                                "[E0106] PIR verify error in pfun '{}': PrintNl requires pfun(io)",
                                f.name
                            ));
                        }
                    }
                    PirInst::AtomicLoadAcq { dst, addr } => {
                        check_val(*dst)?;
                        check_val(*addr)?;
                    }
                    PirInst::AtomicStoreRel { addr, val } => {
                        check_val(*addr)?;
                        check_val(*val)?;
                    }
                    PirInst::ReplayAssert { cond, arg0, .. } => {
                        check_val(*cond)?;
                        check_val(*arg0)?;
                    }
                    PirInst::DevHashBytes { dst, ptr, len } => {
                        check_val(*dst)?;
                        check_val(*ptr)?;
                        check_val(*len)?;
                    }
                    PirInst::DevCheckReadonly { ptr, len, hash, .. } => {
                        check_val(*ptr)?;
                        check_val(*len)?;
                        check_val(*hash)?;
                    }
                    PirInst::DevCheckNoAlias { a, a_bytes, b, b_bytes, .. } => {
                        check_val(*a)?;
                        check_val(*a_bytes)?;
                        check_val(*b)?;
                        check_val(*b_bytes)?;
                    }
                }
            }

            match blk.term {
                PirTerm::Br { target } => check_blk(target)?,
                PirTerm::CondBr { cond, then_blk, else_blk } => {
                    check_val(cond)?;
                    check_blk(then_blk)?;
                    check_blk(else_blk)?;
                }
                PirTerm::Ret { val } => {
                    if let Some(v) = val {
                        check_val(v)?;
                    }
                }
                PirTerm::Unreachable => {}
            }
        }

        if let Some(budget) = f.meta.budget_bytes {
            if static_bucket_sum > budget {
                return Err(format!(
                    "[E0105] PIR verify error in pfun '{}': static bucket usage {} bytes exceeds budget {} bytes",
                    f.name, static_bucket_sum, budget
                ));
            }
        }
    }

    Ok(())
}
