use std::collections::HashMap;

use crate::ast::*;
use super::ir::*;

pub fn lower_type(ty: &Type, structs: &HashMap<String, PirStructDef>, enums: &HashMap<String, PirEnumDef>) -> PirType {
    match ty {
        Type::Named(n, args) => match n.as_str() {
            "void" => PirType::Void,
            "bool" => PirType::I1,
            "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "char" => PirType::I32,
            "i64" | "u64" | "isize" | "usize" => PirType::I64,
            "f32" => PirType::F32,
            "f64" => PirType::F64,
            "str" | "ptr" => PirType::Ptr,
            "Slice" => {
                let inner = args
                    .first()
                    .map(|a| lower_type(a, structs, enums))
                    .unwrap_or(PirType::I64);
                PirType::Slice(Box::new(inner))
            }
            "Slab" | "Bucket" => {
                if let Some(Type::Named(sn, _)) = args.first() {
                    if structs.get(sn).is_some_and(|s| s.is_soa) {
                        return PirType::SoaSlab(sn.clone());
                    }
                }
                let inner = args
                    .first()
                    .map(|a| lower_type(a, structs, enums))
                    .unwrap_or(PirType::I64);
                PirType::Slice(Box::new(inner))
            }
            other => {
                if structs.contains_key(other) {
                    PirType::Struct(other.to_string())
                } else if enums.contains_key(other) {
                    PirType::Enum(other.to_string())
                } else if other == "Option" {
                    let inner = args
                        .first()
                        .map(|a| lower_type(a, structs, enums))
                        .unwrap_or(PirType::I64);
                    PirType::Opt(Box::new(inner))
                } else if other == "Result" {
                    let inner = args
                        .first()
                        .map(|a| lower_type(a, structs, enums))
                        .unwrap_or(PirType::I64);
                    PirType::Res(Box::new(inner))
                } else {
                    PirType::Ptr
                }
            }
        },
        Type::Array(_, _) => PirType::Ptr,
        Type::Option(inner) => PirType::Opt(Box::new(lower_type(inner, structs, enums))),
        Type::Result(ok, _) => PirType::Res(Box::new(lower_type(ok, structs, enums))),
        Type::Leftover(inner) => lower_type(inner, structs, enums),
    }
}

fn fn_symbol_name(owner: Option<&str>, name: &str) -> String {
    if let Some(ow) = owner {
        if name.contains("__") {
            name.to_string()
        } else {
            format!("{}__{}", ow, name)
        }
    } else {
        name.to_string()
    }
}

fn map_binop(op: BinOp) -> Option<PirBinOp> {
    Some(match op {
        BinOp::Add => PirBinOp::Add,
        BinOp::Sub => PirBinOp::Sub,
        BinOp::Mul => PirBinOp::Mul,
        BinOp::Div => PirBinOp::Div,
        BinOp::Rem => PirBinOp::Rem,
        BinOp::Eq => PirBinOp::Eq,
        BinOp::Ne => PirBinOp::Ne,
        BinOp::Lt => PirBinOp::Lt,
        BinOp::Le => PirBinOp::Le,
        BinOp::Gt => PirBinOp::Gt,
        BinOp::Ge => PirBinOp::Ge,
        BinOp::BitAnd => PirBinOp::BitAnd,
        BinOp::BitOr => PirBinOp::BitOr,
        BinOp::BitXor => PirBinOp::BitXor,
        BinOp::Shl => PirBinOp::Shl,
        BinOp::Shr => PirBinOp::Shr,
        BinOp::And | BinOp::Or => return None,
    })
}

fn assign_to_binop(op: AssignOp) -> Option<PirBinOp> {
    Some(match op {
        AssignOp::Assign => return None,
        AssignOp::AddAssign => PirBinOp::Add,
        AssignOp::SubAssign => PirBinOp::Sub,
        AssignOp::MulAssign => PirBinOp::Mul,
        AssignOp::DivAssign => PirBinOp::Div,
        AssignOp::RemAssign => PirBinOp::Rem,
        AssignOp::AndAssign => PirBinOp::BitAnd,
        AssignOp::OrAssign => PirBinOp::BitOr,
        AssignOp::XorAssign => PirBinOp::BitXor,
    })
}

fn map_unop(op: UnOp) -> PirUnOp {
    match op {
        UnOp::Neg => PirUnOp::Neg,
        UnOp::Not => PirUnOp::Not,
        UnOp::BitNot => PirUnOp::BitNot,
    }
}

fn builtin_ret_ty(name: &str) -> Option<PirType> {
    Some(match name {
        "pran_clock_ns" | "sys.clock.now_ns" | "pran_argc" | "sys.args.count"
        | "pran_file_size" | "std.fs.file_size" | "pran_read_file_bytes"
        | "pran_json_get_i64" | "pran_gc_cycles" | "std.gc.cycles"
        | "pran_gc_live_bytes" | "std.gc.live_bytes" | "pran_gc_freed_bytes"
        | "std.gc.freed_bytes" | "pran_gc_old_bytes" | "std.gc.old_bytes"
        | "pran_atomic_load_acq" | "atomic_load_acq" | "pran_atomic_fetch_add"
        | "pran_thread_spawn" | "pran_thread_spawn_owned" | "pran_thread_join"
        | "pran_pool_alloc" | "pran_pool_free" | "pran_pool_get_i64"
        | "pran_pool_set_i64" | "pran_pool_live" | "pran_chan_send"
        | "pran_chan_recv" | "pran_chan_try_recv" | "pran_ring_push"
        | "pran_ring_len" | "pran_bucket_mark" | "bucket.checkpoint"
        | "checkpoint" | "pran_bucket_used_bytes" | "bucket.used_bytes"
        | "pran_bucket_peak_bytes" | "pran_jit_compile_rule"
        | "pran_jit_pgo_register_op" | "pran_jit_pgo_profile_and_compile"
        | "pran_jit_pgo_compile_mega" | "pran_last_jit_us" | "pran_last_jit_bytes"
        | "pran_adaptive_new" | "pran_adaptive_register_rule"
        | "pran_adaptive_exec" | "pran_adaptive_stats" | "pran_http_start"
        | "pran_net_listen" | "std.net.listen" | "pran_net_accept"
        | "std.net.accept" | "pran_net_listen_blocking"
        | "std.net.listen_blocking" | "pran_net_accept_blocking"
        | "std.net.accept_blocking" | "pran_net_epoll_create"
        | "std.net.epoll_create" | "pran_net_epoll_add" | "std.net.epoll_add"
        | "pran_net_epoll_wait" | "std.net.epoll_wait" | "pran_net_read"
        | "std.net.read" | "pran_net_write" | "std.net.write"
        | "pran_fs_write_string" | "pran_fs_append_string" | "pran_fs_exists"
        | "pran_fs_remove" | "pran_fs_mkdir" | "pran_env_has" | "pran_env_cwd"
        | "pran_process_exec" | "pran_stdin_read_line" | "pran_str_len"
        | "pran_str_eq" | "pran_i64_to_str" | "pran_mem_eq" | "pran_rand_os_seed"
        | "mem_load_i64" | "mem_load_u8" | "call_fn3" | "call_fn4"
        | "pran_dev_hash_bytes" => PirType::I64,

        "mem_load_f32" | "fma_f32" => PirType::F32,
        "mem_load_f64" | "pran_math_pow" | "pran_math_exp" | "pran_math_log"
        | "pran_math_floor" | "pran_math_ceil" | "pran_json_get_f64"
        | "pran_simd_reduce_sum_f32" | "pran_simd_reduce_sum_f64" => PirType::F64,

        "pran_alloc_aligned" | "alloc_bytes" | "pran_slab_alloc" | "pran_bucket_alloc"
        | "pran_gc_alloc" | "std.gc.alloc" | "pran_fs_read_to_string"
        | "std.fs.read_to_string" | "pran_argv" | "sys.args.get" | "pran_env_get"
        | "pran_pool_new" | "pran_chan_new" | "pran_ring_new" | "pran_ring_get"
        | "pran_mutex_new" | "fn_ptr" => PirType::Ptr,

        "free_bytes" | "pran_free_aligned" | "pran_slab_free" | "pran_bucket_reset"
        | "bucket.rollback" | "rollback" | "pran_gc_collect" | "std.gc.collect"
        | "pran_gc_storm_start" | "std.gc.storm_start" | "pran_gc_storm_stop"
        | "std.gc.storm_stop" | "pran_sleep_us" | "sys.sleep_us"
        | "pran_atomic_store_rel" | "atomic_store_rel" | "pran_cpu_pause"
        | "cpu_pause" | "pran_sort_i64" | "pran_pool_destroy"
        | "pran_chan_destroy" | "pran_ring_free" | "pran_adaptive_destroy"
        | "pran_http_stop" | "pran_net_close" | "std.net.close"
        | "pran_process_exit" | "pran_eprint_str" | "pran_eprint_nl"
        | "pran_print_str" | "pran_print_nl" | "pran_stdout_flush"
        | "pran_mutex_lock" | "pran_mutex_unlock" | "pran_mutex_destroy"
        | "pran_mem_copy" | "pran_mem_zero" | "mem_store_i64"
        | "mem_store_f32" | "mem_store_f64" | "mem_store_u8"
        | "pran_bucket_set_dev_poison" => PirType::Void,

        "gpu_tid_x" | "gpu_bid_x" | "gpu_bdim_x" => PirType::I32,
        _ => return None,
    })
}

fn canonical_builtin(name: &str) -> &str {
    match name {
        "sys.clock.now_ns" => "pran_clock_ns",
        "sys.sleep_us" => "pran_sleep_us",
        "sys.args.count" => "pran_argc",
        "sys.args.get" => "pran_argv",
        "std.gc.alloc" => "pran_gc_alloc",
        "std.gc.collect" => "pran_gc_collect",
        "std.gc.cycles" => "pran_gc_cycles",
        "std.gc.live_bytes" => "pran_gc_live_bytes",
        "std.gc.freed_bytes" => "pran_gc_freed_bytes",
        "std.gc.old_bytes" => "pran_gc_old_bytes",
        "std.gc.storm_start" => "pran_gc_storm_start",
        "std.gc.storm_stop" => "pran_gc_storm_stop",
        "std.fs.read_to_string" => "pran_fs_read_to_string",
        "std.fs.file_size" => "pran_file_size",
        "std.json.get_f64" => "pran_json_get_f64",
        "std.json.get_i64" => "pran_json_get_i64",
        "core.simd.reduce_sum" => "pran_simd_reduce_sum_f64",
        "std.net.listen" => "pran_net_listen",
        "std.net.accept" => "pran_net_accept",
        "std.net.listen_blocking" => "pran_net_listen_blocking",
        "std.net.accept_blocking" => "pran_net_accept_blocking",
        "std.net.epoll_create" => "pran_net_epoll_create",
        "std.net.epoll_add" => "pran_net_epoll_add",
        "std.net.epoll_wait" => "pran_net_epoll_wait",
        "std.net.read" => "pran_net_read",
        "std.net.write" => "pran_net_write",
        "std.net.close" => "pran_net_close",
        "bucket.checkpoint" | "checkpoint" => "pran_bucket_mark",
        "bucket.rollback" | "rollback" => "pran_bucket_reset",
        "bucket.used_bytes" => "pran_bucket_used_bytes",
        "free_bytes" => "pran_free_aligned",
        "cpu_pause" => "pran_cpu_pause",
        other => other,
    }
}

struct FnLoweringCtx<'a> {
    module: &'a mut PirModule,
    fn_sigs: &'a HashMap<String, (Vec<PirType>, PirType, bool, Vec<Option<Expr>>)>,
    ext_guarantees: &'a HashMap<String, Vec<String>>,
    name: String,
    ret_ty: PirType,
    meta: PirFnMeta,
    dev_mode: bool,

    slots: Vec<PirSlot>,
    blocks: Vec<PirBlock>,
    value_types: Vec<PirType>,
    cur_blk: usize,
    cur_terminated: bool,

    scopes: Vec<HashMap<String, SlotId>>,
    loop_stack: Vec<(BlockId, BlockId)>,
    defers: Vec<Expr>,
    gc_root_count: u64,
    bucket_mark_val: Option<ValueId>,
    str_slots: HashMap<SlotId, bool>,
}

impl<'a> FnLoweringCtx<'a> {
    fn new_val(&mut self, ty: PirType) -> ValueId {
        let id = ValueId(self.value_types.len() as u32);
        self.value_types.push(ty);
        id
    }

    fn val_ty(&self, v: ValueId) -> PirType {
        self.value_types
            .get(v.0 as usize)
            .cloned()
            .unwrap_or(PirType::I64)
    }

    fn new_slot(&mut self, name: &str, ty: PirType) -> SlotId {
        let id = SlotId(self.slots.len() as u32);
        self.slots.push(PirSlot {
            id,
            name: name.to_string(),
            ty,
            is_gc_root: false,
            is_bucket: false,
        });
        id
    }

    fn bind(&mut self, name: &str, slot: SlotId) {
        if let Some(top) = self.scopes.last_mut() {
            top.insert(name.to_string(), slot);
        }
    }

    fn lookup(&self, name: &str) -> Option<SlotId> {
        for sc in self.scopes.iter().rev() {
            if let Some(&id) = sc.get(name) {
                return Some(id);
            }
        }
        None
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn new_block(&mut self) -> BlockId {
        let id = BlockId(self.blocks.len() as u32);
        self.blocks.push(PirBlock {
            id,
            insts: Vec::new(),
            term: PirTerm::Unreachable,
        });
        id
    }

    fn switch_to(&mut self, blk: BlockId) {
        self.cur_blk = blk.0 as usize;
        self.cur_terminated = false;
    }

    fn emit(&mut self, inst: PirInst) {
        if !self.cur_terminated {
            self.blocks[self.cur_blk].insts.push(inst);
        }
    }

    fn terminate(&mut self, term: PirTerm) {
        if !self.cur_terminated {
            self.blocks[self.cur_blk].term = term;
            self.cur_terminated = true;
        }
    }

    fn coerce(&mut self, v: ValueId, to: &PirType) -> ValueId {
        let from = self.val_ty(v);
        if &from == to || matches!(to, PirType::Void) {
            return v;
        }
        // Don't cast aggregate to scalar or vice versa unexpectedly
        if from.is_agg() || to.is_agg() {
            return v;
        }
        let dst = self.new_val(to.clone());
        self.emit(PirInst::Cast {
            dst,
            val: v,
            from,
            to: to.clone(),
        });
        dst
    }

    fn zero_val(&mut self, ty: &PirType) -> ValueId {
        match ty {
            PirType::I1 => {
                let d = self.new_val(PirType::I1);
                self.emit(PirInst::ConstBool { dst: d, val: false });
                d
            }
            PirType::F32 | PirType::F64 => {
                let d = self.new_val(ty.clone());
                self.emit(PirInst::ConstFloat { dst: d, val: 0.0, ty: ty.clone() });
                d
            }
            PirType::Opt(inner) => {
                let d = self.new_val(ty.clone());
                self.emit(PirInst::OptNone { dst: d, inner_ty: (**inner).clone() });
                d
            }
            _ => {
                let t = if ty.is_void() { PirType::I64 } else { ty.clone() };
                let d = self.new_val(t.clone());
                self.emit(PirInst::ConstInt { dst: d, val: 0, ty: t });
                d
            }
        }
    }

    fn is_str_expr(&self, e: &Expr) -> bool {
        match e {
            Expr::Str(..) | Expr::InterpStr(..) => true,
            Expr::Ident(n, _) => self.lookup(n).is_some_and(|s| self.str_slots.contains_key(&s)),
            Expr::Call { callee, .. } => {
                let name = expr_path_str(callee).unwrap_or_default();
                matches!(
                    name.as_str(),
                    "strbuf_ptr" | "as_str" | "pran_fs_read_to_string" | "std.fs.read_to_string"
                        | "read_to_string" | "pran_env_get" | "env_var" | "pran_argv" | "arg"
                )
            }
            _ => false,
        }
    }

    fn emit_cleanup_before_ret(&mut self) {
        let defers = self.defers.clone();
        for d in defers.iter().rev() {
            let _ = self.lower_expr(d);
        }
        if self.gc_root_count > 0 {
            self.emit(PirInst::GcPopRoots { count: self.gc_root_count });
        }
        if let Some(mark) = self.bucket_mark_val {
            self.emit(PirInst::BucketReset { mark });
        }
    }

    fn lower_block(&mut self, blk: &Block) -> Result<Option<ValueId>, String> {
        self.push_scope();
        let defer_base = self.defers.len();
        for s in &blk.stmts {
            if self.cur_terminated {
                break;
            }
            self.lower_stmt(s)?;
        }
        let mut tail_val = None;
        if !self.cur_terminated {
            if let Some(t) = &blk.tail {
                tail_val = Some(self.lower_expr(t)?);
            }
        }
        if !self.cur_terminated && self.defers.len() > defer_base {
            let popped: Vec<Expr> = self.defers.drain(defer_base..).collect();
            for d in popped.iter().rev() {
                let _ = self.lower_expr(d);
            }
        } else {
            self.defers.truncate(defer_base);
        }
        self.pop_scope();
        Ok(tail_val)
    }

    fn lower_stmt(&mut self, s: &Stmt) -> Result<(), String> {
        match s {
            Stmt::Let { name, ty, expr, .. } | Stmt::Var { name, ty, expr, .. } => {
                let val = self.lower_expr(expr)?;
                let mut sty = ty
                    .as_ref()
                    .map(|t| lower_type(t, &self.module.structs, &self.module.enums))
                    .unwrap_or_else(|| self.val_ty(val));
                if sty.is_void() {
                    sty = PirType::I64;
                }
                let val = self.coerce(val, &sty);
                let slot = self.new_slot(name, sty.clone());
                self.emit(PirInst::SlotStore { slot, val });
                if self.is_str_expr(expr) || matches!(ty, Some(Type::Named(n, _)) if n == "str") {
                    self.str_slots.insert(slot, true);
                }
                if !self.meta.is_pfun && is_gc_alloc_expr(expr) {
                    self.slots[slot.0 as usize].is_gc_root = true;
                    self.emit(PirInst::GcPushRoot { slot });
                    self.gc_root_count += 1;
                }
                if is_bucket_expr(expr) {
                    self.slots[slot.0 as usize].is_bucket = true;
                }
                self.bind(name, slot);
            }
            Stmt::Defer { expr, .. } => {
                self.defers.push(expr.clone());
            }
            Stmt::Return { expr, .. } => {
                let rv = match expr {
                    Some(e) => {
                        let v = self.lower_expr(e)?;
                        if self.ret_ty.is_void() {
                            None
                        } else {
                            let rty = self.ret_ty.clone();
                            Some(self.coerce(v, &rty))
                        }
                    }
                    None => None,
                };
                self.emit_cleanup_before_ret();
                self.terminate(PirTerm::Ret { val: rv });
            }
            Stmt::Break { .. } => {
                if let Some(&(_, exit_blk)) = self.loop_stack.last() {
                    self.terminate(PirTerm::Br { target: exit_blk });
                }
            }
            Stmt::Continue { .. } => {
                if let Some(&(cont_blk, _)) = self.loop_stack.last() {
                    self.terminate(PirTerm::Br { target: cont_blk });
                }
            }
            Stmt::Expr { expr, .. } => {
                let _ = self.lower_expr(expr)?;
            }
        }
        Ok(())
    }

    fn lower_expr(&mut self, expr: &Expr) -> Result<ValueId, String> {
        match expr {
            Expr::Int(n, suf, _) => {
                let ty = match suf.as_deref() {
                    Some("i32") | Some("u32") => PirType::I32,
                    _ => PirType::I64,
                };
                let dst = self.new_val(ty.clone());
                self.emit(PirInst::ConstInt { dst, val: *n, ty });
                Ok(dst)
            }
            Expr::Float(f, suf, _) => {
                let ty = match suf.as_deref() {
                    Some("f32") => PirType::F32,
                    _ => PirType::F64,
                };
                let dst = self.new_val(ty.clone());
                self.emit(PirInst::ConstFloat { dst, val: *f, ty });
                Ok(dst)
            }
            Expr::Bool(b, _) => {
                let dst = self.new_val(PirType::I1);
                self.emit(PirInst::ConstBool { dst, val: *b });
                Ok(dst)
            }
            Expr::Char(c, _) => {
                let dst = self.new_val(PirType::I64);
                self.emit(PirInst::ConstInt { dst, val: *c as i64, ty: PirType::I64 });
                Ok(dst)
            }
            Expr::Str(s, _) => {
                let sid = self.module.intern_str(s);
                let dst = self.new_val(PirType::Ptr);
                self.emit(PirInst::ConstStr { dst, str_id: sid });
                Ok(dst)
            }
            Expr::InterpStr(parts, _) => {
                let mut lit = String::new();
                for p in parts {
                    if let InterpPart::Lit(l) = p {
                        lit.push_str(l);
                    }
                }
                let sid = self.module.intern_str(&lit);
                let dst = self.new_val(PirType::Ptr);
                self.emit(PirInst::ConstStr { dst, str_id: sid });
                Ok(dst)
            }
            Expr::Ident(name, _) => {
                if let Some(slot) = self.lookup(name) {
                    let ty = self.slots[slot.0 as usize].ty.clone();
                    let dst = self.new_val(ty.clone());
                    self.emit(PirInst::SlotLoad { dst, slot, ty });
                    Ok(dst)
                } else if self.fn_sigs.contains_key(name) {
                    let dst = self.new_val(PirType::Ptr);
                    self.emit(PirInst::FnAddr { dst, fn_name: name.clone() });
                    Ok(dst)
                } else {
                    Ok(self.zero_val(&PirType::I64))
                }
            }
            Expr::Path(parts, _) => {
                // Enum unit variant like Op::Zero
                if parts.len() == 2 {
                    if let Some(ed) = self.module.enums.get(&parts[0]).cloned() {
                        if let Some(tag) = ed.variants.iter().position(|(vn, _)| vn == &parts[1]) {
                            let dst = self.new_val(PirType::Enum(parts[0].clone()));
                            self.emit(PirInst::EnumInit {
                                dst,
                                enum_name: parts[0].clone(),
                                tag: tag as u32,
                                payloads: vec![],
                            });
                            return Ok(dst);
                        }
                    }
                }
                let joined = parts.join(".");
                if self.fn_sigs.contains_key(&joined) {
                    let dst = self.new_val(PirType::Ptr);
                    self.emit(PirInst::FnAddr { dst, fn_name: joined });
                    Ok(dst)
                } else {
                    Ok(self.zero_val(&PirType::I64))
                }
            }
            Expr::Unary { op, expr: inner, .. } => {
                let v = self.lower_expr(inner)?;
                let vt = self.val_ty(v);
                let out_ty = if *op == UnOp::Not { PirType::I1 } else { vt };
                let dst = self.new_val(out_ty.clone());
                self.emit(PirInst::UnOp { dst, op: map_unop(*op), val: v, ty: out_ty });
                Ok(dst)
            }
            Expr::Cast { expr: inner, ty, .. } => {
                let v = self.lower_expr(inner)?;
                let to = lower_type(ty, &self.module.structs, &self.module.enums);
                Ok(self.coerce(v, &to))
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                if matches!(op, BinOp::And | BinOp::Or) {
                    let res_slot = self.new_slot("__sc", PirType::I1);
                    let lv = self.lower_expr(lhs)?;
                    let l1 = self.coerce(lv, &PirType::I1);
                    let rhs_blk = self.new_block();
                    let short_blk = self.new_block();
                    let end_blk = self.new_block();
                    if *op == BinOp::And {
                        self.terminate(PirTerm::CondBr {
                            cond: l1,
                            then_blk: rhs_blk,
                            else_blk: short_blk,
                        });
                    } else {
                        self.terminate(PirTerm::CondBr {
                            cond: l1,
                            then_blk: short_blk,
                            else_blk: rhs_blk,
                        });
                    }
                    self.switch_to(short_blk);
                    let sv = self.new_val(PirType::I1);
                    self.emit(PirInst::ConstBool { dst: sv, val: *op == BinOp::Or });
                    self.emit(PirInst::SlotStore { slot: res_slot, val: sv });
                    self.terminate(PirTerm::Br { target: end_blk });

                    self.switch_to(rhs_blk);
                    let rv = self.lower_expr(rhs)?;
                    let r1 = self.coerce(rv, &PirType::I1);
                    self.emit(PirInst::SlotStore { slot: res_slot, val: r1 });
                    self.terminate(PirTerm::Br { target: end_blk });

                    self.switch_to(end_blk);
                    let dst = self.new_val(PirType::I1);
                    self.emit(PirInst::SlotLoad { dst, slot: res_slot, ty: PirType::I1 });
                    return Ok(dst);
                }

                let mut lv = self.lower_expr(lhs)?;
                let mut rv = self.lower_expr(rhs)?;
                let lt = self.val_ty(lv);
                let rt = self.val_ty(rv);
                let op_ty = if lt == PirType::F64 || rt == PirType::F64 {
                    PirType::F64
                } else if lt == PirType::F32 || rt == PirType::F32 {
                    PirType::F32
                } else if lt == PirType::I64 || rt == PirType::I64 || lt == PirType::Ptr || rt == PirType::Ptr {
                    PirType::I64
                } else if lt == PirType::I32 || rt == PirType::I32 {
                    PirType::I32
                } else {
                    PirType::I64
                };
                if lt != op_ty && !lt.is_agg() {
                    lv = self.coerce(lv, &op_ty);
                }
                if rt != op_ty && !rt.is_agg() {
                    rv = self.coerce(rv, &op_ty);
                }
                let pir_op = map_binop(*op).unwrap();
                let res_ty = if pir_op.is_cmp() { PirType::I1 } else { op_ty };
                let dst = self.new_val(res_ty.clone());
                self.emit(PirInst::BinOp { dst, op: pir_op, lhs: lv, rhs: rv, ty: res_ty });
                Ok(dst)
            }
            Expr::Assign { op, target, value, .. } => {
                let rhs = self.lower_expr(value)?;
                match target.as_ref() {
                    Expr::Ident(name, _) => {
                        let Some(slot) = self.lookup(name) else {
                            return Ok(self.zero_val(&PirType::Void));
                        };
                        let sty = self.slots[slot.0 as usize].ty.clone();
                        let new_v = if let Some(bop) = assign_to_binop(*op) {
                            let cur = self.new_val(sty.clone());
                            self.emit(PirInst::SlotLoad { dst: cur, slot, ty: sty.clone() });
                            let r = self.coerce(rhs, &sty);
                            let dst = self.new_val(sty.clone());
                            self.emit(PirInst::BinOp { dst, op: bop, lhs: cur, rhs: r, ty: sty });
                            dst
                        } else {
                            self.coerce(rhs, &sty)
                        };
                        self.emit(PirInst::SlotStore { slot, val: new_v });
                    }
                    Expr::Field { target: base, field, .. } => {
                        if let Expr::Ident(bname, _) = base.as_ref() {
                            if let Some(slot) = self.lookup(bname) {
                                if let PirType::Struct(sn) = self.slots[slot.0 as usize].ty.clone() {
                                    if let Some(sd) = self.module.structs.get(&sn).cloned() {
                                        if let Some((fidx, (_, fty))) = sd.fields.iter().enumerate().find(|(_, (fnm, _))| fnm == field) {
                                            let fty = fty.clone();
                                            let new_v = if let Some(bop) = assign_to_binop(*op) {
                                                let base_v = self.new_val(PirType::Struct(sn.clone()));
                                                self.emit(PirInst::SlotLoad { dst: base_v, slot, ty: PirType::Struct(sn.clone()) });
                                                let cur = self.new_val(fty.clone());
                                                self.emit(PirInst::FieldGet { dst: cur, base: base_v, struct_name: sn.clone(), field_idx: fidx as u32, ty: fty.clone() });
                                                let r = self.coerce(rhs, &fty);
                                                let dst = self.new_val(fty.clone());
                                                self.emit(PirInst::BinOp { dst, op: bop, lhs: cur, rhs: r, ty: fty });
                                                dst
                                            } else {
                                                self.coerce(rhs, &fty)
                                            };
                                            self.emit(PirInst::FieldSet { base_slot: slot, struct_name: sn, field_idx: fidx as u32, val: new_v });
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Expr::Index { target: arr, index, .. } => {
                        let av = self.lower_expr(arr)?;
                        let idx_raw = self.lower_expr(index)?;
                        let idx = self.coerce(idx_raw, &PirType::I64);
                        let at = self.val_ty(av);
                        match at {
                            PirType::Slice(elem_ty) => {
                                if !self.meta.is_checkfree {
                                    let len = self.new_val(PirType::I64);
                                    self.emit(PirInst::SliceLen { dst: len, slice: av });
                                    self.emit(PirInst::BoundsCheck { idx, len });
                                }
                                let new_v = if let Some(bop) = assign_to_binop(*op) {
                                    let cur = self.new_val((*elem_ty).clone());
                                    self.emit(PirInst::SliceLoad { dst: cur, slice: av, index: idx, elem_ty: (*elem_ty).clone() });
                                    let r = self.coerce(rhs, &elem_ty);
                                    let dst = self.new_val((*elem_ty).clone());
                                    self.emit(PirInst::BinOp { dst, op: bop, lhs: cur, rhs: r, ty: (*elem_ty).clone() });
                                    dst
                                } else {
                                    self.coerce(rhs, &elem_ty)
                                };
                                self.emit(PirInst::SliceStore { slice: av, index: idx, val: new_v, elem_ty: *elem_ty });
                            }
                            _ => {
                                let new_v = if let Some(bop) = assign_to_binop(*op) {
                                    let cur = self.new_val(PirType::I64);
                                    self.emit(PirInst::PtrLoad { dst: cur, base: av, index: idx, elem_ty: PirType::I64 });
                                    let r = self.coerce(rhs, &PirType::I64);
                                    let dst = self.new_val(PirType::I64);
                                    self.emit(PirInst::BinOp { dst, op: bop, lhs: cur, rhs: r, ty: PirType::I64 });
                                    dst
                                } else {
                                    rhs
                                };
                                let et = self.val_ty(new_v);
                                self.emit(PirInst::PtrStore { base: av, index: idx, val: new_v, elem_ty: et });
                            }
                        }
                    }
                    _ => {}
                }
                Ok(self.zero_val(&PirType::Void))
            }
            Expr::StructLit { name, fields, .. } => {
                if let Some(sd) = self.module.structs.get(name).cloned() {
                    let mut fvals = Vec::with_capacity(sd.fields.len());
                    for (fname, fty) in &sd.fields {
                        if let Some((_, fe)) = fields.iter().find(|(n, _)| n == fname) {
                            let fv = self.lower_expr(fe)?;
                            fvals.push(self.coerce(fv, fty));
                        } else {
                            fvals.push(self.zero_val(fty));
                        }
                    }
                    let dst = self.new_val(PirType::Struct(name.clone()));
                    self.emit(PirInst::StructInit { dst, name: name.clone(), fields: fvals });
                    Ok(dst)
                } else {
                    Ok(self.zero_val(&PirType::I64))
                }
            }
            Expr::ArrayLit { elems, .. } => {
                let mut evs = Vec::with_capacity(elems.len());
                for e in elems {
                    evs.push(self.lower_expr(e)?);
                }
                let ety = evs.first().map(|&v| self.val_ty(v)).unwrap_or(PirType::I64);
                let dst = self.new_val(PirType::Ptr);
                self.emit(PirInst::ArrayAlloc { dst, elem_ty: ety, elems: evs });
                Ok(dst)
            }
            Expr::Field { target, field, .. } => {
                let tv = self.lower_expr(target)?;
                let tt = self.val_ty(tv);
                match tt {
                    PirType::Slice(_) if field == "len" => {
                        let dst = self.new_val(PirType::I64);
                        self.emit(PirInst::SliceLen { dst, slice: tv });
                        Ok(dst)
                    }
                    PirType::Slice(_) if field == "ptr" => {
                        let dst = self.new_val(PirType::Ptr);
                        self.emit(PirInst::SlicePtr { dst, slice: tv });
                        Ok(dst)
                    }
                    PirType::Struct(sn) => {
                        if let Some(sd) = self.module.structs.get(&sn).cloned() {
                            if let Some((fidx, (_, fty))) = sd.fields.iter().enumerate().find(|(_, (fnm, _))| fnm == field) {
                                let dst = self.new_val(fty.clone());
                                self.emit(PirInst::FieldGet { dst, base: tv, struct_name: sn, field_idx: fidx as u32, ty: fty.clone() });
                                return Ok(dst);
                            }
                        }
                        Ok(self.zero_val(&PirType::I64))
                    }
                    PirType::SoaSlab(sn) => {
                        if let Some(sd) = self.module.structs.get(&sn).cloned() {
                            if let Some((fidx, (_, fty))) = sd.fields.iter().enumerate().find(|(_, (fnm, _))| fnm == field) {
                                let ptr = self.new_val(PirType::Ptr);
                                self.emit(PirInst::SoaColPtr { dst: ptr, slab: tv, struct_name: sn.clone(), field_idx: fidx as u32 });
                                let len = self.new_val(PirType::I64);
                                self.emit(PirInst::SoaLen { dst: len, slab: tv, struct_name: sn });
                                let dst = self.new_val(PirType::Slice(Box::new(fty.clone())));
                                self.emit(PirInst::SliceNew { dst, ptr, len, elem_ty: fty.clone() });
                                return Ok(dst);
                            }
                        }
                        Ok(self.zero_val(&PirType::Ptr))
                    }
                    _ => Ok(self.zero_val(&PirType::I64)),
                }
            }
            Expr::Index { target, index, .. } => {
                let tv = self.lower_expr(target)?;
                let idx_raw = self.lower_expr(index)?;
                let idx = self.coerce(idx_raw, &PirType::I64);
                let tt = self.val_ty(tv);
                match tt {
                    PirType::Slice(elem_ty) => {
                        if !self.meta.is_checkfree {
                            let len = self.new_val(PirType::I64);
                            self.emit(PirInst::SliceLen { dst: len, slice: tv });
                            self.emit(PirInst::BoundsCheck { idx, len });
                        }
                        let dst = self.new_val((*elem_ty).clone());
                        self.emit(PirInst::SliceLoad { dst, slice: tv, index: idx, elem_ty: *elem_ty });
                        Ok(dst)
                    }
                    _ => {
                        let dst = self.new_val(PirType::I64);
                        self.emit(PirInst::PtrLoad { dst, base: tv, index: idx, elem_ty: PirType::I64 });
                        Ok(dst)
                    }
                }
            }
            Expr::Block(b) => Ok(self.lower_block(b)?.unwrap_or_else(|| self.zero_val(&PirType::Void))),
            Expr::If { cond, then_blk, else_expr, .. } => {
                let c_raw = self.lower_expr(cond)?;
                let c = self.coerce(c_raw, &PirType::I1);
                let then_b = self.new_block();
                let else_b = self.new_block();
                let merge_b = self.new_block();
                let res_slot = self.new_slot("__if", PirType::I64);
                let mut res_ty = PirType::Void;

                self.terminate(PirTerm::CondBr { cond: c, then_blk: then_b, else_blk: else_b });

                self.switch_to(then_b);
                let tv = self.lower_block(then_blk)?;
                if !self.cur_terminated {
                    if let Some(v) = tv {
                        let vt = self.val_ty(v);
                        if !vt.is_void() {
                            res_ty = vt.clone();
                            self.slots[res_slot.0 as usize].ty = vt;
                            self.emit(PirInst::SlotStore { slot: res_slot, val: v });
                        }
                    }
                    self.terminate(PirTerm::Br { target: merge_b });
                }

                self.switch_to(else_b);
                if let Some(el) = else_expr {
                    let ev = self.lower_expr(el)?;
                    if !self.cur_terminated {
                        let et = self.val_ty(ev);
                        if !et.is_void() {
                            if res_ty.is_void() {
                                res_ty = et.clone();
                                self.slots[res_slot.0 as usize].ty = et;
                            }
                            let c_ev = self.coerce(ev, &res_ty);
                            self.emit(PirInst::SlotStore { slot: res_slot, val: c_ev });
                        }
                        self.terminate(PirTerm::Br { target: merge_b });
                    }
                } else {
                    self.terminate(PirTerm::Br { target: merge_b });
                }

                self.switch_to(merge_b);
                if res_ty.is_void() {
                    Ok(self.zero_val(&PirType::Void))
                } else {
                    let dst = self.new_val(res_ty.clone());
                    self.emit(PirInst::SlotLoad { dst, slot: res_slot, ty: res_ty });
                    Ok(dst)
                }
            }
            Expr::Loop { body, .. } => {
                let hdr = self.new_block();
                let exit = self.new_block();
                self.terminate(PirTerm::Br { target: hdr });
                self.switch_to(hdr);
                self.loop_stack.push((hdr, exit));
                let _ = self.lower_block(body)?;
                self.loop_stack.pop();
                if !self.cur_terminated {
                    self.terminate(PirTerm::Br { target: hdr });
                }
                self.switch_to(exit);
                Ok(self.zero_val(&PirType::Void))
            }
            Expr::While { cond, body, .. } => {
                let hdr = self.new_block();
                let bblk = self.new_block();
                let exit = self.new_block();
                self.terminate(PirTerm::Br { target: hdr });

                self.switch_to(hdr);
                let cr = self.lower_expr(cond)?;
                let c = self.coerce(cr, &PirType::I1);
                self.terminate(PirTerm::CondBr { cond: c, then_blk: bblk, else_blk: exit });

                self.switch_to(bblk);
                self.loop_stack.push((hdr, exit));
                let _ = self.lower_block(body)?;
                self.loop_stack.pop();
                if !self.cur_terminated {
                    self.terminate(PirTerm::Br { target: hdr });
                }
                self.switch_to(exit);
                Ok(self.zero_val(&PirType::Void))
            }
            Expr::For { var, start, end, inclusive, body, .. } => {
                let s_raw = self.lower_expr(start)?;
                let e_raw = self.lower_expr(end)?;
                let sv = self.coerce(s_raw, &PirType::I64);
                let ev = self.coerce(e_raw, &PirType::I64);
                let idx_slot = self.new_slot(var, PirType::I64);
                self.emit(PirInst::SlotStore { slot: idx_slot, val: sv });

                let hdr = self.new_block();
                let bblk = self.new_block();
                let step = self.new_block();
                let exit = self.new_block();
                self.terminate(PirTerm::Br { target: hdr });

                self.switch_to(hdr);
                let cur = self.new_val(PirType::I64);
                self.emit(PirInst::SlotLoad { dst: cur, slot: idx_slot, ty: PirType::I64 });
                let cmp = self.new_val(PirType::I1);
                self.emit(PirInst::BinOp {
                    dst: cmp,
                    op: if *inclusive { PirBinOp::Le } else { PirBinOp::Lt },
                    lhs: cur,
                    rhs: ev,
                    ty: PirType::I1,
                });
                self.terminate(PirTerm::CondBr { cond: cmp, then_blk: bblk, else_blk: exit });

                self.switch_to(bblk);
                self.push_scope();
                self.bind(var, idx_slot);
                self.loop_stack.push((step, exit));
                let _ = self.lower_block(body)?;
                self.loop_stack.pop();
                self.pop_scope();
                if !self.cur_terminated {
                    self.terminate(PirTerm::Br { target: step });
                }

                self.switch_to(step);
                let cur2 = self.new_val(PirType::I64);
                self.emit(PirInst::SlotLoad { dst: cur2, slot: idx_slot, ty: PirType::I64 });
                let one = self.new_val(PirType::I64);
                self.emit(PirInst::ConstInt { dst: one, val: 1, ty: PirType::I64 });
                let nxt = self.new_val(PirType::I64);
                self.emit(PirInst::BinOp { dst: nxt, op: PirBinOp::Add, lhs: cur2, rhs: one, ty: PirType::I64 });
                self.emit(PirInst::SlotStore { slot: idx_slot, val: nxt });
                self.terminate(PirTerm::Br { target: hdr });

                self.switch_to(exit);
                Ok(self.zero_val(&PirType::Void))
            }
            Expr::Match { expr: scrut, arms, .. } => {
                let sv = self.lower_expr(scrut)?;
                let st = self.val_ty(sv);
                let end_b = self.new_block();
                let res_slot = self.new_slot("__match", PirType::I64);
                let mut res_ty = PirType::Void;

                let mut next_check = self.new_block();
                self.terminate(PirTerm::Br { target: next_check });

                for arm in arms {
                    self.switch_to(next_check);
                    let arm_b = self.new_block();
                    let fail_b = self.new_block();

                    match &arm.pattern {
                        Pattern::Wildcard => {
                            self.terminate(PirTerm::Br { target: arm_b });
                        }
                        Pattern::Ident(bn) => {
                            self.push_scope();
                            let bs = self.new_slot(bn, st.clone());
                            self.emit(PirInst::SlotStore { slot: bs, val: sv });
                            self.bind(bn, bs);
                            let av = self.lower_expr(&arm.body)?;
                            self.pop_scope();
                            if !self.cur_terminated {
                                let at = self.val_ty(av);
                                if !at.is_void() {
                                    if res_ty.is_void() {
                                        res_ty = at.clone();
                                        self.slots[res_slot.0 as usize].ty = at;
                                    }
                                    let ca = self.coerce(av, &res_ty);
                                    self.emit(PirInst::SlotStore { slot: res_slot, val: ca });
                                }
                                self.terminate(PirTerm::Br { target: end_b });
                            }
                            next_check = fail_b;
                            continue;
                        }
                        Pattern::Int(n) => {
                            let kv = self.new_val(st.clone());
                            self.emit(PirInst::ConstInt { dst: kv, val: *n, ty: st.clone() });
                            let eq = self.new_val(PirType::I1);
                            self.emit(PirInst::BinOp { dst: eq, op: PirBinOp::Eq, lhs: sv, rhs: kv, ty: PirType::I1 });
                            self.terminate(PirTerm::CondBr { cond: eq, then_blk: arm_b, else_blk: fail_b });
                        }
                        Pattern::Bool(b) => {
                            let kv = self.new_val(PirType::I1);
                            self.emit(PirInst::ConstBool { dst: kv, val: *b });
                            let s1 = self.coerce(sv, &PirType::I1);
                            let eq = self.new_val(PirType::I1);
                            self.emit(PirInst::BinOp { dst: eq, op: PirBinOp::Eq, lhs: s1, rhs: kv, ty: PirType::I1 });
                            self.terminate(PirTerm::CondBr { cond: eq, then_blk: arm_b, else_blk: fail_b });
                        }
                        Pattern::Str(_) => {
                            self.terminate(PirTerm::Br { target: arm_b });
                        }
                        Pattern::Variant { enum_name, variant, bindings } => {
                            let tag_val = self.new_val(PirType::I32);
                            self.emit(PirInst::EnumTag { dst: tag_val, val: sv });
                            let want_tag: i64 = match (&st, variant.as_str()) {
                                (PirType::Opt(_), "Some") | (PirType::Res(_), "Ok") => 1,
                                (PirType::Opt(_), "None") | (PirType::Res(_), "Err") => 0,
                                (PirType::Enum(en), vn) => {
                                    let ename = enum_name.as_deref().unwrap_or(en.as_str());
                                    self.module
                                        .enums
                                        .get(ename)
                                        .and_then(|ed| ed.variants.iter().position(|(x, _)| x == vn))
                                        .unwrap_or(0) as i64
                                }
                                _ => 0,
                            };
                            let kv = self.new_val(PirType::I32);
                            self.emit(PirInst::ConstInt { dst: kv, val: want_tag, ty: PirType::I32 });
                            let eq = self.new_val(PirType::I1);
                            self.emit(PirInst::BinOp { dst: eq, op: PirBinOp::Eq, lhs: tag_val, rhs: kv, ty: PirType::I1 });
                            self.terminate(PirTerm::CondBr { cond: eq, then_blk: arm_b, else_blk: fail_b });

                            self.switch_to(arm_b);
                            self.push_scope();
                            for (bi, bn) in bindings.iter().enumerate() {
                                let (pty, pval) = match &st {
                                    PirType::Opt(inner) | PirType::Res(inner) => {
                                        let pt = if variant == "Err" { PirType::I64 } else { (**inner).clone() };
                                        let pv = self.new_val(pt.clone());
                                        self.emit(PirInst::TagPayload { dst: pv, val: sv, inner_ty: pt.clone() });
                                        (pt, pv)
                                    }
                                    PirType::Enum(en) => {
                                        let ename = enum_name.as_deref().unwrap_or(en.as_str()).to_string();
                                        let pt = self
                                            .module
                                            .enums
                                            .get(&ename)
                                            .and_then(|ed| ed.variants.get(want_tag as usize))
                                            .and_then(|(_, fs)| fs.get(bi))
                                            .cloned()
                                            .unwrap_or(PirType::I64);
                                        let pv = self.new_val(pt.clone());
                                        self.emit(PirInst::EnumPayload {
                                            dst: pv,
                                            val: sv,
                                            enum_name: ename,
                                            tag: want_tag as u32,
                                            field_idx: bi as u32,
                                            ty: pt.clone(),
                                        });
                                        (pt, pv)
                                    }
                                    _ => {
                                        let pv = self.zero_val(&PirType::I64);
                                        (PirType::I64, pv)
                                    }
                                };
                                let bs = self.new_slot(bn, pty);
                                self.emit(PirInst::SlotStore { slot: bs, val: pval });
                                self.bind(bn, bs);
                            }
                            let av = self.lower_expr(&arm.body)?;
                            self.pop_scope();
                            if !self.cur_terminated {
                                let at = self.val_ty(av);
                                if !at.is_void() {
                                    if res_ty.is_void() {
                                        res_ty = at.clone();
                                        self.slots[res_slot.0 as usize].ty = at;
                                    }
                                    let ca = self.coerce(av, &res_ty);
                                    self.emit(PirInst::SlotStore { slot: res_slot, val: ca });
                                }
                                self.terminate(PirTerm::Br { target: end_b });
                            }
                            next_check = fail_b;
                            continue;
                        }
                    }

                    self.switch_to(arm_b);
                    let av = self.lower_expr(&arm.body)?;
                    if !self.cur_terminated {
                        let at = self.val_ty(av);
                        if !at.is_void() {
                            if res_ty.is_void() {
                                res_ty = at.clone();
                                self.slots[res_slot.0 as usize].ty = at;
                            }
                            let ca = self.coerce(av, &res_ty);
                            self.emit(PirInst::SlotStore { slot: res_slot, val: ca });
                        }
                        self.terminate(PirTerm::Br { target: end_b });
                    }
                    next_check = fail_b;
                }

                self.switch_to(next_check);
                self.terminate(PirTerm::Br { target: end_b });
                self.switch_to(end_b);
                if res_ty.is_void() {
                    Ok(self.zero_val(&PirType::Void))
                } else {
                    let dst = self.new_val(res_ty.clone());
                    self.emit(PirInst::SlotLoad { dst, slot: res_slot, ty: res_ty });
                    Ok(dst)
                }
            }
            Expr::Try { expr: inner, .. } => {
                let tv = self.lower_expr(inner)?;
                let tt = self.val_ty(tv);
                let ok_b = self.new_block();
                let err_b = self.new_block();
                let is_ok = self.new_val(PirType::I1);
                self.emit(PirInst::TagIsOk { dst: is_ok, val: tv });
                self.terminate(PirTerm::CondBr { cond: is_ok, then_blk: ok_b, else_blk: err_b });

                self.switch_to(err_b);
                let rty_clone = self.ret_ty.clone();
                let err_ret = match &rty_clone {
                    PirType::Opt(i) => {
                        let d = self.new_val(rty_clone.clone());
                        self.emit(PirInst::OptNone { dst: d, inner_ty: (**i).clone() });
                        Some(d)
                    }
                    PirType::Res(i) => {
                        let code = self.new_val(PirType::I64);
                        self.emit(PirInst::TagPayload { dst: code, val: tv, inner_ty: PirType::I64 });
                        let d = self.new_val(rty_clone.clone());
                        self.emit(PirInst::ResErr { dst: d, err: code, inner_ty: (**i).clone() });
                        Some(d)
                    }
                    _ => None,
                };
                self.emit_cleanup_before_ret();
                self.terminate(PirTerm::Ret { val: err_ret });

                self.switch_to(ok_b);
                let inner_ty = match tt {
                    PirType::Opt(i) | PirType::Res(i) => *i,
                    _ => PirType::I64,
                };
                let dst = self.new_val(inner_ty.clone());
                self.emit(PirInst::TagPayload { dst, val: tv, inner_ty });
                Ok(dst)
            }
            Expr::Call { callee, type_args, args, .. } => {
                self.lower_call(callee, type_args, args)
            }
            Expr::ConstFor { .. } => Ok(self.zero_val(&PirType::Void)),
        }
    }

    fn lower_call(
        &mut self,
        callee: &Expr,
        type_args: &[Type],
        args: &[CallArg],
    ) -> Result<ValueId, String> {
        let name = expr_path_str(callee).unwrap_or_default();

        // 1. Printing with string interpolation
        if name == "println" || name == "print" {
            for a in args {
                match &a.expr {
                    Expr::InterpStr(parts, _) => {
                        for p in parts {
                            match p {
                                InterpPart::Lit(s) => {
                                    let sid = self.module.intern_str(s);
                                    self.emit(PirInst::PrintStr { str_id: sid });
                                }
                                InterpPart::Expr(e) => {
                                    let v = self.lower_expr(e)?;
                                    let vt = if self.is_str_expr(e) {
                                        PirType::Ptr
                                    } else {
                                        self.val_ty(v)
                                    };
                                    self.emit(PirInst::PrintVal { val: v, ty: vt });
                                }
                            }
                        }
                    }
                    Expr::Str(s, _) => {
                        let sid = self.module.intern_str(s);
                        self.emit(PirInst::PrintStr { str_id: sid });
                    }
                    other => {
                        let v = self.lower_expr(other)?;
                        let vt = if self.is_str_expr(other) {
                            PirType::Ptr
                        } else {
                            self.val_ty(v)
                        };
                        self.emit(PirInst::PrintVal { val: v, ty: vt });
                    }
                }
            }
            if name == "println" {
                self.emit(PirInst::PrintNl);
            }
            return Ok(self.zero_val(&PirType::Void));
        }

        // 2. Slab[T](n) / Bucket[T](n) constructors
        if (name == "Slab" || name == "Bucket" || name.starts_with("Slab__") || name.starts_with("Bucket__"))
            && args.len() == 1
        {
            let count_raw = self.lower_expr(&args[0].expr)?;
            let count = self.coerce(count_raw, &PirType::I64);
            let is_bucket = name.starts_with("Bucket");
            let elem_ty = type_args
                .first()
                .map(|t| lower_type(t, &self.module.structs, &self.module.enums))
                .unwrap_or_else(|| {
                    if let Some(suf) = name.split("__").nth(1) {
                        lower_type(&Type::Named(suf.to_string(), vec![]), &self.module.structs, &self.module.enums)
                    } else {
                        PirType::I64
                    }
                });
            if let PirType::Struct(sn) = &elem_ty {
                if self.module.structs.get(sn).is_some_and(|s| s.is_soa) {
                    let dst = self.new_val(PirType::SoaSlab(sn.clone()));
                    self.emit(PirInst::SoaAlloc {
                        dst,
                        struct_name: sn.clone(),
                        len: count,
                        is_bucket,
                    });
                    return Ok(dst);
                }
            }
            let elem_bytes = elem_ty
                .byte_size(&self.module.structs, &self.module.enums)
                .max(1);
            let ptr = if is_bucket {
                let static_n = match &args[0].expr {
                    Expr::Int(n, _, _) if *n > 0 => Some((*n as u64).saturating_mul(elem_bytes)),
                    _ => None,
                };
                let eb = self.new_val(PirType::I64);
                self.emit(PirInst::ConstInt { dst: eb, val: elem_bytes as i64, ty: PirType::I64 });
                let tot = self.new_val(PirType::I64);
                self.emit(PirInst::BinOp { dst: tot, op: PirBinOp::Mul, lhs: count, rhs: eb, ty: PirType::I64 });
                let p = self.new_val(PirType::Ptr);
                self.emit(PirInst::BucketAlloc { dst: p, bytes: tot, static_bytes: static_n });
                p
            } else {
                let p = self.new_val(PirType::Ptr);
                self.emit(PirInst::SlabAlloc { dst: p, elem_bytes, count });
                p
            };
            let dst = self.new_val(PirType::Slice(Box::new(elem_ty.clone())));
            self.emit(PirInst::SliceNew { dst, ptr, len: count, elem_ty });
            return Ok(dst);
        }

        // 3. Option / Result constructors
        if name == "Some" && args.len() == 1 {
            let v = self.lower_expr(&args[0].expr)?;
            let it = self.val_ty(v);
            let dst = self.new_val(PirType::Opt(Box::new(it.clone())));
            self.emit(PirInst::OptSome { dst, inner: v, inner_ty: it });
            return Ok(dst);
        }
        if name == "None" {
            let it = match &self.ret_ty {
                PirType::Opt(i) => (**i).clone(),
                _ => PirType::I64,
            };
            let dst = self.new_val(PirType::Opt(Box::new(it.clone())));
            self.emit(PirInst::OptNone { dst, inner_ty: it });
            return Ok(dst);
        }
        if name == "Ok" && args.len() == 1 {
            let v = self.lower_expr(&args[0].expr)?;
            let it = self.val_ty(v);
            let dst = self.new_val(PirType::Res(Box::new(it.clone())));
            self.emit(PirInst::ResOk { dst, inner: v, inner_ty: it });
            return Ok(dst);
        }
        if name == "Err" && args.len() == 1 {
            let v = self.lower_expr(&args[0].expr)?;
            let e64 = self.coerce(v, &PirType::I64);
            let it = match &self.ret_ty {
                PirType::Res(i) => (**i).clone(),
                _ => PirType::I64,
            };
            let dst = self.new_val(PirType::Res(Box::new(it.clone())));
            self.emit(PirInst::ResErr { dst, err: e64, inner_ty: it });
            return Ok(dst);
        }

        // 4. Enum tuple variant constructors (e.g. Op::Add(a, b))
        if name.contains('.') || name.contains("::") {
            let parts: Vec<&str> = if name.contains("::") {
                name.split("::").collect()
            } else {
                name.split('.').collect()
            };
            if parts.len() == 2 {
                if let Some(ed) = self.module.enums.get(parts[0]).cloned() {
                    if let Some((tag, (_, vfts))) = ed.variants.iter().enumerate().find(|(_, (vn, _))| vn == parts[1]) {
                        let mut pvals = Vec::new();
                        for (i, a) in args.iter().enumerate() {
                            let av = self.lower_expr(&a.expr)?;
                            let target_ty = vfts.get(i).cloned().unwrap_or_else(|| self.val_ty(av));
                            pvals.push(self.coerce(av, &target_ty));
                        }
                        let dst = self.new_val(PirType::Enum(parts[0].to_string()));
                        self.emit(PirInst::EnumInit {
                            dst,
                            enum_name: parts[0].to_string(),
                            tag: tag as u32,
                            payloads: pvals,
                        });
                        return Ok(dst);
                    }
                }
            }
        }

        // 5. Special intrinsics (`fn_ptr`, `call_fn3`, `call_fn4`, `atomic_*`, `mem_*`, `gpu_*`, `fma_f32`)
        if name == "core.debug.assert" && !args.is_empty() {
            let cond_raw = self.lower_expr(&args[0].expr)?;
            let cond = self.coerce(cond_raw, &PirType::I1);
            let code = if let Some(a1) = args.get(1) {
                match &a1.expr {
                    Expr::Int(v, _, _) => *v,
                    _ => 0,
                }
            } else {
                0
            };
            let arg0 = if let Some(a2) = args.get(2) {
                let raw = self.lower_expr(&a2.expr)?;
                self.coerce(raw, &PirType::I64)
            } else {
                self.zero_val(&PirType::I64)
            };
            self.emit(PirInst::ReplayAssert {
                cond,
                fn_name: self.name.clone(),
                code,
                arg0,
            });
            return Ok(self.zero_val(&PirType::Void));
        }

        if name == "fn_ptr" && args.len() == 1 {
            if let Expr::Ident(fn_name, _) = &args[0].expr {
                let dst = self.new_val(PirType::Ptr);
                self.emit(PirInst::FnAddr { dst, fn_name: fn_name.clone() });
                return Ok(dst);
            }
            return Ok(self.zero_val(&PirType::Ptr));
        }
        if name == "atomic_load_acq" || name == "pran_atomic_load_acq" {
            let a = self.lower_expr(&args[0].expr)?;
            let ap = self.coerce(a, &PirType::Ptr);
            let dst = self.new_val(PirType::I64);
            self.emit(PirInst::AtomicLoadAcq { dst, addr: ap });
            return Ok(dst);
        }
        if name == "atomic_store_rel" || name == "pran_atomic_store_rel" {
            let a = self.lower_expr(&args[0].expr)?;
            let v = self.lower_expr(&args[1].expr)?;
            let ap = self.coerce(a, &PirType::Ptr);
            let v64 = self.coerce(v, &PirType::I64);
            self.emit(PirInst::AtomicStoreRel { addr: ap, val: v64 });
            return Ok(self.zero_val(&PirType::Void));
        }
        if matches!(name.as_str(), "gpu_tid_x" | "gpu_bid_x" | "gpu_bdim_x") {
            let dst = self.new_val(PirType::I32);
            self.emit(PirInst::GpuIntrinsic { dst, name });
            return Ok(dst);
        }
        if name == "call_fn3" || name == "call_fn4" {
            let fp = self.lower_expr(&args[0].expr)?;
            let mut cargs = Vec::new();
            for a in args.iter().skip(1) {
                let av = self.lower_expr(&a.expr)?;
                cargs.push(self.coerce(av, &PirType::I64));
            }
            let dst = self.new_val(PirType::I64);
            self.emit(PirInst::CallIndirect { dst: Some(dst), fn_ptr: fp, args: cargs, ret_ty: PirType::I64 });
            return Ok(dst);
        }
        if name == "mem_load_i64" || name == "mem_load_f32" || name == "mem_load_f64" || name == "mem_load_u8" {
            let base = self.lower_expr(&args[0].expr)?;
            let idx_raw = self.lower_expr(&args[1].expr)?;
            let idx = self.coerce(idx_raw, &PirType::I64);
            let (ety, rty) = match name.as_str() {
                "mem_load_f32" => (PirType::F32, PirType::F32),
                "mem_load_f64" => (PirType::F64, PirType::F64),
                "mem_load_u8" => (PirType::I1, PirType::I64),
                _ => (PirType::I64, PirType::I64),
            };
            let dst = self.new_val(rty.clone());
            self.emit(PirInst::PtrLoad { dst, base, index: idx, elem_ty: ety });
            return Ok(dst);
        }
        if name == "mem_store_i64" || name == "mem_store_f32" || name == "mem_store_f64" || name == "mem_store_u8" {
            let base = self.lower_expr(&args[0].expr)?;
            let idx_raw = self.lower_expr(&args[1].expr)?;
            let idx = self.coerce(idx_raw, &PirType::I64);
            let val = self.lower_expr(&args[2].expr)?;
            let ety = match name.as_str() {
                "mem_store_f32" => PirType::F32,
                "mem_store_f64" => PirType::F64,
                "mem_store_u8" => PirType::I1,
                _ => PirType::I64,
            };
            let cv = if ety == PirType::I1 { val } else { self.coerce(val, &ety) };
            self.emit(PirInst::PtrStore { base, index: idx, val: cv, elem_ty: ety });
            return Ok(self.zero_val(&PirType::Void));
        }

        // 6. Struct constructor call: `Point(3.0)` -> `Point__new(3.0, 0.0)`
        let ctor_name = format!("{}__new", name);
        if self.fn_sigs.contains_key(&ctor_name) {
            let (ptys, rty, _, defaults) = self.fn_sigs.get(&ctor_name).unwrap().clone();
            let mut cargs = Vec::new();
            for (i, pty) in ptys.iter().enumerate() {
                let av = if let Some(a) = args.get(i) {
                    self.lower_expr(&a.expr)?
                } else if let Some(Some(def)) = defaults.get(i) {
                    self.lower_expr(def)?
                } else {
                    self.zero_val(pty)
                };
                cargs.push(self.coerce(av, pty));
            }
            let dst = if rty.is_void() { None } else { Some(self.new_val(rty.clone())) };
            self.emit(PirInst::Call { dst, callee: ctor_name, args: cargs, ret_ty: rty });
            return Ok(dst.unwrap_or_else(|| self.zero_val(&PirType::Void)));
        }

        // 7. Method call: `obj.method(args...)` -> `Type__method(obj, args...)`
        if let Expr::Field { target: recv, field: method, .. } = callee {
            let rv = self.lower_expr(recv)?;
            let rt = self.val_ty(rv);
            if let PirType::Struct(sn) = rt {
                let mname = format!("{}__{}", sn, method);
                if let Some((ptys, rty, _, defaults)) = self.fn_sigs.get(&mname).cloned() {
                    let mut cargs = vec![rv];
                    for (i, pty) in ptys.iter().enumerate().skip(1) {
                        let av = if let Some(a) = args.get(i - 1) {
                            self.lower_expr(&a.expr)?
                        } else if let Some(Some(def)) = defaults.get(i) {
                            self.lower_expr(def)?
                        } else {
                            self.zero_val(pty)
                        };
                        cargs.push(self.coerce(av, pty));
                    }
                    let dst = if rty.is_void() { None } else { Some(self.new_val(rty.clone())) };
                    self.emit(PirInst::Call { dst, callee: mname, args: cargs, ret_ty: rty });
                    return Ok(dst.unwrap_or_else(|| self.zero_val(&PirType::Void)));
                }
            }
        }

        // 8. Static / module call: `VecI64.with_cap(16)` -> `VecI64__with_cap(16)` or JVM `FastMath.fib` -> `FastMath_fib`
        let dotted_mangled = name.replace('.', "__");
        let single_mangled = name.replace('.', "_");
        let resolved_name = if self.fn_sigs.contains_key(&name) {
            name.clone()
        } else if self.fn_sigs.contains_key(&dotted_mangled) {
            dotted_mangled
        } else if self.fn_sigs.contains_key(&single_mangled) {
            single_mangled
        } else {
            canonical_builtin(&name).to_string()
        };

        // Bucket intrinsics
        if resolved_name == "pran_bucket_mark" {
            let dst = self.new_val(PirType::I64);
            self.emit(PirInst::BucketMark { dst });
            return Ok(dst);
        }
        if resolved_name == "pran_bucket_reset" {
            let m = self.lower_expr(&args[0].expr)?;
            self.emit(PirInst::BucketReset { mark: m });
            return Ok(self.zero_val(&PirType::Void));
        }

        // --dev lie detector hooks for extern "C" calls
        let guarantees = self.ext_guarantees.get(&resolved_name).cloned().unwrap_or_default();
        let check_ro = self.dev_mode && guarantees.iter().any(|g| g == "readonly");
        let check_na = self.dev_mode && guarantees.iter().any(|g| g == "no_alias");

        let mut cargs = Vec::new();
        let mut ro_checks: Vec<(ValueId, ValueId, ValueId)> = Vec::new();
        let mut slice_args: Vec<(ValueId, ValueId)> = Vec::new();

        let sig_opt = self.fn_sigs.get(&resolved_name).cloned();
        for (i, a) in args.iter().enumerate() {
            let mut av = self.lower_expr(&a.expr)?;
            let at = self.val_ty(av);
            if let Some((ref ptys, _, _, _)) = sig_opt {
                if let Some(pty) = ptys.get(i) {
                    av = self.coerce(av, pty);
                }
            }
            if check_ro || check_na {
                if let PirType::Slice(et) = &at {
                    let p = self.new_val(PirType::Ptr);
                    self.emit(PirInst::SlicePtr { dst: p, slice: av });
                    let l = self.new_val(PirType::I64);
                    self.emit(PirInst::SliceLen { dst: l, slice: av });
                    let es = self.new_val(PirType::I64);
                    let ebytes = et.byte_size(&self.module.structs, &self.module.enums) as i64;
                    self.emit(PirInst::ConstInt { dst: es, val: ebytes, ty: PirType::I64 });
                    let nb = self.new_val(PirType::I64);
                    self.emit(PirInst::BinOp { dst: nb, op: PirBinOp::Mul, lhs: l, rhs: es, ty: PirType::I64 });
                    if check_ro && !a.is_mut {
                        let h = self.new_val(PirType::I64);
                        self.emit(PirInst::DevHashBytes { dst: h, ptr: p, len: nb });
                        ro_checks.push((p, nb, h));
                    }
                    if check_na {
                        slice_args.push((p, nb));
                    }
                }
            }
            cargs.push(av);
        }

        if check_na {
            for i in 0..slice_args.len() {
                for j in (i + 1)..slice_args.len() {
                    self.emit(PirInst::DevCheckNoAlias {
                        fn_name: resolved_name.clone(),
                        a: slice_args[i].0,
                        a_bytes: slice_args[i].1,
                        b: slice_args[j].0,
                        b_bytes: slice_args[j].1,
                    });
                }
            }
        }

        // Fill default args if missing
        if let Some((ptys, _, _, defaults)) = &sig_opt {
            for i in cargs.len()..ptys.len() {
                let av = if let Some(Some(def)) = defaults.get(i) {
                    self.lower_expr(def)?
                } else {
                    self.zero_val(&ptys[i])
                };
                cargs.push(self.coerce(av, &ptys[i]));
            }
        }

        let ret_ty = sig_opt
            .map(|(_, r, _, _)| r)
            .or_else(|| builtin_ret_ty(&resolved_name))
            .unwrap_or(PirType::I64);
        let dst = if ret_ty.is_void() {
            None
        } else {
            Some(self.new_val(ret_ty.clone()))
        };
        self.emit(PirInst::Call {
            dst,
            callee: resolved_name.clone(),
            args: cargs,
            ret_ty,
        });

        for (p, nb, h) in ro_checks {
            self.emit(PirInst::DevCheckReadonly {
                fn_name: resolved_name.clone(),
                ptr: p,
                len: nb,
                hash: h,
            });
        }

        Ok(dst.unwrap_or_else(|| self.zero_val(&PirType::Void)))
    }
}

fn expr_path_str(e: &Expr) -> Option<String> {
    match e {
        Expr::Ident(s, _) => Some(s.clone()),
        Expr::Path(p, _) => Some(p.join(".")),
        Expr::Field { target, field, .. } => Some(format!("{}.{}", expr_path_str(target)?, field)),
        _ => None,
    }
}

fn is_gc_alloc_expr(e: &Expr) -> bool {
    matches!(e, Expr::Call { callee, .. } if matches!(expr_path_str(callee).as_deref(), Some("std.gc.alloc") | Some("pran_gc_alloc")))
}

fn is_bucket_expr(e: &Expr) -> bool {
    matches!(e, Expr::Call { callee, .. } if expr_path_str(callee).is_some_and(|n| n == "Bucket" || n.starts_with("Bucket__")))
}

fn fn_uses_bucket(blk: &Block) -> bool {
    blk.stmts.iter().any(|s| match s {
        Stmt::Let { expr, .. } | Stmt::Var { expr, .. } | Stmt::Expr { expr, .. } => is_bucket_expr(expr),
        _ => false,
    })
}

fn block_has_gc_call(blk: &Block) -> bool {
    let stmt_hit = blk.stmts.iter().any(|s| match s {
        Stmt::Let { expr, .. } | Stmt::Var { expr, .. } | Stmt::Expr { expr, .. } => is_gc_alloc_expr(expr),
        _ => false,
    });
    stmt_hit || blk.tail.as_deref().is_some_and(is_gc_alloc_expr)
}

pub fn lower_program(prog: &Program, dev_mode: bool) -> Result<PirModule, String> {
    let mut module = PirModule::default();

    // 1. Struct & Enum definitions
    for item in &prog.items {
        match item {
            TopItem::Struct(s) if s.type_params.is_empty() => {
                module.structs.insert(
                    s.name.clone(),
                    PirStructDef {
                        name: s.name.clone(),
                        is_soa: s.is_soa,
                        fields: vec![],
                    },
                );
            }
            TopItem::Enum(e) if e.type_params.is_empty() => {
                module.enums.insert(
                    e.name.clone(),
                    PirEnumDef {
                        name: e.name.clone(),
                        variants: vec![],
                    },
                );
            }
            _ => {}
        }
    }
    // Fill field / variant types now that all type names are registered
    for item in &prog.items {
        match item {
            TopItem::Struct(s) if s.type_params.is_empty() => {
                let fields = s
                    .fields
                    .iter()
                    .map(|f| (f.name.clone(), lower_type(&f.ty, &module.structs, &module.enums)))
                    .collect();
                if let Some(sd) = module.structs.get_mut(&s.name) {
                    sd.fields = fields;
                }
            }
            TopItem::Enum(e) if e.type_params.is_empty() => {
                let variants = e
                    .variants
                    .iter()
                    .map(|v| {
                        let ts = v
                            .fields
                            .iter()
                            .map(|t| lower_type(t, &module.structs, &module.enums))
                            .collect();
                        (v.name.clone(), ts)
                    })
                    .collect();
                if let Some(ed) = module.enums.get_mut(&e.name) {
                    ed.variants = variants;
                }
            }
            _ => {}
        }
    }

    // 2. Signatures (externs + functions + impl methods)
    let mut fn_sigs: HashMap<String, (Vec<PirType>, PirType, bool, Vec<Option<Expr>>)> = HashMap::new();
    let mut ext_guarantees: HashMap<String, Vec<String>> = HashMap::new();
    let mut all_fns: Vec<(Option<String>, &FnDecl)> = Vec::new();

    for item in &prog.items {
        match item {
            TopItem::Extern(ext) => {
                let is_jvm = ext.abi.eq_ignore_ascii_case("JVM");
                for ef in &ext.fns {
                    let ptys: Vec<PirType> = ef
                        .params
                        .iter()
                        .map(|p| lower_type(&p.ty, &module.structs, &module.enums))
                        .collect();
                    let rty = lower_type(&ef.ret_ty, &module.structs, &module.enums);
                    let mut gs = ef.guarantees.clone();
                    if is_jvm {
                        gs = vec!["no_gc".to_string(), "no_io".to_string()];
                    }
                    ext_guarantees.insert(ef.name.clone(), gs.clone());
                    fn_sigs.insert(ef.name.clone(), (ptys.clone(), rty.clone(), true, vec![]));
                    module.externs.insert(
                        ef.name.clone(),
                        PirExternDef {
                            name: ef.name.clone(),
                            params: ptys,
                            ret_ty: rty,
                            guarantees: gs,
                            is_jvm,
                        },
                    );
                }
            }
            TopItem::Fn(f) if f.type_params.is_empty() => {
                let ptys: Vec<PirType> = f
                    .params
                    .iter()
                    .map(|p| lower_type(&p.ty, &module.structs, &module.enums))
                    .collect();
                let rty = lower_type(&f.ret_ty, &module.structs, &module.enums);
                let defs: Vec<Option<Expr>> = f.params.iter().map(|p| p.default.clone()).collect();
                fn_sigs.insert(f.name.clone(), (ptys, rty, false, defs));
                all_fns.push((None, f));
            }
            TopItem::Impl(imp) if imp.type_params.is_empty() => {
                for m in &imp.methods {
                    if !m.type_params.is_empty() {
                        continue;
                    }
                    let sym = fn_symbol_name(Some(&imp.target_name), &m.name);
                    let ptys: Vec<PirType> = m
                        .params
                        .iter()
                        .map(|p| {
                            if p.name == "self" {
                                lower_type(
                                    &Type::Named(imp.target_name.clone(), vec![]),
                                    &module.structs,
                                    &module.enums,
                                )
                            } else {
                                lower_type(&p.ty, &module.structs, &module.enums)
                            }
                        })
                        .collect();
                    let rty = if m.is_ctor && m.ret_ty.is_void() {
                        PirType::Struct(imp.target_name.clone())
                    } else {
                        lower_type(&m.ret_ty, &module.structs, &module.enums)
                    };
                    let defs: Vec<Option<Expr>> = m.params.iter().map(|p| p.default.clone()).collect();
                    fn_sigs.insert(sym, (ptys, rty, false, defs));
                    all_fns.push((Some(imp.target_name.clone()), m));
                }
            }
            _ => {}
        }
    }

    // 3. Lower every function body into PIR
    for (owner, f) in all_fns {
        let sym = fn_symbol_name(owner.as_deref(), &f.name);
        let (ptys, rty, _, _) = fn_sigs.get(&sym).unwrap().clone();
        let params: Vec<PirParam> = f
            .params
            .iter()
            .zip(ptys.iter())
            .map(|(p, t)| PirParam {
                name: p.name.clone(),
                ty: t.clone(),
                is_mut: p.mode == ParamMode::Mut,
            })
            .collect();
        let uses_bucket = fn_uses_bucket(&f.body);
        let mut is_pfun = f.kind == FnKind::Pfun;
        if f.is_ctor && !is_pfun && !block_has_gc_call(&f.body) {
            // Pure constructors (`new(...) -> Struct { ... }`) are zero-GC and callable from pfun
            is_pfun = true;
        }
        let meta = PirFnMeta {
            is_pfun,
            allow_io: f.pfun_mod.allow_io,
            is_checkfree: f.attrs.is_checkfree,
            is_fastmath: f.attrs.is_fastmath,
            is_replay: f.attrs.is_replay,
            is_gpu: f.attrs.is_gpu,
            is_wasm: f.attrs.is_wasm,
            is_export_c: f.attrs.is_export_c,
            is_inline: f.attrs.is_inline,
            is_pub: f.is_pub,
            is_ctor: f.is_ctor,
            owner_type: owner.clone(),
            budget_bytes: f.pfun_mod.budget_bytes,
            uses_bucket,
        };

        let mut ctx = FnLoweringCtx {
            module: &mut module,
            fn_sigs: &fn_sigs,
            ext_guarantees: &ext_guarantees,
            name: sym.clone(),
            ret_ty: rty.clone(),
            meta,
            dev_mode,
            slots: Vec::new(),
            blocks: Vec::new(),
            value_types: Vec::new(),
            cur_blk: 0,
            cur_terminated: false,
            scopes: vec![HashMap::new()],
            loop_stack: Vec::new(),
            defers: Vec::new(),
            gc_root_count: 0,
            bucket_mark_val: None,
            str_slots: HashMap::new(),
        };

        let entry = ctx.new_block();
        ctx.switch_to(entry);

        // Bind params into local slots (params initialized via SlotStore on entry)
        for p in &params {
            let s = ctx.new_slot(&p.name, p.ty.clone());
            ctx.bind(&p.name, s);
        }

        if ctx.meta.uses_bucket && !ctx.meta.is_gpu {
            let m = ctx.new_val(PirType::I64);
            ctx.emit(PirInst::BucketMark { dst: m });
            ctx.bucket_mark_val = Some(m);
        }

        let tail = ctx.lower_block(&f.body)?;
        if !ctx.cur_terminated {
            let rty_clone = ctx.ret_ty.clone();
            let rv = if rty_clone.is_void() {
                None
            } else {
                tail.map(|v| ctx.coerce(v, &rty_clone))
                    .or_else(|| Some(ctx.zero_val(&rty_clone)))
            };
            ctx.emit_cleanup_before_ret();
            ctx.terminate(PirTerm::Ret { val: rv });
        }

        let pfunc = PirFunc {
            name: sym,
            params,
            ret_ty: rty,
            meta: ctx.meta,
            slots: ctx.slots,
            blocks: ctx.blocks,
            value_types: ctx.value_types,
        };
        module.functions.push(pfunc);
    }

    Ok(module)
}
