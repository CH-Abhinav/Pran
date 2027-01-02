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
}
