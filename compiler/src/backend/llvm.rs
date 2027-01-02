use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::jvm_lift::LiftedJvmMethod;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    Native,
    Wasm,
    Nvptx,
    Amdgpu,
}

pub struct CodegenOpts {
    pub target: TargetKind,
    pub no_gc: bool,
    pub dev: bool,
    pub fast_math: bool,
    pub is_lib: bool,
}

#[derive(Debug, Clone)]
enum ValType {
    I1,
    I32,
    I64,
    F32,
    F64,
    Ptr,
    Void,
    Struct(String),
    Enum(String),
    Slice(String),      // pointer to { ptr, i64 } or tracked (ptr_alloca, len_alloca)
    SoaSlab(String),    // SoA struct name
    Opt(Box<ValType>),  // represented as { i1, i64 } or { i1, f64 }
    Res(Box<ValType>),  // represented as { i1, i64 }
}

impl ValType {
    fn llvm(&self) -> String {
        match self {
            ValType::I1 => "i1".to_string(),
            ValType::I32 => "i32".to_string(),
            ValType::I64 => "i64".to_string(),
            ValType::F32 => "float".to_string(),
            ValType::F64 => "double".to_string(),
            ValType::Ptr => "ptr".to_string(),
            ValType::Void => "void".to_string(),
            ValType::Struct(n) => format!("%struct.{}", n),
            ValType::Enum(_) => "{ i64, i64, i64 }".to_string(),
            ValType::Slice(_) => "{ ptr, i64 }".to_string(),
            ValType::SoaSlab(_) => "ptr".to_string(),
            ValType::Opt(_) | ValType::Res(_) => "{ i1, i64 }".to_string(),
        }
    }

    fn is_float(&self) -> bool {
        matches!(self, ValType::F32 | ValType::F64)
    }

    fn elem_bytes(&self) -> usize {
        match self {
            ValType::I1 => 1,
            ValType::I32 | ValType::F32 => 4,
            ValType::I64 | ValType::F64 | ValType::Ptr => 8,
            _ => 8,
        }
    }
}

pub struct LlvmCodegen {
    opts: CodegenOpts,
    out: String,
    globals: String,
    str_count: usize,
    tmp_count: usize,
    lbl_count: usize,
    structs: HashMap<String, StructDecl>,
    enums: HashMap<String, EnumDecl>,
    fn_sigs: HashMap<String, (Vec<ValType>, ValType, bool, FnKind)>, // params, ret, is_extern, kind
    extern_guarantees: HashMap<String, (Vec<String>, Vec<Vec<String>>)>,
    consts: HashMap<String, (ValType, i64, f64)>,
    exported_headers: Vec<String>,
    // per-function state
    locals: HashMap<String, (String, ValType)>, // var -> (alloca_ptr, ty)
    local_lens: HashMap<String, String>,        // slice/slab var -> len_alloca_ptr (i64)
    soa_cols: HashMap<String, (String, HashMap<String, String>)>, // slab_var -> (struct_name, field -> col_ptr_alloca)
    entry_allocas: String,
    body_ir: String,
    terminated: bool,
    cur_ret: ValType,
    cur_fn_name: String,
    cur_is_replay: bool,
    cur_is_gpu: bool,
    cur_is_checkfree: bool,
    cur_fast_math: bool,
    cur_gc_roots: usize,
    loop_break_lbls: Vec<String>,
    loop_cont_lbls: Vec<String>,
    defers: Vec<Expr>,
}

impl LlvmCodegen {
    pub fn new(opts: CodegenOpts) -> Self {
        Self {
            opts,
            out: String::new(),
            globals: String::new(),
            str_count: 0,
            tmp_count: 0,
            lbl_count: 0,
            structs: HashMap::new(),
            enums: HashMap::new(),
            fn_sigs: HashMap::new(),
            extern_guarantees: HashMap::new(),
            consts: HashMap::new(),
            exported_headers: Vec::new(),
            locals: HashMap::new(),
            local_lens: HashMap::new(),
            soa_cols: HashMap::new(),
            entry_allocas: String::new(),
            body_ir: String::new(),
            terminated: false,
            cur_ret: ValType::Void,
            cur_fn_name: String::new(),
            cur_is_replay: false,
            cur_is_gpu: false,
            cur_is_checkfree: false,
            cur_fast_math: false,
            cur_gc_roots: 0,
            loop_break_lbls: Vec::new(),
            loop_cont_lbls: Vec::new(),
            defers: Vec::new(),
        }
    }

    pub fn emit_program(
        mut self,
        prog: &Program,
        lifted_jvm: &[LiftedJvmMethod],
    ) -> Result<(String, String), String> {
        // Header: target triple & datalayout
        match self.opts.target {
            TargetKind::Native => {
                self.out.push_str("target triple = \"x86_64-pc-linux-gnu\"\n\n");
            }
            TargetKind::Wasm => {
                self.out.push_str("target datalayout = \"e-m:e-p:32:32-p10:8:8-p20:8:8-i64:64-f128:64-n32:64-S128-ni:1:10:20\"\n");
                self.out.push_str("target triple = \"wasm32-unknown-unknown\"\n\n");
            }
            TargetKind::Nvptx => {
                self.out.push_str("target datalayout = \"e-p:64:64:64-i1:8:8-i8:8:8-i16:16:16-i32:32:32-i64:64:64-f32:32:32-f64:64:64-v16:16:16-v32:32:32-v64:64:64-v128:128:128-n16:32:64\"\n");
                self.out.push_str("target triple = \"nvptx64-nvidia-cuda\"\n\n");
            }
            TargetKind::Amdgpu => {
                self.out.push_str("target datalayout = \"e-p:64:64-p1:64:64-p2:32:32-p3:32:32-p4:64:64-p5:32:32-p6:32:32-p7:160:256:256:32-p8:128:128-p9:192:256:256:32-i64:64-v16:16-v24:32-v32:32-v48:64-v96:128-v192:256-v256:256-v512:512-v1024:1024-v2048:2048-n32:64-S32-A5-G1-ni:7:8:9\"\n");
                self.out.push_str("target triple = \"amdgcn-amd-amdhsa\"\n\n");
            }
        }

        // Collect types & constants
        for item in &prog.items {
            match item {
                TopItem::Struct(s) if s.type_params.is_empty() => {
                    self.structs.insert(s.name.clone(), s.clone());
                }
                TopItem::Enum(e) if e.type_params.is_empty() => {
                    self.enums.insert(e.name.clone(), e.clone());
                }
                TopItem::Const(c) => {
                    let vt = c
                        .ty
                        .as_ref()
                        .map(|t| self.lower_type(t))
                        .unwrap_or(match c.expr {
                            Expr::Float(..) => ValType::F64,
                            _ => ValType::I64,
                        });
                    match c.expr {
                        Expr::Int(n, _, _) => {
                            self.consts.insert(c.name.clone(), (vt, n, n as f64));
                        }
                        Expr::Float(f, _, _) => {
                            self.consts.insert(c.name.clone(), (ValType::F64, f as i64, f));
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        // Emit struct type definitions
        let struct_list: Vec<StructDecl> = self.structs.values().cloned().collect();
        for s in &struct_list {
            let fts: Vec<String> = s
                .fields
                .iter()
                .map(|f| self.lower_type(&f.ty).llvm())
                .collect();
            self.out.push_str(&format!(
                "%struct.{} = type {{ {} }}\n",
                s.name,
                fts.join(", ")
            ));
        }
        if !struct_list.is_empty() {
            self.out.push('\n');
        }

        // Register all function signatures
        for item in &prog.items {
            match item {
                TopItem::Fn(f) if f.type_params.is_empty() => {
                    let ps: Vec<ValType> = f.params.iter().map(|p| self.lower_type(&p.ty)).collect();
                    let rt = self.lower_type(&f.ret_ty);
                    self.fn_sigs.insert(f.name.clone(), (ps, rt, false, f.kind));
                }
                TopItem::Impl(imp) => {
                    for m in &imp.methods {
                        if m.type_params.is_empty() {
                            let ps: Vec<ValType> = m
                                .params
                                .iter()
                                .map(|p| {
                                    if matches!(&p.ty, Type::Named(n, _) if n == "Self") {
                                        ValType::Struct(imp.target_name.clone())
                                    } else {
                                        self.lower_type(&p.ty)
                                    }
                                })
                                .collect();
                            let rt = if matches!(&m.ret_ty, Type::Named(n, _) if n == "Self") {
                                ValType::Struct(imp.target_name.clone())
                            } else {
                                self.lower_type(&m.ret_ty)
                            };
                            self.fn_sigs.insert(m.name.clone(), (ps, rt, false, m.kind));
                        }
                    }
                }
                TopItem::Extern(ext) => {
                    for ef in &ext.fns {
                        let ps: Vec<ValType> =
                            ef.params.iter().map(|p| self.lower_type(&p.ty)).collect();
                        let rt = self.lower_type(&ef.ret_ty);
                        self.fn_sigs
                            .insert(ef.name.clone(), (ps, rt, true, ef.kind));
                        let pattrs = ef.params.iter().map(|p| p.attrs.clone()).collect();
                        self.extern_guarantees
                            .insert(ef.name.clone(), (ef.guarantees.clone(), pattrs));
                    }
                }
                _ => {}
            }
        }

        // Emit runtime declarations (skip host runtime decls on GPU/WASM)
        if self.opts.target == TargetKind::Native {
            self.emit_runtime_decls();
        } else if self.opts.target == TargetKind::Nvptx {
            self.out.push_str("declare i32 @llvm.nvvm.read.ptx.sreg.tid.x()\n");
            self.out.push_str("declare i32 @llvm.nvvm.read.ptx.sreg.ctaid.x()\n");
            self.out.push_str("declare i32 @llvm.nvvm.read.ptx.sreg.ntid.x()\n");
            self.out.push_str("declare float @llvm.fma.f32(float, float, float)\n\n");
        } else if self.opts.target == TargetKind::Amdgpu {
            self.out.push_str("declare i32 @llvm.amdgcn.workitem.id.x()\n");
            self.out.push_str("declare i32 @llvm.amdgcn.workgroup.id.x()\n");
            self.out.push_str("declare ptr addrspace(4) @llvm.amdgcn.dispatch.ptr()\n");
            self.out.push_str("declare float @llvm.fma.f32(float, float, float)\n\n");
        } else if self.opts.target == TargetKind::Wasm {
            self.out.push_str("declare float @llvm.sqrt.f32(float)\n");
            self.out.push_str("declare double @llvm.sqrt.f64(double)\n\n");
        }

        // Emit user extern "C" declarations
        let lifted_names: HashSet<&str> = lifted_jvm.iter().map(|m| m.pran_name.as_str()).collect();
        for item in &prog.items {
            if let TopItem::Extern(ext) = item {
                if ext.abi.eq_ignore_ascii_case("JVM") {
                    continue;
                }
                for ef in &ext.fns {
                    if lifted_names.contains(ef.name.as_str()) {
                        continue;
                    }
                    let ps: Vec<String> = ef
                        .params
                        .iter()
                        .map(|p| self.lower_type(&p.ty).llvm())
                        .collect();
                    let rt = self.lower_type(&ef.ret_ty).llvm();
                    self.out
                        .push_str(&format!("declare {} @{}({})\n", rt, ef.name, ps.join(", ")));
                }
            }
        }
        self.out.push('\n');

        // Emit lifted JVM pure-leaf functions directly into LLVM IR
        for m in lifted_jvm {
            self.out.push_str(&format!(
                "; Lifted JVM pure-leaf: {}.{}\n",
                m.class_name, m.method_name
            ));
            self.out.push_str(&m.llvm_ir);
        }

        // Emit functions
        let mut fns_ir = String::new();
        for item in &prog.items {
            match item {
                TopItem::Fn(f) if f.type_params.is_empty() => {
                    if self.opts.target == TargetKind::Nvptx || self.opts.target == TargetKind::Amdgpu {
                        if !f.attrs.is_gpu {
                            continue;
                        }
                    }
                    fns_ir.push_str(&self.emit_fn(f)?);
                }
                TopItem::Impl(imp) => {
                    for m in &imp.methods {
                        if m.type_params.is_empty() {
                            if self.opts.target == TargetKind::Nvptx || self.opts.target == TargetKind::Amdgpu {
                                if !m.attrs.is_gpu {
                                    continue;
                                }
                            }
                            fns_ir.push_str(&self.emit_fn(m)?);
                        }
                    }
                }
                _ => {}
            }
        }

        // Append math intrinsics if native
        if self.opts.target == TargetKind::Native {
            self.out.push_str("declare double @sqrt(double)\n");
            self.out.push_str("declare float @sqrtf(float)\n");
            self.out.push_str("declare double @sin(double)\n");
            self.out.push_str("declare double @cos(double)\n");
            self.out.push_str("declare double @fabs(double)\n");
            self.out.push_str("declare float @llvm.fma.f32(float, float, float)\n");
            self.out.push_str("declare double @llvm.fma.f64(double, double, double)\n\n");
        }

        let mut full = String::new();
        full.push_str(&self.out);
        full.push_str(&self.globals);
        if !self.globals.is_empty() {
            full.push('\n');
        }
        full.push_str(&fns_ir);

        // C header for --lib
        let mut hdr = String::from("#ifndef PRAN_EXPORT_H\n#define PRAN_EXPORT_H\n#include <stdint.h>\n#include <stddef.h>\n\n#ifdef __cplusplus\nextern \"C\" {\n#endif\n\n");
        for line in &self.exported_headers {
            hdr.push_str(line);
            hdr.push('\n');
        }
        hdr.push_str("\n#ifdef __cplusplus\n}\n#endif\n#endif\n");

        Ok((full, hdr))
    }

    fn emit_runtime_decls(&mut self) {
        let decls = [
            "declare i64 @pran_bucket_mark()",
            "declare i64 @pran_bucket_top()",
            "declare i64 @pran_bucket_used_bytes()",
            "declare i64 @pran_bucket_peak_bytes()",
            "declare void @pran_bucket_reset(i64)",
            "declare ptr @pran_bucket_alloc(i64)",
            "declare void @pran_bucket_set_dev_poison(i32)",
            "declare void @pran_replay_assert(i32, ptr, i64, i64)",
            "declare ptr @pran_alloc_aligned(i64, i64)",
            "declare void @pran_free_aligned(ptr)",
            "declare ptr @pran_slab_alloc(i64, i64)",
            "declare void @pran_slab_free(ptr)",
            "declare ptr @pran_ring_new(i64, i64)",
            "declare i32 @pran_ring_push(ptr, ptr)",
            "declare i64 @pran_ring_len(ptr)",
            "declare ptr @pran_ring_get(ptr, i64)",
            "declare void @pran_ring_free(ptr)",
            "declare double @pran_simd_reduce_sum_f32(ptr, i64)",
            "declare double @pran_simd_reduce_sum_f64(ptr, i64)",
            "declare i64 @pran_dev_hash_bytes(ptr, i64)",
            "declare void @pran_dev_check_readonly(ptr, ptr, i64, i64)",
            "declare void @pran_dev_check_no_alias(ptr, ptr, i64, ptr, i64)",
            "declare ptr @pran_fs_read_to_string(ptr)",
            "declare void @pran_init_args(i32, ptr)",
            "declare i64 @pran_argc()",
            "declare ptr @pran_argv(i64)",
            "declare i64 @pran_file_size(ptr)",
            "declare i64 @pran_read_file_bytes(ptr, ptr, i64)",
            "declare double @pran_json_get_f64(ptr, ptr)",
            "declare i64 @pran_json_get_i64(ptr, ptr)",
            "declare i64 @pran_clock_ns()",
            "declare void @pran_sleep_us(i64)",
            "declare void @pran_panic_err(ptr)",
            "declare void @pran_bounds_panic(i64, i64)",
            "declare void @pran_print_str(ptr)",
            "declare void @pran_print_i64(i64)",
            "declare void @pran_print_u32(i32)",
            "declare void @pran_print_f32(float)",
            "declare void @pran_print_f64(double)",
            "declare void @pran_print_bool(i32)",
            "declare void @pran_print_nl()",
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
            "declare i64 @pran_atomic_load_acq(ptr)",
            "declare void @pran_atomic_store_rel(ptr, i64)",
            "declare void @pran_cpu_pause()",
            "declare i64 @pran_thread_spawn(ptr, ptr)",
            "declare i64 @pran_thread_spawn_owned(ptr, ptr)",
            "declare i64 @pran_thread_join(i64)",
            "declare void @pran_sort_i64(ptr, i64)",
            "declare i32 @pran_http_start(i32, ptr)",
            "declare void @pran_http_stop()",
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
            "declare i64 @pran_fs_write_string(ptr, ptr, i64)",
            "declare i64 @pran_fs_append_string(ptr, ptr, i64)",
            "declare i64 @pran_fs_exists(ptr)",
            "declare i64 @pran_fs_remove(ptr)",
            "declare i64 @pran_fs_mkdir(ptr)",
            "declare ptr @pran_env_get(ptr)",
            "declare i64 @pran_env_has(ptr)",
            "declare i64 @pran_env_cwd(ptr, i64)",
            "declare void @pran_process_exit(i64)",
            "declare i64 @pran_process_exec(ptr)",
            "declare void @pran_eprint_str(ptr)",
            "declare void @pran_eprint_nl()",
            "declare void @pran_stdout_flush()",
            "declare i64 @pran_stdin_read_line(ptr, i64)",
            "declare i64 @pran_str_len(ptr)",
            "declare i64 @pran_str_eq(ptr, ptr)",
            "declare i64 @pran_i64_to_str(i64, ptr, i64)",
            "declare ptr @pran_mutex_new()",
            "declare void @pran_mutex_lock(ptr)",
            "declare void @pran_mutex_unlock(ptr)",
            "declare void @pran_mutex_destroy(ptr)",
            "declare i64 @pran_atomic_fetch_add(ptr, i64)",
            "declare void @pran_mem_copy(ptr, ptr, i64)",
            "declare void @pran_mem_zero(ptr, i64)",
            "declare i64 @pran_mem_eq(ptr, ptr, i64)",
            "declare double @pran_math_pow(double, double)",
            "declare double @pran_math_exp(double)",
            "declare double @pran_math_log(double)",
            "declare double @pran_math_floor(double)",
            "declare double @pran_math_ceil(double)",
            "declare i64 @pran_rand_os_seed()",
        ];
        for d in decls {
            self.out.push_str(d);
            self.out.push('\n');
        }
        self.out.push('\n');
    }

    fn lower_type(&self, ty: &Type) -> ValType {
        match ty {
            Type::Named(n, args) => match n.as_str() {
                "void" => ValType::Void,
                "bool" => ValType::I1,
                "i8" | "u8" | "char" | "i16" | "u16" | "i32" | "u32" => ValType::I32,
                "i64" | "u64" | "usize" | "isize" => ValType::I64,
                "f32" => ValType::F32,
                "f64" => ValType::F64,
                "str" | "String" | "ptr" => ValType::Ptr,
                "Slice" => {
                    let inner = args
                        .first()
                        .and_then(|a| a.base_name())
                        .unwrap_or("f32")
                        .to_string();
                    ValType::Slice(inner)
                }
                "Slab" | "Bucket" => {
                    if let Some(a) = args.first().and_then(|a| a.base_name()) {
                        if let Some(sd) = self.structs.get(a) {
                            if sd.is_soa {
                                return ValType::SoaSlab(a.to_string());
                            }
                        }
                        return ValType::Slice(a.to_string());
                    }
                    ValType::Ptr
                }
                other => {
                    if self.structs.contains_key(other) {
                        ValType::Struct(other.to_string())
                    } else if self.enums.contains_key(other) {
                        ValType::Enum(other.to_string())
                    } else if other == "Error" {
                        ValType::Ptr
                    } else {
                        ValType::I64
                    }
                }
            },
            Type::Array(_, _) => ValType::Ptr,
            Type::Option(inner) => ValType::Opt(Box::new(self.lower_type(inner))),
            Type::Result(ok, _) => ValType::Res(Box::new(self.lower_type(ok))),
            Type::Leftover(inner) => self.lower_type(inner),
        }
    }

    fn c_type(vt: &ValType) -> &'static str {
        match vt {
            ValType::I1 => "int",
            ValType::I32 => "int32_t",
            ValType::I64 => "int64_t",
            ValType::F32 => "float",
            ValType::F64 => "double",
            ValType::Ptr => "void*",
            ValType::Void => "void",
            _ => "int64_t",
        }
    }

    fn next_tmp(&mut self) -> String {
        let t = format!("%t{}", self.tmp_count);
        self.tmp_count += 1;
        t
    }

    fn next_lbl(&mut self, prefix: &str) -> String {
        let l = format!("{}_{}", prefix, self.lbl_count);
        self.lbl_count += 1;
        l
    }

    fn intern_str(&mut self, s: &str) -> (String, usize) {
        let id = self.str_count;
        self.str_count += 1;
        let name = format!("@.str.{}", id);
        let mut escaped = String::new();
        let bytes = s.as_bytes();
        for &b in bytes {
            if b >= 32 && b < 127 && b != b'"' && b != b'\\' {
                escaped.push(b as char);
            } else {
                escaped.push_str(&format!("\\{:02X}", b));
            }
        }
        escaped.push_str("\\00");
        let len = bytes.len() + 1;
        self.globals.push_str(&format!(
            "{} = private unnamed_addr constant [{} x i8] c\"{}\", align 1\n",
            name, len, escaped
        ));
        (name, len)
    }

    fn emit_alloca(&mut self, ty_llvm: &str) -> String {
        let p = self.next_tmp();
        if self.opts.target == TargetKind::Amdgpu {
            let raw = self.next_tmp();
            self.entry_allocas
                .push_str(&format!("  {} = alloca {}, addrspace(5)\n", raw, ty_llvm));
            self.entry_allocas.push_str(&format!(
                "  {} = addrspacecast ptr addrspace(5) {} to ptr\n",
                p, raw
            ));
        } else {
            self.entry_allocas
                .push_str(&format!("  {} = alloca {}\n", p, ty_llvm));
        }
        p
    }

    fn block_uses_bucket(blk: &Block) -> bool {
        fn expr_uses(e: &Expr) -> bool {
            match e {
                Expr::Ident(n, _) => n == "Bucket" || n == "checkpoint" || n == "rollback",
                Expr::Call { callee, args, .. } => {
                    if let Expr::Ident(n, _) = callee.as_ref() {
                        if n == "Bucket"
                            || n.starts_with("Bucket__")
                            || n == "checkpoint"
                            || n == "rollback"
                            || n == "pran_bucket_alloc"
                            || n == "pran_bucket_mark"
                            || n == "pran_bucket_reset"
                        {
                            return true;
                        }
                    }
                    if let Expr::Field { field, .. } = callee.as_ref() {
                        if field == "checkpoint" || field == "rollback" {
                            return true;
                        }
                    }
                    expr_uses(callee) || args.iter().any(|a| expr_uses(&a.expr))
                }
                Expr::Block(b) => LlvmCodegen::block_uses_bucket(b),
                Expr::If {
                    cond,
                    then_blk,
                    else_expr,
                    ..
                } => {
                    expr_uses(cond)
                        || LlvmCodegen::block_uses_bucket(then_blk)
                        || else_expr.as_ref().is_some_and(|x| expr_uses(x))
                }
                Expr::While { cond, body, .. } => {
                    expr_uses(cond) || LlvmCodegen::block_uses_bucket(body)
                }
                Expr::For { body, .. } | Expr::Loop { body, .. } => {
                    LlvmCodegen::block_uses_bucket(body)
                }
                Expr::Binary { lhs, rhs, .. } => expr_uses(lhs) || expr_uses(rhs),
                Expr::Assign { target, value, .. } => expr_uses(target) || expr_uses(value),
                _ => false,
            }
        }
        for s in &blk.stmts {
            let hit = match s {
                Stmt::Let { expr, .. }
                | Stmt::Var { expr, .. }
                | Stmt::Defer { expr, .. }
                | Stmt::Expr { expr, .. } => expr_uses(expr),
                Stmt::Return { expr: Some(e), .. } | Stmt::Break { expr: Some(e), .. } => {
                    expr_uses(e)
                }
                _ => false,
            };
            if hit {
                return true;
            }
        }
        blk.tail.as_ref().is_some_and(|t| expr_uses(t))
    }

    fn emit_fn(&mut self, f: &FnDecl) -> Result<String, String> {
        self.locals.clear();
        self.local_lens.clear();
        self.soa_cols.clear();
        self.entry_allocas.clear();
        self.body_ir.clear();
        self.defers.clear();
        self.terminated = false;
        self.cur_fn_name = f.name.clone();
        self.cur_is_replay = f.attrs.is_replay;
        self.cur_is_gpu = f.attrs.is_gpu;
        self.cur_is_checkfree = f.attrs.is_checkfree;
        self.cur_fast_math = self.opts.fast_math || f.attrs.is_fastmath;
        self.cur_gc_roots = 0;

        let is_main = f.name == "main" && self.opts.target == TargetKind::Native && !self.opts.is_lib;
        let ret_vt = if is_main {
            ValType::I32
        } else {
            self.lower_type(&f.ret_ty)
        };
        self.cur_ret = ret_vt.clone();

        let mut param_strs = Vec::new();
        let mut param_vts = Vec::new();
        for (i, p) in f.params.iter().enumerate() {
            let vt = if matches!(&p.ty, Type::Named(n, _) if n == "Self") {
                ValType::Struct(f.owner_type.clone().unwrap_or_default())
            } else {
                self.lower_type(&p.ty)
            };
            let is_noalias = f.kind == FnKind::Pfun && matches!(vt, ValType::Ptr | ValType::Slice(_));
            match &vt {
                ValType::Slice(_) => {
                    param_strs.push(format!(
                        "ptr{} %p{}_ptr, i64 %p{}_len",
                        if is_noalias && self.opts.target == TargetKind::Native {
                            " noalias"
                        } else {
                            ""
                        },
                        i,
                        i
                    ));
                }
                _ => {
                    param_strs.push(format!(
                        "{}{} %p{}",
                        vt.llvm(),
                        if is_noalias && self.opts.target == TargetKind::Native {
                            " noalias"
                        } else {
                            ""
                        },
                        i
                    ));
                }
            }
            param_vts.push(vt);
        }

        // Export C header entry if --lib and pub
        if self.opts.is_lib && (f.is_pub || f.attrs.is_export_c) {
            let cparams: Vec<String> = f
                .params
                .iter()
                .zip(param_vts.iter())
                .map(|(p, vt)| format!("{} {}", Self::c_type(vt), p.name))
                .collect();
            self.exported_headers.push(format!(
                "{} {}({});",
                Self::c_type(&ret_vt),
                f.name,
                if cparams.is_empty() {
                    "void".to_string()
                } else {
                    cparams.join(", ")
                }
            ));
        }

        // Calling convention / attributes
        let cc = if self.opts.target == TargetKind::Nvptx && f.attrs.is_gpu {
            "ptx_kernel "
        } else if self.opts.target == TargetKind::Amdgpu && f.attrs.is_gpu {
            "amdgpu_kernel "
        } else {
            ""
        };
        let wasm_attr = if self.opts.target == TargetKind::Wasm && (f.is_pub || f.attrs.is_wasm || f.attrs.is_export_c) {
            format!(" \"wasm-export-name\"=\"{}\"", f.name)
        } else {
            String::new()
        };
        let inline_attr = if f.attrs.is_inline {
            " alwaysinline"
        } else {
            ""
        };

        let mut header = if is_main && param_strs.is_empty() {
            format!(
                "define {}{} @main(i32 %argc, ptr %argv){} {{\nentry:\n  call void @pran_init_args(i32 %argc, ptr %argv)\n",
                cc,
                ret_vt.llvm(),
                if !wasm_attr.is_empty() || !inline_attr.is_empty() {
                    format!(" #{}{}", self.lbl_count, "")
                } else {
                    String::new()
                }
            )
        } else {
            format!(
                "define {}{} @{}({}){} {{\nentry:\n",
                cc,
                ret_vt.llvm(),
                f.name,
                param_strs.join(", "),
                if !wasm_attr.is_empty() || !inline_attr.is_empty() {
                    format!(" #{}{}", self.lbl_count, "")
                } else {
                    String::new()
                }
            )
        };
        let attr_idx = if !wasm_attr.is_empty() || !inline_attr.is_empty() {
            let id = self.lbl_count;
            self.lbl_count += 1;
            Some(id)
        } else {
            None
        };

        // Enable dev poison on main() entry when --dev
        if is_main && self.opts.dev && self.opts.target == TargetKind::Native {
            self.body_ir
                .push_str("  call void @pran_bucket_set_dev_poison(i32 1)\n");
        }

        // Bind parameters to entry allocas
        for (i, (p, vt)) in f.params.iter().zip(param_vts.into_iter()).enumerate() {
            match &vt {
                ValType::Slice(_) => {
                    let ptr_a = self.emit_alloca("ptr");
                    let len_a = self.emit_alloca("i64");
                    self.body_ir
                        .push_str(&format!("  store ptr %p{}_ptr, ptr {}\n", i, ptr_a));
                    self.body_ir
                        .push_str(&format!("  store i64 %p{}_len, ptr {}\n", i, len_a));
                    self.locals.insert(p.name.clone(), (ptr_a, vt));
                    self.local_lens.insert(p.name.clone(), len_a);
                }
                _ => {
                    let a = self.emit_alloca(&vt.llvm());
                    self.body_ir
                        .push_str(&format!("  store {} %p{}, ptr {}\n", vt.llvm(), i, a));
                    self.locals.insert(p.name.clone(), (a, vt));
                }
            }
        }

        // 0 ns pfun Compile-Time Memory Filter:
        // NEVER emit pran_pfun_detach/reattach.
        // Emit pran_bucket_mark/reset ONLY if this pfun uses Bucket/checkpoint/rollback.
        let needs_bucket_scope = self.opts.target == TargetKind::Native
            && f.kind == FnKind::Pfun
            && Self::block_uses_bucket(&f.body);
        let mark_var = if needs_bucket_scope {
            let mv = self.next_tmp();
            self.body_ir
                .push_str(&format!("  {} = call i64 @pran_bucket_mark()\n", mv));
            Some(mv)
        } else {
            None
        };

        let tail_val = self.emit_block(&f.body)?;

        if !self.terminated {
            self.emit_defers()?;
            if self.cur_gc_roots > 0 && !self.opts.no_gc && self.opts.target == TargetKind::Native {
                self.body_ir.push_str(&format!(
                    "  call void @pran_gc_pop_roots(i64 {})\n",
                    self.cur_gc_roots
                ));
            }
            if let Some(ref mv) = mark_var {
                self.body_ir
                    .push_str(&format!("  call void @pran_bucket_reset(i64 {})\n", mv));
            }
            if is_main {
                self.body_ir.push_str("  ret i32 0\n");
            } else if ret_vt.llvm() == "void" {
                self.body_ir.push_str("  ret void\n");
            } else if let Some((v, vt)) = tail_val {
                let cv = self.coerce(&v, &vt, &ret_vt);
                self.body_ir
                    .push_str(&format!("  ret {} {}\n", ret_vt.llvm(), cv));
            } else {
                self.body_ir.push_str(&format!(
                    "  ret {} {}\n",
                    ret_vt.llvm(),
                    self.zero_lit(&ret_vt)
                ));
            }
        }

        header.push_str(&self.entry_allocas);
        header.push_str(&self.body_ir);
        header.push_str("}\n");
        if let Some(id) = attr_idx {
            header.push_str(&format!(
                "attributes #{} = {{ nounwind{}{} }}\n",
                id, inline_attr, wasm_attr
            ));
        }
        header.push('\n');
        Ok(header)
    }

    fn zero_lit(&self, vt: &ValType) -> &'static str {
        match vt {
            ValType::I1 | ValType::I32 | ValType::I64 => "0",
            ValType::F32 | ValType::F64 => "0.0",
            ValType::Ptr => "null",
            _ => "zeroinitializer",
        }
    }

    fn coerce(&mut self, val: &str, from: &ValType, to: &ValType) -> String {
        if from.llvm() == to.llvm() {
            return val.to_string();
        }
        let t = self.next_tmp();
        match (from, to) {
            (ValType::I32, ValType::I64) => {
                self.body_ir
                    .push_str(&format!("  {} = sext i32 {} to i64\n", t, val));
                t
            }
            (ValType::I64, ValType::I32) => {
                self.body_ir
                    .push_str(&format!("  {} = trunc i64 {} to i32\n", t, val));
                t
            }
            (ValType::I1, ValType::I32) => {
                self.body_ir
                    .push_str(&format!("  {} = zext i1 {} to i32\n", t, val));
                t
            }
            (ValType::I1, ValType::I64) => {
                self.body_ir
                    .push_str(&format!("  {} = zext i1 {} to i64\n", t, val));
                t
            }
            (ValType::I32, ValType::I1) => {
                self.body_ir
                    .push_str(&format!("  {} = icmp ne i32 {}, 0\n", t, val));
                t
            }
            (ValType::I64, ValType::I1) => {
                self.body_ir
                    .push_str(&format!("  {} = icmp ne i64 {}, 0\n", t, val));
                t
            }
            (ValType::I32, ValType::F32) => {
                self.body_ir
                    .push_str(&format!("  {} = sitofp i32 {} to float\n", t, val));
                t
            }
            (ValType::I64, ValType::F32) => {
                self.body_ir
                    .push_str(&format!("  {} = sitofp i64 {} to float\n", t, val));
                t
            }
            (ValType::I32, ValType::F64) => {
                self.body_ir
                    .push_str(&format!("  {} = sitofp i32 {} to double\n", t, val));
                t
            }
            (ValType::I64, ValType::F64) => {
                self.body_ir
                    .push_str(&format!("  {} = sitofp i64 {} to double\n", t, val));
                t
            }
            (ValType::F32, ValType::F64) => {
                self.body_ir
                    .push_str(&format!("  {} = fpext float {} to double\n", t, val));
                t
            }
            (ValType::F64, ValType::F32) => {
                self.body_ir
                    .push_str(&format!("  {} = fptrunc double {} to float\n", t, val));
                t
            }
            (ValType::F32, ValType::I32) => {
                self.body_ir
                    .push_str(&format!("  {} = fptosi float {} to i32\n", t, val));
                t
            }
            (ValType::F32, ValType::I64) => {
                self.body_ir
                    .push_str(&format!("  {} = fptosi float {} to i64\n", t, val));
                t
            }
            (ValType::F64, ValType::I32) => {
                self.body_ir
                    .push_str(&format!("  {} = fptosi double {} to i32\n", t, val));
                t
            }
            (ValType::F64, ValType::I64) => {
                self.body_ir
                    .push_str(&format!("  {} = fptosi double {} to i64\n", t, val));
                t
            }
            (ValType::Ptr, ValType::I64) => {
                self.body_ir
                    .push_str(&format!("  {} = ptrtoint ptr {} to i64\n", t, val));
                t
            }
            (ValType::I64, ValType::Ptr) => {
                self.body_ir
                    .push_str(&format!("  {} = inttoptr i64 {} to ptr\n", t, val));
                t
            }
            (ValType::I32, ValType::Ptr) => {
                let z = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = sext i32 {} to i64\n", z, val));
                self.body_ir
                    .push_str(&format!("  {} = inttoptr i64 {} to ptr\n", t, z));
                t
            }
            (ValType::Opt(_), _) | (ValType::Res(_), _) if matches!(to, ValType::I64) => {
                self.body_ir
                    .push_str(&format!("  {} = extractvalue {{ i1, i64 }} {}, 1\n", t, val));
                t
            }
            (ValType::I64, ValType::Opt(_)) | (ValType::I64, ValType::Res(_)) => {
                let s1 = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = insertvalue {{ i1, i64 }} undef, i1 true, 0\n", s1));
                self.body_ir
                    .push_str(&format!("  {} = insertvalue {{ i1, i64 }} {}, i64 {}, 1\n", t, s1, val));
                t
            }
            (_, ValType::Opt(_)) | (_, ValType::Res(_)) => {
                let iv = self.coerce(val, from, &ValType::I64);
                let s1 = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = insertvalue {{ i1, i64 }} undef, i1 true, 0\n", s1));
                self.body_ir
                    .push_str(&format!("  {} = insertvalue {{ i1, i64 }} {}, i64 {}, 1\n", t, s1, iv));
                t
            }
            (ValType::Opt(inner), _) | (ValType::Res(inner), _) if to.llvm() == inner.llvm() => {
                let raw = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = extractvalue {{ i1, i64 }} {}, 1\n", raw, val));
                self.coerce(&raw, &ValType::I64, to)
            }
            _ => val.to_string(),
        }
    }

    fn emit_defers(&mut self) -> Result<(), String> {
        let defs: Vec<Expr> = self.defers.iter().rev().cloned().collect();
        for d in defs {
            let _ = self.emit_expr(&d)?;
        }
        Ok(())
    }

    fn emit_block(&mut self, blk: &Block) -> Result<Option<(String, ValType)>, String> {
        let defer_base = self.defers.len();
        let saved_locals = self.locals.clone();
        for s in &blk.stmts {
            if self.terminated {
                break;
            }
            self.emit_stmt(s)?;
        }
        let mut tail = None;
        if !self.terminated {
            if let Some(t) = &blk.tail {
                tail = Some(self.emit_expr(t)?);
            }
        }
        self.locals = saved_locals;
        self.defers.truncate(defer_base);
        Ok(tail)
    }

    fn emit_stmt(&mut self, stmt: &Stmt) -> Result<(), String> {
        match stmt {
            Stmt::Let { name, ty, expr, .. } | Stmt::Var { name, ty, expr, .. } => {
                // Special case: Slab[SoaStruct](n)
                if let Expr::Call {
                    callee,
                    type_args,
                    args,
                    ..
                } = expr
                {
                    if let Expr::Ident(cn, _) = callee.as_ref() {
                        if (cn == "Slab" || cn == "Bucket") && type_args.len() == 1 {
                            let elem_name = type_args[0].base_name().unwrap_or("f32").to_string();
                            let elem_vt = self.lower_type(&type_args[0]);
                            let (len_v, len_vt) = self.emit_expr(&args[0].expr)?;
                            let len64 = self.coerce(&len_v, &len_vt, &ValType::I64);
                            let len_a = self.emit_alloca("i64");
                            self.body_ir
                                .push_str(&format!("  store i64 {}, ptr {}\n", len64, len_a));
                            self.local_lens.insert(name.clone(), len_a);

                            if let Some(sd) = self.structs.get(&elem_name).cloned() {
                                if sd.is_soa {
                                    let mut col_map = HashMap::new();
                                    for field in &sd.fields {
                                        let fvt = self.lower_type(&field.ty);
                                        let ebytes = fvt.elem_bytes();
                                        let cptr = self.next_tmp();
                                        if cn == "Bucket" {
                                            let sz = self.next_tmp();
                                            self.body_ir.push_str(&format!(
                                                "  {} = mul i64 {}, {}\n",
                                                sz, len64, ebytes
                                            ));
                                            self.body_ir.push_str(&format!(
                                                "  {} = call ptr @pran_bucket_alloc(i64 {})\n",
                                                cptr, sz
                                            ));
                                        } else {
                                            self.body_ir.push_str(&format!(
                                                "  {} = call ptr @pran_slab_alloc(i64 {}, i64 {})\n",
                                                cptr, ebytes, len64
                                            ));
                                        }
                                        let ca = self.emit_alloca("ptr");
                                        self.body_ir
                                            .push_str(&format!("  store ptr {}, ptr {}\n", cptr, ca));
                                        col_map.insert(field.name.clone(), ca);
                                    }
                                    self.soa_cols
                                        .insert(name.clone(), (elem_name.clone(), col_map));
                                    let dummy_a = self.emit_alloca("ptr");
                                    self.locals
                                        .insert(name.clone(), (dummy_a, ValType::SoaSlab(elem_name)));
                                    return Ok(());
                                }
                            }

                            let ebytes = elem_vt.elem_bytes();
                            let ptr = self.next_tmp();
                            if cn == "Bucket" {
                                let sz = self.next_tmp();
                                self.body_ir
                                    .push_str(&format!("  {} = mul i64 {}, {}\n", sz, len64, ebytes));
                                self.body_ir.push_str(&format!(
                                    "  {} = call ptr @pran_bucket_alloc(i64 {})\n",
                                    ptr, sz
                                ));
                            } else {
                                self.body_ir.push_str(&format!(
                                    "  {} = call ptr @pran_slab_alloc(i64 {}, i64 {})\n",
                                    ptr, ebytes, len64
                                ));
                            }
                            let a = self.emit_alloca("ptr");
                            self.body_ir
                                .push_str(&format!("  store ptr {}, ptr {}\n", ptr, a));
                            self.locals
                                .insert(name.clone(), (a, ValType::Slice(elem_name)));
                            return Ok(());
                        }
                    }
                }

                let (val, vt) = self.emit_expr(expr)?;
                let final_vt = ty
                    .as_ref()
                    .map(|t| self.lower_type(t))
                    .unwrap_or_else(|| vt.clone());
                let cv = self.coerce(&val, &vt, &final_vt);
                let a = self.emit_alloca(&final_vt.llvm());
                self.body_ir
                    .push_str(&format!("  store {} {}, ptr {}\n", final_vt.llvm(), cv, a));
                if !self.opts.no_gc
                    && self.opts.target == TargetKind::Native
                    && matches!(final_vt, ValType::Ptr)
                    && Self::is_gc_alloc_expr(expr)
                {
                    self.body_ir
                        .push_str(&format!("  call void @pran_gc_push_root(ptr {})\n", a));
                    self.cur_gc_roots += 1;
                }
                self.locals.insert(name.clone(), (a, final_vt));
                Ok(())
            }
            Stmt::Defer { expr, .. } => {
                self.defers.push(expr.clone());
                Ok(())
            }
            Stmt::Return { expr, .. } => {
                self.emit_defers()?;
                if self.cur_gc_roots > 0 && !self.opts.no_gc && self.opts.target == TargetKind::Native {
                    self.body_ir.push_str(&format!(
                        "  call void @pran_gc_pop_roots(i64 {})\n",
                        self.cur_gc_roots
                    ));
                }
                if let Some(e) = expr {
                    let (v, vt) = self.emit_expr(e)?;
                    let cv = self.coerce(&v, &vt, &self.cur_ret.clone());
                    self.body_ir
                        .push_str(&format!("  ret {} {}\n", self.cur_ret.llvm(), cv));
                } else if self.cur_ret.llvm() == "void" {
                    self.body_ir.push_str("  ret void\n");
                } else {
                    self.body_ir.push_str(&format!(
                        "  ret {} {}\n",
                        self.cur_ret.llvm(),
                        self.zero_lit(&self.cur_ret)
                    ));
                }
                self.terminated = true;
                Ok(())
            }
            Stmt::Break { .. } => {
                if let Some(lbl) = self.loop_break_lbls.last().cloned() {
                    self.body_ir.push_str(&format!("  br label %{}\n", lbl));
                    self.terminated = true;
                }
                Ok(())
            }
            Stmt::Continue { .. } => {
                if let Some(lbl) = self.loop_cont_lbls.last().cloned() {
                    self.body_ir.push_str(&format!("  br label %{}\n", lbl));
                    self.terminated = true;
                }
                Ok(())
            }
            Stmt::Expr { expr, .. } => {
                let _ = self.emit_expr(expr)?;
                Ok(())
            }
        }
    }

    fn emit_expr(&mut self, expr: &Expr) -> Result<(String, ValType), String> {
        match expr {
            Expr::Int(n, suf, _) => match suf.as_deref() {
                Some("i32" | "u32") => Ok((n.to_string(), ValType::I32)),
                _ => Ok((n.to_string(), ValType::I64)),
            },
            Expr::Float(f, suf, _) => {
                if matches!(suf.as_deref(), Some("f32")) {
                    let f32v = *f as f32;
                    let bits = (f32v as f64).to_bits();
                    Ok((format!("0x{:016X}", bits), ValType::F32))
                } else {
                    Ok((format!("0x{:016X}", f.to_bits()), ValType::F64))
                }
            }
            Expr::Bool(b, _) => Ok((if *b { "true" } else { "false" }.to_string(), ValType::I1)),
            Expr::Char(c, _) => Ok(((*c as i32).to_string(), ValType::I32)),
            Expr::Str(s, _) => {
                let (name, len) = self.intern_str(s);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!(
                    "  {} = getelementptr [{} x i8], ptr {}, i64 0, i64 0\n",
                    t, len, name
                ));
                Ok((t, ValType::Ptr))
            }
            Expr::InterpStr(parts, _) => {
                // Build via print calls only when inside println/print; here fallback to first literal
                let mut combined = String::new();
                for p in parts {
                    if let InterpPart::Lit(s) = p {
                        combined.push_str(s);
                    }
                }
                let (name, len) = self.intern_str(&combined);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!(
                    "  {} = getelementptr [{} x i8], ptr {}, i64 0, i64 0\n",
                    t, len, name
                ));
                Ok((t, ValType::Ptr))
            }
            Expr::Ident(name, _) => {
                if name == "None" {
                    return Ok(("{ i1 false, i64 0 }".to_string(), ValType::Opt(Box::new(ValType::I64))));
                }
                if let Some((alloca, vt)) = self.locals.get(name).cloned() {
                    if matches!(vt, ValType::Slice(_) | ValType::SoaSlab(_)) {
                        let p = self.next_tmp();
                        self.body_ir
                            .push_str(&format!("  {} = load ptr, ptr {}\n", p, alloca));
                        return Ok((p, vt));
                    }
                    let v = self.next_tmp();
                    self.body_ir
                        .push_str(&format!("  {} = load {}, ptr {}\n", v, vt.llvm(), alloca));
                    return Ok((v, vt));
                }
                if let Some((vt, iv, fv)) = self.consts.get(name).cloned() {
                    return if vt.is_float() {
                        Ok((format!("{:.10e}", fv), vt))
                    } else {
                        Ok((iv.to_string(), vt))
                    };
                }
                // Check unit enum variant
                for (_en, ed) in &self.enums {
                    if let Some((idx, vd)) = ed.variants.iter().enumerate().find(|(_, v)| &v.name == name) {
                        if vd.fields.is_empty() {
                            return Ok((
                                format!("{{ i64 {}, i64 0, i64 0 }}", idx),
                                ValType::Enum(ed.name.clone()),
                            ));
                        }
                    }
                }
                Ok(("0".to_string(), ValType::I64))
            }
            Expr::Path(segs, _) => {
                if segs.len() == 2 {
                    let (en, vn) = (&segs[0], &segs[1]);
                    if let Some(ed) = self.enums.get(en) {
                        if let Some((idx, _)) = ed.variants.iter().enumerate().find(|(_, v)| &v.name == vn) {
                            return Ok((
                                format!("{{ i64 {}, i64 0, i64 0 }}", idx),
                                ValType::Enum(en.clone()),
                            ));
                        }
                    }
                }
                Ok(("0".to_string(), ValType::I64))
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                if matches!(op, BinOp::And | BinOp::Or) {
                    let res_alloca = self.emit_alloca("i1");
                    let (lv, lt) = self.emit_expr(lhs)?;
                    let l1 = self.coerce(&lv, &lt, &ValType::I1);
                    let rhs_lbl = self.next_lbl("sc_rhs");
                    let short_lbl = self.next_lbl("sc_short");
                    let end_lbl = self.next_lbl("sc_end");
                    if *op == BinOp::And {
                        self.body_ir.push_str(&format!(
                            "  br i1 {}, label %{}, label %{}\n",
                            l1, rhs_lbl, short_lbl
                        ));
                    } else {
                        self.body_ir.push_str(&format!(
                            "  br i1 {}, label %{}, label %{}\n",
                            l1, short_lbl, rhs_lbl
                        ));
                    }
                    self.body_ir.push_str(&format!("{}:\n", short_lbl));
                    self.terminated = false;
                    let short_val = if *op == BinOp::And { "0" } else { "1" };
                    self.body_ir
                        .push_str(&format!("  store i1 {}, ptr {}\n", short_val, res_alloca));
                    self.body_ir.push_str(&format!("  br label %{}\n", end_lbl));

                    self.body_ir.push_str(&format!("{}:\n", rhs_lbl));
                    self.terminated = false;
                    let (rv, rt) = self.emit_expr(rhs)?;
                    let r1 = self.coerce(&rv, &rt, &ValType::I1);
                    if !self.terminated {
                        self.body_ir
                            .push_str(&format!("  store i1 {}, ptr {}\n", r1, res_alloca));
                        self.body_ir.push_str(&format!("  br label %{}\n", end_lbl));
                    }

                    self.body_ir.push_str(&format!("{}:\n", end_lbl));
                    self.terminated = false;
                    let out = self.next_tmp();
                    self.body_ir
                        .push_str(&format!("  {} = load i1, ptr {}\n", out, res_alloca));
                    Ok((out, ValType::I1))
                } else {
                    let (lv, lt) = self.emit_expr(lhs)?;
                    let (rv, rt) = self.emit_expr(rhs)?;
                    self.emit_binop(*op, &lv, &lt, &rv, &rt)
                }
            }
            Expr::Unary { op, expr, .. } => {
                let (v, vt) = self.emit_expr(expr)?;
                let t = self.next_tmp();
                match op {
                    UnOp::Neg => {
                        if vt.is_float() {
                            self.body_ir
                                .push_str(&format!("  {} = fneg {} {}\n", t, vt.llvm(), v));
                        } else {
                            self.body_ir
                                .push_str(&format!("  {} = sub {} 0, {}\n", t, vt.llvm(), v));
                        }
                        Ok((t, vt))
                    }
                    UnOp::Not => {
                        let b = self.coerce(&v, &vt, &ValType::I1);
                        self.body_ir
                            .push_str(&format!("  {} = xor i1 {}, true\n", t, b));
                        Ok((t, ValType::I1))
                    }
                    UnOp::BitNot => {
                        self.body_ir
                            .push_str(&format!("  {} = xor {} {}, -1\n", t, vt.llvm(), v));
                        Ok((t, vt))
                    }
                }
            }
            Expr::Cast { expr, ty, .. } => {
                let (v, vt) = self.emit_expr(expr)?;
                let to = self.lower_type(ty);
                let cv = self.coerce(&v, &vt, &to);
                Ok((cv, to))
            }
            Expr::Assign {
                op, target, value, ..
            } => {
                let (rv_raw, rt) = self.emit_expr(value)?;
                match target.as_ref() {
                    Expr::Ident(name, _) => {
                        let (alloca, vt) = self
                            .locals
                            .get(name)
                            .cloned()
                            .ok_or_else(|| format!("undefined variable '{}'", name))?;
                        let rv = self.coerce(&rv_raw, &rt, &vt);
                        let final_v = if *op == AssignOp::Assign {
                            rv
                        } else {
                            let cur = self.next_tmp();
                            self.body_ir.push_str(&format!(
                                "  {} = load {}, ptr {}\n",
                                cur,
                                vt.llvm(),
                                alloca
                            ));
                            let bop = Self::assign_to_bin(*op);
                            self.emit_binop(bop, &cur, &vt, &rv, &vt)?.0
                        };
                        self.body_ir.push_str(&format!(
                            "  store {} {}, ptr {}\n",
                            vt.llvm(),
                            final_v,
                            alloca
                        ));
                        Ok((final_v, vt))
                    }
                    Expr::Index { target: arr, index, .. } => {
                        let (aptr, avt) = self.emit_index_ptr(arr, index)?;
                        let rv = self.coerce(&rv_raw, &rt, &avt);
                        let final_v = if *op == AssignOp::Assign {
                            rv
                        } else {
                            let cur = self.next_tmp();
                            self.body_ir.push_str(&format!(
                                "  {} = load {}, ptr {}\n",
                                cur,
                                avt.llvm(),
                                aptr
                            ));
                            let bop = Self::assign_to_bin(*op);
                            self.emit_binop(bop, &cur, &avt, &rv, &avt)?.0
                        };
                        self.body_ir.push_str(&format!(
                            "  store {} {}, ptr {}\n",
                            avt.llvm(),
                            final_v,
                            aptr
                        ));
                        Ok((final_v, avt))
                    }
                    Expr::Field {
                        target: obj, field, ..
                    } => {
                        if let Expr::Ident(vname, _) = obj.as_ref() {
                            if let Some((alloca, ValType::Struct(sname))) =
                                self.locals.get(vname).cloned()
                            {
                                if let Some(sd) = self.structs.get(&sname).cloned() {
                                    if let Some((fidx, fd)) =
                                        sd.fields.iter().enumerate().find(|(_, f)| &f.name == field)
                                    {
                                        let fvt = self.lower_type(&fd.ty);
                                        let fp = self.next_tmp();
                                        self.body_ir.push_str(&format!(
                                            "  {} = getelementptr %struct.{}, ptr {}, i32 0, i32 {}\n",
                                            fp, sname, alloca, fidx
                                        ));
                                        let rv = self.coerce(&rv_raw, &rt, &fvt);
                                        let final_v = if *op == AssignOp::Assign {
                                            rv
                                        } else {
                                            let cur = self.next_tmp();
                                            self.body_ir.push_str(&format!(
                                                "  {} = load {}, ptr {}\n",
                                                cur,
                                                fvt.llvm(),
                                                fp
                                            ));
                                            let bop = Self::assign_to_bin(*op);
                                            self.emit_binop(bop, &cur, &fvt, &rv, &fvt)?.0
                                        };
                                        self.body_ir.push_str(&format!(
                                            "  store {} {}, ptr {}\n",
                                            fvt.llvm(),
                                            final_v,
                                            fp
                                        ));
                                        return Ok((final_v, fvt));
                                    }
                                }
                            }
                        }
                        Ok((rv_raw, rt))
                    }
                    _ => Ok((rv_raw, rt)),
                }
            }
            Expr::Index { target, index, .. } => {
                let (ptr, elem_vt) = self.emit_index_ptr(target, index)?;
                let v = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = load {}, ptr {}\n", v, elem_vt.llvm(), ptr));
                Ok((v, elem_vt))
            }
            Expr::Field { target, field, .. } => {
                // var.len for slice/slab
                if field == "len" {
                    if let Expr::Ident(vname, _) = target.as_ref() {
                        if let Some(la) = self.local_lens.get(vname).cloned() {
                            let v = self.next_tmp();
                            self.body_ir.push_str(&format!("  {} = load i64, ptr {}\n", v, la));
                            return Ok((v, ValType::I64));
                        }
                    }
                }
                // SoA column slice: world.x
                if let Expr::Ident(vname, _) = target.as_ref() {
                    if let Some((sname, cmap)) = self.soa_cols.get(vname).cloned() {
                        if let Some(ca) = cmap.get(field) {
                            let p = self.next_tmp();
                            self.body_ir.push_str(&format!("  {} = load ptr, ptr {}\n", p, ca));
                            let elem = self
                                .structs
                                .get(&sname)
                                .and_then(|sd| sd.fields.iter().find(|f| &f.name == field))
                                .and_then(|f| f.ty.base_name())
                                .unwrap_or("f32")
                                .to_string();
                            return Ok((p, ValType::Slice(elem)));
                        }
                    }
                }
                // Struct field read
                let (val, vt) = self.emit_expr(target)?;
                if let ValType::Struct(sname) = vt {
                    if let Some(sd) = self.structs.get(&sname).cloned() {
                        if let Some((fidx, fd)) =
                            sd.fields.iter().enumerate().find(|(_, f)| &f.name == field)
                        {
                            let fvt = self.lower_type(&fd.ty);
                            let t = self.next_tmp();
                            self.body_ir.push_str(&format!(
                                "  {} = extractvalue %struct.{} {}, {}\n",
                                t, sname, val, fidx
                            ));
                            return Ok((t, fvt));
                        }
                    }
                }
                Ok(("0".to_string(), ValType::I64))
            }
            Expr::StructLit { name, fields, .. } => {
                if let Some(sd) = self.structs.get(name).cloned() {
                    let mut cur = "undef".to_string();
                    for (fidx, fd) in sd.fields.iter().enumerate() {
                        let fvt = self.lower_type(&fd.ty);
                        let fv = if let Some((_, fexpr)) = fields.iter().find(|(k, _)| k == &fd.name)
                        {
                            let (v, vt) = self.emit_expr(fexpr)?;
                            self.coerce(&v, &vt, &fvt)
                        } else {
                            self.zero_lit(&fvt).to_string()
                        };
                        let nxt = self.next_tmp();
                        self.body_ir.push_str(&format!(
                            "  {} = insertvalue %struct.{} {}, {} {}, {}\n",
                            nxt, name, cur, fvt.llvm(), fv, fidx
                        ));
                        cur = nxt;
                    }
                    return Ok((cur, ValType::Struct(name.clone())));
                }
                Ok(("0".to_string(), ValType::I64))
            }
            Expr::ArrayLit { elems, .. } => {
                let n = elems.len().max(1);
                let mut evaluated: Vec<(String, ValType)> = Vec::with_capacity(elems.len());
                for e in elems {
                    evaluated.push(self.emit_expr(e)?);
                }
                let elem_vt = evaluated
                    .first()
                    .map(|(_, t)| match t {
                        ValType::F32 => ValType::F32,
                        ValType::F64 => ValType::F64,
                        ValType::Ptr => ValType::Ptr,
                        _ => ValType::I64,
                    })
                    .unwrap_or(ValType::I64);
                let elem_llvm = elem_vt.llvm();
                let arr_ptr = self.next_tmp();
                self.entry_allocas
                    .push_str(&format!("  {} = alloca [{} x {}]\n", arr_ptr, n, elem_llvm));
                for (idx, (v, vt)) in evaluated.iter().enumerate() {
                    let cv = self.coerce(v, vt, &elem_vt);
                    let gp = self.next_tmp();
                    self.body_ir.push_str(&format!(
                        "  {} = getelementptr {}, ptr {}, i64 {}\n",
                        gp, elem_llvm, arr_ptr, idx
                    ));
                    self.body_ir
                        .push_str(&format!("  store {} {}, ptr {}\n", elem_llvm, cv, gp));
                }
                Ok((arr_ptr, ValType::Ptr))
            }
            Expr::Block(b) => Ok(self.emit_block(b)?.unwrap_or(("0".to_string(), ValType::Void))),
            Expr::If {
                cond,
                then_blk,
                else_expr,
                ..
            } => self.emit_if(cond, then_blk, else_expr.as_deref()),
            Expr::While { cond, body, .. } => {
                let cond_lbl = self.next_lbl("while_cond");
                let body_lbl = self.next_lbl("while_body");
                let end_lbl = self.next_lbl("while_end");
                self.body_ir.push_str(&format!("  br label %{}\n", cond_lbl));
                self.body_ir.push_str(&format!("{}:\n", cond_lbl));
                self.terminated = false;
                let (cv, ct) = self.emit_expr(cond)?;
                let c1 = self.coerce(&cv, &ct, &ValType::I1);
                self.body_ir.push_str(&format!(
                    "  br i1 {}, label %{}, label %{}\n",
                    c1, body_lbl, end_lbl
                ));
                self.body_ir.push_str(&format!("{}:\n", body_lbl));
                self.terminated = false;
                self.loop_break_lbls.push(end_lbl.clone());
                self.loop_cont_lbls.push(cond_lbl.clone());
                let _ = self.emit_block(body)?;
                self.loop_break_lbls.pop();
                self.loop_cont_lbls.pop();
                if !self.terminated {
                    self.body_ir.push_str(&format!("  br label %{}\n", cond_lbl));
                }
                self.body_ir.push_str(&format!("{}:\n", end_lbl));
                self.terminated = false;
                Ok(("0".to_string(), ValType::Void))
            }
            Expr::Loop { body, .. } => {
                let body_lbl = self.next_lbl("loop_body");
                let end_lbl = self.next_lbl("loop_end");
                self.body_ir.push_str(&format!("  br label %{}\n", body_lbl));
                self.body_ir.push_str(&format!("{}:\n", body_lbl));
                self.terminated = false;
                self.loop_break_lbls.push(end_lbl.clone());
                self.loop_cont_lbls.push(body_lbl.clone());
                let _ = self.emit_block(body)?;
                self.loop_break_lbls.pop();
                self.loop_cont_lbls.pop();
                if !self.terminated {
                    self.body_ir.push_str(&format!("  br label %{}\n", body_lbl));
                }
                self.body_ir.push_str(&format!("{}:\n", end_lbl));
                self.terminated = false;
                Ok(("0".to_string(), ValType::Void))
            }
            Expr::For {
                var,
                start,
                end,
                inclusive,
                body,
                ..
            } => {
                let (sv, st) = self.emit_expr(start)?;
                let (ev, et) = self.emit_expr(end)?;
                let s64 = self.coerce(&sv, &st, &ValType::I64);
                let e64 = self.coerce(&ev, &et, &ValType::I64);
                let iv_a = self.emit_alloca("i64");
                self.body_ir
                    .push_str(&format!("  store i64 {}, ptr {}\n", s64, iv_a));
                let prev = self.locals.insert(var.clone(), (iv_a.clone(), ValType::I64));

                let cond_lbl = self.next_lbl("for_cond");
                let body_lbl = self.next_lbl("for_body");
                let step_lbl = self.next_lbl("for_step");
                let end_lbl = self.next_lbl("for_end");
                self.body_ir.push_str(&format!("  br label %{}\n", cond_lbl));
                self.body_ir.push_str(&format!("{}:\n", cond_lbl));
                self.terminated = false;
                let cur = self.next_tmp();
                let cmp = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = load i64, ptr {}\n", cur, iv_a));
                let pred = if *inclusive { "sle" } else { "slt" };
                self.body_ir
                    .push_str(&format!("  {} = icmp {} i64 {}, {}\n", cmp, pred, cur, e64));
                self.body_ir.push_str(&format!(
                    "  br i1 {}, label %{}, label %{}\n",
                    cmp, body_lbl, end_lbl
                ));

                self.body_ir.push_str(&format!("{}:\n", body_lbl));
                self.terminated = false;
                self.loop_break_lbls.push(end_lbl.clone());
                self.loop_cont_lbls.push(step_lbl.clone());
                let _ = self.emit_block(body)?;
                self.loop_break_lbls.pop();
                self.loop_cont_lbls.pop();
                if !self.terminated {
                    self.body_ir.push_str(&format!("  br label %{}\n", step_lbl));
                }

                self.body_ir.push_str(&format!("{}:\n", step_lbl));
                self.terminated = false;
                let cur2 = self.next_tmp();
                let nxt = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = load i64, ptr {}\n", cur2, iv_a));
                self.body_ir
                    .push_str(&format!("  {} = add i64 {}, 1\n", nxt, cur2));
                self.body_ir
                    .push_str(&format!("  store i64 {}, ptr {}\n", nxt, iv_a));
                self.body_ir.push_str(&format!("  br label %{}\n", cond_lbl));

                self.body_ir.push_str(&format!("{}:\n", end_lbl));
                self.terminated = false;
                if let Some(p) = prev {
                    self.locals.insert(var.clone(), p);
                } else {
                    self.locals.remove(var);
                }
                Ok(("0".to_string(), ValType::Void))
            }
            Expr::Match { expr, arms, .. } => self.emit_match(expr, arms),
            Expr::Try { expr, .. } => {
                let (v, vt) = self.emit_expr(expr)?;
                match vt {
                    ValType::Opt(inner) | ValType::Res(inner) => {
                        let ok = self.next_tmp();
                        let ok_lbl = self.next_lbl("try_ok");
                        let err_lbl = self.next_lbl("try_err");
                        self.body_ir.push_str(&format!(
                            "  {} = extractvalue {{ i1, i64 }} {}, 0\n",
                            ok, v
                        ));
                        self.body_ir.push_str(&format!(
                            "  br i1 {}, label %{}, label %{}\n",
                            ok, ok_lbl, err_lbl
                        ));
                        self.body_ir.push_str(&format!("{}:\n", err_lbl));
                        self.terminated = false;
                        self.body_ir.push_str(&format!(
                            "  ret {} {{ i1 false, i64 0 }}\n",
                            self.cur_ret.llvm()
                        ));
                        self.body_ir.push_str(&format!("{}:\n", ok_lbl));
                        self.terminated = false;
                        let raw = self.next_tmp();
                        self.body_ir.push_str(&format!(
                            "  {} = extractvalue {{ i1, i64 }} {}, 1\n",
                            raw, v
                        ));
                        let cv = self.coerce(&raw, &ValType::I64, &inner);
                        Ok((cv, *inner))
                    }
                    _ => Ok((v, vt)),
                }
            }
            Expr::Call {
                callee,
                type_args: _,
                args,
                ..
            } => self.emit_call(callee, args),
            _ => Ok(("0".to_string(), ValType::I64)),
        }
    }

    fn emit_if(
        &mut self,
        cond: &Expr,
        then_blk: &Block,
        else_expr: Option<&Expr>,
    ) -> Result<(String, ValType), String> {
        let (cv, ct) = self.emit_expr(cond)?;
        let c1 = self.coerce(&cv, &ct, &ValType::I1);
        let then_lbl = self.next_lbl("if_then");
        let else_lbl = self.next_lbl("if_else");
        let merge_lbl = self.next_lbl("if_merge");
        self.body_ir.push_str(&format!(
            "  br i1 {}, label %{}, label %{}\n",
            c1,
            then_lbl,
            if else_expr.is_some() {
                &else_lbl
            } else {
                &merge_lbl
            }
        ));

        self.body_ir.push_str(&format!("{}:\n", then_lbl));
        self.terminated = false;
        let tv = self.emit_block(then_blk)?;
        let then_term = self.terminated;
        let then_end = self.next_lbl("if_then_end");
        let _ = then_end;

        let mut ev = None;
        let mut else_term = false;
        if let Some(ee) = else_expr {
            let res_vt = tv
                .as_ref()
                .map(|(_, t)| t.clone())
                .unwrap_or(ValType::Void);
            let res_a = if res_vt.llvm() != "void" && !then_term {
                let a = self.emit_alloca(&res_vt.llvm());
                if let Some((v, vt)) = &tv {
                    let cv = self.coerce(v, vt, &res_vt);
                    self.body_ir
                        .push_str(&format!("  store {} {}, ptr {}\n", res_vt.llvm(), cv, a));
                }
                Some(a)
            } else {
                None
            };
            if !then_term {
                self.body_ir.push_str(&format!("  br label %{}\n", merge_lbl));
            }
            self.body_ir.push_str(&format!("{}:\n", else_lbl));
            self.terminated = false;
            let (e_val, e_vt) = self.emit_expr(ee)?;
            else_term = self.terminated;
            if let Some(ref a) = res_a {
                if !else_term {
                    let cv = self.coerce(&e_val, &e_vt, &res_vt);
                    self.body_ir
                        .push_str(&format!("  store {} {}, ptr {}\n", res_vt.llvm(), cv, a));
                }
            }
            if !else_term {
                self.body_ir.push_str(&format!("  br label %{}\n", merge_lbl));
            }
            ev = res_a.map(|a| (a, res_vt));
        } else if !then_term {
            self.body_ir.push_str(&format!("  br label %{}\n", merge_lbl));
        }

        if !then_term || !else_term || else_expr.is_none() {
            self.body_ir.push_str(&format!("{}:\n", merge_lbl));
            self.terminated = false;
        }
        if let Some((a, vt)) = ev {
            let r = self.next_tmp();
            self.body_ir
                .push_str(&format!("  {} = load {}, ptr {}\n", r, vt.llvm(), a));
            Ok((r, vt))
        } else {
            Ok(("0".to_string(), ValType::Void))
        }
    }

    fn emit_match(&mut self, scrut: &Expr, arms: &[MatchArm]) -> Result<(String, ValType), String> {
        let (sv, st) = self.emit_expr(scrut)?;
        let tag_val = match &st {
            ValType::Enum(_) => {
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = extractvalue {{ i64, i64, i64 }} {}, 0\n", t, sv));
                t
            }
            ValType::Opt(_) | ValType::Res(_) => {
                let t1 = self.next_tmp();
                let t64 = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = extractvalue {{ i1, i64 }} {}, 0\n", t1, sv));
                self.body_ir
                    .push_str(&format!("  {} = zext i1 {} to i64\n", t64, t1));
                t64
            }
            _ => self.coerce(&sv, &st, &ValType::I64),
        };

        let merge_lbl = self.next_lbl("match_end");
        let res_a = self.emit_alloca("i64");
        let mut res_vt = ValType::I64;

        for (i, arm) in arms.iter().enumerate() {
            let arm_lbl = self.next_lbl(&format!("arm{}", i));
            let next_lbl = if i + 1 < arms.len() {
                self.next_lbl(&format!("chk{}", i + 1))
            } else {
                merge_lbl.clone()
            };

            let match_cond: Option<String> = match &arm.pattern {
                Pattern::Wildcard | Pattern::Ident(_) => None,
                Pattern::Int(n) => {
                    let c = self.next_tmp();
                    self.body_ir
                        .push_str(&format!("  {} = icmp eq i64 {}, {}\n", c, tag_val, n));
                    Some(c)
                }
                Pattern::Bool(b) => {
                    let c = self.next_tmp();
                    self.body_ir.push_str(&format!(
                        "  {} = icmp eq i64 {}, {}\n",
                        c,
                        tag_val,
                        if *b { 1 } else { 0 }
                    ));
                    Some(c)
                }
                Pattern::Variant {
                    enum_name, variant, ..
                } => {
                    let wanted_tag = if variant == "Some" || variant == "Ok" {
                        1i64
                    } else if variant == "None" || variant == "Err" {
                        0i64
                    } else {
                        let en = enum_name.as_deref().or(match &st {
                            ValType::Enum(e) => Some(e.as_str()),
                            _ => None,
                        });
                        en.and_then(|e| self.enums.get(e))
                            .and_then(|ed| ed.variants.iter().position(|v| &v.name == variant))
                            .unwrap_or(0) as i64
                    };
                    let c = self.next_tmp();
                    self.body_ir
                        .push_str(&format!("  {} = icmp eq i64 {}, {}\n", c, tag_val, wanted_tag));
                    Some(c)
                }
                Pattern::Str(_) => None,
            };

            if let Some(c) = match_cond {
                self.body_ir.push_str(&format!(
                    "  br i1 {}, label %{}, label %{}\n",
                    c, arm_lbl, next_lbl
                ));
            } else {
                self.body_ir.push_str(&format!("  br label %{}\n", arm_lbl));
            }

            self.body_ir.push_str(&format!("{}:\n", arm_lbl));
            self.terminated = false;

            // Bind pattern variables
            if let Pattern::Variant { bindings, .. } = &arm.pattern {
                match &st {
                    ValType::Enum(_) => {
                        for (bi, bname) in bindings.iter().enumerate() {
                            if bi < 2 {
                                let pv = self.next_tmp();
                                self.body_ir.push_str(&format!(
                                    "  {} = extractvalue {{ i64, i64, i64 }} {}, {}\n",
                                    pv,
                                    sv,
                                    bi + 1
                                ));
                                let ba = self.emit_alloca("i64");
                                self.body_ir
                                    .push_str(&format!("  store i64 {}, ptr {}\n", pv, ba));
                                self.locals.insert(bname.clone(), (ba, ValType::I64));
                            }
                        }
                    }
                    ValType::Opt(inner) | ValType::Res(inner) => {
                        if let Some(bname) = bindings.first() {
                            let pv = self.next_tmp();
                            self.body_ir.push_str(&format!(
                                "  {} = extractvalue {{ i1, i64 }} {}, 1\n",
                                pv, sv
                            ));
                            let cv = self.coerce(&pv, &ValType::I64, inner);
                            let ba = self.emit_alloca(&inner.llvm());
                            self.body_ir.push_str(&format!(
                                "  store {} {}, ptr {}\n",
                                inner.llvm(),
                                cv,
                                ba
                            ));
                            self.locals.insert(bname.clone(), (ba, (**inner).clone()));
                        }
                    }
                    _ => {}
                }
            }

            let (av, at) = self.emit_expr(&arm.body)?;
            if !self.terminated {
                if at.llvm() != "void" {
                    let a64 = self.coerce(&av, &at, &ValType::I64);
                    self.body_ir
                        .push_str(&format!("  store i64 {}, ptr {}\n", a64, res_a));
                    res_vt = at;
                }
                self.body_ir.push_str(&format!("  br label %{}\n", merge_lbl));
            }
            if next_lbl != merge_lbl {
                self.body_ir.push_str(&format!("{}:\n", next_lbl));
                self.terminated = false;
            }
        }
        self.body_ir.push_str(&format!("{}:\n", merge_lbl));
        self.terminated = false;
        let out_raw = self.next_tmp();
        self.body_ir
            .push_str(&format!("  {} = load i64, ptr {}\n", out_raw, res_a));
        let cv = self.coerce(&out_raw, &ValType::I64, &res_vt);
        Ok((cv, res_vt))
    }

    fn is_gc_alloc_expr(expr: &Expr) -> bool {
        if let Expr::Call { callee, .. } = expr {
            if let Some(n) = Self::path_of(callee) {
                return n == "std.gc.alloc" || n == "pran_gc_alloc";
            }
        }
        false
    }

    fn emit_index_ptr(&mut self, arr: &Expr, index: &Expr) -> Result<(String, ValType), String> {
        let (iv, it) = self.emit_expr(index)?;
        let i64v = self.coerce(&iv, &it, &ValType::I64);

        // Helper closure-style length lookup for runtime bounds checking
        let len_alloca_opt: Option<String> = match arr {
            Expr::Ident(vname, _) => self.local_lens.get(vname).cloned(),
            Expr::Field { target, .. } => {
                if let Expr::Ident(vname, _) = target.as_ref() {
                    self.local_lens.get(vname).cloned()
                } else {
                    None
                }
            }
            _ => None,
        };

        if !self.cur_is_checkfree && !self.cur_is_gpu && self.opts.target == TargetKind::Native {
            if let Some(ref la) = len_alloca_opt {
                let len_v = self.next_tmp();
                let oob = self.next_tmp();
                let ok_lbl = self.next_lbl("bc_ok");
                let bad_lbl = self.next_lbl("bc_oob");
                self.body_ir
                    .push_str(&format!("  {} = load i64, ptr {}\n", len_v, la));
                self.body_ir.push_str(&format!(
                    "  {} = icmp uge i64 {}, {}\n",
                    oob, i64v, len_v
                ));
                self.body_ir.push_str(&format!(
                    "  br i1 {}, label %{}, label %{}\n",
                    oob, bad_lbl, ok_lbl
                ));
                self.body_ir.push_str(&format!("{}:\n", bad_lbl));
                self.body_ir.push_str(&format!(
                    "  call void @pran_bounds_panic(i64 {}, i64 {})\n  unreachable\n",
                    i64v, len_v
                ));
                self.body_ir.push_str(&format!("{}:\n", ok_lbl));
            }
        }

        // SoA indexing: world.x[i]
        if let Expr::Field { target, field, .. } = arr {
            if let Expr::Ident(vname, _) = target.as_ref() {
                if let Some((sname, cmap)) = self.soa_cols.get(vname).cloned() {
                    if let Some(ca) = cmap.get(field) {
                        let base = self.next_tmp();
                        self.body_ir
                            .push_str(&format!("  {} = load ptr, ptr {}\n", base, ca));
                        let elem_vt = self
                            .structs
                            .get(&sname)
                            .and_then(|sd| sd.fields.iter().find(|f| &f.name == field))
                            .map(|f| self.lower_type(&f.ty))
                            .unwrap_or(ValType::F32);
                        let p = self.next_tmp();
                        self.body_ir.push_str(&format!(
                            "  {} = getelementptr {}, ptr {}, i64 {}\n",
                            p,
                            elem_vt.llvm(),
                            base,
                            i64v
                        ));
                        return Ok((p, elem_vt));
                    }
                }
            }
        }

        let (base, bt) = self.emit_expr(arr)?;
        let elem_vt = match bt {
            ValType::Slice(ref en) => self.lower_type(&Type::Named(en.clone(), vec![])),
            _ => ValType::I64,
        };
        let p = self.next_tmp();
        self.body_ir.push_str(&format!(
            "  {} = getelementptr {}, ptr {}, i64 {}\n",
            p,
            elem_vt.llvm(),
            base,
            i64v
        ));
        Ok((p, elem_vt))
    }

    fn assign_to_bin(op: AssignOp) -> BinOp {
        match op {
            AssignOp::AddAssign => BinOp::Add,
            AssignOp::SubAssign => BinOp::Sub,
            AssignOp::MulAssign => BinOp::Mul,
            AssignOp::DivAssign => BinOp::Div,
            AssignOp::RemAssign => BinOp::Rem,
            AssignOp::AndAssign => BinOp::BitAnd,
            AssignOp::OrAssign => BinOp::BitOr,
            AssignOp::XorAssign => BinOp::BitXor,
            AssignOp::Assign => BinOp::Add,
        }
    }

    fn emit_binop(
        &mut self,
        op: BinOp,
        lv: &str,
        lt: &ValType,
        rv: &str,
        rt: &ValType,
    ) -> Result<(String, ValType), String> {
        let common = if matches!(lt, ValType::F64) || matches!(rt, ValType::F64) {
            ValType::F64
        } else if matches!(lt, ValType::F32) || matches!(rt, ValType::F32) {
            ValType::F32
        } else if matches!(lt, ValType::I64) || matches!(rt, ValType::I64) {
            ValType::I64
        } else if matches!(lt, ValType::I32) || matches!(rt, ValType::I32) {
            ValType::I32
        } else {
            ValType::I1
        };

        let a = self.coerce(lv, lt, &common);
        let b = self.coerce(rv, rt, &common);
        let t = self.next_tmp();
        let fmf = if self.cur_fast_math && common.is_float() {
            " fast"
        } else {
            ""
        };

        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                if common.is_float() {
                    let instr = match op {
                        BinOp::Add => "fadd",
                        BinOp::Sub => "fsub",
                        BinOp::Mul => "fmul",
                        BinOp::Div => "fdiv",
                        _ => "frem",
                    };
                    self.body_ir.push_str(&format!(
                        "  {} = {}{} {} {}, {}\n",
                        t,
                        instr,
                        fmf,
                        common.llvm(),
                        a,
                        b
                    ));
                } else {
                    let instr = match op {
                        BinOp::Add => "add",
                        BinOp::Sub => "sub",
                        BinOp::Mul => "mul",
                        BinOp::Div => "sdiv",
                        _ => "srem",
                    };
                    self.body_ir
                        .push_str(&format!("  {} = {} {} {}, {}\n", t, instr, common.llvm(), a, b));
                }
                Ok((t, common))
            }
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                let it = if common.is_float() { ValType::I64 } else { common };
                let ia = self.coerce(lv, lt, &it);
                let ib = self.coerce(rv, rt, &it);
                let instr = match op {
                    BinOp::BitAnd => "and",
                    BinOp::BitOr => "or",
                    BinOp::BitXor => "xor",
                    BinOp::Shl => "shl",
                    _ => "ashr",
                };
                self.body_ir
                    .push_str(&format!("  {} = {} {} {}, {}\n", t, instr, it.llvm(), ia, ib));
                Ok((t, it))
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                if common.is_float() {
                    let pred = match op {
                        BinOp::Eq => "oeq",
                        BinOp::Ne => "one",
                        BinOp::Lt => "olt",
                        BinOp::Le => "ole",
                        BinOp::Gt => "ogt",
                        _ => "oge",
                    };
                    self.body_ir.push_str(&format!(
                        "  {} = fcmp{} {} {} {}, {}\n",
                        t,
                        fmf,
                        pred,
                        common.llvm(),
                        a,
                        b
                    ));
                } else {
                    let pred = match op {
                        BinOp::Eq => "eq",
                        BinOp::Ne => "ne",
                        BinOp::Lt => "slt",
                        BinOp::Le => "sle",
                        BinOp::Gt => "sgt",
                        _ => "sge",
                    };
                    self.body_ir.push_str(&format!(
                        "  {} = icmp {} {} {}, {}\n",
                        t,
                        pred,
                        common.llvm(),
                        a,
                        b
                    ));
                }
                Ok((t, ValType::I1))
            }
            BinOp::And | BinOp::Or => {
                let ba = self.coerce(lv, lt, &ValType::I1);
                let bb = self.coerce(rv, rt, &ValType::I1);
                let instr = if op == BinOp::And { "and" } else { "or" };
                self.body_ir
                    .push_str(&format!("  {} = {} i1 {}, {}\n", t, instr, ba, bb));
                Ok((t, ValType::I1))
            }
        }
    }

    fn path_of(e: &Expr) -> Option<String> {
        match e {
            Expr::Ident(s, _) => Some(s.clone()),
            Expr::Path(p, _) => Some(p.join(".")),
            Expr::Field { target, field, .. } => Some(format!("{}.{}", Self::path_of(target)?, field)),
            _ => None,
        }
    }

    fn emit_print(&mut self, args: &[CallArg], newline: bool) -> Result<(), String> {
        for a in args {
            match &a.expr {
                Expr::InterpStr(parts, _) => {
                    for p in parts {
                        match p {
                            InterpPart::Lit(s) => {
                                let (name, len) = self.intern_str(s);
                                let gp = self.next_tmp();
                                self.body_ir.push_str(&format!(
                                    "  {} = getelementptr [{} x i8], ptr {}, i64 0, i64 0\n",
                                    gp, len, name
                                ));
                                self.body_ir
                                    .push_str(&format!("  call void @pran_print_str(ptr {})\n", gp));
                            }
                            InterpPart::Expr(e) => {
                                let (v, vt) = self.emit_expr(e)?;
                                self.emit_print_val(&v, &vt);
                            }
                        }
                    }
                }
                _ => {
                    let (v, vt) = self.emit_expr(&a.expr)?;
                    self.emit_print_val(&v, &vt);
                }
            }
        }
        if newline {
            self.body_ir.push_str("  call void @pran_print_nl()\n");
        }
        Ok(())
    }

    fn emit_print_val(&mut self, v: &str, vt: &ValType) {
        match vt {
            ValType::Ptr => self
                .body_ir
                .push_str(&format!("  call void @pran_print_str(ptr {})\n", v)),
            ValType::I32 => {
                let z = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = sext i32 {} to i64\n", z, v));
                self.body_ir
                    .push_str(&format!("  call void @pran_print_i64(i64 {})\n", z));
            }
            ValType::I64 => self
                .body_ir
                .push_str(&format!("  call void @pran_print_i64(i64 {})\n", v)),
            ValType::F32 => self
                .body_ir
                .push_str(&format!("  call void @pran_print_f32(float {})\n", v)),
            ValType::F64 => self
                .body_ir
                .push_str(&format!("  call void @pran_print_f64(double {})\n", v)),
            ValType::I1 => {
                let z = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = zext i1 {} to i32\n", z, v));
                self.body_ir
                    .push_str(&format!("  call void @pran_print_bool(i32 {})\n", z));
            }
            _ => self
                .body_ir
                .push_str(&format!("  call void @pran_print_i64(i64 0)\n")),
        }
    }

    fn emit_call(&mut self, callee: &Expr, args: &[CallArg]) -> Result<(String, ValType), String> {
        let name = Self::path_of(callee).unwrap_or_default();

        // Option/Result constructors
        if name == "Some" || name == "Ok" {
            let (v, vt) = if let Some(a) = args.first() {
                self.emit_expr(&a.expr)?
            } else {
                ("0".to_string(), ValType::I64)
            };
            let v64 = self.coerce(&v, &vt, &ValType::I64);
            let s1 = self.next_tmp();
            let s2 = self.next_tmp();
            self.body_ir.push_str(&format!(
                "  {} = insertvalue {{ i1, i64 }} undef, i1 true, 0\n",
                s1
            ));
            self.body_ir.push_str(&format!(
                "  {} = insertvalue {{ i1, i64 }} {}, i64 {}, 1\n",
                s2, s1, v64
            ));
            let rt = if name == "Some" {
                ValType::Opt(Box::new(vt))
            } else {
                ValType::Res(Box::new(vt))
            };
            return Ok((s2, rt));
        }
        if name == "Err" {
            let (v, vt) = if let Some(a) = args.first() {
                self.emit_expr(&a.expr)?
            } else {
                ("0".to_string(), ValType::I64)
            };
            let v64 = self.coerce(&v, &vt, &ValType::I64);
            let s1 = self.next_tmp();
            let s2 = self.next_tmp();
            self.body_ir.push_str(&format!(
                "  {} = insertvalue {{ i1, i64 }} undef, i1 false, 0\n",
                s1
            ));
            self.body_ir.push_str(&format!(
                "  {} = insertvalue {{ i1, i64 }} {}, i64 {}, 1\n",
                s2, s1, v64
            ));
            return Ok((s2, ValType::Res(Box::new(ValType::I64))));
        }

        // Printing
        if name == "println" {
            self.emit_print(args, true)?;
            return Ok(("0".to_string(), ValType::Void));
        }
        if name == "print" {
            self.emit_print(args, false)?;
            return Ok(("0".to_string(), ValType::Void));
        }

        // Struct constructor shortcut Point(x, y) -> Point__new(x, y)
        if self.structs.contains_key(&name) {
            let ctor = format!("{}__new", name);
            if self.fn_sigs.contains_key(&ctor) {
                return self.emit_user_call(&ctor, args);
            }
        }

        // Enum tuple variant constructor: Enum::Variant(a, b) / Enum.Variant(a, b) / Variant(a, b)
        if let Some((en, vn)) = name.split_once('.') {
            if let Some(ed) = self.enums.get(en).cloned() {
                if let Some((tag, _)) = ed.variants.iter().enumerate().find(|(_, v)| v.name == vn) {
                    return self.emit_enum_ctor(en, tag as i64, args);
                }
            }
        } else {
            let enum_match = self.enums.iter().find_map(|(en, ed)| {
                ed.variants
                    .iter()
                    .enumerate()
                    .find(|(_, v)| v.name == name)
                    .map(|(tag, _)| (en.clone(), tag as i64))
            });
            if let Some((en, tag)) = enum_match {
                return self.emit_enum_ctor(&en, tag, args);
            }
        }

        // Method call syntax: obj.method(args...)
        if let Expr::Field { target, field, .. } = callee {
            if let Expr::Ident(vname, _) = target.as_ref() {
                if let Some((_, ValType::Struct(sname))) = self.locals.get(vname).cloned() {
                    let mname = format!("{}__{}", sname, field);
                    if self.fn_sigs.contains_key(&mname) {
                        let mut margs = vec![CallArg {
                            is_mut: false,
                            is_contract: false,
                            expr: *target.clone(),
                        }];
                        margs.extend_from_slice(args);
                        return self.emit_user_call(&mname, &margs);
                    }
                }
            }
        }

        // GPU builtins
        if name == "gpu_tid_x" {
            let t = self.next_tmp();
            if self.opts.target == TargetKind::Nvptx {
                self.body_ir
                    .push_str(&format!("  {} = call i32 @llvm.nvvm.read.ptx.sreg.tid.x()\n", t));
            } else {
                self.body_ir
                    .push_str(&format!("  {} = call i32 @llvm.amdgcn.workitem.id.x()\n", t));
            }
            return Ok((t, ValType::I32));
        }
        if name == "gpu_bid_x" {
            let t = self.next_tmp();
            if self.opts.target == TargetKind::Nvptx {
                self.body_ir
                    .push_str(&format!("  {} = call i32 @llvm.nvvm.read.ptx.sreg.ctaid.x()\n", t));
            } else {
                self.body_ir
                    .push_str(&format!("  {} = call i32 @llvm.amdgcn.workgroup.id.x()\n", t));
            }
            return Ok((t, ValType::I32));
        }
        if name == "gpu_bdim_x" {
            let t = self.next_tmp();
            if self.opts.target == TargetKind::Nvptx {
                self.body_ir
                    .push_str(&format!("  {} = call i32 @llvm.nvvm.read.ptx.sreg.ntid.x()\n", t));
            } else {
                // AMDGPU HSA dispatch packet offset 4 holds uint16_t workgroup_size_x
                let dp = self.next_tmp();
                let gep = self.next_tmp();
                let w16 = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call ptr addrspace(4) @llvm.amdgcn.dispatch.ptr()\n", dp));
                self.body_ir.push_str(&format!(
                    "  {} = getelementptr i8, ptr addrspace(4) {}, i64 4\n",
                    gep, dp
                ));
                self.body_ir.push_str(&format!(
                    "  {} = load i16, ptr addrspace(4) {}, align 2\n",
                    w16, gep
                ));
                self.body_ir
                    .push_str(&format!("  {} = zext i16 {} to i32\n", t, w16));
            }
            return Ok((t, ValType::I32));
        }
        if name == "fma_f32" && args.len() == 3 {
            let (a, at) = self.emit_expr(&args[0].expr)?;
            let (b, bt) = self.emit_expr(&args[1].expr)?;
            let (c, ct) = self.emit_expr(&args[2].expr)?;
            let af = self.coerce(&a, &at, &ValType::F32);
            let bf = self.coerce(&b, &bt, &ValType::F32);
            let cf = self.coerce(&c, &ct, &ValType::F32);
            let t = self.next_tmp();
            self.body_ir.push_str(&format!(
                "  {} = call float @llvm.fma.f32(float {}, float {}, float {})\n",
                t, af, bf, cf
            ));
            return Ok((t, ValType::F32));
        }

        // Low-level & stdlib intrinsics
        match name.as_str() {
            "fn_ptr" => {
                if let Some(a) = args.first() {
                    if let Expr::Ident(fn_name, _) = &a.expr {
                        return Ok((format!("@{}", fn_name), ValType::Ptr));
                    }
                }
                return Ok(("null".to_string(), ValType::Ptr));
            }
            "alloc_bytes" => {
                let (n, nt) = self.emit_expr(&args[0].expr)?;
                let n64 = self.coerce(&n, &nt, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call ptr @pran_alloc_aligned(i64 {}, i64 64)\n", t, n64));
                return Ok((t, ValType::Ptr));
            }
            "free_bytes" => {
                let (p, pt) = self.emit_expr(&args[0].expr)?;
                let pp = self.coerce(&p, &pt, &ValType::Ptr);
                self.body_ir
                    .push_str(&format!("  call void @pran_free_aligned(ptr {})\n", pp));
                return Ok(("0".to_string(), ValType::Void));
            }
            "mem_load_u8" => {
                let (b, bt) = self.emit_expr(&args[0].expr)?;
                let (i, it) = self.emit_expr(&args[1].expr)?;
                let bp = self.coerce(&b, &bt, &ValType::Ptr);
                let i64v = self.coerce(&i, &it, &ValType::I64);
                let gp = self.next_tmp();
                let u = self.next_tmp();
                let r = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = getelementptr i8, ptr {}, i64 {}\n", gp, bp, i64v));
                self.body_ir.push_str(&format!("  {} = load i8, ptr {}\n", u, gp));
                self.body_ir.push_str(&format!("  {} = zext i8 {} to i64\n", r, u));
                return Ok((r, ValType::I64));
            }
            "mem_store_u8" => {
                let (b, bt) = self.emit_expr(&args[0].expr)?;
                let (i, it) = self.emit_expr(&args[1].expr)?;
                let (v, vt) = self.emit_expr(&args[2].expr)?;
                let bp = self.coerce(&b, &bt, &ValType::Ptr);
                let i64v = self.coerce(&i, &it, &ValType::I64);
                let v64 = self.coerce(&v, &vt, &ValType::I64);
                let gp = self.next_tmp();
                let u8v = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = getelementptr i8, ptr {}, i64 {}\n", gp, bp, i64v));
                self.body_ir.push_str(&format!("  {} = trunc i64 {} to i8\n", u8v, v64));
                self.body_ir.push_str(&format!("  store i8 {}, ptr {}\n", u8v, gp));
                return Ok(("0".to_string(), ValType::Void));
            }
            "std.net.listen" | "pran_net_listen" => {
                let (p, pt) = self.emit_expr(&args[0].expr)?;
                let p64 = self.coerce(&p, &pt, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call i64 @pran_net_listen(i64 {})\n", t, p64));
                return Ok((t, ValType::I64));
            }
            "std.net.accept" | "pran_net_accept" => {
                let (fd, ft) = self.emit_expr(&args[0].expr)?;
                let fd64 = self.coerce(&fd, &ft, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call i64 @pran_net_accept(i64 {})\n", t, fd64));
                return Ok((t, ValType::I64));
            }
            "std.net.listen_blocking" | "pran_net_listen_blocking" => {
                let (p, pt) = self.emit_expr(&args[0].expr)?;
                let p64 = self.coerce(&p, &pt, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call i64 @pran_net_listen_blocking(i64 {})\n", t, p64));
                return Ok((t, ValType::I64));
            }
            "std.net.accept_blocking" | "pran_net_accept_blocking" => {
                let (fd, ft) = self.emit_expr(&args[0].expr)?;
                let fd64 = self.coerce(&fd, &ft, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call i64 @pran_net_accept_blocking(i64 {})\n", t, fd64));
                return Ok((t, ValType::I64));
            }
            "std.net.epoll_create" | "pran_net_epoll_create" => {
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call i64 @pran_net_epoll_create()\n", t));
                return Ok((t, ValType::I64));
            }
            "std.net.epoll_add" | "pran_net_epoll_add" => {
                let (e, et) = self.emit_expr(&args[0].expr)?;
                let (fd, ft) = self.emit_expr(&args[1].expr)?;
                let e64 = self.coerce(&e, &et, &ValType::I64);
                let fd64 = self.coerce(&fd, &ft, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call i64 @pran_net_epoll_add(i64 {}, i64 {})\n", t, e64, fd64));
                return Ok((t, ValType::I64));
            }
            "std.net.epoll_wait" | "pran_net_epoll_wait" => {
                let (e, et) = self.emit_expr(&args[0].expr)?;
                let (buf, bt) = self.emit_expr(&args[1].expr)?;
                let (m, mt) = self.emit_expr(&args[2].expr)?;
                let e64 = self.coerce(&e, &et, &ValType::I64);
                let bp = self.coerce(&buf, &bt, &ValType::Ptr);
                let m64 = self.coerce(&m, &mt, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call i64 @pran_net_epoll_wait(i64 {}, ptr {}, i64 {})\n", t, e64, bp, m64));
                return Ok((t, ValType::I64));
            }
            "std.net.read" | "pran_net_read" => {
                let (fd, ft) = self.emit_expr(&args[0].expr)?;
                let (buf, bt) = self.emit_expr(&args[1].expr)?;
                let (c, ct) = self.emit_expr(&args[2].expr)?;
                let fd64 = self.coerce(&fd, &ft, &ValType::I64);
                let bp = self.coerce(&buf, &bt, &ValType::Ptr);
                let c64 = self.coerce(&c, &ct, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call i64 @pran_net_read(i64 {}, ptr {}, i64 {})\n", t, fd64, bp, c64));
                return Ok((t, ValType::I64));
            }
            "std.net.write" | "pran_net_write" => {
                let (fd, ft) = self.emit_expr(&args[0].expr)?;
                let (buf, bt) = self.emit_expr(&args[1].expr)?;
                let (l, lt) = self.emit_expr(&args[2].expr)?;
                let fd64 = self.coerce(&fd, &ft, &ValType::I64);
                let bp = self.coerce(&buf, &bt, &ValType::Ptr);
                let l64 = self.coerce(&l, &lt, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call i64 @pran_net_write(i64 {}, ptr {}, i64 {})\n", t, fd64, bp, l64));
                return Ok((t, ValType::I64));
            }
            "std.net.close" | "pran_net_close" => {
                let (fd, ft) = self.emit_expr(&args[0].expr)?;
                let fd64 = self.coerce(&fd, &ft, &ValType::I64);
                self.body_ir.push_str(&format!("  call void @pran_net_close(i64 {})\n", fd64));
                return Ok(("0".to_string(), ValType::Void));
            }
            "pran_fs_write_string" | "pran_fs_append_string" => {
                let (p, pt) = self.emit_expr(&args[0].expr)?;
                let (d, dt) = self.emit_expr(&args[1].expr)?;
                let (l, lt) = self.emit_expr(&args[2].expr)?;
                let pp = self.coerce(&p, &pt, &ValType::Ptr);
                let dp = self.coerce(&d, &dt, &ValType::Ptr);
                let l64 = self.coerce(&l, &lt, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call i64 @{}(ptr {}, ptr {}, i64 {})\n", t, name, pp, dp, l64));
                return Ok((t, ValType::I64));
            }
            "pran_fs_exists" | "pran_fs_remove" | "pran_fs_mkdir" | "pran_env_has"
            | "pran_process_exec" | "pran_str_len" => {
                let (a0, t0) = self.emit_expr(&args[0].expr)?;
                let p0 = self.coerce(&a0, &t0, &ValType::Ptr);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call i64 @{}(ptr {})\n", t, name, p0));
                return Ok((t, ValType::I64));
            }
            "pran_env_get" => {
                let (k, kt) = self.emit_expr(&args[0].expr)?;
                let kp = self.coerce(&k, &kt, &ValType::Ptr);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call ptr @pran_env_get(ptr {})\n", t, kp));
                return Ok((t, ValType::Ptr));
            }
            "pran_env_cwd" | "pran_stdin_read_line" => {
                let (b, bt) = self.emit_expr(&args[0].expr)?;
                let (c, ct) = self.emit_expr(&args[1].expr)?;
                let bp = self.coerce(&b, &bt, &ValType::Ptr);
                let c64 = self.coerce(&c, &ct, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call i64 @{}(ptr {}, i64 {})\n", t, name, bp, c64));
                return Ok((t, ValType::I64));
            }
            "pran_process_exit" => {
                let (c, ct) = self.emit_expr(&args[0].expr)?;
                let c64 = self.coerce(&c, &ct, &ValType::I64);
                self.body_ir.push_str(&format!("  call void @pran_process_exit(i64 {})\n", c64));
                return Ok(("0".to_string(), ValType::Void));
            }
            "pran_eprint_str" => {
                let (s, st) = self.emit_expr(&args[0].expr)?;
                let sp = self.coerce(&s, &st, &ValType::Ptr);
                self.body_ir.push_str(&format!("  call void @pran_eprint_str(ptr {})\n", sp));
                return Ok(("0".to_string(), ValType::Void));
            }
            "pran_print_str" => {
                let (s, st) = self.emit_expr(&args[0].expr)?;
                let sp = self.coerce(&s, &st, &ValType::Ptr);
                self.body_ir.push_str(&format!("  call void @pran_print_str(ptr {})\n", sp));
                return Ok(("0".to_string(), ValType::Void));
            }
            "pran_eprint_nl" | "pran_print_nl" | "pran_stdout_flush" => {
                self.body_ir.push_str(&format!("  call void @{}()\n", name));
                return Ok(("0".to_string(), ValType::Void));
            }
            "pran_str_eq" => {
                let (a, at) = self.emit_expr(&args[0].expr)?;
                let (b, bt) = self.emit_expr(&args[1].expr)?;
                let ap = self.coerce(&a, &at, &ValType::Ptr);
                let bp = self.coerce(&b, &bt, &ValType::Ptr);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call i64 @pran_str_eq(ptr {}, ptr {})\n", t, ap, bp));
                return Ok((t, ValType::I64));
            }
            "pran_i64_to_str" => {
                let (v, vt) = self.emit_expr(&args[0].expr)?;
                let (b, bt) = self.emit_expr(&args[1].expr)?;
                let (c, ct) = self.emit_expr(&args[2].expr)?;
                let v64 = self.coerce(&v, &vt, &ValType::I64);
                let bp = self.coerce(&b, &bt, &ValType::Ptr);
                let c64 = self.coerce(&c, &ct, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call i64 @pran_i64_to_str(i64 {}, ptr {}, i64 {})\n", t, v64, bp, c64));
                return Ok((t, ValType::I64));
            }
            "pran_mutex_new" => {
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call ptr @pran_mutex_new()\n", t));
                return Ok((t, ValType::Ptr));
            }
            "pran_mutex_lock" | "pran_mutex_unlock" | "pran_mutex_destroy" => {
                let (m, mt) = self.emit_expr(&args[0].expr)?;
                let mp = self.coerce(&m, &mt, &ValType::Ptr);
                self.body_ir.push_str(&format!("  call void @{}(ptr {})\n", name, mp));
                return Ok(("0".to_string(), ValType::Void));
            }
            "pran_atomic_fetch_add" => {
                let (a, at) = self.emit_expr(&args[0].expr)?;
                let (d, dt) = self.emit_expr(&args[1].expr)?;
                let ap = self.coerce(&a, &at, &ValType::Ptr);
                let d64 = self.coerce(&d, &dt, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call i64 @pran_atomic_fetch_add(ptr {}, i64 {})\n", t, ap, d64));
                return Ok((t, ValType::I64));
            }
            "pran_mem_copy" => {
                let (d, dt) = self.emit_expr(&args[0].expr)?;
                let (s, st) = self.emit_expr(&args[1].expr)?;
                let (n, nt) = self.emit_expr(&args[2].expr)?;
                let dp = self.coerce(&d, &dt, &ValType::Ptr);
                let sp = self.coerce(&s, &st, &ValType::Ptr);
                let n64 = self.coerce(&n, &nt, &ValType::I64);
                self.body_ir.push_str(&format!("  call void @pran_mem_copy(ptr {}, ptr {}, i64 {})\n", dp, sp, n64));
                return Ok(("0".to_string(), ValType::Void));
            }
            "pran_mem_zero" => {
                let (d, dt) = self.emit_expr(&args[0].expr)?;
                let (n, nt) = self.emit_expr(&args[1].expr)?;
                let dp = self.coerce(&d, &dt, &ValType::Ptr);
                let n64 = self.coerce(&n, &nt, &ValType::I64);
                self.body_ir.push_str(&format!("  call void @pran_mem_zero(ptr {}, i64 {})\n", dp, n64));
                return Ok(("0".to_string(), ValType::Void));
            }
            "pran_mem_eq" => {
                let (a, at) = self.emit_expr(&args[0].expr)?;
                let (b, bt) = self.emit_expr(&args[1].expr)?;
                let (n, nt) = self.emit_expr(&args[2].expr)?;
                let ap = self.coerce(&a, &at, &ValType::Ptr);
                let bp = self.coerce(&b, &bt, &ValType::Ptr);
                let n64 = self.coerce(&n, &nt, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call i64 @pran_mem_eq(ptr {}, ptr {}, i64 {})\n", t, ap, bp, n64));
                return Ok((t, ValType::I64));
            }
            "pran_math_pow" => {
                let (a, at) = self.emit_expr(&args[0].expr)?;
                let (b, bt) = self.emit_expr(&args[1].expr)?;
                let af = self.coerce(&a, &at, &ValType::F64);
                let bf = self.coerce(&b, &bt, &ValType::F64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call double @pran_math_pow(double {}, double {})\n", t, af, bf));
                return Ok((t, ValType::F64));
            }
            "pran_math_exp" | "pran_math_log" | "pran_math_floor" | "pran_math_ceil" => {
                let (x, xt) = self.emit_expr(&args[0].expr)?;
                let xf = self.coerce(&x, &xt, &ValType::F64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call double @{}(double {})\n", t, name, xf));
                return Ok((t, ValType::F64));
            }
            "pran_rand_os_seed" => {
                let t = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = call i64 @pran_rand_os_seed()\n", t));
                return Ok((t, ValType::I64));
            }
            "mem_load_i64" => {
                let (b, bt) = self.emit_expr(&args[0].expr)?;
                let (i, it) = self.emit_expr(&args[1].expr)?;
                let bp = self.coerce(&b, &bt, &ValType::Ptr);
                let i64v = self.coerce(&i, &it, &ValType::I64);
                let gp = self.next_tmp();
                let r = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = getelementptr i64, ptr {}, i64 {}\n", gp, bp, i64v));
                self.body_ir.push_str(&format!("  {} = load i64, ptr {}\n", r, gp));
                return Ok((r, ValType::I64));
            }
            "mem_store_i64" => {
                let (b, bt) = self.emit_expr(&args[0].expr)?;
                let (i, it) = self.emit_expr(&args[1].expr)?;
                let (v, vt) = self.emit_expr(&args[2].expr)?;
                let bp = self.coerce(&b, &bt, &ValType::Ptr);
                let i64v = self.coerce(&i, &it, &ValType::I64);
                let v64 = self.coerce(&v, &vt, &ValType::I64);
                let gp = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = getelementptr i64, ptr {}, i64 {}\n", gp, bp, i64v));
                self.body_ir.push_str(&format!("  store i64 {}, ptr {}\n", v64, gp));
                return Ok(("0".to_string(), ValType::Void));
            }
            "mem_load_f32" => {
                let (b, bt) = self.emit_expr(&args[0].expr)?;
                let (i, it) = self.emit_expr(&args[1].expr)?;
                let bp = self.coerce(&b, &bt, &ValType::Ptr);
                let i64v = self.coerce(&i, &it, &ValType::I64);
                let gp = self.next_tmp();
                let r = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = getelementptr float, ptr {}, i64 {}\n", gp, bp, i64v));
                self.body_ir.push_str(&format!("  {} = load float, ptr {}\n", r, gp));
                return Ok((r, ValType::F32));
            }
            "mem_store_f32" => {
                let (b, bt) = self.emit_expr(&args[0].expr)?;
                let (i, it) = self.emit_expr(&args[1].expr)?;
                let (v, vt) = self.emit_expr(&args[2].expr)?;
                let bp = self.coerce(&b, &bt, &ValType::Ptr);
                let i64v = self.coerce(&i, &it, &ValType::I64);
                let vf = self.coerce(&v, &vt, &ValType::F32);
                let gp = self.next_tmp();
                self.body_ir.push_str(&format!("  {} = getelementptr float, ptr {}, i64 {}\n", gp, bp, i64v));
                self.body_ir.push_str(&format!("  store float {}, ptr {}\n", vf, gp));
                return Ok(("0".to_string(), ValType::Void));
            }
            "atomic_load_acq" | "pran_atomic_load_acq" => {
                let (a, at) = self.emit_expr(&args[0].expr)?;
                let ap = self.coerce(&a, &at, &ValType::Ptr);
                let r = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = load atomic i64, ptr {} acquire, align 8\n", r, ap));
                return Ok((r, ValType::I64));
            }
            "atomic_store_rel" | "pran_atomic_store_rel" => {
                let (a, at) = self.emit_expr(&args[0].expr)?;
                let (v, vt) = self.emit_expr(&args[1].expr)?;
                let ap = self.coerce(&a, &at, &ValType::Ptr);
                let v64 = self.coerce(&v, &vt, &ValType::I64);
                self.body_ir.push_str(&format!(
                    "  store atomic i64 {}, ptr {} release, align 8\n",
                    v64, ap
                ));
                return Ok(("0".to_string(), ValType::Void));
            }
            "cpu_pause" | "pran_cpu_pause" => {
                self.body_ir.push_str("  call void @pran_cpu_pause()\n");
                return Ok(("0".to_string(), ValType::Void));
            }
            "sys.args.count" | "pran_argc" => {
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call i64 @pran_argc()\n", t));
                return Ok((t, ValType::I64));
            }
            "sys.args.get" | "pran_argv" => {
                let (idx, it) = self.emit_expr(&args[0].expr)?;
                let i64v = self.coerce(&idx, &it, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call ptr @pran_argv(i64 {})\n", t, i64v));
                return Ok((t, ValType::Ptr));
            }
            "std.fs.file_size" | "pran_file_size" => {
                let (p, pt) = self.emit_expr(&args[0].expr)?;
                let pv = self.coerce(&p, &pt, &ValType::Ptr);
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call i64 @pran_file_size(ptr {})\n", t, pv));
                return Ok((t, ValType::I64));
            }
            "std.fs.read_bytes" | "pran_read_file_bytes" => {
                let (p, pt) = self.emit_expr(&args[0].expr)?;
                let (b, bt) = self.emit_expr(&args[1].expr)?;
                let (n, nt) = self.emit_expr(&args[2].expr)?;
                let pv = self.coerce(&p, &pt, &ValType::Ptr);
                let bv = self.coerce(&b, &bt, &ValType::Ptr);
                let nv = self.coerce(&n, &nt, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!(
                    "  {} = call i64 @pran_read_file_bytes(ptr {}, ptr {}, i64 {})\n",
                    t, pv, bv, nv
                ));
                return Ok((t, ValType::I64));
            }
            "pran_slab_alloc" => {
                let (es, est) = self.emit_expr(&args[0].expr)?;
                let (cnt, cntt) = self.emit_expr(&args[1].expr)?;
                let e64 = self.coerce(&es, &est, &ValType::I64);
                let c64 = self.coerce(&cnt, &cntt, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!(
                    "  {} = call ptr @pran_slab_alloc(i64 {}, i64 {})\n",
                    t, e64, c64
                ));
                return Ok((t, ValType::Ptr));
            }
            "pran_slab_free" => {
                let (p, pt) = self.emit_expr(&args[0].expr)?;
                let pv = self.coerce(&p, &pt, &ValType::Ptr);
                self.body_ir
                    .push_str(&format!("  call void @pran_slab_free(ptr {})\n", pv));
                return Ok(("0".to_string(), ValType::Void));
            }
            "sys.clock.now_ns" | "pran_clock_ns" => {
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call i64 @pran_clock_ns()\n", t));
                return Ok((t, ValType::I64));
            }
            "bucket.checkpoint" | "checkpoint" => {
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call i64 @pran_bucket_mark()\n", t));
                return Ok((t, ValType::I64));
            }
            "bucket.rollback" | "rollback" => {
                let (cp, cpt) = self.emit_expr(&args[0].expr)?;
                let c64 = self.coerce(&cp, &cpt, &ValType::I64);
                self.body_ir
                    .push_str(&format!("  call void @pran_bucket_reset(i64 {})\n", c64));
                return Ok(("0".to_string(), ValType::Void));
            }
            "bucket.used_bytes" => {
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call i64 @pran_bucket_used_bytes()\n", t));
                return Ok((t, ValType::I64));
            }
            "bucket.peak_bytes" => {
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call i64 @pran_bucket_peak_bytes()\n", t));
                return Ok((t, ValType::I64));
            }
            "core.debug.assert" => {
                let (c, ct) = self.emit_expr(&args[0].expr)?;
                let c32 = self.coerce(&c, &ct, &ValType::I32);
                let code = if args.len() > 1 {
                    let (v, vt) = self.emit_expr(&args[1].expr)?;
                    self.coerce(&v, &vt, &ValType::I64)
                } else {
                    "0".to_string()
                };
                let arg0 = if args.len() > 2 {
                    let (v, vt) = self.emit_expr(&args[2].expr)?;
                    self.coerce(&v, &vt, &ValType::I64)
                } else {
                    "0".to_string()
                };
                let fn_s = self.cur_fn_name.clone();
                let (sname, slen) = self.intern_str(&fn_s);
                let gp = self.next_tmp();
                self.body_ir.push_str(&format!(
                    "  {} = getelementptr [{} x i8], ptr {}, i64 0, i64 0\n",
                    gp, slen, sname
                ));
                self.body_ir.push_str(&format!(
                    "  call void @pran_replay_assert(i32 {}, ptr {}, i64 {}, i64 {})\n",
                    c32, gp, code, arg0
                ));
                return Ok(("0".to_string(), ValType::Void));
            }
            "core.simd.reduce_sum" => {
                let (p, pt) = self.emit_expr(&args[0].expr)?;
                let len_v = if let Expr::Ident(vn, _) = &args[0].expr {
                    if let Some(la) = self.local_lens.get(vn).cloned() {
                        let t = self.next_tmp();
                        self.body_ir
                            .push_str(&format!("  {} = load i64, ptr {}\n", t, la));
                        t
                    } else {
                        "0".to_string()
                    }
                } else {
                    "0".to_string()
                };
                let r = self.next_tmp();
                if matches!(&pt, ValType::Slice(s) if s == "f64") {
                    self.body_ir.push_str(&format!(
                        "  {} = call double @pran_simd_reduce_sum_f64(ptr {}, i64 {})\n",
                        r, p, len_v
                    ));
                } else {
                    self.body_ir.push_str(&format!(
                        "  {} = call double @pran_simd_reduce_sum_f32(ptr {}, i64 {})\n",
                        r, p, len_v
                    ));
                }
                return Ok((r, ValType::F64));
            }
            "std.math.sqrt" | "sqrt" => {
                let (v, vt) = self.emit_expr(&args[0].expr)?;
                let d = self.coerce(&v, &vt, &ValType::F64);
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call double @sqrt(double {})\n", t, d));
                return Ok((t, ValType::F64));
            }
            "std.fs.read_to_string" | "pran_fs_read_to_string" => {
                let (p, pt) = self.emit_expr(&args[0].expr)?;
                let pp = self.coerce(&p, &pt, &ValType::Ptr);
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call ptr @pran_fs_read_to_string(ptr {})\n", t, pp));
                return Ok((t, ValType::Ptr));
            }
            "std.json.get_f64" | "pran_json_get_f64" => {
                let (s, st) = self.emit_expr(&args[0].expr)?;
                let (k, kt) = self.emit_expr(&args[1].expr)?;
                let sp = self.coerce(&s, &st, &ValType::Ptr);
                let kp = self.coerce(&k, &kt, &ValType::Ptr);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!(
                    "  {} = call double @pran_json_get_f64(ptr {}, ptr {})\n",
                    t, sp, kp
                ));
                return Ok((t, ValType::F64));
            }
            "std.json.get_i64" | "pran_json_get_i64" => {
                let (s, st) = self.emit_expr(&args[0].expr)?;
                let (k, kt) = self.emit_expr(&args[1].expr)?;
                let sp = self.coerce(&s, &st, &ValType::Ptr);
                let kp = self.coerce(&k, &kt, &ValType::Ptr);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!(
                    "  {} = call i64 @pran_json_get_i64(ptr {}, ptr {})\n",
                    t, sp, kp
                ));
                return Ok((t, ValType::I64));
            }
            "std.gc.alloc" | "pran_gc_alloc" => {
                let (n, nt) = self.emit_expr(&args[0].expr)?;
                let n64 = self.coerce(&n, &nt, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call ptr @pran_gc_alloc(i64 {})\n", t, n64));
                return Ok((t, ValType::Ptr));
            }
            "std.gc.collect" | "pran_gc_collect" => {
                self.body_ir.push_str("  call void @pran_gc_collect()\n");
                return Ok(("0".to_string(), ValType::Void));
            }
            "std.gc.cycles" | "pran_gc_cycles" => {
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call i64 @pran_gc_cycles()\n", t));
                return Ok((t, ValType::I64));
            }
            "std.gc.live_bytes" | "pran_gc_live_bytes" => {
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call i64 @pran_gc_live_bytes()\n", t));
                return Ok((t, ValType::I64));
            }
            "std.gc.freed_bytes" | "pran_gc_freed_bytes" => {
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call i64 @pran_gc_freed_bytes()\n", t));
                return Ok((t, ValType::I64));
            }
            "std.gc.old_bytes" | "pran_gc_old_bytes" => {
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call i64 @pran_gc_old_bytes()\n", t));
                return Ok((t, ValType::I64));
            }
            "std.gc.storm_start" | "pran_gc_storm_start" => {
                let sz = if let Some(a) = args.first() {
                    let (v, vt) = self.emit_expr(&a.expr)?;
                    self.coerce(&v, &vt, &ValType::I32)
                } else {
                    "256".to_string()
                };
                self.body_ir
                    .push_str(&format!("  call void @pran_gc_storm_start(i32 {})\n", sz));
                return Ok(("0".to_string(), ValType::Void));
            }
            "std.gc.storm_stop" | "pran_gc_storm_stop" => {
                self.body_ir.push_str("  call void @pran_gc_storm_stop()\n");
                return Ok(("0".to_string(), ValType::Void));
            }
            "pran_pool_new" => {
                let (c, ct) = self.emit_expr(&args[0].expr)?;
                let (s, st) = self.emit_expr(&args[1].expr)?;
                let c64 = self.coerce(&c, &ct, &ValType::I64);
                let s64 = self.coerce(&s, &st, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!(
                    "  {} = call ptr @pran_pool_new(i64 {}, i64 {})\n",
                    t, c64, s64
                ));
                return Ok((t, ValType::Ptr));
            }
            "pran_pool_alloc" => {
                let (p, pt) = self.emit_expr(&args[0].expr)?;
                let pp = self.coerce(&p, &pt, &ValType::Ptr);
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call i64 @pran_pool_alloc(ptr {})\n", t, pp));
                return Ok((t, ValType::I64));
            }
            "pran_pool_free" => {
                let (p, pt) = self.emit_expr(&args[0].expr)?;
                let (h, ht) = self.emit_expr(&args[1].expr)?;
                let pp = self.coerce(&p, &pt, &ValType::Ptr);
                let h64 = self.coerce(&h, &ht, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!(
                    "  {} = call i64 @pran_pool_free(ptr {}, i64 {})\n",
                    t, pp, h64
                ));
                return Ok((t, ValType::I64));
            }
            "pran_pool_get_i64" => {
                let (p, pt) = self.emit_expr(&args[0].expr)?;
                let (h, ht) = self.emit_expr(&args[1].expr)?;
                let (o, ot) = self.emit_expr(&args[2].expr)?;
                let pp = self.coerce(&p, &pt, &ValType::Ptr);
                let h64 = self.coerce(&h, &ht, &ValType::I64);
                let o64 = self.coerce(&o, &ot, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!(
                    "  {} = call i64 @pran_pool_get_i64(ptr {}, i64 {}, i64 {})\n",
                    t, pp, h64, o64
                ));
                return Ok((t, ValType::I64));
            }
            "pran_pool_set_i64" => {
                let (p, pt) = self.emit_expr(&args[0].expr)?;
                let (h, ht) = self.emit_expr(&args[1].expr)?;
                let (o, ot) = self.emit_expr(&args[2].expr)?;
                let (v, vt) = self.emit_expr(&args[3].expr)?;
                let pp = self.coerce(&p, &pt, &ValType::Ptr);
                let h64 = self.coerce(&h, &ht, &ValType::I64);
                let o64 = self.coerce(&o, &ot, &ValType::I64);
                let v64 = self.coerce(&v, &vt, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!(
                    "  {} = call i64 @pran_pool_set_i64(ptr {}, i64 {}, i64 {}, i64 {})\n",
                    t, pp, h64, o64, v64
                ));
                return Ok((t, ValType::I64));
            }
            "pran_pool_live" => {
                let (p, pt) = self.emit_expr(&args[0].expr)?;
                let pp = self.coerce(&p, &pt, &ValType::Ptr);
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call i64 @pran_pool_live(ptr {})\n", t, pp));
                return Ok((t, ValType::I64));
            }
            "pran_pool_destroy" => {
                let (p, pt) = self.emit_expr(&args[0].expr)?;
                let pp = self.coerce(&p, &pt, &ValType::Ptr);
                self.body_ir
                    .push_str(&format!("  call void @pran_pool_destroy(ptr {})\n", pp));
                return Ok(("0".to_string(), ValType::Void));
            }
            "pran_chan_new" => {
                let (c, ct) = self.emit_expr(&args[0].expr)?;
                let c64 = self.coerce(&c, &ct, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call ptr @pran_chan_new(i64 {})\n", t, c64));
                return Ok((t, ValType::Ptr));
            }
            "pran_chan_send" => {
                let (c, ct) = self.emit_expr(&args[0].expr)?;
                let (v, vt) = self.emit_expr(&args[1].expr)?;
                let cp = self.coerce(&c, &ct, &ValType::Ptr);
                let v64 = self.coerce(&v, &vt, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!(
                    "  {} = call i64 @pran_chan_send(ptr {}, i64 {})\n",
                    t, cp, v64
                ));
                return Ok((t, ValType::I64));
            }
            "pran_chan_recv" => {
                let (c, ct) = self.emit_expr(&args[0].expr)?;
                let cp = self.coerce(&c, &ct, &ValType::Ptr);
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call i64 @pran_chan_recv(ptr {})\n", t, cp));
                return Ok((t, ValType::I64));
            }
            "pran_chan_destroy" => {
                let (c, ct) = self.emit_expr(&args[0].expr)?;
                let cp = self.coerce(&c, &ct, &ValType::Ptr);
                self.body_ir
                    .push_str(&format!("  call void @pran_chan_destroy(ptr {})\n", cp));
                return Ok(("0".to_string(), ValType::Void));
            }
            "pran_thread_spawn" | "pran_thread_spawn_owned" => {
                let (fnp, fnt) = self.emit_expr(&args[0].expr)?;
                let (argp, argt) = self.emit_expr(&args[1].expr)?;
                let fp = self.coerce(&fnp, &fnt, &ValType::Ptr);
                let ap = self.coerce(&argp, &argt, &ValType::Ptr);
                let t = self.next_tmp();
                self.body_ir.push_str(&format!(
                    "  {} = call i64 @{}(ptr {}, ptr {})\n",
                    t, name, fp, ap
                ));
                return Ok((t, ValType::I64));
            }
            "pran_thread_join" => {
                let (tid, tidt) = self.emit_expr(&args[0].expr)?;
                let t64 = self.coerce(&tid, &tidt, &ValType::I64);
                let t = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = call i64 @pran_thread_join(i64 {})\n", t, t64));
                return Ok((t, ValType::I64));
            }
            _ => {}
        }

        // Handle extern JVM Class.method(...) calls mangled as Class_method
        let resolved_name = if self.fn_sigs.contains_key(&name) {
            name.clone()
        } else {
            let mangled = name.replace('.', "_");
            if self.fn_sigs.contains_key(&mangled) {
                mangled
            } else {
                name
            }
        };

        self.emit_user_call(&resolved_name, args)
    }

    fn emit_enum_ctor(
        &mut self,
        enum_name: &str,
        tag: i64,
        args: &[CallArg],
    ) -> Result<(String, ValType), String> {
        let mut cur = self.next_tmp();
        self.body_ir.push_str(&format!(
            "  {} = insertvalue {{ i64, i64, i64 }} zeroinitializer, i64 {}, 0\n",
            cur, tag
        ));
        for (i, a) in args.iter().take(2).enumerate() {
            let (v, vt) = self.emit_expr(&a.expr)?;
            let v64 = self.coerce(&v, &vt, &ValType::I64);
            let nxt = self.next_tmp();
            self.body_ir.push_str(&format!(
                "  {} = insertvalue {{ i64, i64, i64 }} {}, i64 {}, {}\n",
                nxt,
                cur,
                v64,
                i + 1
            ));
            cur = nxt;
        }
        Ok((cur, ValType::Enum(enum_name.to_string())))
    }

    fn emit_user_call(&mut self, name: &str, args: &[CallArg]) -> Result<(String, ValType), String> {
        let Some((sig_params, sig_ret, is_extern, _)) = self.fn_sigs.get(name).cloned() else {
            return Err(format!("codegen error: unknown function '{}'", name));
        };

        // Evaluate args and optionally run --dev FFI lie detector
        let mut evaluated = Vec::new();
        for (i, a) in args.iter().enumerate() {
            let (v, vt) = self.emit_expr(&a.expr)?;
            let len_v = match &a.expr {
                Expr::Ident(vn, _) => self.local_lens.get(vn).cloned(),
                Expr::Field { target, .. } => {
                    if let Expr::Ident(vn, _) = target.as_ref() {
                        self.local_lens.get(vn).cloned()
                    } else {
                        None
                    }
                }
                _ => None,
            };
            let len_loaded = if let Some(la) = len_v {
                let lt = self.next_tmp();
                self.body_ir
                    .push_str(&format!("  {} = load i64, ptr {}\n", lt, la));
                Some(lt)
            } else {
                None
            };
            let expected = sig_params.get(i).cloned().unwrap_or(vt.clone());
            evaluated.push((v, vt, expected, len_loaded));
        }

        // --dev FFI lie detector for @readonly and @no_alias
        let mut ro_checks: Vec<(String, String, String)> = Vec::new();
        if self.opts.dev && is_extern && self.opts.target == TargetKind::Native {
            if let Some((guarantees, pattrs)) = self.extern_guarantees.get(name).cloned() {
                if guarantees.iter().any(|g| g == "no_alias") {
                    let mut slice_ranges: Vec<(String, String)> = Vec::new();
                    for (v, vt, _exp, len_opt) in &evaluated {
                        if matches!(vt, ValType::Slice(_)) {
                            if let Some(lv) = len_opt {
                                let eb = match vt {
                                    ValType::Slice(s) if s == "f64" => 8,
                                    _ => 4,
                                };
                                let bytes = self.next_tmp();
                                self.body_ir.push_str(&format!(
                                    "  {} = mul i64 {}, {}\n",
                                    bytes, lv, eb
                                ));
                                slice_ranges.push((v.clone(), bytes));
                            }
                        }
                    }
                    if slice_ranges.len() >= 2 {
                        let (sname, slen) = self.intern_str(name);
                        let gp = self.next_tmp();
                        self.body_ir.push_str(&format!(
                            "  {} = getelementptr [{} x i8], ptr {}, i64 0, i64 0\n",
                            gp, slen, sname
                        ));
                        for i in 0..slice_ranges.len() {
                            for j in (i + 1)..slice_ranges.len() {
                                self.body_ir.push_str(&format!(
                                    "  call void @pran_dev_check_no_alias(ptr {}, ptr {}, i64 {}, ptr {}, i64 {})\n",
                                    gp,
                                    slice_ranges[i].0,
                                    slice_ranges[i].1,
                                    slice_ranges[j].0,
                                    slice_ranges[j].1
                                ));
                            }
                        }
                    }
                }
                if guarantees.iter().any(|g| g == "readonly") {
                    for (i, (v, vt, _exp, len_opt)) in evaluated.iter().enumerate() {
                        let is_ro = pattrs
                            .get(i)
                            .is_some_and(|pa| pa.iter().any(|x| x == "readonly"))
                            || matches!(vt, ValType::Slice(_));
                        if is_ro {
                            if let Some(lv) = len_opt {
                                let bytes = self.next_tmp();
                                let eb = match vt {
                                    ValType::Slice(s) if s == "f64" => 8,
                                    _ => 4,
                                };
                                self.body_ir
                                    .push_str(&format!("  {} = mul i64 {}, {}\n", bytes, lv, eb));
                                let h = self.next_tmp();
                                self.body_ir.push_str(&format!(
                                    "  {} = call i64 @pran_dev_hash_bytes(ptr {}, i64 {})\n",
                                    h, v, bytes
                                ));
                                ro_checks.push((v.clone(), bytes, h));
                            }
                        }
                    }
                }
            }
        }

        let mut call_args = Vec::new();
        for (v, vt, expected, len_opt) in &evaluated {
            match expected {
                ValType::Slice(_) => {
                    let lv = len_opt.clone().unwrap_or_else(|| "0".to_string());
                    call_args.push(format!("ptr {}, i64 {}", v, lv));
                }
                _ => {
                    let cv = self.coerce(v, vt, expected);
                    call_args.push(format!("{} {}", expected.llvm(), cv));
                }
            }
        }

        let ret_val = if sig_ret.llvm() == "void" {
            self.body_ir.push_str(&format!(
                "  call void @{}({})\n",
                name,
                call_args.join(", ")
            ));
            ("0".to_string(), ValType::Void)
        } else {
            let t = self.next_tmp();
            self.body_ir.push_str(&format!(
                "  {} = call {} @{}({})\n",
                t,
                sig_ret.llvm(),
                name,
                call_args.join(", ")
            ));
            (t, sig_ret)
        };

        // Post-call @readonly verification in --dev
        for (ptr, bytes, h) in ro_checks {
            let (sname, slen) = self.intern_str(name);
            let gp = self.next_tmp();
            self.body_ir.push_str(&format!(
                "  {} = getelementptr [{} x i8], ptr {}, i64 0, i64 0\n",
                gp, slen, sname
            ));
            self.body_ir.push_str(&format!(
                "  call void @pran_dev_check_readonly(ptr {}, ptr {}, i64 {}, i64 {})\n",
                gp, ptr, bytes, h
            ));
        }

        Ok(ret_val)
    }
}
