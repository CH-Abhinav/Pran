pub mod codec;
pub mod ir;
pub mod lower;
pub mod verify;

pub use ir::*;
pub use lower::lower_program;
pub use verify::verify_module;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::llvm::{CodegenOpts, TargetKind};
    use crate::backend::llvm_pir::emit_llvm_from_pir;
    use crate::frontend::{modules, mono, parser, sema};

    fn build_pir(src: &str, no_gc: bool) -> PirModule {
        let ast = parser::Parser::parse_str(src).unwrap();
        let resolved = modules::resolve_program(ast, ".").unwrap();
        let mono = mono::monomorphize(resolved).unwrap();
        let _ = sema::check_program(
            &mono,
            &sema::SemaOptions {
                no_gc,
                target_gpu: false,
                source_dir: ".".to_string(),
            },
        )
        .unwrap();
        let pir = lower_program(&mono, false).unwrap();
        verify_module(&pir).unwrap();
        pir
    }

    #[test]
    fn test_pir_verify_rejects_tampered_pfun_with_gc_and_io() {
        let src = "pfun pure_add(a: i64, b: i64) -> i64 { a + b }";
        let mut pir = build_pir(src, true);
        // Tamper with the verified PIR: inject a forbidden `pran_gc_alloc` call inside pfun
        let f = &mut pir.functions[0];
        let v = ValueId(f.value_types.len() as u32);
        f.value_types.push(PirType::Ptr);
        let sz = ValueId(f.value_types.len() as u32);
        f.value_types.push(PirType::I64);
        f.blocks[0].insts.insert(
            0,
            PirInst::ConstInt { dst: sz, val: 64, ty: PirType::I64 },
        );
        f.blocks[0].insts.insert(
            1,
            PirInst::Call {
                dst: Some(v),
                callee: "pran_gc_alloc".to_string(),
                args: vec![sz],
                ret_ty: PirType::Ptr,
            },
        );
        let err = verify_module(&pir).unwrap_err();
        assert!(err.contains("E0101"), "expected E0101 on tampered GC call, got: {}", err);

        // Tamper with I/O call inside plain pfun
        let mut pir2 = build_pir(src, true);
        pir2.functions[0].blocks[0].insts.insert(0, PirInst::PrintNl);
        let err2 = verify_module(&pir2).unwrap_err();
        assert!(err2.contains("E0106"), "expected E0106 on tampered IO op, got: {}", err2);
    }

    #[test]
    fn test_pir_codec_roundtrip_and_checksum_tamper_detection() {
        let src = r#"
            struct Point { pub x: f32, pub y: f32 }
            impl Point {
                new(x: f32, y: f32 = 0.0) -> Point { Point { x: x, y: y } }
                pfun len_sq(in self) -> f32 { self.x * self.x + self.y * self.y }
            }
            enum Op { Add(i64, i64), Zero }
            pfun eval(o: Op) -> i64 {
                match o {
                    Op::Add(a, b) => a + b,
                    Op::Zero => 0,
                }
            }
            pfun(io) main() {
                let p = Point(3.0, 4.0)
                let _l = p.len_sq()
                let _v = eval(Op::Add(20, 22))
            }
        "#;
        let pir = build_pir(src, true);
        let encoded = codec::encode_pir(&pir);
        assert!(encoded.starts_with("PRAN_PIR_V1\nHASH "));

        let decoded = codec::decode_pir(&encoded).unwrap();
        verify_module(&decoded).unwrap();
        assert_eq!(decoded.functions.len(), pir.functions.len());
        assert!(decoded.structs.contains_key("Point"));
        assert!(decoded.enums.contains_key("Op"));

        // Corrupt 1 byte -> checksum mismatch must reject!
        let tampered = encoded.replace("Add", "Sub");
        assert!(codec::decode_pir(&tampered).unwrap_err().contains("checksum mismatch"));
    }

    #[test]
    fn test_pir_to_llvm_preserves_noalias_checkfree_gc_wasm_and_gpu() {
        let gc_pir = build_pir("fun main() { let _p = std.gc.alloc(64); std.gc.collect() }", false);
        let (gc_ir, _) = emit_llvm_from_pir(
            &gc_pir,
            &[],
            &CodegenOpts { target: TargetKind::Native, no_gc: false, dev: false, fast_math: false, is_lib: false },
        ).unwrap();
        assert!(gc_ir.contains("call void @pran_gc_push_root("));
        assert!(gc_ir.contains("call void @pran_gc_pop_roots("));

        let na_pir = build_pir("pfun dot(in a: Slice[f32], in b: Slice[f32]) -> f32 { a[0] * b[0] }", true);
        let (na_ir, _) = emit_llvm_from_pir(
            &na_pir,
            &[],
            &CodegenOpts { target: TargetKind::Native, no_gc: true, dev: false, fast_math: false, is_lib: false },
        ).unwrap();
        assert!(na_ir.contains("noalias"));
        assert!(na_ir.contains("call void @pran_bounds_panic("));

        let cf_pir = build_pir("@checkfree pfun f(in a: Slice[i64]) -> i64 { var s: i64 = 0\n for i in 0..a.len { s += a[i] } s }", true);
        let (cf_ir, _) = emit_llvm_from_pir(
            &cf_pir,
            &[],
            &CodegenOpts { target: TargetKind::Native, no_gc: true, dev: false, fast_math: false, is_lib: false },
        ).unwrap();
        assert!(!cf_ir.contains("call void @pran_bounds_panic("));

        let wasm_pir = build_pir("@export_c pub pfun add_mul(a: f32, b: f32, c: f32) -> f32 { a * b + c }", true);
        let (wasm_ir, hdr) = emit_llvm_from_pir(
            &wasm_pir,
            &[],
            &CodegenOpts { target: TargetKind::Wasm, no_gc: true, dev: false, fast_math: false, is_lib: true },
        ).unwrap();
        assert!(wasm_ir.contains("wasm32-unknown-unknown"));
        assert!(hdr.contains("float add_mul(float, float, float);"));

        let gpu_ast = parser::Parser::parse_str("@gpu pfun k() { let _t = gpu_tid_x(); let _b = gpu_bdim_x() }").unwrap();
        let gpu_pir = lower_program(&gpu_ast, false).unwrap();
        let (amd_ir, _) = emit_llvm_from_pir(
            &gpu_pir,
            &[],
            &CodegenOpts { target: TargetKind::Amdgpu, no_gc: true, dev: false, fast_math: false, is_lib: false },
        ).unwrap();
        assert!(amd_ir.contains("amdgpu_kernel"));
        assert!(amd_ir.contains("@llvm.amdgcn.dispatch.ptr()"));
        let (nv_ir, _) = emit_llvm_from_pir(
            &gpu_pir,
            &[],
            &CodegenOpts { target: TargetKind::Nvptx, no_gc: true, dev: false, fast_math: false, is_lib: false },
        ).unwrap();
        assert!(nv_ir.contains("ptx_kernel"));
        assert!(nv_ir.contains("@llvm.nvvm.read.ptx.sreg.tid.x()"));
    }

    #[test]
    fn test_pir_option_result_try_and_f64_lower_and_verify() {
        let src = r#"
            pfun safe_div(a: i64, b: i64) -> i64 ! Error {
                if b == 0 { return Err(1) }
                Ok(a / b)
            }
            pfun chain(x: i64) -> i64 ! Error {
                let q = safe_div(x, 2)?
                Ok(q + 10)
            }
            pfun(io) main() {
                let r = chain(40)
                let v = match r {
                    Ok(x) => x,
                    Err(_) => -1,
                }
                let _ = v
            }
        "#;
        let pir = build_pir(src, true);
        assert!(pir.get_fn("chain").is_some());
    }

    fn assert_ll_ir_sane(label: &str, ir: &str) {
        use std::collections::HashSet;
        assert!(
            !ir.contains("sext i1 "),
            "[{}] forbidden `sext i1` found (must use `zext i1`)",
            label
        );
        // Validate per-function that every used `%tN` is defined in the same function
        let mut cur_fn: Option<String> = None;
        let mut defined: HashSet<String> = HashSet::new();
        let mut used: Vec<(String, String)> = Vec::new();
        for line in ir.lines() {
            let s = line.trim();
            if let Some(rest) = s.strip_prefix("define ") {
                if let Some(at) = rest.find('@') {
                    let end = rest[at..].find('(').unwrap_or(rest.len() - at);
                    cur_fn = Some(rest[at..at + end].to_string());
                    defined.clear();
                    used.clear();
                }
                continue;
            }
            if cur_fn.is_some() && s == "}" {
                let fname = cur_fn.take().unwrap();
                for (u, ctx) in &used {
                    assert!(
                        defined.contains(u),
                        "[{}] undefined SSA `{}` in {} -> `{}`",
                        label,
                        u,
                        fname,
                        ctx
                    );
                }
                continue;
            }
            if cur_fn.is_none() {
                continue;
            }
            let rhs = if let Some((lhs, r)) = s.split_once(" = ") {
                let lhs = lhs.trim();
                if lhs.starts_with("%t") {
                    defined.insert(lhs.to_string());
                }
                r
            } else {
                s
            };
            // Collect all `%t<digits>` tokens on RHS
            let bytes = rhs.as_bytes();
            let mut i = 0;
            while i + 2 < bytes.len() {
                if bytes[i] == b'%' && bytes[i + 1] == b't' && bytes[i + 2].is_ascii_digit() {
                    let mut j = i + 2;
                    while j < bytes.len() && bytes[j].is_ascii_digit() {
                        j += 1;
                    }
                    used.push((rhs[i..j].to_string(), s.to_string()));
                    i = j;
                } else {
                    i += 1;
                }
            }
        }
    }

    fn emit_file_ll(rel: &str, opts: &crate::backend::llvm::CodegenOpts) -> String {
        use std::path::Path;
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let full = repo_root.join(rel);
        let src = std::fs::read_to_string(&full)
            .unwrap_or_else(|e| panic!("failed reading {}: {}", full.display(), e));
        let src_dir = full.parent().unwrap().to_string_lossy().to_string();
        let ast = parser::Parser::parse_str(&src)
            .unwrap_or_else(|e| panic!("parse {}: {}", rel, e));
        let ast = modules::resolve_program(ast, &src_dir)
            .unwrap_or_else(|e| panic!("modules {}: {}", rel, e));
        let mono = mono::monomorphize(ast)
            .unwrap_or_else(|e| panic!("mono {}: {}", rel, e));
        sema::check_program(
            &mono,
            &sema::SemaOptions {
                no_gc: opts.no_gc,
                target_gpu: matches!(opts.target, crate::backend::llvm::TargetKind::Nvptx | crate::backend::llvm::TargetKind::Amdgpu),
                source_dir: src_dir,
            },
        )
        .unwrap_or_else(|e| panic!("sema {}: {}", rel, e));
        let pir = lower_program(&mono, opts.dev)
            .unwrap_or_else(|e| panic!("pir lower {}: {}", rel, e));
        verify::verify_module(&pir)
            .unwrap_or_else(|e| panic!("pir verify {}: {}", rel, e));
        let (ll, _) = crate::backend::llvm_pir::emit_llvm_from_pir(&pir, &[], opts)
            .unwrap_or_else(|e| panic!("llvm_pir {}: {}", rel, e));
        assert_ll_ir_sane(rel, &ll);
        ll
    }

    #[test]
    fn test_llvm_pir_full_examples_ir_sanity() {
        use crate::backend::llvm::{CodegenOpts, TargetKind};
        let nogc = CodegenOpts { target: TargetKind::Native, no_gc: true, dev: false, fast_math: false, is_lib: false };
        let aot_dev = CodegenOpts { target: TargetKind::Native, no_gc: false, dev: true, fast_math: false, is_lib: false };
        let aot = CodegenOpts { target: TargetKind::Native, no_gc: false, dev: false, fast_math: false, is_lib: false };

        // 1. ergonomic_demo.pran: verify Rng__next mutates %p0 in place (no memcpy into dead local)
        let ergo = emit_file_ll("examples/basics/ergonomic_demo.pran", &nogc);
        let rng_next_start = ergo.find("define i64 @Rng__next(").expect("Rng__next present");
        let rng_next_end = ergo[rng_next_start..].find("\n}\n").unwrap() + rng_next_start;
        let rng_next_body = &ergo[rng_next_start..rng_next_end];
        assert!(
            !rng_next_body.contains("call void @llvm.memcpy"),
            "Rng__next must mutate mut self (%p0) in place, not memcpy to a local copy:\n{}",
            rng_next_body
        );
        assert!(rng_next_body.contains("getelementptr i8, ptr %p0"), "Rng__next must access %p0 directly");

        // 2. stdlib_tour.pran
        let tour = emit_file_ll("examples/systems/stdlib_tour.pran", &nogc);
        assert!(tour.contains("@pran_fs_write_string"));

        // 3. world_sim.pran (--dev): SoaAlloc, SoaLen, wind_bias (ptr, i64), lie detector
        let ws = emit_file_ll("examples/systems/world_sim.pran", &aot_dev);
        assert!(ws.contains("declare float @wind_bias(ptr, i64)"));
        assert!(ws.contains("@pran_slab_alloc"));
        assert!(ws.contains("@wind_bias"));
        assert!(ws.contains("@pran_dev_hash_bytes"));
        assert!(ws.contains("@pran_dev_check_readonly"));
        assert!(ws.contains("@pran_bucket_set_dev_poison(i32 1)"));

        // 4. pjson.pran: valid IR with non-hardcoded exit code
        let pjson = emit_file_ll("examples/systems/pjson.pran", &nogc);
        assert!(pjson.contains("define i32 @main("));

        // 5. gpu_saxpy.pran: both NVPTX and AMDGPU emit @llvm.fma.f32
        let nv = emit_file_ll(
            "examples/targets/gpu_saxpy.pran",
            &CodegenOpts { target: TargetKind::Nvptx, no_gc: true, dev: false, fast_math: false, is_lib: false },
        );
        assert!(nv.contains("@llvm.fma.f32("));
        let amd = emit_file_ll(
            "examples/targets/gpu_saxpy.pran",
            &CodegenOpts { target: TargetKind::Amdgpu, no_gc: true, dev: false, fast_math: false, is_lib: false },
        );
        assert!(amd.contains("@llvm.fma.f32("));

        // 6. test_replay_crash.pran
        let rply = emit_file_ll("tests/runtime/test_replay_crash.pran", &aot);
        assert!(rply.contains("call void @pran_replay_assert("));

        // 7. Torture20 T07 & T09 (run under default AOT bundle with fun main())
        let _ = emit_file_ll("tests/torture20/T07.pran", &aot);
        let _ = emit_file_ll("tests/torture20/T09.pran", &aot);

        // 8. web/site.pran (--target=wasm): 0 declares + all 12 exports
        let wasm = emit_file_ll(
            "web/site.pran",
            &CodegenOpts { target: TargetKind::Wasm, no_gc: true, dev: false, fast_math: false, is_lib: false },
        );
        assert!(
            !wasm.lines().any(|l| l.starts_with("declare ")),
            "web/site.pran must emit 0 external declares on wasm32"
        );
        for exp in [
            "site_particles_x_ptr", "site_particles_y_ptr", "site_particles_vx_ptr",
            "site_particles_init", "site_particles_step",
            "site_sphi_eval", "site_sphi_eager", "site_sphi_opt_phi",
            "site_bcrit", "site_lightcone_eta", "site_lightcone_tstop", "site_lindy_threshold",
        ] {
            assert!(
                wasm.contains(&format!("\"wasm-export-name\"=\"{}\"", exp)),
                "missing wasm export {}",
                exp
            );
        }
    }
}
